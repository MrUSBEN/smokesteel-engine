//! Light shadow volumes: every dynamic light gets a 64³ visibility grid over the box it can reach (its range, or its
//! cone for a spot), traced on the GPU through the 5 cm voxel occupancy (`lshadow.wgsl`). Surfaces, smoke and
//! particles sample it (`light_vis` in voxel.wgsl), so a lamp behind a wall lights nothing on the other side — no
//! light leaks, so rooms can be dark and hide things. Grids are cached by light: a light that stays put costs
//! nothing; a moving one (flashlight, fire) or one whose box had a voxel edit is re-traced, at most `PER_FRAME` a
//! frame (the rest keep their last grid until their turn).

use smokesteel_core::world::{CS, NX, NY, NZ, VS};

/// Cells per side of a light's grid.
pub const LD: u32 = 64;
/// Grids kept (lights beyond this many in view are unshadowed).
pub const SLOTS: usize = 24;
/// What the grids hold on the GPU.
pub const BYTES: u64 = LD as u64 * LD as u64 * LD as u64 * SLOTS as u64;
/// Grids re-traced per frame.
pub const PER_FRAME: usize = 4;
/// Of those, grids of lights already shadowed (moved or edited) a frame, and of new lights.
const REFRESH: usize = 1;
const NEW_PER_FRAME: usize = 2;
/// Point lights (fires, glowing fluid) re-trace an old grid only on every this many frames.
const POINT_REFRESH_EVERY: u64 = 4;
/// Frames a light must last before it gets a grid: a blast's flash is gone before its grid (~30 ms of GPU each)
/// would be traced, so brief lights stay unshadowed and a barrage no longer traces several grids a frame. Steady
/// lights (placed lamps, the flashlight) skip the wait.
const SETTLE_FRAMES: u64 = 8;
/// Staging rows are padded to the copy alignment.
const ROW: u64 = 256;

#[derive(Clone, Copy)]
struct Key {
    pos: [f32; 3],
    dir: [f32; 3],
    range: f32,
    cone: f32,
    area: bool,
}

#[derive(Clone, Copy)]
struct Slot {
    key: Option<Key>,
    lo: [f32; 3],
    size: [f32; 3],
    used: u64,
    /// Frame it was last traced.
    traced_at: u64,
    /// The grid no longer matches the world or the light (still used until re-traced).
    stale: bool,
}

pub struct LShadow {
    /// The view volume's corner (global cells): edits come as its chunk indices, the trace sees its voxels only.
    pub o: (i32, i32, i32),
    pub tex: wgpu::Texture,
    pub info: wgpu::Buffer,
    stage: wgpu::Buffer,
    params: wgpu::Buffer,
    bgl: wgpu::BindGroupLayout,
    bind: wgpu::BindGroup,
    pipe: Option<wgpu::ComputePipeline>,
    slots: Vec<Slot>,
    jobs: Vec<usize>,
    frame: u64,
    /// Off: every light reaches everything in its range (the cheap, leaky way).
    pub on: bool,
    /// Grids traced last frame (F3).
    pub traced: u32,
    /// Grids traced since start (bench reports).
    pub traced_total: u64,
    /// Lights without a grid yet: (light, first frame seen, last frame seen).
    young: Vec<(Key, u64, u64)>,
}

impl LShadow {
    pub fn new(device: &wgpu::Device, max_lights: usize) -> Self {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("light shadow grids"),
            size: wgpu::Extent3d { width: LD, height: LD, depth_or_array_layers: LD * SLOTS as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let info = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("light shadow info"),
            size: (max_lights * 32) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let stage = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("light shadow stage"),
            size: PER_FRAME as u64 * LD as u64 * LD as u64 * ROW,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("light shadow jobs"),
            size: (PER_FRAME * 64) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("light shadow cs"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: false }, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
            ],
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("light shadow cs"),
            layout: &bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: stage.as_entire_binding() }],
        });
        let empty = Slot { key: None, lo: [0.0; 3], size: [1.0; 3], used: 0, traced_at: 0, stale: false };
        LShadow { o: (0, 0, 0), tex, info, stage, params, bgl, bind, pipe: None, slots: vec![empty; SLOTS], jobs: Vec::new(), frame: 0, on: true, traced: 0, traced_total: 0, young: Vec::new() }
    }

    pub fn bgl(&self) -> &wgpu::BindGroupLayout {
        &self.bgl
    }

    pub fn set_pipeline(&mut self, p: wgpu::ComputePipeline) {
        self.pipe = Some(p);
    }

    /// Voxel edits in these chunks: grids that cover them are re-traced.
    pub fn chunks_changed(&mut self, list: &[usize]) {
        let (cx, cz) = ((NX / CS) as usize, (NZ / CS) as usize);
        let c = CS as f32 * VS;
        for &ci in list {
            let (x, z, y) = (ci % cx, (ci / cx) % cz, ci / (cx * cz));
            let lo = [(x as f32 + self.o.0 as f32 / CS as f32) * c, (y as f32 + self.o.1 as f32 / CS as f32) * c, (z as f32 + self.o.2 as f32 / CS as f32) * c];
            for s in &mut self.slots {
                if s.key.is_some() && (0..3).all(|a| lo[a] < s.lo[a] + s.size[a] && lo[a] + c > s.lo[a]) {
                    s.stale = true;
                }
            }
        }
    }

    /// Boxes (metres) where loose bodies moved: grids overlapping them are re-traced.
    pub fn boxes_changed(&mut self, boxes: &[([f32; 3], [f32; 3])]) {
        for (lo, hi) in boxes {
            for s in &mut self.slots {
                if s.key.is_some() && (0..3).all(|a| lo[a] < s.lo[a] + s.size[a] && hi[a] > s.lo[a]) {
                    s.stale = true;
                }
            }
        }
    }

    /// Match this frame's lights (renderer rows: pos, range, rgb, cone, dir, area size) to grids, queue the
    /// re-traces and write which grid each light reads.
    pub fn update(&mut self, queue: &wgpu::Queue, rows: &[[f32; 12]], steady: &[bool]) {
        self.frame += 1;
        self.jobs.clear();
        let mut info = vec![[0f32; 8]; rows.len().max(1)];
        let mut taken = [false; SLOTS];
        // lights not shadowed yet, by how long they have lasted (dropped once unseen for a frame)
        let frame = self.frame;
        self.young.retain(|y| y.2 + 1 >= frame);
        let mut wanted: Vec<(usize, usize, Key, u8)> = Vec::new(); // (light, slot, key, priority: 0 new, 1 moved, 2 stale)
        for (i, r) in rows.iter().enumerate() {
            info[i][3] = -1.0;
            // the laser's landing dot is tiny and sits on the surface it lights: no grid
            if !self.on || r[3] < 1.0 {
                continue;
            }
            let key = Key { pos: [r[0], r[1], r[2]], dir: [r[8], r[9], r[10]], range: r[3], cone: r[7], area: r[11] > 0.0 };
            // the closest grid of the same kind of light, not yet claimed this frame
            let mut best: Option<(usize, f32)> = None;
            for (s, sl) in self.slots.iter().enumerate() {
                let Some(k) = sl.key else { continue };
                if taken[s] || (k.range - key.range).abs() > 0.3 * key.range || (k.cone - key.cone).abs() > 0.01 || k.area != key.area {
                    continue;
                }
                let aimed = key.cone > 0.0 || key.area;
                let d = dist(k.pos, key.pos) + if aimed { (1.0 - dot(k.dir, key.dir)) * 4.0 } else { 0.0 };
                if d < 1.0 && best.map_or(true, |b| d < b.1) {
                    best = Some((s, d));
                }
            }
            match best {
                Some((s, d)) => {
                    taken[s] = true;
                    // a light that drifts a little (glowing fluid, a flickering fire) keeps its grid; one that moved or
                    // whose box was edited is re-traced, but not every frame
                    let moved = d > 0.1 || self.slots[s].key.map_or(true, |k| (k.range - key.range).abs() > 0.1 * key.range);
                    let age = self.frame - self.slots[s].traced_at;
                    if (moved && age >= 2) || (self.slots[s].stale && age >= 10) {
                        wanted.push((i, s, key, if moved { 1 } else { 2 }));
                    }
                    self.slots[s].used = self.frame;
                    self.fill_info(&mut info[i], s);
                }
                None => {
                    // a light gets a grid only once it has lasted a few frames
                    let yi = self.young.iter().position(|y| y.0.area == key.area && (y.0.range - key.range).abs() <= 0.3 * key.range && dist(y.0.pos, key.pos) < 1.0);
                    let born = match yi {
                        Some(j) => {
                            self.young[j].0 = key;
                            self.young[j].2 = self.frame;
                            self.young[j].1
                        }
                        None => {
                            self.young.push((key, self.frame, self.frame));
                            self.frame
                        }
                    };
                    if self.frame - born < SETTLE_FRAMES && !steady.get(i).copied().unwrap_or(false) {
                        continue;
                    }
                    // a new light: the least recently used grid nobody used last frame (more lights than grids stay
                    // unshadowed rather than evicting each other every frame)
                    if let Some(s) = (0..SLOTS).filter(|&s| !taken[s] && self.slots[s].used + 1 < self.frame).min_by_key(|&s| self.slots[s].used) {
                        taken[s] = true;
                        self.slots[s].used = self.frame;
                        wanted.push((i, s, key, 0));
                    }
                }
            }
        }
        wanted.sort_by_key(|w| w.3);
        let mut params = vec![[0f32; 16]; PER_FRAME];
        let mut refresh = 0;
        for &(i, s, key, pri) in &wanted {
            if self.jobs.len() == PER_FRAME {
                break;
            }
            // new lights first (at most `NEW_PER_FRAME`); at most `REFRESH` old grids a frame
            if pri == 0 && self.jobs.len() >= NEW_PER_FRAME {
                continue;
            }
            if pri > 0 {
                // a fire's light wanders as cells catch and burn out: its grid follows every few frames (a grid is
                // ~30 ms of GPU on a big fire), a held flashlight every frame it can
                if refresh == REFRESH || (key.cone <= 0.0 && !key.area && self.frame % POINT_REFRESH_EVERY != 0) {
                    continue;
                }
                refresh += 1;
            }
            let (lo, size) = light_box(&key, self.o);
            self.slots[s] = Slot { key: Some(key), lo, size, used: self.frame, traced_at: self.frame, stale: false };
            let j = self.jobs.len();
            params[j] = [
                key.pos[0], key.pos[1], key.pos[2], key.range,
                lo[0], lo[1], lo[2], s as f32,
                size[0], size[1], size[2], key.cone,
                key.dir[0], key.dir[1], key.dir[2], if key.area { 1.0 } else { 0.0 },
            ];
            self.jobs.push(s);
            self.fill_info(&mut info[i], s);
        }
        self.traced = self.jobs.len() as u32;
        self.traced_total += self.traced as u64;
        if !self.jobs.is_empty() {
            crate::render::wbuf(queue, &self.params, 0, bytemuck::cast_slice(&params));
        }
        crate::render::wbuf(queue, &self.info, 0, bytemuck::cast_slice(&info));
    }

    fn fill_info(&self, row: &mut [f32; 8], s: usize) {
        let sl = &self.slots[s];
        *row = [sl.lo[0], sl.lo[1], sl.lo[2], s as f32, sl.size[0], sl.size[1], sl.size[2], 0.0];
    }

    /// Trace this frame's grids and copy them into the atlas (before any pass that lights with them).
    pub fn encode(&self, enc: &mut wgpu::CommandEncoder, main: &wgpu::BindGroup) {
        let (Some(pipe), n) = (&self.pipe, self.jobs.len()) else { return };
        if n == 0 {
            return;
        }
        {
            let mut cp = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("light shadows"), timestamp_writes: None });
            cp.set_pipeline(pipe);
            cp.set_bind_group(0, main, &[]);
            cp.set_bind_group(1, &self.bind, &[]);
            cp.dispatch_workgroups(LD / 4 / 4, LD / 4, LD * n as u32 / 4);
        }
        for (j, &s) in self.jobs.iter().enumerate() {
            enc.copy_buffer_to_texture(
                wgpu::ImageCopyBuffer {
                    buffer: &self.stage,
                    layout: wgpu::ImageDataLayout { offset: j as u64 * LD as u64 * LD as u64 * ROW, bytes_per_row: Some(ROW as u32), rows_per_image: Some(LD) },
                },
                wgpu::ImageCopyTexture { texture: &self.tex, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: 0, z: s as u32 * LD }, aspect: wgpu::TextureAspect::All },
                wgpu::Extent3d { width: LD, height: LD, depth_or_array_layers: LD },
            );
        }
    }
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Big world: light boxes are not clipped to the window (the near world drawn around it is lit too; past the window
/// the trace sees no voxels, so there the light is unshadowed until lights trace the store).
pub static UNCLIPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The box a light can reach, clipped to the world: its range around it, or for a spot the box around its cone.
fn light_box(k: &Key, o: (i32, i32, i32)) -> ([f32; 3], [f32; 3]) {
    let clip = !UNCLIPPED.load(std::sync::atomic::Ordering::Relaxed);
    let base = [o.0 as f32 * VS, o.1 as f32 * VS, o.2 as f32 * VS];
    let world = [base[0] + NX as f32 * VS, base[1] + NY as f32 * VS, base[2] + NZ as f32 * VS];
    let (mut lo, mut hi) = ([0f32; 3], [0f32; 3]);
    for a in 0..3 {
        lo[a] = k.pos[a] - k.range;
        hi[a] = k.pos[a] + k.range;
    }
    if k.cone > 0.0 {
        let tan = (1.0 - k.cone * k.cone).max(0.0).sqrt() / k.cone.max(0.05);
        let rad = k.range * tan.min(4.0) + 0.2;
        for a in 0..3 {
            let e = k.pos[a] + k.dir[a] * k.range;
            // the cone's end disc spans `rad` on the axes across it
            let across = rad * (1.0 - k.dir[a] * k.dir[a]).max(0.0).sqrt();
            lo[a] = lo[a].max(k.pos[a].min(e - across) - 0.2);
            hi[a] = hi[a].min(k.pos[a].max(e + across) + 0.2);
        }
    }
    let mut size = [0f32; 3];
    for a in 0..3 {
        if clip {
            lo[a] = lo[a].max(base[a]);
            hi[a] = hi[a].min(world[a]);
        }
        hi[a] = hi[a].max(lo[a] + 0.4);
        size[a] = hi[a] - lo[a];
    }
    (lo, size)
}
