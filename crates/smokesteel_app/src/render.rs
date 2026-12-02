//! wgpu 22 renderer for the whole game state: voxel chunks, loose bodies, particles, heat glow, smoke and water
//! sprites, explosives, beams, tracers, the grab tether and the first-person tool, lit like the prototype (hemisphere
//! + shadowed sun + point lights, linear fog). Renders to a window surface or to an offscreen texture (headless).

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use glam::{EulerRot, Mat4, Quat as GQuat, Vec3, Vec4};
use smokesteel_core::actions::{HAND, LANCE_TIP};
use smokesteel_core::math::{Quat, V3};
use smokesteel_core::tools::{BOMB, LANCE, TORCH};
use smokesteel_core::world::{CX, CY, CZ, NX, NZ, VS};
use smokesteel_core::Game;
use wgpu::util::DeviceExt;
use winit::window::Window;

use crate::mesh::{self, ChunkMesh, MeshData, Vertex};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    sun_vp: [[f32; 4]; 4],
    cam_pos: [f32; 4],
    cam_right: [f32; 4],
    cam_up: [f32; 4],
    sun_dir: [f32; 4],
    fog: [f32; 4],
    fog_far: [f32; 4],
    light_pos: [[f32; 4]; 3],
    light_col: [[f32; 4]; 3],
    cam_fwd: [f32; 4],
    /// Projection x/y scale (P00, P11) for view-space reconstruction.
    proj: [f32; 4],
    /// Box holding smoke (w = 1 when there is any) and its far corner (w = time).
    smoke_min: [f32; 4],
    smoke_max: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Inst {
    m: [[f32; 4]; 4],
    col: [f32; 4],
    emis: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SpriteInst {
    center: [f32; 4],
    col: [f32; 4],
}

/// Instance flags in emis.w.
const RECV: f32 = 0.0;
const NO_RECV: f32 = 0.25;
const VIEW_MODEL: f32 = 1.0;

pub const SKY: u32 = 0xa9c3d6;
const FOG_NEAR: f32 = 18.0;
const FOG_FAR: f32 = 42.0;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SHADOW_SIZE: u32 = 3072;
const MSAA: u32 = 4;
/// Water particle sphere diameter (particles sit 5 cm apart, so neighbours overlap into one surface).
const WATER_D: f32 = 0.085;

struct GpuMesh {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    count: u32,
}

#[derive(Default)]
struct GpuChunk {
    opaque: Option<GpuMesh>,
    bed: Option<GpuMesh>,
    glass: Option<GpuMesh>,
}

struct GpuBody {
    rev: u32,
    opaque: Option<GpuMesh>,
    glass: Option<GpuMesh>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Prim {
    Cube,
    Cyl,
    Cone,
    Sph86,
    Sph108,
    OCyl6,
    OCyl8,
}
const PRIMS: [Prim; 7] = [Prim::Cube, Prim::Cyl, Prim::Cone, Prim::Sph86, Prim::Sph108, Prim::OCyl6, Prim::OCyl8];

#[derive(Clone, Copy)]
enum MeshRef {
    ChunkOpaque(usize),
    ChunkBed(usize),
    ChunkGlass(usize),
    BodyOpaque(u32),
    BodyGlass(u32),
    Prim(Prim),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pipe {
    Lit,
    Glass,
    Add,
    Flat,
}

struct Draw {
    pipe: Pipe,
    mesh: MeshRef,
    first: u32,
    count: u32,
}

/// One part of a first-person tool model (prototype `part(geo, LM(color, emissive), x, y, z, rx, ry, rz)`).
struct Part {
    prim: Prim,
    size: [f32; 3],
    col: u32,
    emis: u32,
    pos: [f32; 3],
    rot: [f32; 3],
    /// Only visible while the beam is on (torch flame, lance tip glow).
    beam_only: bool,
}

const fn bx(sx: f32, sy: f32, sz: f32, col: u32, emis: u32, pos: [f32; 3], rx: f32) -> Part {
    Part { prim: Prim::Cube, size: [sx, sy, sz], col, emis, pos, rot: [rx, 0.0, 0.0], beam_only: false }
}
const fn cy(r: f32, h: f32, col: u32, pos: [f32; 3], rx: f32) -> Part {
    Part { prim: Prim::Cyl, size: [r, h, r], col, emis: 0, pos, rot: [rx, 0.0, 0.0], beam_only: false }
}
const HP: f32 = std::f32::consts::FRAC_PI_2;

fn view_models() -> Vec<Vec<Part>> {
    vec![
        vec![
            bx(0.035, 0.035, 0.62, 0x8c1c1c, 0, [0.0, 0.0, -0.25], 0.0),
            bx(0.035, 0.12, 0.035, 0x8c1c1c, 0, [0.0, 0.05, -0.56], 0.4),
            bx(0.045, 0.045, 0.12, 0x222222, 0, [0.0, 0.0, 0.04], 0.0),
        ],
        vec![
            bx(0.04, 0.04, 0.66, 0x9a6a3a, 0, [0.0, 0.0, -0.2], 0.0),
            bx(0.24, 0.11, 0.11, 0x3a3f45, 0, [0.0, 0.0, -0.54], 0.0),
            bx(0.05, 0.05, 0.12, 0x222222, 0, [0.0, 0.0, 0.1], 0.0),
        ],
        vec![
            cy(0.05, 0.24, 0xc0392b, [0.0, -0.02, -0.05], HP),
            bx(0.025, 0.025, 0.26, 0x777777, 0, [0.0, 0.03, -0.3], 0.0),
            Part { prim: Prim::Cone, size: [0.028, 0.14, 0.028], col: 0x66ccff, emis: 0x66aaff, pos: [0.0, 0.03, -0.5], rot: [-HP, 0.0, 0.0], beam_only: true },
        ],
        vec![
            cy(0.035, 0.2, 0x6f7378, [0.0, 0.0, -0.25], HP),
            cy(0.042, 0.03, 0x444444, [0.0, 0.0, -0.15], HP),
            cy(0.042, 0.03, 0x444444, [0.0, 0.0, -0.35], HP),
            bx(0.005, 0.06, 0.005, 0xdddddd, 0, [0.0, 0.06, -0.15], 0.0),
        ],
        vec![bx(0.2, 0.12, 0.06, 0x5b6a3a, 0, [0.0, 0.0, -0.3], 0.0), bx(0.05, 0.03, 0.02, 0x111111, 0xff2200, [0.0, 0.0, -0.26], 0.0)],
        vec![
            bx(0.03, 0.03, 0.95, 0x555a60, 0, [0.0, 0.0, -0.38], 0.0),
            bx(0.09, 0.1, 0.22, 0x2c2c2c, 0, [0.0, -0.03, 0.06], 0.0),
            Part { prim: Prim::Sph86, size: [0.04; 3], col: 0xffcc66, emis: 0xffaa33, pos: [0.0, 0.0, -0.86], rot: [0.0; 3], beam_only: true },
            cy(0.05, 0.3, 0x8a2a1a, [0.07, -0.08, 0.05], HP),
            bx(0.02, 0.02, 0.2, 0x222222, 0, [0.0, -0.05, -0.2], 0.0),
        ],
        vec![
            bx(0.06, 0.08, 0.42, 0x2b2f33, 0, [0.0, 0.0, -0.2], 0.0),
            bx(0.025, 0.025, 0.3, 0x1c1e20, 0, [0.0, 0.015, -0.55], 0.0),
            bx(0.04, 0.12, 0.06, 0x2b2f33, 0, [0.0, -0.09, -0.12], 0.25),
            bx(0.05, 0.07, 0.2, 0x4a3a2a, 0, [0.0, -0.03, 0.1], 0.0),
            bx(0.02, 0.03, 0.1, 0x111111, 0, [0.0, 0.06, -0.15], 0.0),
        ],
        vec![
            // water gun: pressure tank on top, pump grip, long nozzle
            cy(0.055, 0.22, 0x2f7fc4, [0.0, 0.07, -0.12], HP),
            cy(0.057, 0.02, 0xd8dde2, [0.0, 0.07, -0.23], HP),
            bx(0.05, 0.06, 0.34, 0xe0a12a, 0, [0.0, -0.02, -0.25], 0.0),
            cy(0.016, 0.22, 0x3a3f45, [0.0, 0.02, -0.5], HP),
            cy(0.022, 0.03, 0x1c1e20, [0.0, 0.02, -0.61], HP),
            bx(0.04, 0.11, 0.05, 0x3a3f45, 0, [0.0, -0.09, -0.15], 0.25),
            bx(0.045, 0.04, 0.12, 0x26292c, 0, [0.0, -0.05, -0.36], 0.0),
        ],
    ]
}

pub fn hex(c: u32) -> [f32; 3] {
    [((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0]
}
fn gv(v: V3) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}
fn gq(q: Quat) -> GQuat {
    GQuat::from_xyzw(q.x, q.y, q.z, q.w)
}
fn inst(m: Mat4, col: [f32; 3], a: f32, emis: [f32; 3], flag: f32) -> Inst {
    Inst { m: m.to_cols_array_2d(), col: [col[0], col[1], col[2], a], emis: [emis[0], emis[1], emis[2], flag] }
}
/// Rotation taking +Y to `d` (three.js `setFromUnitVectors(up, d)`).
fn y_to(d: Vec3) -> GQuat {
    GQuat::from_rotation_arc(Vec3::Y, d.normalize_or_zero())
}
/// Rotation whose +Z points along `d` (three.js `Object3D.lookAt` for non-cameras, world up Y).
fn z_to(d: Vec3) -> GQuat {
    let z = d.normalize_or_zero();
    let mut x = Vec3::Y.cross(z);
    if x.length_squared() < 1e-8 {
        x = Vec3::new(0.0, 0.0, 1e-4 * z.y.signum()).cross(z) + Vec3::X * 1e-4;
        x = if x.length_squared() < 1e-12 { Vec3::X } else { x };
    }
    let x = x.normalize();
    let y = z.cross(x);
    GQuat::from_mat3(&glam::Mat3::from_cols(x, y, z))
}

fn color_tex(device: &wgpu::Device, w: u32, h: u32, samples: u32, format: wgpu::TextureFormat, extra: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("color"),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | extra,
        view_formats: &[],
    })
}

/// Six clip planes of a view-projection matrix (wgpu depth 0..1), for culling boxes.
struct Frustum([Vec4; 6]);
impl Frustum {
    fn new(m: Mat4) -> Self {
        let (r0, r1, r2, r3) = (m.row(0), m.row(1), m.row(2), m.row(3));
        Frustum([r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2])
    }
    /// False only when the box is entirely outside one plane (conservative).
    fn sees(&self, lo: Vec3, hi: Vec3) -> bool {
        self.0.iter().all(|p| {
            let v = Vec3::new(if p.x >= 0.0 { hi.x } else { lo.x }, if p.y >= 0.0 { hi.y } else { lo.y }, if p.z >= 0.0 { hi.z } else { lo.z });
            p.x * v.x + p.y * v.y + p.z * v.z + p.w >= 0.0
        })
    }
}

/// Screen-size targets: the MSAA scene, its resolved colour and linear depth, and the water buffers.
struct Post {
    msaa: wgpu::TextureView,
    depth: wgpu::TextureView,
    /// Opaque scene, resolved (refracted through the water).
    scene: wgpu::TextureView,
    /// Linear eye depth of the opaque scene.
    zbuf: wgpu::TextureView,
    /// Nearest water surface depth, its depth buffer, thickness+foam, and two blur buffers.
    wd: wgpu::TextureView,
    wdd: wgpu::TextureView,
    thick: wgpu::TextureView,
    fa: wgpu::TextureView,
    fb: wgpu::TextureView,
    /// Half-res smoke colour (premultiplied) and the linear depth each texel was marched to.
    smk: wgpu::TextureView,
    smkz: wgpu::TextureView,
    bg_zres: wgpu::BindGroup,
    bg_w: wgpu::BindGroup,
    bg_bh: wgpu::BindGroup,
    bg_bv: wgpu::BindGroup,
    bg_comp: wgpu::BindGroup,
    bg_up: wgpu::BindGroup,
}

struct PostShared {
    bgl: wgpu::BindGroupLayout,
    smp: wgpu::Sampler,
    dummy_f: wgpu::TextureView,
    dummy_u: wgpu::TextureView,
    dummy_msd: wgpu::TextureView,
}

fn tex2(device: &wgpu::Device, w: u32, h: u32, samples: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

impl PostShared {
    fn new(device: &wgpu::Device) -> Self {
        use wgpu::{BindingType as B, TextureSampleType as T, TextureUsages as U};
        let tex = |binding, sample_type, multisampled| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: B::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled },
            count: None,
        };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post"),
            entries: &[
                tex(0, T::Float { filterable: true }, false),
                tex(1, T::Float { filterable: false }, false),
                tex(2, T::Float { filterable: false }, false),
                tex(3, T::Depth, true),
                wgpu::BindGroupLayoutEntry { binding: 4, visibility: wgpu::ShaderStages::FRAGMENT, ty: B::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let smp = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        PostShared {
            dummy_f: tex2(device, 1, 1, 1, wgpu::TextureFormat::Rgba8Unorm, U::TEXTURE_BINDING),
            dummy_u: tex2(device, 1, 1, 1, wgpu::TextureFormat::R32Float, U::TEXTURE_BINDING),
            dummy_msd: tex2(device, 1, 1, MSAA, DEPTH, U::TEXTURE_BINDING | U::RENDER_ATTACHMENT),
            bgl,
            smp,
        }
    }
}

impl Post {
    fn new(device: &wgpu::Device, ps: &PostShared, w: u32, h: u32, format: wgpu::TextureFormat) -> Self {
        use wgpu::{TextureFormat as F, TextureUsages as U};
        let rt = U::RENDER_ATTACHMENT | U::TEXTURE_BINDING;
        let msaa = tex2(device, w, h, MSAA, format, U::RENDER_ATTACHMENT);
        let depth = tex2(device, w, h, MSAA, DEPTH, rt);
        let scene = tex2(device, w, h, 1, format, rt);
        let zbuf = tex2(device, w, h, 1, F::R32Float, rt);
        let wd = tex2(device, w, h, 1, F::R32Float, rt);
        let wdd = tex2(device, w, h, 1, DEPTH, U::RENDER_ATTACHMENT);
        let thick = tex2(device, w, h, 1, F::Rg16Float, rt);
        let fa = tex2(device, w, h, 1, F::Rgba32Float, rt);
        let fb = tex2(device, w, h, 1, F::Rgba32Float, rt);
        let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
        let smk = tex2(device, hw, hh, 1, F::Rgba16Float, rt);
        let smkz = tex2(device, hw, hh, 1, F::R32Float, rt);
        let bg = |a: &wgpu::TextureView, b: &wgpu::TextureView, c: &wgpu::TextureView, d: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("post"),
                layout: &ps.bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(a) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(b) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(c) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(d) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&ps.smp) },
                ],
            })
        };
        let (df, du, dm) = (&ps.dummy_f, &ps.dummy_u, &ps.dummy_msd);
        Post {
            bg_zres: bg(df, du, du, &depth),
            bg_w: bg(df, &zbuf, du, &depth),
            bg_bh: bg(&thick, &wd, du, &depth),
            bg_bv: bg(df, &zbuf, &fa, &depth),
            bg_comp: bg(&scene, &zbuf, &fb, dm),
            bg_up: bg(&smk, &zbuf, &smkz, dm),
            smk,
            smkz,
            msaa,
            depth,
            scene,
            zbuf,
            wd,
            wdd,
            thick,
            fa,
            fb,
        }
    }
}

/// GPU timestamps between the frame's passes, read back a few frames later (needs timestamp-query support).
const TS_N: u32 = 6;
pub const GPU_SEGMENTS: [&str; 5] = ["shadow", "opaque", "water", "main+smoke", "hud"];
struct GpuTimer {
    qs: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: Vec<(wgpu::Buffer, std::sync::Arc<std::sync::atomic::AtomicU8>)>,
    ring: usize,
    period_ns: f32,
}
/// Readback slot states.
const RB_FREE: u8 = 0;
const RB_MAPPING: u8 = 1;
const RB_READY: u8 = 2;

impl GpuTimer {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let size = TS_N as u64 * 8;
        GpuTimer {
            qs: device.create_query_set(&wgpu::QuerySetDescriptor { label: Some("timestamps"), ty: wgpu::QueryType::Timestamp, count: TS_N }),
            resolve: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ts resolve"),
                size,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            read: (0..4)
                .map(|_| {
                    (
                        device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("ts read"),
                            size,
                            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        }),
                        std::sync::Arc::new(std::sync::atomic::AtomicU8::new(RB_FREE)),
                    )
                })
                .collect(),
            ring: 0,
            period_ns: queue.get_timestamp_period(),
        }
    }
}

/// What the last frame cost on the render side, for the performance overlay.
#[derive(Clone, Copy, Debug, Default)]
pub struct RenderStats {
    /// Re-meshing changed chunks and bodies (ms) and how many.
    pub sync_ms: f32,
    pub chunks_remeshed: u32,
    pub bodies_remeshed: u32,
    /// Building the smoke volume (ms).
    pub smoke_vol_ms: f32,
    /// Building instance lists and recording commands (ms).
    pub record_ms: f32,
    /// Waiting for a swapchain image (ms): high when GPU-bound or vsync-limited.
    pub acquire_ms: f32,
    /// Building and recording the HUD (ms).
    pub hud_ms: f32,
    /// Submit + present (ms).
    pub present_ms: f32,
    pub draws: u32,
    /// Non-empty chunks skipped by camera frustum culling this frame.
    pub chunks_culled: u32,
    pub instances: u32,
    /// GPU ms per segment (GPU_SEGMENTS) and total, from a few frames ago; None if unsupported.
    pub gpu: Option<[f32; 6]>,
}

/// Tiny xorshift for render-only flicker.
struct Flicker(u32);
impl Flicker {
    fn f(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }
}

pub struct Renderer {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub format: wgpu::TextureFormat,
    pub width: u32,
    pub height: u32,
    pub adapter_name: String,
    pub window: Option<Arc<Window>>,
    surface: Option<(wgpu::Surface<'static>, wgpu::SurfaceConfiguration)>,
    /// Headless render target (read back after each frame).
    target: Option<wgpu::Texture>,
    post: Post,
    post_shared: PostShared,
    p_zres: wgpu::RenderPipeline,
    p_wdepth: wgpu::RenderPipeline,
    p_wthick: wgpu::RenderPipeline,
    p_blur_h: wgpu::RenderPipeline,
    p_blur_v: wgpu::RenderPipeline,
    p_wcomp: wgpu::RenderPipeline,
    shadow_view: wgpu::TextureView,
    globals: wgpu::Buffer,
    bind: wgpu::BindGroup,
    shadow_bind: wgpu::BindGroup,
    lit: wgpu::RenderPipeline,
    glass: wgpu::RenderPipeline,
    add: wgpu::RenderPipeline,
    flat: wgpu::RenderPipeline,
    p_smoke: wgpu::RenderPipeline,
    p_smoke_half: wgpu::RenderPipeline,
    p_smoke_up: wgpu::RenderPipeline,
    /// Raymarch the smoke at half resolution and upsample (default); false = full-res reference.
    pub smoke_half: bool,
    smoke_vol: crate::smoke_vol::SmokeVol,
    smoke_bind: wgpu::BindGroup,
    shadow: wgpu::RenderPipeline,
    chunks: Vec<GpuChunk>,
    bodies: HashMap<u32, GpuBody>,
    prims: Vec<GpuMesh>,
    quad: GpuMesh,
    inst_buf: wgpu::Buffer,
    inst_cap: usize,
    sprite_buf: wgpu::Buffer,
    sprite_cap: usize,
    vms: Vec<Vec<Part>>,
    flicker: Flicker,
    pub shadows: bool,
    pub vsync: bool,
    pub stats: RenderStats,
    gpu_timer: Option<GpuTimer>,
    // scratch
    tmp_mats: Vec<([[f32; 4]; 4], [f32; 3])>,
    tmp_sprites: Vec<(V3, f32, [f32; 4])>,
}

impl Renderer {
    pub fn new_window(window: Arc<Window>) -> Self {
        let size = window.inner_size();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::default());
        let surface = instance.create_surface(window.clone()).expect("create surface");
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .expect("no GPU adapter found");
        let caps = surface.get_capabilities(&adapter);
        // The prototype writes sRGB numbers straight to the screen, so use a non-sRGB (UNORM) surface format.
        let format = caps.formats.iter().copied().find(|f| !f.is_srgb()).unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        let mut r = Self::build(&adapter, format, config.width, config.height);
        surface.configure(&r.device, &config);
        r.surface = Some((surface, config));
        r.window = Some(window);
        r
    }

    /// Offscreen renderer: no window, no surface, nothing on the user's screen.
    pub fn new_headless(w: u32, h: u32) -> Self {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::default());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .expect("no GPU adapter found");
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut r = Self::build(&adapter, format, w, h);
        r.target = Some(color_tex(&r.device, w, h, 1, format, wgpu::TextureUsages::COPY_SRC));
        r
    }

    fn build(adapter: &wgpu::Adapter, format: wgpu::TextureFormat, w: u32, h: u32) -> Self {
        let adapter_name = adapter.get_info().name;
        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("smokesteel"),
                required_features: adapter.features() & (wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS),
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
        .expect("request device");

        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shadow_view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("shadow"),
                size: wgpu::Extent3d { width: SHADOW_SIZE, height: SHADOW_SIZE, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let shadow_smp = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let ubo = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("main"),
            entries: &[
                ubo,
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let bgl_shadow = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("shadow"), entries: &[ubo] });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("main"),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&shadow_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&shadow_smp) },
            ],
        });
        let shadow_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow"),
            layout: &bgl_shadow,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() }],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("voxel"),
            source: wgpu::ShaderSource::Wgsl(concat!(include_str!("voxel.wgsl"), "\n", include_str!("fluid.wgsl"), "\n", include_str!("smoke.wgsl")).into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("main"), bind_group_layouts: &[&bgl], push_constant_ranges: &[] });
        let layout_shadow =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("shadow"), bind_group_layouts: &[&bgl_shadow], push_constant_ranges: &[] });

        let vattrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4];
        let iattrs = wgpu::vertex_attr_array![3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4];
        let sattrs = wgpu::vertex_attr_array![3 => Float32x4, 4 => Float32x4];
        let vlayout = wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<Vertex>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &vattrs };
        let ilayout = wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<Inst>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &iattrs };
        let slayout = wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<SpriteInst>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &sattrs };
        let additive = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
        };
        let make = |vs: &str, fs: &str, sprite: bool, blend: Option<wgpu::BlendState>, depth_write: bool, cmp: wgpu::CompareFunction, cull: Option<wgpu::Face>| {
            let buffers = if sprite { vec![vlayout.clone(), slayout.clone()] } else { vec![vlayout.clone(), ilayout.clone()] };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&layout),
                vertex: wgpu::VertexState { module: &shader, entry_point: vs, compilation_options: Default::default(), buffers: &buffers },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: fs,
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                primitive: wgpu::PrimitiveState { cull_mode: cull, ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: depth_write,
                    depth_compare: cmp,
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: MSAA, ..Default::default() },
                multiview: None,
                cache: None,
            })
        };
        use wgpu::CompareFunction::{Always, Less};
        let alpha = Some(wgpu::BlendState::ALPHA_BLENDING);
        let lit = make("vs_main", "fs_main", false, None, true, Less, None);
        let glass = make("vs_main", "fs_glass", false, alpha, false, Less, Some(wgpu::Face::Back));
        let add = make("vs_main", "fs_add", false, Some(additive), false, Less, None);
        let flat = make("vs_main", "fs_flat", false, alpha, false, Always, None);
        // screen-space water
        let post_shared = PostShared::new(&device);
        let layout_post = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post"),
            bind_group_layouts: &[&bgl, &post_shared.bgl],
            push_constant_ranges: &[],
        });
        let make_post = |vs: &str, fs: &str, sprite: bool, fmt: wgpu::TextureFormat, blend: Option<wgpu::BlendState>, depth: Option<wgpu::DepthStencilState>, samples: u32| {
            let buffers = if sprite { vec![vlayout.clone(), slayout.clone()] } else { vec![] };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&layout_post),
                vertex: wgpu::VertexState { module: &shader, entry_point: vs, compilation_options: Default::default(), buffers: &buffers },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: fs,
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: fmt, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: depth,
                multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
                multiview: None,
                cache: None,
            })
        };
        let ds = |write: bool, cmp: wgpu::CompareFunction| Some(wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: write, depth_compare: cmp, stencil: Default::default(), bias: Default::default() });
        use wgpu::TextureFormat as F;
        let p_zres = make_post("vs_full", "fs_zres", false, F::R32Float, None, None, 1);
        let p_wdepth = make_post("vs_wsphere", "fs_wdepth", true, F::R32Float, None, ds(true, Less), 1);
        let p_wthick = make_post("vs_wsphere", "fs_wthick", true, F::Rg16Float, Some(additive), None, 1);
        let p_blur_h = make_post("vs_full", "fs_blur_h", false, F::Rgba32Float, None, None, 1);
        let p_blur_v = make_post("vs_full", "fs_blur_v", false, F::Rgba32Float, None, None, 1);
        // volumetric smoke
        let smoke_vol = crate::smoke_vol::SmokeVol::new(&device);
        let bgl_smoke = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("smoke"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let smoke_smp = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let smoke_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("smoke"),
            layout: &bgl_smoke,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&smoke_vol.view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&smoke_smp) },
            ],
        });
        let layout_smoke = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("smoke"),
            bind_group_layouts: &[&bgl, &post_shared.bgl, &bgl_smoke],
            push_constant_ranges: &[],
        });
        let premul = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
        };
        let p_smoke = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("smoke volume"),
            layout: Some(&layout_smoke),
            vertex: wgpu::VertexState { module: &shader, entry_point: "vs_full", compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: "fs_smoke_vol",
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(premul), write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: ds(false, wgpu::CompareFunction::Always),
            multisample: wgpu::MultisampleState { count: MSAA, ..Default::default() },
            multiview: None,
            cache: None,
        });
        let p_smoke_half = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("smoke half"),
            layout: Some(&layout_smoke),
            vertex: wgpu::VertexState { module: &shader, entry_point: "vs_full", compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: "fs_smoke_half",
                compilation_options: Default::default(),
                targets: &[
                    Some(wgpu::ColorTargetState { format: F::Rgba16Float, blend: None, write_mask: wgpu::ColorWrites::ALL }),
                    Some(wgpu::ColorTargetState { format: F::R32Float, blend: None, write_mask: wgpu::ColorWrites::ALL }),
                ],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let p_smoke_up = make_post("vs_full", "fs_smoke_up", false, format, Some(premul), ds(false, wgpu::CompareFunction::Always), MSAA);
        let p_wcomp = make_post("vs_full", "fs_wcomp", false, format, alpha, ds(true, wgpu::CompareFunction::LessEqual), MSAA);
        let shadow = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow"),
            layout: Some(&layout_shadow),
            vertex: wgpu::VertexState { module: &shader, entry_point: "vs_shadow", compilation_options: Default::default(), buffers: &[vlayout.clone(), ilayout.clone()] },
            fragment: None,
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: true,
                depth_compare: Less,
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 1.5, clamp: 0.0 },
            }),
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });

        let upload = |m: &MeshData| -> GpuMesh {
            GpuMesh {
                vbuf: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&m.verts), usage: wgpu::BufferUsages::VERTEX }),
                ibuf: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&m.idx), usage: wgpu::BufferUsages::INDEX }),
                count: m.idx.len() as u32,
            }
        };
        let prims = PRIMS
            .iter()
            .map(|p| {
                upload(&match p {
                    Prim::Cube => mesh::cube(1.0, 1.0, 1.0),
                    Prim::Cyl => mesh::cylinder(1.0, 1.0, 1.0, 12, true),
                    Prim::Cone => mesh::cylinder(0.0, 1.0, 1.0, 8, true),
                    Prim::Sph86 => mesh::sphere(1.0, 8, 6),
                    Prim::Sph108 => mesh::sphere(1.0, 10, 8),
                    Prim::OCyl6 => mesh::cylinder(1.0, 1.0, 1.0, 6, false),
                    Prim::OCyl8 => mesh::cylinder(1.0, 1.0, 1.0, 8, false),
                })
            })
            .collect();
        let quad = upload(&mesh::quad());
        let inst_cap = 4096;
        let sprite_cap = 4096;
        let inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instances"),
            size: (inst_cap * std::mem::size_of::<Inst>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sprite_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sprites"),
            size: (sprite_cap * std::mem::size_of::<SpriteInst>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let post = Post::new(&device, &post_shared, w, h, format);
        let ts = device.features().contains(wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);
        let gpu_timer = ts.then(|| GpuTimer::new(&device, &queue));
        let mut r = Renderer {
            chunks: (0..(CX * CY * CZ) as usize).map(|_| GpuChunk::default()).collect(),
            bodies: HashMap::new(),
            prims,
            quad,
            device,
            queue,
            format,
            width: w.max(1),
            height: h.max(1),
            adapter_name,
            window: None,
            surface: None,
            target: None,
            post,
            post_shared,
            p_zres,
            p_wdepth,
            p_wthick,
            p_blur_h,
            p_blur_v,
            p_wcomp,
            shadow_view,
            globals,
            bind,
            shadow_bind,
            lit,
            glass,
            add,
            flat,
            p_smoke,
            p_smoke_half,
            p_smoke_up,
            smoke_half: true,
            smoke_vol,
            smoke_bind,
            shadow,
            inst_buf,
            inst_cap,
            sprite_buf,
            sprite_cap,
            vms: view_models(),
            flicker: Flicker(0x9e3779b9),
            shadows: true,
            vsync: true,
            stats: RenderStats::default(),
            gpu_timer: None,
            tmp_mats: Vec::new(),
            tmp_sprites: Vec::new(),
        };
        r.gpu_timer = gpu_timer;
        r
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        self.width = w;
        self.height = h;
        if let Some((s, c)) = &mut self.surface {
            c.width = w;
            c.height = h;
            s.configure(&self.device, c);
        }
        if self.target.is_some() {
            self.target = Some(color_tex(&self.device, w, h, 1, self.format, wgpu::TextureUsages::COPY_SRC));
        }
        self.post = Post::new(&self.device, &self.post_shared, w, h, self.format);
    }

    /// Switch vsync (window only).
    pub fn set_vsync(&mut self, on: bool) {
        self.vsync = on;
        if let Some((s, c)) = &mut self.surface {
            c.present_mode = if on { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
            s.configure(&self.device, c);
        }
    }

    pub fn aspect(&self) -> f32 {
        self.width as f32 / self.height.max(1) as f32
    }

    fn upload(&self, m: &MeshData) -> Option<GpuMesh> {
        if m.idx.is_empty() {
            return None;
        }
        Some(GpuMesh {
            vbuf: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&m.verts), usage: wgpu::BufferUsages::VERTEX }),
            ibuf: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&m.idx), usage: wgpu::BufferUsages::INDEX }),
            count: m.idx.len() as u32,
        })
    }

    fn set_chunks(&mut self, meshes: &[ChunkMesh]) {
        for cm in meshes {
            self.chunks[cm.chunk] = GpuChunk { opaque: self.upload(&cm.opaque), bed: self.upload(&cm.bed), glass: self.upload(&cm.glass) };
        }
    }

    /// Mesh everything once (start-up).
    pub fn load_world(&mut self, game: &mut Game) {
        let meshes = mesh::mesh_all(&game.world);
        self.set_chunks(&meshes);
        game.world.take_dirty();
    }

    pub fn triangle_count(&self) -> u64 {
        let c = |m: &Option<GpuMesh>| m.as_ref().map_or(0, |m| m.count as u64);
        self.chunks.iter().map(|ch| c(&ch.opaque) + c(&ch.bed) + c(&ch.glass)).sum::<u64>() / 3
    }

    /// Re-mesh changed chunks and bodies.
    pub fn sync(&mut self, game: &mut Game) {
        let t0 = std::time::Instant::now();
        self.stats.chunks_remeshed = 0;
        self.stats.bodies_remeshed = 0;
        if game.world.has_dirty() {
            let list = game.world.take_dirty();
            let meshes = mesh::mesh_chunks(&game.world, &list);
            self.stats.chunks_remeshed = meshes.len() as u32;
            self.set_chunks(&meshes);
        }
        let mut seen = std::collections::HashSet::new();
        for b in &game.bodies {
            seen.insert(b.id);
            let stale = self.bodies.get(&b.id).map_or(true, |g| g.rev != b.rev);
            if stale {
                let (o, gl) = mesh::mesh_body(b);
                let gb = GpuBody { rev: b.rev, opaque: self.upload(&o), glass: self.upload(&gl) };
                self.bodies.insert(b.id, gb);
                self.stats.bodies_remeshed += 1;
            }
        }
        self.bodies.retain(|id, _| seen.contains(id));
        self.stats.sync_ms = t0.elapsed().as_secs_f32() * 1000.0;
    }

    fn mesh(&self, r: MeshRef) -> Option<&GpuMesh> {
        match r {
            MeshRef::ChunkOpaque(i) => self.chunks[i].opaque.as_ref(),
            MeshRef::ChunkBed(i) => self.chunks[i].bed.as_ref(),
            MeshRef::ChunkGlass(i) => self.chunks[i].glass.as_ref(),
            MeshRef::BodyOpaque(id) => self.bodies.get(&id).and_then(|b| b.opaque.as_ref()),
            MeshRef::BodyGlass(id) => self.bodies.get(&id).and_then(|b| b.glass.as_ref()),
            MeshRef::Prim(p) => Some(&self.prims[PRIMS.iter().position(|&q| q == p).unwrap()]),
        }
    }

    pub fn view_proj(&self, game: &Game) -> Mat4 {
        let proj = Mat4::perspective_rh(game.fov.to_radians(), self.aspect(), 0.02, 60.0);
        let view = Mat4::from_rotation_translation(gq(game.cam_q), gv(game.cam_pos)).inverse();
        proj * view
    }

    /// Render one frame of `game`; `overlay` records extra passes (the HUD) onto the same target.
    pub fn render(&mut self, game: &Game, overlay: &mut dyn FnMut(&wgpu::Device, &wgpu::Queue, &mut wgpu::CommandEncoder, &wgpu::TextureView)) {
        let t_rec = std::time::Instant::now();
        self.poll_gpu_timer();
        // ---------- globals ----------
        let vp = self.view_proj(game);
        let cq = gq(game.cam_q);
        let proj_y = 1.0 / (game.fov.to_radians() * 0.5).tan();
        let proj_x = proj_y / self.aspect();
        let (right, up) = (cq * Vec3::X, cq * Vec3::Y);
        let (cxm, czm) = (NX as f32 * VS / 2.0, NZ as f32 * VS / 2.0);
        let sun_pos = Vec3::new(cxm + 4.0, 14.0, czm - 5.0);
        let sun_tgt = Vec3::new(cxm, 0.0, czm);
        let sun_vp = Mat4::orthographic_rh(-11.0, 11.0, -11.0, 11.0, 1.0, 40.0) * Mat4::look_at_rh(sun_pos, sun_tgt, Vec3::Y);
        let sd = (sun_pos - sun_tgt).normalize();
        let t_sv = std::time::Instant::now();
        let smoke_box = self.smoke_vol.update(&self.queue, &game.smoke, smokesteel_core::math::v3(sd.x, sd.y, sd.z));
        self.stats.smoke_vol_ms = t_sv.elapsed().as_secs_f32() * 1000.0;
        let sky = hex(SKY);
        let mut lp = [[0.0; 4]; 3];
        let mut lc = [[0.0; 4]; 3];
        for (k, l) in [game.flash, game.torch, game.muzzle].iter().enumerate() {
            if l.intensity > 0.001 {
                lp[k] = [l.pos.x, l.pos.y, l.pos.z, l.range];
                lc[k] = [l.color[0] * l.intensity, l.color[1] * l.intensity, l.color[2] * l.intensity, 0.0];
            }
        }
        let g = Globals {
            view_proj: vp.to_cols_array_2d(),
            sun_vp: sun_vp.to_cols_array_2d(),
            cam_pos: [game.cam_pos.x, game.cam_pos.y, game.cam_pos.z, 1.0],
            cam_right: [right.x, right.y, right.z, 0.0],
            cam_up: [up.x, up.y, up.z, 0.0],
            sun_dir: [sd.x, sd.y, sd.z, if self.shadows { 1.0 } else { 0.0 }],
            fog: [sky[0], sky[1], sky[2], FOG_NEAR],
            fog_far: [FOG_FAR, 0.0, 0.0, 0.0],
            light_pos: lp,
            light_col: lc,
            cam_fwd: { let f = cq * Vec3::NEG_Z; [f.x, f.y, f.z, 0.0] },
            proj: [proj_x, proj_y, self.width as f32, self.height as f32],
            smoke_min: smoke_box.map_or([0.0; 4], |(a, _)| [a.x, a.y, a.z, 1.0]),
            smoke_max: smoke_box.map_or([0.0, 0.0, 0.0, game.now], |(_, b)| [b.x, b.y, b.z, game.now]),
        };
        self.queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));

        // ---------- build instances and draws ----------
        let mut insts: Vec<Inst> = vec![inst(Mat4::IDENTITY, [1.0; 3], 1.0, [0.0; 3], RECV)];
        let mut draws: Vec<Draw> = Vec::new();
        let mut shadow_draws: Vec<Draw> = Vec::new();
        let mut sprites: Vec<SpriteInst> = Vec::new();
        let one = |pipe, mesh| Draw { pipe, mesh, first: 0, count: 1 };

        // world chunks, culled against the camera and the sun's shadow box (the room grows into a level: most
        // chunks are off screen at any time)
        let (fr_cam, fr_sun) = (Frustum::new(vp), Frustum::new(sun_vp));
        let cs = smokesteel_core::world::CS as f32 * VS;
        let chunk_box = |i: usize| {
            let (cx, cz, cy) = (i % CX as usize, (i / CX as usize) % CZ as usize, i / (CX * CZ) as usize);
            let lo = Vec3::new(cx as f32, cy as f32, cz as f32) * cs;
            (lo, lo + Vec3::splat(cs))
        };
        let mut seen = vec![false; self.chunks.len()];
        let mut culled = 0u32;
        for i in 0..self.chunks.len() {
            let c = &self.chunks[i];
            if c.opaque.is_none() && c.bed.is_none() && c.glass.is_none() {
                continue;
            }
            let (lo, hi) = chunk_box(i);
            seen[i] = fr_cam.sees(lo, hi);
            if c.opaque.is_some() && fr_sun.sees(lo, hi) {
                shadow_draws.push(one(Pipe::Lit, MeshRef::ChunkOpaque(i)));
            }
            if !seen[i] {
                culled += 1;
                continue;
            }
            if c.opaque.is_some() {
                draws.push(one(Pipe::Lit, MeshRef::ChunkOpaque(i)));
            }
            if c.bed.is_some() {
                draws.push(one(Pipe::Lit, MeshRef::ChunkBed(i)));
            }
        }
        self.stats.chunks_culled = culled;
        // loose bodies
        let mut body_glass = Vec::new();
        for b in &game.bodies {
            let first = insts.len() as u32;
            insts.push(inst(Mat4::from_rotation_translation(gq(b.q), gv(b.pos)), [1.0; 3], 1.0, [0.0; 3], RECV));
            if let Some(gb) = self.bodies.get(&b.id) {
                if gb.opaque.is_some() {
                    draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::BodyOpaque(b.id), first, count: 1 });
                    shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::BodyOpaque(b.id), first, count: 1 });
                }
                if gb.glass.is_some() {
                    body_glass.push(Draw { pipe: Pipe::Glass, mesh: MeshRef::BodyGlass(b.id), first, count: 1 });
                }
            }
        }
        // lit debris particles
        self.tmp_mats.clear();
        game.fx.chunks.instances(&mut self.tmp_mats);
        if !self.tmp_mats.is_empty() {
            let first = insts.len() as u32;
            for (m, c) in &self.tmp_mats {
                insts.push(Inst { m: *m, col: [c[0], c[1], c[2], 1.0], emis: [0.0, 0.0, 0.0, NO_RECV] });
            }
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cube), first, count: self.tmp_mats.len() as u32 });
        }
        // thrown pipe bombs
        for b in &game.bombs {
            let first = insts.len() as u32;
            let q = GQuat::from_euler(EulerRot::XYZ, b.rot.x, b.rot.y, b.rot.z);
            insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(0.035, 0.18, 0.035), q, gv(b.p)), hex(0x6f7378), 1.0, [0.0; 3], NO_RECV));
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cyl), first, count: 1 });
            shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cyl), first, count: 1 });
        }
        // planted charges
        for c in &game.charges {
            let (wp, wn) = game.charge_pose(c);
            let (wp, wn) = (gv(wp), gv(wn));
            let base = Mat4::from_rotation_translation(z_to(wn), wp + wn * 0.03);
            let first = insts.len() as u32;
            insts.push(inst(base * Mat4::from_scale(Vec3::new(0.22, 0.14, 0.06)), hex(0x5b6a3a), 1.0, [0.0; 3], NO_RECV));
            let led = if c.led_on { 0xff2200 } else { 0x200000 };
            insts.push(inst(base * Mat4::from_scale_rotation_translation(Vec3::new(0.05, 0.03, 0.02), GQuat::IDENTITY, Vec3::new(0.0, 0.0, 0.04)), hex(0x220000), 1.0, hex(led), NO_RECV));
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cube), first, count: 2 });
        }
        // first-person tool
        let cam_m = Mat4::from_rotation_translation(cq, gv(game.cam_pos));
        let vm_m = cam_m * Mat4::from_rotation_translation(gq(game.vm_q), gv(game.vm_pos));
        {
            let beam_vis = game.beam_on && (game.cur == TORCH || game.cur == LANCE);
            let parts = &self.vms[game.cur.min(self.vms.len() - 1)];
            for p in parts {
                if p.beam_only && !beam_vis {
                    continue;
                }
                let first = insts.len() as u32;
                let local = Mat4::from_scale_rotation_translation(
                    Vec3::from(p.size),
                    GQuat::from_euler(EulerRot::XYZ, p.rot[0], p.rot[1], p.rot[2]),
                    Vec3::from(p.pos),
                );
                insts.push(inst(vm_m * local, hex(p.col), 1.0, hex(p.emis), VIEW_MODEL));
                draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(p.prim), first, count: 1 });
            }
        }
        let _ = BOMB;

        // water particles (screen-space fluid passes)
        self.tmp_sprites.clear();
        game.water.sprites(&mut self.tmp_sprites);
        let water_range = (0u32, self.tmp_sprites.len() as u32);
        for (p, _, c) in &self.tmp_sprites {
            // lone droplets (spray, splashes) draw smaller so they read as droplets, not marbles
            sprites.push(SpriteInst { center: [p.x, p.y, p.z, WATER_D * (1.0 - 0.45 * c[1]) * (0.35 + 0.65 * c[2])], col: *c });
        }
        // glass: world then bodies
        for i in 0..self.chunks.len() {
            if self.chunks[i].glass.is_some() && seen[i] {
                draws.push(one(Pipe::Glass, MeshRef::ChunkGlass(i)));
            }
        }
        draws.extend(body_glass);
        // additive: hot voxels, sparks/fire, beam, tracers
        self.tmp_mats.clear();
        game.hot_instances(&mut self.tmp_mats);
        game.fx.glow.instances(&mut self.tmp_mats);
        if !self.tmp_mats.is_empty() {
            let first = insts.len() as u32;
            for (m, c) in &self.tmp_mats {
                insts.push(Inst { m: *m, col: [c[0], c[1], c[2], 1.0], emis: [0.0; 4] });
            }
            draws.push(Draw { pipe: Pipe::Add, mesh: MeshRef::Prim(Prim::Cube), first, count: self.tmp_mats.len() as u32 });
        }
        if game.cur == LANCE && game.beam_on && game.lance_spool > 0.35 {
            let tip = gv(game.vm_to_world(LANCE_TIP));
            let d = gv(game.beam_end) - tip;
            let l = d.length();
            if l > 0.01 {
                let q = y_to(d / l);
                let mid = tip + d * 0.5;
                let s = game.lance_spool;
                let wc = (1.0 + self.flicker.f() * 0.6) * s;
                let ws = (0.7 + self.flicker.f() * 0.8) * s;
                let sheath_a = 0.3 + self.flicker.f() * 0.25;
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(0.007 * wc, l, 0.007 * wc), q, mid), hex(0xfff6dc), 1.0, [0.0; 3], 0.0));
                draws.push(Draw { pipe: Pipe::Add, mesh: MeshRef::Prim(Prim::OCyl6), first, count: 1 });
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(0.03 * ws, l, 0.03 * ws), q, mid), hex(0xff6a10), sheath_a, [0.0; 3], 0.0));
                draws.push(Draw { pipe: Pipe::Add, mesh: MeshRef::Prim(Prim::OCyl8), first, count: 1 });
            }
        }
        // 1-pixel-ish lines become thin boxes sized to the screen
        let pix = 2.0 * (game.fov.to_radians() * 0.5).tan() / self.height as f32;
        let cam = gv(game.cam_pos);
        let line = |a: Vec3, b: Vec3, px: f32| -> Option<Mat4> {
            let d = b - a;
            let l = d.length();
            if l < 1e-4 {
                return None;
            }
            let mid = a + d * 0.5;
            let w = (mid - cam).length().max(0.05) * pix * px;
            Some(Mat4::from_scale_rotation_translation(Vec3::new(w, l, w), y_to(d / l), mid))
        };
        for t in &game.tracers {
            if let Some(m) = line(gv(t.a), gv(t.b), 1.5) {
                let first = insts.len() as u32;
                insts.push(inst(m, hex(if t.ap { 0x9fd8ff } else { 0xffd27a }), (t.t / 0.07).clamp(0.0, 1.0), [0.0; 3], 0.0));
                draws.push(Draw { pipe: Pipe::Add, mesh: MeshRef::Prim(Prim::Cube), first, count: 1 });
            }
        }
        // grab tether: drawn over everything
        if let Some((_, p)) = game.held_line() {
            let hand = gv(game.cam_to_world(HAND));
            let p = gv(p);
            if let Some(m) = line(hand, p, 1.5) {
                let first = insts.len() as u32;
                insts.push(inst(m, hex(0xf2c14b), 0.85, [0.0; 3], 0.0));
                draws.push(Draw { pipe: Pipe::Flat, mesh: MeshRef::Prim(Prim::Cube), first, count: 1 });
            }
            let first = insts.len() as u32;
            insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::splat(0.025), GQuat::IDENTITY, p), hex(0xffe08a), 1.0, [0.0; 3], 0.0));
            draws.push(Draw { pipe: Pipe::Flat, mesh: MeshRef::Prim(Prim::Sph108), first, count: 1 });
        }

        // ---------- upload ----------
        if insts.len() > self.inst_cap {
            self.inst_cap = insts.len().next_power_of_two();
            self.inst_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("instances"),
                size: (self.inst_cap * std::mem::size_of::<Inst>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        self.queue.write_buffer(&self.inst_buf, 0, bytemuck::cast_slice(&insts));
        if sprites.len() > self.sprite_cap {
            self.sprite_cap = sprites.len().next_power_of_two();
            self.sprite_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("sprites"),
                size: (self.sprite_cap * std::mem::size_of::<SpriteInst>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if !sprites.is_empty() {
            self.queue.write_buffer(&self.sprite_buf, 0, bytemuck::cast_slice(&sprites));
        }

        // ---------- target ----------
        self.stats.draws = (draws.len() + shadow_draws.len()) as u32;
        self.stats.instances = (insts.len() + sprites.len()) as u32;
        let mut frame = None;
        let t_acq = std::time::Instant::now();
        let view = if let Some((surface, config)) = &self.surface {
            match surface.get_current_texture() {
                Ok(f) => {
                    let v = f.texture.create_view(&Default::default());
                    frame = Some(f);
                    v
                }
                Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                    surface.configure(&self.device, config);
                    return;
                }
                Err(e) => {
                    eprintln!("surface error: {e:?}");
                    return;
                }
            }
        } else {
            self.target.as_ref().expect("headless target").create_view(&Default::default())
        };

        let acquire_ms = t_acq.elapsed().as_secs_f32() * 1000.0;
        self.stats.acquire_ms = acquire_ms;
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        let ts = |enc: &mut wgpu::CommandEncoder, k: u32, gt: &Option<GpuTimer>| {
            if let Some(g) = gt {
                enc.write_timestamp(&g.qs, k);
            }
        };
        ts(&mut enc, 0, &self.gpu_timer);
        if self.shadows {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.shadow);
            pass.set_bind_group(0, &self.shadow_bind, &[]);
            pass.set_vertex_buffer(1, self.inst_buf.slice(..));
            for d in &shadow_draws {
                if let Some(m) = self.mesh(d.mesh) {
                    pass.set_vertex_buffer(0, m.vbuf.slice(..));
                    pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..m.count, 0, d.first..d.first + d.count);
                }
            }
        }
        // glass goes in with the opaque scene so the water refracts it too
        let n_lit = draws.iter().take_while(|d| matches!(d.pipe, Pipe::Lit | Pipe::Glass)).count();
        let draw_list = |pass: &mut wgpu::RenderPass, list: &[Draw]| {
            let mut cur: Option<Pipe> = None;
            for d in list {
                if cur != Some(d.pipe) {
                    pass.set_pipeline(match d.pipe {
                        Pipe::Lit => &self.lit,
                        Pipe::Glass => &self.glass,
                        Pipe::Add => &self.add,
                        Pipe::Flat => &self.flat,
                    });
                    cur = Some(d.pipe);
                    pass.set_vertex_buffer(1, self.inst_buf.slice(..));
                }
                if let Some(m) = self.mesh(d.mesh) {
                    pass.set_vertex_buffer(0, m.vbuf.slice(..));
                    pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..m.count, 0, d.first..d.first + d.count);
                }
            }
        };
        let pp = &self.post;
        ts(&mut enc, 1, &self.gpu_timer);
        // 1. opaque scene + glass (MSAA), resolved for refraction; depth kept for the passes that follow
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("opaque"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &pp.msaa,
                    resolve_target: Some(&pp.scene),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: sky[0] as f64, g: sky[1] as f64, b: sky[2] as f64, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &pp.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_bind_group(0, &self.bind, &[]);
            draw_list(&mut pass, &draws[..n_lit]);
        }
        ts(&mut enc, 2, &self.gpu_timer);
        // 2. screen-space water
        let has_water = water_range.1 > 0;
        let full = |enc: &mut wgpu::CommandEncoder, label: &str, target: &wgpu::TextureView, pipe: &wgpu::RenderPipeline, bg: &wgpu::BindGroup| {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.set_bind_group(1, bg, &[]);
            pass.draw(0..3, 0..1);
        };
        let has_smoke = smoke_box.is_some();
        if has_water || has_smoke {
            full(&mut enc, "zres", &pp.zbuf, &self.p_zres, &pp.bg_zres);
        }
        if has_water {
            for (k, (target, pipe)) in [(&pp.wd, &self.p_wdepth), (&pp.thick, &self.p_wthick)].into_iter().enumerate() {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("water particles"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: (k == 0).then(|| wgpu::RenderPassDepthStencilAttachment {
                        view: &pp.wdd,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, &self.bind, &[]);
                pass.set_bind_group(1, &pp.bg_w, &[]);
                pass.set_vertex_buffer(0, self.quad.vbuf.slice(..));
                pass.set_vertex_buffer(1, self.sprite_buf.slice(..));
                pass.set_index_buffer(self.quad.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.quad.count, 0, water_range.0..water_range.0 + water_range.1);
            }
            full(&mut enc, "blur h", &pp.fa, &self.p_blur_h, &pp.bg_bh);
            full(&mut enc, "blur v", &pp.fb, &self.p_blur_v, &pp.bg_bv);
        }
        ts(&mut enc, 3, &self.gpu_timer);
        if has_smoke && self.smoke_half {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("smoke half"),
                color_attachments: &[&pp.smk, &pp.smkz].map(|view| {
                    Some(wgpu::RenderPassColorAttachment {
                        view,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })
                }),
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.p_smoke_half);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.set_bind_group(1, &pp.bg_w, &[]);
            pass.set_bind_group(2, &self.smoke_bind, &[]);
            pass.draw(0..3, 0..1);
        }
        // 3. water surface, glow, smoke, overlays on top of the scene
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &pp.msaa,
                    resolve_target: Some(&view),
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Discard },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &pp.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_bind_group(0, &self.bind, &[]);
            if has_water {
                pass.set_pipeline(&self.p_wcomp);
                pass.set_bind_group(1, &pp.bg_comp, &[]);
                pass.draw(0..3, 0..1);
            }
            let rest = &draws[n_lit..];
            let n_before_smoke = rest.iter().take_while(|d| d.pipe != Pipe::Flat).count();
            draw_list(&mut pass, &rest[..n_before_smoke]);
            if has_smoke && self.smoke_half {
                pass.set_pipeline(&self.p_smoke_up);
                pass.set_bind_group(1, &pp.bg_up, &[]);
                pass.draw(0..3, 0..1);
            } else if has_smoke {
                pass.set_pipeline(&self.p_smoke);
                pass.set_bind_group(1, &pp.bg_comp, &[]);
                pass.set_bind_group(2, &self.smoke_bind, &[]);
                pass.draw(0..3, 0..1);
            }
            draw_list(&mut pass, &rest[n_before_smoke..]);
        }
        ts(&mut enc, 4, &self.gpu_timer);
        let rec = t_rec.elapsed().as_secs_f32() * 1000.0 - acquire_ms;
        let t_hud = std::time::Instant::now();
        overlay(&self.device, &self.queue, &mut enc, &view);
        self.stats.hud_ms = t_hud.elapsed().as_secs_f32() * 1000.0;
        self.stats.record_ms = rec;
        ts(&mut enc, 5, &self.gpu_timer);
        // resolve timestamps into a free readback slot (skipped if all are still in flight)
        let mut mapped_slot = None;
        if let Some(g) = &mut self.gpu_timer {
            let slot = g.ring % g.read.len();
            if g.read[slot].1.load(std::sync::atomic::Ordering::Acquire) == RB_FREE {
                enc.resolve_query_set(&g.qs, 0..TS_N, &g.resolve, 0);
                enc.copy_buffer_to_buffer(&g.resolve, 0, &g.read[slot].0, 0, TS_N as u64 * 8);
                mapped_slot = Some(slot);
                g.ring += 1;
            }
        }
        let t_pr = std::time::Instant::now();
        self.queue.submit(Some(enc.finish()));
        if let (Some(slot), Some(g)) = (mapped_slot, &self.gpu_timer) {
            let flag = g.read[slot].1.clone();
            flag.store(RB_MAPPING, std::sync::atomic::Ordering::Release);
            g.read[slot].0.slice(..).map_async(wgpu::MapMode::Read, move |r| {
                flag.store(if r.is_ok() { RB_READY } else { RB_FREE }, std::sync::atomic::Ordering::Release);
            });
        }
        if let Some(f) = frame {
            if let Some(w) = &self.window {
                w.pre_present_notify();
            }
            f.present();
        }
        self.stats.present_ms = t_pr.elapsed().as_secs_f32() * 1000.0;
    }

    /// Pick up finished GPU timestamp readbacks.
    fn poll_gpu_timer(&mut self) {
        let Some(g) = &self.gpu_timer else {
            self.stats.gpu = None;
            return;
        };
        self.device.poll(wgpu::Maintain::Poll);
        for (buf, flag) in &g.read {
            if flag.load(std::sync::atomic::Ordering::Acquire) != RB_READY {
                continue;
            }
            {
                let data = buf.slice(..).get_mapped_range();
                let t: &[u64] = bytemuck::cast_slice(&data);
                let ms = |a: usize, b: usize| (t[b].wrapping_sub(t[a])) as f32 * g.period_ns / 1e6;
                if t[5] > t[0] {
                    let seg = [ms(0, 1), ms(1, 2), ms(2, 3), ms(3, 4), ms(4, 5), ms(0, 5)];
                    if seg.iter().all(|v| v.is_finite() && *v < 1000.0) {
                        self.stats.gpu = Some(seg);
                    }
                }
            }
            buf.unmap();
            flag.store(RB_FREE, std::sync::atomic::Ordering::Release);
        }
    }

    /// Read the headless target back as tightly packed RGBA8 rows.
    pub fn read_pixels(&self) -> Vec<u8> {
        let tex = self.target.as_ref().expect("headless target");
        let (w, h) = (self.width, self.height);
        let row = (w * 4).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::ImageCopyBuffer { buffer: &buf, layout: wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit(Some(enc.finish()));
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.device.poll(wgpu::Maintain::Wait);
        let data = slice.get_mapped_range();
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let s = (y * row) as usize;
            out.extend_from_slice(&data[s..s + (w * 4) as usize]);
        }
        out
    }
}
