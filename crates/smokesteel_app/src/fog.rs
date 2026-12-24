//! Fog volumes (the sandbox's `FogBox`es): a full-resolution voxel occupancy texture for light visibility, an
//! in-scatter volume per box filled by `cs_fog` every frame (fog_cs.wgsl), and the parameters `fs_fog` (fog.wgsl)
//! marches on screen. Nothing runs while there is no fog.

use smokesteel_core::game::Game;
use smokesteel_core::material::material;
use smokesteel_core::sandbox::{LKind, LIGHT_KINDS};
use smokesteel_core::bodies::Body;
use smokesteel_core::math::v3;
use smokesteel_core::world::{World, CS, CX, CY, NX, NY, NZ, VS};

/// In-scatter cells per box and boxes (stacked along z in one texture).
pub const FD: [u32; 3] = [64, 48, 64];
pub const MAX_BOXES: usize = 4;
/// What the occupancy, its shift copy and the light volumes hold on the GPU.
pub const BYTES: u64 = NX as u64 * NY as u64 * NZ as u64 * 2 + FD[0] as u64 * FD[1] as u64 * FD[2] as u64 * MAX_BOXES as u64 * 8;
pub const MAX_LASERS: usize = 8;
/// Dynamic lights (nearest the camera) that light the fog.
const FOG_LIGHTS: f32 = 16.0;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    lo: [[f32; 4]; 4],
    hi: [[f32; 4]; 4],
    col: [[f32; 4]; 4],
    la: [[f32; 4]; 8],
    lb: [[f32; 4]; 8],
    lc: [[f32; 4]; 8],
    misc: [f32; 4],
}

pub struct Fog {
    /// The view volume's corner in the world (cells).
    pub o: (i32, i32, i32),
    pub occ: wgpu::Texture,
    /// Big-world window moves: the occupancy shifts on the GPU through this copy at the start of the next frame.
    scratch: wgpu::Texture,
    gpu_shift: Option<[i32; 3]>,
    pub bgl_cs: wgpu::BindGroupLayout,
    pub bgl_fs: wgpu::BindGroupLayout,
    bind_cs: wgpu::BindGroup,
    pub bind_fs: wgpu::BindGroup,
    ubo: wgpu::Buffer,
    pipe: Option<wgpu::ComputePipeline>,
    /// Boxes this frame (0 = no fog: skip everything).
    pub boxes: u32,
    frame: u32,
    /// Loose bodies stamped into the occupancy (so they cast lamp shadows, block fog light and show in reflections):
    /// each one's pose and the world cells it covered when last stamped.
    stamped: std::collections::HashMap<u32, Stamp>,
}

/// One body as last written into the occupancy.
struct Stamp {
    pose: [f32; 7],
    rev: u32,
    lo: [i32; 3],
    hi: [i32; 3],
    /// World cell index and occupancy (1 glass, 2 solid).
    cells: Vec<(u32, u8)>,
    /// `Fog::frame` when it was written.
    at: u32,
}

/// Body grid cells re-stamped per frame at most (one body always): 120 tumbling kiln pieces re-stamped every frame
/// took 24-46 ms (2026-12-17, play-test 7); moving pieces now catch up over a few frames, stalest first (the
/// occupancy only shades fog and lamp shadows).
const BODY_STAMP_CELLS: usize = 120_000;
/// Frames between stamps of a piece that moved without changing.
const MOVE_STAMP_FRAMES: u32 = 3;

/// A body's world cells: each voxel's centre and, for a turned body, its corners too, so a tilted plate stays
/// closed instead of leaving pinholes between the sampled centres.
fn body_cells(b: &Body, vo: (i32, i32, i32)) -> Stamp {
    let vs = VS;
    // a piece wholly outside the view volume stamps nothing (far rubble burning out changes often)
    let r = b.rad / vs + 1.0;
    let c = [b.pos.x / vs - vo.0 as f32, b.pos.y / vs - vo.1 as f32, b.pos.z / vs - vo.2 as f32];
    if (0..3).any(|a| c[a] + r < 0.0 || c[a] - r >= [NX, NY, NZ][a] as f32) {
        return Stamp { pose: pose_of(b), rev: b.rev, lo: [i32::MAX; 3], hi: [i32::MIN; 3], cells: Vec::new(), at: 0 };
    }
    let turned = b.q.w.abs() < 0.9999;
    let offs: &[(f32, f32, f32)] = if turned {
        &[(0.5, 0.5, 0.5), (0.15, 0.15, 0.15), (0.85, 0.15, 0.15), (0.15, 0.85, 0.15), (0.85, 0.85, 0.15), (0.15, 0.15, 0.85), (0.85, 0.15, 0.85), (0.15, 0.85, 0.85), (0.85, 0.85, 0.85)]
    } else {
        &[(0.5, 0.5, 0.5)]
    };
    // only the piece's shell: a cell with every face neighbour solid is inside it, where no light reaches (a fallen
    // chimney is ~2M cells; stamping each with 9 samples into a map was 70-90 ms); a big piece with a current block
    // summary also skips its buried 25 cm blocks without looking at their cells
    let keep = b.blk.as_deref().filter(|_| b.blk_rev == b.rev).map(|bl| (bl, bl.surface_blocks(b.w, b.h, b.d)));
    let stamp = |lx: i32, ly: i32, lz: i32, m: u8, cells: &mut Vec<(u32, u8)>| {
        let o = occ_of(m);
        for &(a, c, d) in offs {
            let p = b.to_world(v3((lx as f32 + a) * vs, (ly as f32 + c) * vs, (lz as f32 + d) * vs));
            // cells of the view volume (its corner `o` in the world)
            let (x, y, z) = p.cell();
            let (x, y, z) = (x - vo.0, y - vo.1, z - vo.2);
            if x < 0 || y < 0 || z < 0 || x >= NX || y >= NY || z >= NZ {
                continue;
            }
            cells.push(((x + NX * (z + NZ * y)) as u32, o));
        }
    };
    let inner = |x: i32, y: i32, z: i32| b.get(x + 1, y, z) != 0 && b.get(x - 1, y, z) != 0 && b.get(x, y + 1, z) != 0 && b.get(x, y - 1, z) != 0 && b.get(x, y, z + 1) != 0 && b.get(x, y, z - 1) != 0;
    // the cells of one layer of the grid, `y0..y1` (a big piece's layers on the pool: a chimney piece stamped 35 ms
    // on one thread)
    let layer = |y0: i32, y1: i32| -> Vec<(u32, u8)> {
        let mut cells = Vec::new();
        match &keep {
            Some((bl, sb)) => {
                use smokesteel_core::blocks::BK;
                for by in y0 / BK..(y1 + BK - 1) / BK {
                    for bz in 0..bl.nz {
                        for bx in 0..bl.nx {
                            if !sb[bl.idx(bx, by, bz)] || bl.fill[bl.idx(bx, by, bz)] == 0 {
                                continue;
                            }
                            for y in by * BK..((by + 1) * BK).min(b.h) {
                                for z in bz * BK..((bz + 1) * BK).min(b.d) {
                                    for x in bx * BK..((bx + 1) * BK).min(b.w) {
                                        let m = b.get(x, y, z);
                                        if m != 0 && !inner(x, y, z) {
                                            stamp(x, y, z, m, &mut cells);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            None => {
                for y in y0..y1 {
                    for z in 0..b.d {
                        for x in 0..b.w {
                            let m = b.get(x, y, z);
                            if m != 0 && !inner(x, y, z) {
                                stamp(x, y, z, m, &mut cells);
                            }
                        }
                    }
                }
            }
        }
        cells
    };
    let mut cells: Vec<(u32, u8)> = if b.grid_len() >= smokesteel_core::blocks::BLOCKS_FROM {
        use smokesteel_core::blocks::BK;
        let n = (b.h + BK - 1) / BK;
        let mut parts: Vec<Vec<(u32, u8)>> = (0..n).map(|_| Vec::new()).collect();
        smokesteel_core::pool::par_each(&mut parts, |i, out| *out = layer(i as i32 * BK, ((i as i32 + 1) * BK).min(b.h)));
        // one entry per world cell, the most opaque: sorted in buckets of the index range, in parallel
        let all: Vec<(u32, u8)> = parts.concat();
        let nb = 16usize;
        let span = (NX * NY * NZ) as usize / nb + 1;
        let mut buckets: Vec<Vec<(u32, u8)>> = (0..nb).map(|_| Vec::new()).collect();
        for c in all {
            buckets[c.0 as usize / span].push(c);
        }
        smokesteel_core::pool::par_each(&mut buckets, |_, v| {
            v.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
            v.dedup_by_key(|c| c.0);
        });
        buckets.concat()
    } else {
        let mut v = layer(0, b.h);
        v.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        v.dedup_by_key(|c| c.0);
        v
    };
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    for &(i, _) in &cells {
        let i = i as i32;
        let (x, z, y) = (i % NX, (i / NX) % NZ, i / (NX * NZ));
        for (a, v) in [x, y, z].into_iter().enumerate() {
            lo[a] = lo[a].min(v);
            hi[a] = hi[a].max(v);
        }
    }
    cells.shrink_to_fit();
    Stamp { pose: pose_of(b), rev: b.rev, lo, hi, cells, at: 0 }
}

fn pose_of(b: &Body) -> [f32; 7] {
    [b.pos.x, b.pos.y, b.pos.z, b.q.x, b.q.y, b.q.z, b.q.w]
}

/// `occ_of` for every material id.
fn occ_lut() -> &'static [u8; 256] {
    static L: std::sync::OnceLock<[u8; 256]> = std::sync::OnceLock::new();
    L.get_or_init(|| {
        let mut l = [0u8; 256];
        let n = smokesteel_core::material::MATERIALS.len();
        for (m, v) in l.iter_mut().enumerate().take(n) {
            *v = occ_of(m as u8);
        }
        l
    })
}

fn occ_of(m: u8) -> u8 {
    if m == 0 {
        0
    } else if material(m).glass {
        1
    } else {
        2
    }
}

impl Fog {
    pub fn new(device: &wgpu::Device) -> Self {
        use wgpu::{BindingType as B, ShaderStages as S};
        let occ = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fog occupancy"),
            // texel (x, z, y): the world's own memory order, so whole slabs upload without reshuffling
            size: wgpu::Extent3d { width: NX as u32, height: NZ as u32, depth_or_array_layers: NY as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::R8Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let scratch = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fog occupancy shift"),
            size: wgpu::Extent3d { width: NX as u32, height: NZ as u32, depth_or_array_layers: NY as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::R8Uint,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let vol = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fog in-scatter"),
            size: wgpu::Extent3d { width: FD[0], height: FD[1], depth_or_array_layers: FD[2] * MAX_BOXES as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fog params"),
            size: std::mem::size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ubo_entry = |binding, vis| wgpu::BindGroupLayoutEntry { binding, visibility: vis, ty: B::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, count: None };
        let bgl_cs = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fog cs"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: S::COMPUTE,
                    ty: B::Texture { sample_type: wgpu::TextureSampleType::Uint, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: S::COMPUTE,
                    ty: B::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format: wgpu::TextureFormat::Rgba16Float, view_dimension: wgpu::TextureViewDimension::D3 },
                    count: None,
                },
                ubo_entry(2, S::COMPUTE),
            ],
        });
        let bgl_fs = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fog fs"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: S::FRAGMENT,
                    ty: B::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: S::FRAGMENT, ty: B::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                ubo_entry(2, S::FRAGMENT),
            ],
        });
        let occ_view = occ.create_view(&Default::default());
        let vol_view = vol.create_view(&Default::default());
        let smp = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let bind_cs = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fog cs"),
            layout: &bgl_cs,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&occ_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&vol_view) },
                wgpu::BindGroupEntry { binding: 2, resource: ubo.as_entire_binding() },
            ],
        });
        let bind_fs = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fog fs"),
            layout: &bgl_fs,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&vol_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&smp) },
                wgpu::BindGroupEntry { binding: 2, resource: ubo.as_entire_binding() },
            ],
        });
        Fog { o: (0, 0, 0), occ, scratch, gpu_shift: None, bgl_cs, bgl_fs, bind_cs, bind_fs, ubo, pipe: None, boxes: 0, frame: 0, stamped: Default::default() }
    }

    pub fn set_pipeline(&mut self, p: wgpu::ComputePipeline) {
        self.pipe = Some(p);
    }

    /// Upload the whole occupancy grid (start-up).
    pub fn load(&mut self, queue: &wgpu::Queue, w: &World) {
        self.stamped.clear();
        let o = self.o;
        let mut data = vec![0u8; (NX * NY * NZ) as usize];
        w.mat.read_box([o.0, o.1, o.2], [NX, NY, NZ], &mut data);
        let lut = occ_lut();
        data.iter_mut().for_each(|v| *v = lut[*v as usize]);
        crate::render::wtex(queue, 
            wgpu::ImageCopyTexture { texture: &self.occ, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &data,
            wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(NX as u32), rows_per_image: Some(NZ as u32) },
            wgpu::Extent3d { width: NX as u32, height: NZ as u32, depth_or_array_layers: NY as u32 },
        );
    }

    /// Re-upload changed chunks.
    pub fn chunks_changed(&mut self, queue: &wgpu::Queue, w: &World, list: &[usize]) {
        let n = CS as usize;
        let mut buf = vec![0u8; n * n * n];
        for &ci in list {
            let (cx, cz, cy) = (ci % CX as usize, (ci / CX as usize) % (NZ / CS) as usize, ci / ((CX * (NZ / CS)) as usize));
            if cy >= CY as usize {
                continue;
            }
            let (x0, y0, z0) = (cx * n, cy * n, cz * n);
            let o = self.o;
            w.mat.read_box([o.0 + x0 as i32, o.1 + y0 as i32, o.2 + z0 as i32], [CS; 3], &mut buf);
            let lut = occ_lut();
            buf.iter_mut().for_each(|v| *v = lut[*v as usize]);
            let (lo, hi) = ([x0 as i32, y0 as i32, z0 as i32], [(x0 + n - 1) as i32, (y0 + n - 1) as i32, (z0 + n - 1) as i32]);
            self.stamp_into(&mut buf, lo, hi);
            crate::render::wtex(queue, 
                wgpu::ImageCopyTexture { texture: &self.occ, mip_level: 0, origin: wgpu::Origin3d { x: x0 as u32, y: z0 as u32, z: y0 as u32 }, aspect: wgpu::TextureAspect::All },
                &buf,
                wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(n as u32), rows_per_image: Some(n as u32) },
                wgpu::Extent3d { width: n as u32, height: n as u32, depth_or_array_layers: n as u32 },
            );
        }
    }

    /// Write the bodies stamped in a box (world cells `lo..=hi`) into `buf`, laid out x, z, y like the texture.
    fn stamp_into(&self, buf: &mut [u8], lo: [i32; 3], hi: [i32; 3]) {
        let (sx, sz) = ((hi[0] - lo[0] + 1) as usize, (hi[2] - lo[2] + 1) as usize);
        for st in self.stamped.values() {
            if (0..3).any(|a| st.hi[a] < lo[a] || st.lo[a] > hi[a]) {
                continue;
            }
            for &(c, o) in &st.cells {
                let c = c as usize;
                let (x, z, y) = ((c % NX as usize) as i32, ((c / NX as usize) % NZ as usize) as i32, (c / (NX as usize * NZ as usize)) as i32);
                if x < lo[0] || x > hi[0] || y < lo[1] || y > hi[1] || z < lo[2] || z > hi[2] {
                    continue;
                }
                let j = (x - lo[0]) as usize + sx * ((z - lo[2]) as usize + sz * (y - lo[1]) as usize);
                buf[j] = buf[j].max(o);
            }
        }
    }

    /// Keep loose bodies in the occupancy: a body that moved, changed or went is cleared from where it was and
    /// written where it is. Returns the boxes that changed (metres: lo, hi) so lamp grids there are re-traced.
    pub fn sync_bodies(&mut self, queue: &wgpu::Queue, w: &World, bodies: &[Body]) -> Vec<([f32; 3], [f32; 3])> {
        let mut dirty: Vec<([i32; 3], [i32; 3])> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut todo: Vec<(u32, usize)> = Vec::new();
        for (i, b) in bodies.iter().enumerate() {
            seen.insert(b.id);
            let pose = pose_of(b);
            let st = self.stamped.get(&b.id);
            // a piece that only moved (same cells) is stamped again at most every `MOVE_STAMP_FRAMES` frames: fog
            // occupancy a frame or two behind a tumbling piece is not seen, re-stamping rubble every frame was 30 ms
            let same = st.map_or(false, |st| {
                st.rev == b.rev
                    && (self.frame.wrapping_sub(st.at) < MOVE_STAMP_FRAMES
                        || (0..3).all(|a| (st.pose[a] - pose[a]).abs() < 0.01) && (3..7).all(|a| (st.pose[a] - pose[a]).abs() < 0.004))
            });
            if !same {
                todo.push((st.map_or(u32::MAX, |st| self.frame.wrapping_sub(st.at)), i));
            }
        }
        todo.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let mut spent = 0usize;
        for (_, i) in todo {
            let b = &bodies[i];
            if spent > 0 && spent + b.grid_len() > BODY_STAMP_CELLS {
                break;
            }
            spent += b.grid_len();
            if let Some(old) = self.stamped.remove(&b.id) {
                if old.lo[0] <= old.hi[0] {
                    dirty.push((old.lo, old.hi));
                }
            }
            let _t = smokesteel_core::bodies::Tdbg::new("fog_body_cells");
            let mut st = body_cells(b, self.o);
            drop(_t);
            st.at = self.frame;
            if st.lo[0] <= st.hi[0] {
                dirty.push((st.lo, st.hi));
            }
            self.stamped.insert(b.id, st);
        }
        let gone: Vec<u32> = self.stamped.keys().copied().filter(|id| !seen.contains(id)).collect();
        for id in gone {
            if let Some(old) = self.stamped.remove(&id) {
                if old.lo[0] <= old.hi[0] {
                    dirty.push((old.lo, old.hi));
                }
            }
        }
        // boxes near each other become one (each box walks every stamp over it: ten pieces of rubble moving together
        // walked all the rubble's cells twenty times a frame)
        let vol = |lo: [i32; 3], hi: [i32; 3]| (0..3).map(|a| (hi[a] - lo[a] + 1).max(0) as i64).product::<i64>();
        let mut merged = true;
        while merged && dirty.len() > 1 {
            merged = false;
            'outer: for i in 0..dirty.len() {
                for j in i + 1..dirty.len() {
                    let (a, b) = (dirty[i], dirty[j]);
                    let lo = [0, 1, 2].map(|k| a.0[k].min(b.0[k]));
                    let hi = [0, 1, 2].map(|k| a.1[k].max(b.1[k]));
                    if vol(lo, hi) * 2 <= (vol(a.0, a.1) + vol(b.0, b.1)) * 3 {
                        dirty[i] = (lo, hi);
                        dirty.swap_remove(j);
                        merged = true;
                        break 'outer;
                    }
                }
            }
        }
        let mut out = Vec::with_capacity(dirty.len());
        let mut buf = Vec::new();
        for (lo, hi) in dirty {
            let (sx, sy, sz) = ((hi[0] - lo[0] + 1) as usize, (hi[1] - lo[1] + 1) as usize, (hi[2] - lo[2] + 1) as usize);
            buf.clear();
            buf.resize(sx * sy * sz, 0u8);
            let o = self.o;
            let _t = smokesteel_core::bodies::Tdbg::new("fog_read_box");
            w.mat.read_box([o.0 + lo[0], o.1 + lo[1], o.2 + lo[2]], [sx as i32, sy as i32, sz as i32], &mut buf);
            let lut = occ_lut();
            buf.iter_mut().for_each(|v| *v = lut[*v as usize]);
            drop(_t);
            let _t = smokesteel_core::bodies::Tdbg::new("fog_stamp_into");
            self.stamp_into(&mut buf, lo, hi);
            drop(_t);
            crate::render::wtex(queue, 
                wgpu::ImageCopyTexture { texture: &self.occ, mip_level: 0, origin: wgpu::Origin3d { x: lo[0] as u32, y: lo[2] as u32, z: lo[1] as u32 }, aspect: wgpu::TextureAspect::All },
                &buf,
                wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(sx as u32), rows_per_image: Some(sz as u32) },
                wgpu::Extent3d { width: sx as u32, height: sz as u32, depth_or_array_layers: sy as u32 },
            );
            out.push(([lo[0] as f32 * VS, lo[1] as f32 * VS, lo[2] as f32 * VS], [(hi[0] + 1) as f32 * VS, (hi[1] + 1) as f32 * VS, (hi[2] + 1) as f32 * VS]));
        }
        out
    }

    /// Write this frame's boxes and lasers; returns whether the fog pass has anything to draw.
    pub fn update(&mut self, queue: &wgpu::Queue, game: &Game, nlights: usize) -> bool {
        let mut p: Params = bytemuck::Zeroable::zeroed();
        let nb = game.fogs.len().min(MAX_BOXES);
        for (k, f) in game.fogs.iter().take(MAX_BOXES).enumerate() {
            p.lo[k] = [f.lo.x, f.lo.y, f.lo.z, f.density];
            p.hi[k] = [f.hi.x, f.hi.y, f.hi.z, 0.0];
            p.col[k] = [f.color[0], f.color[1], f.color[2], 0.0];
        }
        let mut nl = 0;
        for l in &game.lamps {
            let def = &LIGHT_KINDS[l.def];
            if def.kind != LKind::Laser || nl >= MAX_LASERS {
                continue;
            }
            p.la[nl] = [l.pos.x, l.pos.y, l.pos.z, def.size];
            p.lb[nl] = [l.end.x, l.end.y, l.end.z, def.intensity];
            p.lc[nl] = [l.color[0], l.color[1], l.color[2], 0.0];
            nl += 1;
        }
        self.frame = self.frame.wrapping_add(1);
        p.misc = [nb as f32, nl as f32, (self.frame % 1024) as f32, FOG_LIGHTS.min(nlights as f32)];
        self.boxes = nb as u32;
        // lasers draw even without fog (a faint line in clean air), so the screen pass runs for them too
        let any = nb > 0 || nl > 0;
        if any {
            crate::render::wbuf(queue, &self.ubo, 0, bytemuck::bytes_of(&p));
        }
        any
    }

    /// The window moved by `d` cells: shift the occupancy on the GPU next frame (the new slabs come in with their
    /// chunks). Stamped bodies moved with the cells; they are stamped afresh where they now are.
    pub fn shift(&mut self, d: (i32, i32, i32)) {
        let p = self.gpu_shift.unwrap_or([0; 3]);
        self.gpu_shift = Some([p[0] + d.0, p[1] + d.1, p[2] + d.2]);
        self.stamped.clear();
    }

    /// Apply a pending shift: call first thing in the frame's encoder (everything that frame reads the occupancy).
    pub fn encode_shift(&mut self, enc: &mut wgpu::CommandEncoder) {
        let Some(d) = self.gpu_shift.take() else { return };
        // texel (x, z, y)
        let (dt, dims) = ([d[0], d[2], d[1]], [NX, NZ, NY]);
        let mut lo_d = [0u32; 3];
        let mut lo_s = [0u32; 3];
        let mut size = [0u32; 3];
        for a in 0..3 {
            let len = dims[a] - dt[a].abs();
            if len <= 0 {
                return;
            }
            lo_d[a] = (-dt[a]).max(0) as u32;
            lo_s[a] = dt[a].max(0) as u32;
            size[a] = len as u32;
        }
        let ext = wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: size[2] };
        let at = |t, o: [u32; 3]| wgpu::ImageCopyTexture { texture: t, mip_level: 0, origin: wgpu::Origin3d { x: o[0], y: o[1], z: o[2] }, aspect: wgpu::TextureAspect::All };
        enc.copy_texture_to_texture(at(&self.occ, lo_s), at(&self.scratch, lo_d), ext);
        enc.copy_texture_to_texture(at(&self.scratch, lo_d), at(&self.occ, lo_d), ext);
    }

    /// Fill the in-scatter volume (after the shadow pass and GI).
    pub fn encode(&self, enc: &mut wgpu::CommandEncoder, main: &wgpu::BindGroup) {
        let Some(pipe) = &self.pipe else { return };
        if self.boxes == 0 {
            return;
        }
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("fog"), timestamp_writes: None });
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, main, &[]);
        pass.set_bind_group(1, &self.bind_cs, &[]);
        pass.dispatch_workgroups(FD[0] / 4, FD[1] / 4, FD[2] * self.boxes / 4);
    }
}
