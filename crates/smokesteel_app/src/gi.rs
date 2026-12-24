//! Voxel global illumination, app side (the tracing is `gi.wgsl`).
//!
//! The world is summarised into a coarse grid, one cell per 4x4x4 voxels (20 cm): average colour and how much of
//! the cell blocks light seen through each of its three face directions (so a one-voxel floor blocks rays going
//! down but not along it), plus glow and glass coverage. Probes at the coarse cell centres hold six directional
//! irradiance bins plus how much sun reaches the cell (a seventh slab, so a ray hit reads it instead of marching to
//! the sun), in ping-pong textures. Updates are scheduled, not continuous over everything:
//!   * at load the whole grid is baked (`BAKE` passes, each one more bounce);
//!   * an edit (chunks remeshed: digging, blasts, melting, a door swinging) re-traces a box around it at once and
//!     keeps refining it for a while;
//!   * a rolling slab re-traces 1/16 of the grid per frame so light that changes far away (a hole in a roof
//!     lighting a whole hall) still arrives.
//!
//! Eye adaptation: the probe at the camera is read back a few frames late (no stall) and sets an exposure that the
//! shaders apply to the scene's own light (sky, bounce, sun; not to hand-held or effect lights and glowing things),
//! so a dark hall becomes readable after a moment while its sunlit patch blows out, as an eye or camera would.

use smokesteel_core::material::{color_of, material};
use smokesteel_core::world::{World, CS, CX, CZ, NX, NY, NZ};

pub const GX: u32 = (NX / 4) as u32;
pub const GY: u32 = (NY / 4) as u32;
pub const GZ: u32 = (NZ / 4) as u32;
const BAKE: u32 = 14;
/// Rays per probe for the bake and around edits, and for the background refresh (which averages over time).
const RAYS: f32 = 48.0;
const RAYS_ROLL: f32 = 32.0;
/// The background refresh walks the grid in this many z-slabs, one per frame.
const SLABS: u32 = 40;
/// Dispatches per frame at most (each needs its own uniform slot).
const MAX_JOBS: usize = 16;
/// Probes re-traced around edits per frame (the whole grid is 192 k).
const HOT_BUDGET: u32 = 14_000;
const SLOT: u64 = 256;
/// Average probe brightness (all six bins) under open sky: exposure 1 there.
const EYE_REF: f32 = 0.42;
/// How far exposure may rise in the dark, how strongly it follows (1 = fully), and its time constant (s).
const EYE_MAX: f32 = 5.0;
const EYE_K: f32 = 0.8;
const EYE_TAU: f32 = 0.6;
const RB_FREE: u8 = 0;
const RB_MAPPING: u8 = 1;
const RB_READY: u8 = 2;

struct Job {
    lo: [u32; 3],
    size: [u32; 3],
    blend: f32,
    rays: f32,
    /// Follow a real change fast (jobs around edits), or only average (the rolling refresh, the bake).
    accel: f32,
}

struct Hot {
    lo: [u32; 3],
    size: [u32; 3],
    /// Full passes still to do (a box bigger than the budget is traced in z slices: a pass takes several frames).
    left: f32,
    /// Next z slice.
    cur: u32,
}

pub struct Gi {
    /// The view volume's corner in the world (cells): the grid covers `NX × NY × NZ` voxels from there.
    pub o: (i32, i32, i32),
    pub occ: wgpu::Texture,
    pub emi: wgpu::Texture,
    /// Big-world window moves: the shift (GI cells) the next `encode` applies to the textures on the GPU, through a
    /// scratch copy of the summaries.
    scratch: wgpu::Texture,
    gpu_shift: Option<[i32; 3]>,
    pub tex: [wgpu::Texture; 2],
    pub views: [wgpu::TextureView; 2],
    /// Which of `tex` holds the latest result.
    pub cur: usize,
    /// Where the spare texture differs from `tex[cur]` (lo, size in GI cells; None = nowhere): the next job copies
    /// only that box across instead of the whole grid (a blast's 8 hot boxes copied 8 full grids a frame).
    stale: Option<([u32; 3], [u32; 3])>,
    pub pipe: Option<wgpu::ComputePipeline>,
    pub bgl: wgpu::BindGroupLayout,
    /// `out[i]` writes into `tex[i]`.
    out: Vec<wgpu::BindGroup>,
    params: wgpu::Buffer,
    occ_cpu: Vec<[f32; 4]>,
    emi_cpu: Vec<[f32; 4]>,
    frame: u32,
    bake_left: u32,
    /// Bake passes done so far (running average weight) and how many to record per frame.
    bake_done: u32,
    bake_step: u32,
    hot: Vec<Hot>,
    slab: u32,
    pub on: bool,
    /// Multiplier on the GI light the shaders read (1 = physical).
    pub strength: f32,
    /// Current eye adaptation (multiplies every light in the shaders) and the probe brightness it follows.
    pub exposure: f32,
    pub eye_lum: f32,
    pub auto_exposure: bool,
    rays: f32,
    rays_roll: f32,
    eye: Vec<(wgpu::Buffer, std::sync::Arc<std::sync::atomic::AtomicU8>)>,
    eye_slot: usize,
    eye_pending: Option<usize>,
    eye_t: std::time::Instant,
    /// Probes traced last frame (for the performance overlay).
    pub probes: u32,
}

/// What the grids hold on the GPU.
pub const BYTES: u64 = GX as u64 * GY as u64 * GZ as u64 * (3 * 16 + 2 * 7 * 8);

fn tex3(device: &wgpu::Device, label: &str, w: u32, h: u32, d: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: d },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format,
        usage,
        view_formats: &[],
    })
}

/// The voxels of a box read out of the world (material, shade, crack, burn; index `x + n.x (z + n.z y)`).
struct Vox {
    n: [i32; 3],
    m: Vec<u8>,
    s: Vec<u8>,
    c: Vec<u8>,
    b: Vec<u8>,
}
impl Vox {
    fn read(w: &World, lo: [i32; 3], n: [i32; 3]) -> Vox {
        let len = (n[0] * n[1] * n[2]) as usize;
        let (mut m, mut s, mut c, mut b) = (vec![0u8; len], vec![0u8; len], vec![0u8; len], vec![0u8; len]);
        w.mat.read_box(lo, n, &mut m);
        w.read_shade_box(lo, n, &m, &mut s);
        w.crack.read_box(lo, n, &mut c);
        w.burn.read_box(lo, n, &mut b);
        Vox { n, m, s, c, b }
    }
}

/// Colour, blocking, glow and glass of the coarse cell whose first voxel is at (cx, cy, cz) * 4 in `v`.
fn summarise(v: &Vox, cx: i32, cy: i32, cz: i32) -> ([f32; 4], [f32; 4]) {
    let (mut px, mut py, mut pz) = (0u16, 0u16, 0u16);
    let (mut gx, mut gy, mut gz) = (0u16, 0u16, 0u16);
    let mut col = [0.0f32; 3];
    let mut n = 0.0f32;
    let mut gcol = [0.0f32; 3];
    let mut gn = 0.0f32;
    let mut glow = [0.0f32; 3];
    for ly in 0..4 {
        for lz in 0..4 {
            for lx in 0..4 {
                let (x, y, z) = (cx * 4 + lx, cy * 4 + ly, cz * 4 + lz);
                let i = (x + v.n[0] * (z + v.n[2] * y)) as usize;
                let m = v.m[i];
                if m == 0 {
                    continue;
                }
                let mt = material(m);
                let c = color_of(m, v.s[i], v.c[i], v.b[i]);
                let (bx, by, bz) = (1u16 << (ly * 4 + lz), 1u16 << (lx * 4 + lz), 1u16 << (lx * 4 + ly));
                if mt.glass {
                    gx |= bx;
                    gy |= by;
                    gz |= bz;
                    for k in 0..3 {
                        gcol[k] += c[k];
                    }
                    gn += 1.0;
                } else {
                    px |= bx;
                    py |= by;
                    pz |= bz;
                    for k in 0..3 {
                        col[k] += c[k];
                    }
                    n += 1.0;
                }
                if mt.surf.emit > 0.0 {
                    for k in 0..3 {
                        glow[k] += c[k] * mt.surf.emit;
                    }
                }
            }
        }
    }
    let cov = |a: u16, b: u16, c: u16| a.count_ones().max(b.count_ones()).max(c.count_ones()) as f32 / 16.0;
    // what a ray entering through an x, y or z face finds blocked, as counts of 16 packed in one float
    let pack = |a: u16, b: u16, c: u16| (a.count_ones() + b.count_ones() * 32 + c.count_ones() * 1024) as f32;
    let (alb, a) = if n > 0.0 {
        ([col[0] / n, col[1] / n, col[2] / n], pack(px, py, pz))
    } else if gn > 0.0 {
        ([gcol[0] / gn, gcol[1] / gn, gcol[2] / gn], 0.0)
    } else {
        ([0.0; 3], 0.0)
    };
    // glow per visible face: a full 4x4 face of glowing voxels shines at `emit` x colour
    let e = [glow[0] / 16.0, glow[1] / 16.0, glow[2] / 16.0];
    ([alb[0], alb[1], alb[2], a], [e[0], e[1], e[2], cov(gx, gy, gz)])
}

impl Gi {
    pub fn new(device: &wgpu::Device) -> Self {
        use wgpu::TextureUsages as U;
        let occ = tex3(device, "gi occ", GX, GY, GZ, wgpu::TextureFormat::Rgba32Float, U::TEXTURE_BINDING | U::COPY_DST | U::COPY_SRC);
        let emi = tex3(device, "gi emi", GX, GY, GZ, wgpu::TextureFormat::Rgba32Float, U::TEXTURE_BINDING | U::COPY_DST | U::COPY_SRC);
        let scratch = tex3(device, "gi shift scratch", GX, GY, GZ, wgpu::TextureFormat::Rgba32Float, U::COPY_DST | U::COPY_SRC);
        let mk = |l| tex3(device, l, GX, GY * 7, GZ, wgpu::TextureFormat::Rgba16Float, U::TEXTURE_BINDING | U::STORAGE_BINDING | U::COPY_SRC | U::COPY_DST);
        let tex = [mk("gi a"), mk("gi b")];
        let views = [tex[0].create_view(&Default::default()), tex[1].create_view(&Default::default())];
        let ent = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: None };
        let t3 = wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gi"),
            entries: &[
                ent(0, t3),
                ent(1, t3),
                ent(
                    2,
                    wgpu::BindingType::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format: wgpu::TextureFormat::Rgba16Float, view_dimension: wgpu::TextureViewDimension::D3 },
                ),
                ent(3, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: wgpu::BufferSize::new(48) }),
            ],
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor { label: Some("gi params"), size: SLOT * MAX_JOBS as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let ov = occ.create_view(&Default::default());
        let ev = emi.create_view(&Default::default());
        let out = (0..2)
            .map(|i| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("gi out"),
                    layout: &bgl,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&ov) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&ev) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&views[i]) },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &params, offset: 0, size: wgpu::BufferSize::new(48) }),
                        },
                    ],
                })
            })
            .collect();
        let n = (GX * GY * GZ) as usize;
        Gi {
            o: (0, 0, 0),
            occ,
            emi,
            scratch,
            gpu_shift: None,
            tex,
            views,
            cur: 0,
            stale: Some(([0; 3], [GX, GY, GZ])),
            pipe: None,
            bgl,
            out,
            params,
            occ_cpu: vec![[0.0; 4]; n],
            emi_cpu: vec![[0.0; 4]; n],
            frame: 0,
            bake_left: BAKE,
            bake_done: 0,
            bake_step: BAKE,
            hot: Vec::new(),
            slab: 0,
            on: true,
            strength: 1.0,
            exposure: 1.0,
            eye_lum: EYE_REF,
            auto_exposure: true,
            rays: RAYS,
            rays_roll: RAYS_ROLL,
            eye: (0..3)
                .map(|_| {
                    let b = device.create_buffer(&wgpu::BufferDescriptor { label: Some("gi eye"), size: 6 * 256, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
                    (b, std::sync::Arc::new(std::sync::atomic::AtomicU8::new(RB_FREE)))
                })
                .collect(),
            eye_slot: 0,
            eye_pending: None,
            eye_t: std::time::Instant::now(),
            probes: 0,
        }
    }

    /// 1 = low (fewer rays, a slower background refresh), 2 = high.
    pub fn set_quality(&mut self, q: u32) {
        (self.rays, self.rays_roll) = if q <= 1 { (24.0, 16.0) } else { (RAYS, RAYS_ROLL) };
    }

    /// The big world's window moved by `d` world cells (whole GI cells): the summaries and the probe light move
    /// with it on the GPU (next `encode`), so the light stays where it was; the new slabs are summarised as their
    /// chunks come in (`chunks_changed`, from the next frame on: an upload this frame would land before the copy).
    pub fn shift(&mut self, d: (i32, i32, i32)) {
        let dg = [d.0 / 4, d.1 / 4, d.2 / 4];
        let dims = [GX as i32, GY as i32, GZ as i32];
        for data in [&mut self.occ_cpu, &mut self.emi_cpu] {
            let old = std::mem::take(data);
            let mut new = vec![[0.0f32; 4]; old.len()];
            for z in 0..dims[2] {
                for y in 0..dims[1] {
                    for x in 0..dims[0] {
                        let (sx, sy, sz) = (x + dg[0], y + dg[1], z + dg[2]);
                        if sx >= 0 && sy >= 0 && sz >= 0 && sx < dims[0] && sy < dims[1] && sz < dims[2] {
                            new[Self::ci(x as u32, y as u32, z as u32)] = old[Self::ci(sx as u32, sy as u32, sz as u32)];
                        }
                    }
                }
            }
            *data = new;
        }
        let p = self.gpu_shift.unwrap_or([0; 3]);
        self.gpu_shift = Some([p[0] + dg[0], p[1] + dg[1], p[2] + dg[2]]);
        // hot boxes follow (they re-trace around recent edits)
        // (moved, then cut to the grid; a box that left it is dropped)
        self.hot.retain_mut(|h| {
            for a in 0..3 {
                let lo = (h.lo[a] as i32 - dg[a]).max(0);
                let hi = (h.lo[a] as i32 + h.size[a] as i32 - dg[a]).min(dims[a]);
                if hi <= lo {
                    return false;
                }
                h.lo[a] = lo as u32;
                h.size[a] = (hi - lo) as u32;
            }
            h.cur %= h.size[2];
            true
        });
    }

    /// Copy the overlap of a shifted box: `src` cells `x + dg` land at `x` in `dst`. `rows` stacks `n` slices of
    /// height `gy` along y (the probe light texture).
    fn copy_shifted(enc: &mut wgpu::CommandEncoder, src: &wgpu::Texture, dst: &wgpu::Texture, dg: [i32; 3], n: u32) {
        let dims = [GX as i32, GY as i32, GZ as i32];
        let mut lo_d = [0u32; 3];
        let mut lo_s = [0u32; 3];
        let mut size = [0u32; 3];
        for a in 0..3 {
            let len = dims[a] - dg[a].abs();
            if len <= 0 {
                return;
            }
            lo_d[a] = (-dg[a]).max(0) as u32;
            lo_s[a] = dg[a].max(0) as u32;
            size[a] = len as u32;
        }
        for k in 0..n {
            let oy = k * GY;
            enc.copy_texture_to_texture(
                wgpu::ImageCopyTexture { texture: src, mip_level: 0, origin: wgpu::Origin3d { x: lo_s[0], y: lo_s[1] + oy, z: lo_s[2] }, aspect: wgpu::TextureAspect::All },
                wgpu::ImageCopyTexture { texture: dst, mip_level: 0, origin: wgpu::Origin3d { x: lo_d[0], y: lo_d[1] + oy, z: lo_d[2] }, aspect: wgpu::TextureAspect::All },
                wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: size[2] },
            );
        }
    }

    /// Apply a pending window shift on the GPU (summaries through the scratch texture, probe light into the other
    /// ping-pong texture).
    fn encode_shift(&mut self, queue: &wgpu::Queue, enc: &mut wgpu::CommandEncoder) {
        let Some(dg) = self.gpu_shift.take() else { return };
        let dims_i = [GX as i32, GY as i32, GZ as i32];
        if (0..3).any(|a| dg[a].abs() >= dims_i[a]) {
            // moved farther than the grid (a teleport): nothing overlaps; the copy would leave the old place's
            // occupancy in it (ghost shadows over the new ground until the chunks re-uploaded): upload the cleared grid
            self.upload_box(queue, [0; 3], [GX, GY, GZ]);
        } else {
            for t in [&self.occ, &self.emi] {
                Self::copy_shifted(enc, t, &self.scratch, dg, 1);
                Self::copy_shifted(enc, &self.scratch, t, [0; 3], 1);
            }
        }
        let (src, dst) = (self.cur, 1 - self.cur);
        // cells new to the grid start empty (weight 0: the shader lights them with open sky until traced), not with
        // whatever the spare texture held: zero the bands the copy will not cover (queued writes land before the copy)
        let dims = [GX, GY, GZ];
        for a in 0..3 {
            let d = dg[a];
            if d == 0 || a == 1 {
                // (y bands: the slices stack along y, so a y band is zeroed per slice below)
                if !(a == 1 && d != 0) {
                    continue;
                }
            }
            let w = (d.unsigned_abs()).min(dims[a]);
            let start = if d > 0 { dims[a] - w } else { 0 };
            let slices: Vec<(u32, u32)> = if a == 1 { (0..7).map(|k| (k * GY + start, w)).collect() } else { vec![(0, GY * 7)] };
            for (y0, h) in slices {
                let mut org = [0u32, y0, 0];
                let mut size = [GX, h, GZ];
                if a != 1 {
                    org[a] = start;
                    size[a] = w;
                }
                let zeros = vec![0u8; (size[0] * size[1] * size[2] * 8) as usize];
                crate::render::wtex(queue, 
                    wgpu::ImageCopyTexture { texture: &self.tex[dst], mip_level: 0, origin: wgpu::Origin3d { x: org[0], y: org[1], z: org[2] }, aspect: wgpu::TextureAspect::All },
                    &zeros,
                    wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(size[0] * 8), rows_per_image: Some(size[1]) },
                    wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: size[2] },
                );
            }
        }
        Self::copy_shifted(enc, &self.tex[src], &self.tex[dst], dg, 7);
        self.cur = dst;
        self.stale = Some(([0; 3], [GX, GY, GZ]));
    }

    /// Spread the pending bake over frames, `n` passes each (a big world's window moved: no one-frame stall).
    pub fn spread_bake(&mut self, n: u32) {
        self.bake_step = n.max(1);
    }

    /// The load-time bake has been recorded.
    pub fn baked(&self) -> bool {
        self.bake_left == 0
    }

    pub fn set_pipeline(&mut self, p: wgpu::ComputePipeline) {
        self.pipe = Some(p);
    }

    #[inline]
    fn ci(x: u32, y: u32, z: u32) -> usize {
        (x + GX * (y + GY * z)) as usize
    }

    fn upload_box(&self, queue: &wgpu::Queue, lo: [u32; 3], size: [u32; 3]) {
        for (tex, data) in [(&self.occ, &self.occ_cpu), (&self.emi, &self.emi_cpu)] {
            let mut buf: Vec<[f32; 4]> = Vec::with_capacity((size[0] * size[1] * size[2]) as usize);
            for z in lo[2]..lo[2] + size[2] {
                for y in lo[1]..lo[1] + size[1] {
                    for x in lo[0]..lo[0] + size[0] {
                        buf.push(data[Self::ci(x, y, z)]);
                    }
                }
            }
            crate::render::wtex(queue, 
                wgpu::ImageCopyTexture { texture: tex, mip_level: 0, origin: wgpu::Origin3d { x: lo[0], y: lo[1], z: lo[2] }, aspect: wgpu::TextureAspect::All },
                bytemuck::cast_slice(&buf),
                wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(size[0] * 16), rows_per_image: Some(size[1]) },
                wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: size[2] },
            );
        }
    }

    fn summarise_box(&mut self, w: &World, lo: [u32; 3], size: [u32; 3]) {
        // the box's voxels, from the view volume's corner `o` in the world
        let o = self.o;
        let v = Vox::read(w, [o.0 + lo[0] as i32 * 4, o.1 + lo[1] as i32 * 4, o.2 + lo[2] as i32 * 4], [size[0] as i32 * 4, size[1] as i32 * 4, size[2] as i32 * 4]);
        let v = &v;
        let one = |z: u32, occ: *mut [f32; 4], emi: *mut [f32; 4]| {
            for y in lo[1]..lo[1] + size[1] {
                for x in lo[0]..lo[0] + size[0] {
                    let (o, e) = summarise(v, (x - lo[0]) as i32, (y - lo[1]) as i32, (z - lo[2]) as i32);
                    let k = Self::ci(x, y, z);
                    // SAFETY: each z slice is written by one job only; the arrays outlive the run
                    unsafe {
                        *occ.add(k) = o;
                        *emi.add(k) = e;
                    }
                }
            }
        };
        let (po, pe) = (self.occ_cpu.as_mut_ptr() as usize, self.emi_cpu.as_mut_ptr() as usize);
        if size[0] * size[1] * size[2] < 4096 {
            for z in lo[2]..lo[2] + size[2] {
                one(z, po as *mut _, pe as *mut _);
            }
            return;
        }
        // big boxes (a load, a window move) go on the pool, one z slice per job
        smokesteel_core::pool::Pool::get().run(size[2] as usize, &|j| one(lo[2] + j as u32, po as *mut _, pe as *mut _));
    }

    /// Summarise the whole world and schedule the full bake.
    pub fn load(&mut self, queue: &wgpu::Queue, w: &World) {
        self.summarise_box(w, [0; 3], [GX, GY, GZ]);
        self.upload_box(queue, [0; 3], [GX, GY, GZ]);
        self.bake_left = BAKE;
        self.bake_done = 0;
        self.bake_step = BAKE;
        self.hot.clear();
    }

    /// Chunks that changed: refresh their coarse cells and re-trace the light around them.
    pub fn chunks_changed(&mut self, queue: &wgpu::Queue, w: &World, list: &[usize]) {
        if list.is_empty() {
            return;
        }
        let k = (CS / 4) as u32;
        let dims = [GX, GY, GZ];
        // light reaches a couple of metres around a change; a far-reaching change is picked up by the rolling slab
        let pad = 8;
        for &ci in list {
            let c = [ci as u32 % CX as u32, ci as u32 / (CX * CZ) as u32, (ci as u32 / CX as u32) % CZ as u32];
            let l = [c[0] * k, c[1] * k, c[2] * k];
            self.summarise_box(w, l, [k; 3]);
            self.upload_box(queue, l, [k; 3]);
            let lo = [l[0].saturating_sub(pad), l[1].saturating_sub(pad), l[2].saturating_sub(pad)];
            let hi = [(l[0] + k + pad).min(dims[0]), (l[1] + k + pad).min(dims[1]), (l[2] + k + pad).min(dims[2])];
            // edits close together (a blast, settling sand) share one box; scattered ones keep their own
            let mut merged = false;
            for h in &mut self.hot {
                let hh = [h.lo[0] + h.size[0], h.lo[1] + h.size[1], h.lo[2] + h.size[2]];
                if (0..3).all(|a| lo[a] <= hh[a] && hi[a] >= h.lo[a]) {
                    let nlo = [h.lo[0].min(lo[0]), h.lo[1].min(lo[1]), h.lo[2].min(lo[2])];
                    let nhi = [hh[0].max(hi[0]), hh[1].max(hi[1]), hh[2].max(hi[2])];
                    h.lo = nlo;
                    h.size = [nhi[0] - nlo[0], nhi[1] - nlo[1], nhi[2] - nlo[2]];
                    h.left = 40.0;
                    merged = true;
                    break;
                }
            }
            if !merged {
                self.hot.push(Hot { lo, size: [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]], left: 40.0, cur: 0 });
            }
        }
        if self.hot.len() > 8 {
            let n = self.hot.len() - 8;
            self.hot.drain(0..n);
        }
    }

    /// Record this frame's GI updates (after the shadow pass, which they read). `main[i]` is the main bind group
    /// that samples `tex[i]`.
    pub fn encode(&mut self, queue: &wgpu::Queue, enc: &mut wgpu::CommandEncoder, main: &[wgpu::BindGroup; 2]) {
        self.probes = 0;
        self.encode_shift(queue, enc);
        let Some(pipe) = &self.pipe else { return };
        if !self.on {
            return;
        }
        let full = [GX, GY, GZ];
        let mut jobs: Vec<Job> = Vec::new();
        if self.bake_left > 0 {
            let n = self.bake_left.min(self.bake_step).min(MAX_JOBS as u32 - 2);
            for k in 0..n {
                // running average over the bake passes
                jobs.push(Job { lo: [0; 3], size: full, blend: 1.0 / ((self.bake_done + k) as f32 + 1.0), rays: self.rays, accel: 0.0 });
            }
            self.bake_done += n;
            self.bake_left = if n >= self.bake_step && self.bake_step >= BAKE { 0 } else { self.bake_left - n };
        } else {
            // a probe budget per frame: boxes past it wait their turn (a blast that scatters sand across the yard
            // would otherwise re-trace the whole grid several times a frame)
            let mut budget = HOT_BUDGET;
            self.hot.sort_by(|a, b| b.left.total_cmp(&a.left));
            for h in &mut self.hot {
                let area = h.size[0] * h.size[1];
                if h.size[2] <= h.cur || area == 0 {
                    h.left = 0.0;
                    continue;
                }
                if budget < area {
                    break;
                }
                let dz = (budget / area).clamp(1, h.size[2] - h.cur);
                budget -= dz * area;
                let fresh = h.left > 36.0;
                // right after the edit follow it quickly, then settle into a slow average (a fast blend keeps the ray
                // noise on screen)
                let blend = if fresh { 0.6 } else { (0.2 * h.left / 36.0).max(0.06) };
                jobs.push(Job { lo: [h.lo[0], h.lo[1], h.lo[2] + h.cur], size: [h.size[0], h.size[1], dz], blend, rays: self.rays, accel: if fresh { 1.0 } else { 0.3 } });
                h.left -= dz as f32 / h.size[2] as f32;
                h.cur = (h.cur + dz) % h.size[2];
            }
            self.hot.retain(|h| h.left > 0.0);
            let dz = GZ / SLABS;
            jobs.push(Job { lo: [0, 0, self.slab * dz], size: [GX, GY, dz], blend: 0.06, rays: self.rays_roll, accel: 0.0 });
            self.slab = (self.slab + 1) % SLABS;
        }
        jobs.truncate(MAX_JOBS);
        for (k, j) in jobs.iter().enumerate() {
            let mut p = [0u8; 48];
            p[0..12].copy_from_slice(bytemuck::cast_slice(&j.lo));
            p[16..28].copy_from_slice(bytemuck::cast_slice(&j.size));
            p[32..48].copy_from_slice(bytemuck::cast_slice(&[j.blend, (self.frame * 31 + k as u32) as f32, j.rays, j.accel]));
            crate::render::wbuf(queue, &self.params, k as u64 * SLOT, &p);
        }
        for (k, j) in jobs.iter().enumerate() {
            let (src, dst) = (self.cur, 1 - self.cur);
            // bring the spare up to date where it lags (the last job's box, or all of it after a shift)
            if let Some((lo, size)) = self.stale.take() {
                let whole = size == [GX, GY, GZ];
                let slices: Vec<(u32, u32)> = if whole { vec![(0, GY * 7)] } else { (0..7).map(|k| (k * GY + lo[1], size[1])).collect() };
                for (y0, h) in slices {
                    let o = wgpu::Origin3d { x: lo[0], y: y0, z: lo[2] };
                    enc.copy_texture_to_texture(
                        wgpu::ImageCopyTexture { texture: &self.tex[src], mip_level: 0, origin: o, aspect: wgpu::TextureAspect::All },
                        wgpu::ImageCopyTexture { texture: &self.tex[dst], mip_level: 0, origin: o, aspect: wgpu::TextureAspect::All },
                        wgpu::Extent3d { width: size[0], height: h, depth_or_array_layers: size[2] },
                    );
                }
            }
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("gi"), timestamp_writes: None });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &main[src], &[]);
            pass.set_bind_group(1, &self.out[dst], &[(k as u64 * SLOT) as u32]);
            pass.dispatch_workgroups(j.size[0].div_ceil(8), j.size[1].div_ceil(4), j.size[2].div_ceil(2));
            drop(pass);
            self.cur = dst;
            self.stale = Some((j.lo, [j.size[0].min(GX - j.lo[0]), j.size[1].min(GY - j.lo[1]), j.size[2].min(GZ - j.lo[2])]));
            self.probes += j.size[0] * j.size[1] * j.size[2];
        }
        self.frame = self.frame.wrapping_add(1);
    }

    fn eye_copy(&self, enc: &mut wgpu::CommandEncoder, buf: &wgpu::Buffer, cam: [f32; 3]) {
        let c = [
            (((cam[0] - self.o.0 as f32 * smokesteel_core::world::VS) / 0.2) as i64).clamp(0, GX as i64 - 1) as u32,
            (((cam[1] - self.o.1 as f32 * smokesteel_core::world::VS) / 0.2) as i64).clamp(0, GY as i64 - 1) as u32,
            (((cam[2] - self.o.2 as f32 * smokesteel_core::world::VS) / 0.2) as i64).clamp(0, GZ as i64 - 1) as u32,
        ];
        for s in 0..6u32 {
            enc.copy_texture_to_buffer(
                wgpu::ImageCopyTexture { texture: &self.tex[self.cur], mip_level: 0, origin: wgpu::Origin3d { x: c[0], y: c[1] + s * GY, z: c[2] }, aspect: wgpu::TextureAspect::All },
                wgpu::ImageCopyBuffer { buffer: buf, layout: wgpu::ImageDataLayout { offset: s as u64 * 256, bytes_per_row: None, rows_per_image: None } },
                wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            );
        }
    }

    /// Average brightness of the six bins read back (None if the camera's probe is not valid, e.g. in a wall).
    fn eye_read(data: &[u8]) -> Option<f32> {
        let mut sum = 0.0;
        for s in 0..6 {
            let h: &[u16] = bytemuck::cast_slice(&data[s * 256..s * 256 + 8]);
            let [r, g, b, a] = [f16(h[0]), f16(h[1]), f16(h[2]), f16(h[3])];
            if a < 0.5 {
                return None;
            }
            sum += (0.3 * r + 0.59 * g + 0.11 * b) / a;
        }
        Some(sum / 6.0)
    }

    fn eye_target(&self) -> f32 {
        if !self.auto_exposure || !self.on {
            return 1.0;
        }
        (EYE_REF / self.eye_lum.max(1e-3)).powf(EYE_K).clamp(1.0, EYE_MAX)
    }

    /// Queue a readback of the camera's probe (after `encode`, same encoder).
    pub fn eye_record(&mut self, enc: &mut wgpu::CommandEncoder, cam: [f32; 3]) {
        use std::sync::atomic::Ordering;
        self.eye_pending = None;
        if !self.on || !self.auto_exposure {
            return;
        }
        let k = self.eye_slot;
        if self.eye[k].1.load(Ordering::Acquire) != RB_FREE {
            return;
        }
        self.eye_copy(enc, &self.eye[k].0, cam);
        self.eye_pending = Some(k);
        self.eye_slot = (k + 1) % self.eye.len();
    }

    /// Map the readback queued this frame (after submit).
    pub fn eye_after_submit(&mut self) {
        use std::sync::atomic::Ordering;
        if let Some(k) = self.eye_pending.take() {
            let flag = self.eye[k].1.clone();
            flag.store(RB_MAPPING, Ordering::Release);
            self.eye[k].0.slice(..).map_async(wgpu::MapMode::Read, move |r| flag.store(if r.is_ok() { RB_READY } else { RB_FREE }, Ordering::Release));
        }
    }

    /// Take finished readbacks and move the exposure toward its target. Returns the exposure for this frame.
    pub fn eye_update(&mut self) -> f32 {
        use std::sync::atomic::Ordering;
        for (buf, flag) in &self.eye {
            if flag.load(Ordering::Acquire) != RB_READY {
                continue;
            }
            if let Some(l) = Self::eye_read(&buf.slice(..).get_mapped_range()) {
                self.eye_lum = l;
            }
            buf.unmap();
            flag.store(RB_FREE, Ordering::Release);
        }
        let dt = self.eye_t.elapsed().as_secs_f32().min(0.25);
        self.eye_t = std::time::Instant::now();
        let t = self.eye_target();
        self.exposure += (t - self.exposure) * (1.0 - (-dt / EYE_TAU).exp());
        if !self.on {
            self.exposure = 1.0;
        }
        self.exposure
    }

    /// Read the camera's probe now and adapt fully (headless shots, which render a single frame).
    pub fn eye_settle(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, cam: [f32; 3]) {
        let buf = device.create_buffer(&wgpu::BufferDescriptor { label: Some("gi eye now"), size: 6 * 256, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = device.create_command_encoder(&Default::default());
        self.eye_copy(&mut enc, &buf, cam);
        queue.submit(Some(enc.finish()));
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::Maintain::Wait);
        if let Some(l) = Self::eye_read(&buf.slice(..).get_mapped_range()) {
            self.eye_lum = l;
        }
        self.exposure = self.eye_target();
        self.eye_t = std::time::Instant::now();
    }
}

/// IEEE half to f32.
fn f16(h: u16) -> f32 {
    let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 31) as i32;
    let m = (h & 1023) as f32;
    s * match e {
        0 => m / 1024.0 * 2f32.powi(-14),
        31 => f32::INFINITY,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    }
}
