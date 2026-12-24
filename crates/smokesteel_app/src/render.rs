//! wgpu 22 renderer for the whole game state: voxel chunks, loose bodies, particles, heat glow, smoke and water
//! sprites, explosives, beams, tracers, the grab tether and the first-person tool, lit like the prototype (hemisphere
//! + shadowed sun + point lights, linear fog). Renders to a window surface or to an offscreen texture (headless).

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use glam::{EulerRot, Mat4, Quat as GQuat, Vec3, Vec4};
use smokesteel_core::actions::HAND;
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
    /// x = dynamic light count, y = GI on, z = GI strength.
    misc: [f32; 4],
    cam_fwd: [f32; 4],
    /// Projection x/y scale (P00, P11) for view-space reconstruction.
    proj: [f32; 4],
    /// Box holding smoke (w = 1 when there is any) and its far corner (w = time).
    smoke_min: [f32; 4],
    smoke_max: [f32; 4],
    /// Big world: the far shadow cascade (~1.6 km around the camera: far terrain and LOD cast into it).
    sun_vp2: [[f32; 4]; 4],
    /// Big world: the window origin in global metres (world-space ground texture), else zero.
    origin: [f32; 4],
    /// Weather (voxel.wgsl `wsun`, `wx`, `fogp`, `fogq`): neutral in rooms.
    wsun: [f32; 4],
    wx: [f32; 4],
    fogp: [f32; 4],
    fogq: [f32; 4],
    under: [f32; 4],
}

/// Far shadow cascade map size and the half width it covers (m).
const SHADOW2_SIZE: u32 = 2048;
/// A loose piece whose shape did not change (only burn or crack marks) is re-meshed at most this often (frames).
const MARK_FRAMES: u64 = 8;
/// Loose pieces that already have a mesh re-meshed a frame (nearest first), and their cells (the first always
/// goes); new pieces always mesh.
const BODY_MESH_N: usize = 16;
/// Far-terrain column rescans a frame (in parallel on the pool).
const TOPS_PER_FRAME: usize = 8;
/// Grid cells per slab task when a big body is meshed in parallel pieces.
const BODY_SLAB_CELLS: usize = 12_000;
/// Grid cells of new pieces (no mesh yet) meshed a frame.
const BODY_NEW_CELLS: f32 = 700_000.0;
/// Grid cells (a piece's whole box, what its mesh walks) of stale pieces re-meshed per frame.
const BODY_MESH_CELLS: f32 = 600_000.0;
/// Edited store columns nearer the camera than this (m) wait to be rescanned for the far terrain.
const TOPS_NEAR_M: f32 = 120.0;
const SHADOW2_HALF: f32 = 800.0;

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
/// Plants: sway in the wind (receives shadows like `RECV`).
const SWAY: f32 = 0.12;
/// Instance flag of the window's chunks in a big world (receives shadows; ambient from the baked sky light).
const WORLD: f32 = 0.02;
const VIEW_MODEL: f32 = 1.0;

pub const SKY: u32 = 0xa9c3d6;
const FOG_NEAR: f32 = 18.0;
const FOG_FAR: f32 = 42.0;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SHADOW_SIZE: u32 = 3072;
const MSAA: u32 = 4;

struct GpuMesh {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    count: u32,
}

/// A mesh in a shared pool (`arena.rs`): ground tiles and far LOD clusters.
struct PoolMesh {
    slot: crate::arena::Slot,
    count: u32,
}

#[derive(Default)]
struct GpuChunk {
    opaque: Option<GpuMesh>,
    bed: Option<GpuMesh>,
    glass: Option<GpuMesh>,
}

/// A big piece's mesh kept per 1 m group (`mesh::GROUP`), in grid space, with each group's cell hash: the next
/// re-mesh rebuilds only the groups whose hash changed. Kept while the piece keeps changing (`GROUP_KEEP_FRAMES`).
struct BodyGroups {
    dims: [i32; 3],
    hash: Vec<u64>,
    mesh: Vec<(mesh::MeshData, mesh::MeshData)>,
    at: u64,
}

/// Groups a frame for big pieces not yet drawn: a chimney breaking off is ~370 groups, 32 ms meshed in one frame;
/// it shows when all are done (a few frames on), the world's own mesh of it held until then (`piece_hold`).
const FRESH_GROUPS: usize = 32;
/// Hash kept for a group not meshed yet (`FRESH_GROUPS`).
const GROUP_LATER: u64 = 0x5EED_0F_1A7E_u64;

/// Frames a big piece's group meshes are kept after its last re-mesh (about 10 s).
const GROUP_KEEP_FRAMES: u64 = 600;

struct GpuBody {
    rev: u32,
    /// Mass (voxels) and frame when meshed: a piece whose shape is the same (only burn or crack marks changed) is
    /// re-meshed at most every `MARK_FRAMES` frames, so a burning pile does not re-mesh every piece every frame.
    m: f32,
    at: u64,
    opaque: Option<GpuMesh>,
    glass: Option<GpuMesh>,
    /// A big piece meshed by groups: its mesh in pages (`mesh::page_of`), in grid space (the draw moves it by the
    /// centre of mass, so a carve that moves the centre leaves the other pages as they are).
    pages: Vec<(Option<GpuMesh>, Option<GpuMesh>)>,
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
    /// A broken lump (`mesh::rock`).
    Rock,
    /// A mound of rubble: shape + `rubble::SHAPES` × material (`mesh::heap`).
    Heap(u8),
    /// A plant (`plants::build`).
    Plant(u8),
}
const BASE_PRIMS: [Prim; 8] = [Prim::Cube, Prim::Cyl, Prim::Cone, Prim::Sph86, Prim::Sph108, Prim::OCyl6, Prim::OCyl8, Prim::Rock];
const HEAP_PRIMS: usize = smokesteel_core::rubble::SHAPES as usize * smokesteel_core::rubble::RUBBLE.len();
const PRIMS: [Prim; 8 + HEAP_PRIMS + crate::plants::MESHES] = {
    let mut a = [Prim::Plant(0); 8 + HEAP_PRIMS + crate::plants::MESHES];
    let mut i = 0;
    while i < a.len() {
        a[i] = if i < 8 {
            BASE_PRIMS[i]
        } else if i < 8 + HEAP_PRIMS {
            Prim::Heap((i - 8) as u8)
        } else {
            Prim::Plant((i - 8 - HEAP_PRIMS) as u8)
        };
        i += 1;
    }
    a
};

/// One big cloud for the smoke shader (`smoke.wgsl` `CloudU`).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CloudU {
    p: [f32; 4],
    a: [f32; 4],
    b: [f32; 4],
    c0: [f32; 4],
    c1: [f32; 4],
    c2: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CloudsU {
    n: [u32; 4],
    c: [CloudU; smokesteel_core::bigevent::CLOUDS_MAX],
}

#[derive(Clone, Copy)]
enum MeshRef {
    ChunkOpaque(usize),
    ChunkBed(usize),
    ChunkGlass(usize),
    BodyOpaque(u32),
    BodyGlass(u32),
    /// Page of a big piece's mesh (`GpuBody::pages`): id, page, glass.
    BodyPage(u32, u16, bool),
    /// Character part (character id, part index).
    CharPart(u32, usize),
    /// A hinged part (door, lid) while it swings, by hinge index.
    HingeOpaque(usize),
    HingeGlass(usize),
    /// Big-world far terrain (`far.rs`).
    Far,
    /// A mound cut to the surface it lies on, by id (`mesh::heap_cut`).
    HeapCut(u32),
    /// A far LOD cluster (`lod.rs`).
    Lod(crate::lod::CKey),
    /// A segment of a tall structure's far stand-in (`standin.rs`): structure key, segment.
    Standin((usize, u16)),
    /// A tool in the player's hands, a dropped one, the empty hand.
    Tool(usize),
    ToolItem(usize),
    Hand,
    /// A building slice as one mesh (the second: fading out).
    Slice(crate::segments::SegId),
    SliceOld(crate::segments::SegId),
    /// A far LOD cluster's previous mesh, fading out under its new one.
    LodOld(crate::lod::CKey),
    /// A near store chunk (`near.rs`), its opaque and its glass part, both in the shared pools.
    Near(smokesteel_core::store::Key),
    NearGlass(smokesteel_core::store::Key),
    /// A natural ground tile (`ground.rs`).
    Ground(crate::ground::TKey),

    /// The unit sprite quad (decals).
    Quad,
    Prim(Prim),
}

/// One step of a recorded draw list (`Renderer::plan`).
enum Step {
    /// A draw from the list on its own.
    One(usize),
    /// `n` pooled draws from indirect argument `at` on, all in one pool and pipeline.
    Pool { pool: u16, pipe: Pipe, at: u32, n: u32 },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pipe {
    Lit,
    Glass,
    Decal,
    Add,
    Flat,
    /// Debug overlay: alpha-blended, depth-tested, no depth write.
    Tint,
}


impl MeshRef {
    fn kind(&self) -> &'static str {
        match self {
            MeshRef::ChunkOpaque(_) | MeshRef::ChunkBed(_) | MeshRef::ChunkGlass(_) => "chunk",
            MeshRef::BodyOpaque(_) | MeshRef::BodyGlass(_) => "body",
            MeshRef::BodyPage(..) => "piece",
            MeshRef::CharPart(..) => "person",
            MeshRef::HingeOpaque(_) | MeshRef::HingeGlass(_) => "hinge",
            MeshRef::Far => "far",
            MeshRef::Lod(_) | MeshRef::LodOld(_) => "lod",
            MeshRef::Standin(_) => "standin",
            MeshRef::Tool(_) | MeshRef::ToolItem(_) | MeshRef::Hand => "tool",
            MeshRef::Slice(_) | MeshRef::SliceOld(_) => "slice",
            MeshRef::Near(_) => "near",
            MeshRef::NearGlass(_) => "near-glass",
            MeshRef::Ground(_) => "ground",
            MeshRef::Quad => "quad",
            MeshRef::Prim(_) | MeshRef::HeapCut(_) => "prim",
        }
    }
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
}

const HP: f32 = std::f32::consts::FRAC_PI_2;

/// Where the resident vegetation block starts in the instance buffer (after the two fixed instances).
const VEG_AT: usize = 2;

/// Instances for every plant and how many each mesh of `plants.rs` has, in order. Detail by distance from the player.
/// Bushes are gone past `BUSH_FAR_M` (small ones, under 1 m, past `SHRUB_FAR_M`) and cast no shadow.
const BUSH_FAR_M: f32 = 220.0;
const SHRUB_FAR_M: f32 = 120.0;
fn veg_instances(game: &Game) -> (Vec<Inst>, Vec<(usize, u32)>) {
    use smokesteel_core::vegetation::{Form, PLANTS};
    let me = game.pl.p;
    let mut by: Vec<Vec<Inst>> = vec![Vec::new(); crate::plants::MESHES];
    for ps in game.veg.tiles.values() {
        for p in ps {
            let k = &PLANTS[p.kind as usize];
            let d = (p.pos.x - me.x).hypot(p.pos.z - me.z);
            if k.form == Form::Bush && (d > BUSH_FAR_M || (k.h_max < 1.0 && d > SHRUB_FAR_M)) {
                continue;
            }
            // each its own green: a shade lighter or darker, a little towards yellow or blue
            let (u, v) = ((p.yaw * 3.7).sin(), (p.yaw * 7.3).cos());
            let l = 1.0 + 0.16 * u;
            let tint = [l * (1.0 + 0.1 * v), l, l * (1.0 - 0.1 * v)];
            let w = p.h * (1.0 + 0.12 * v);
            let m = Mat4::from_scale_rotation_translation(Vec3::new(w, p.h, w), GQuat::from_rotation_y(p.yaw), gv(p.pos));
            by[crate::plants::index(p.kind as usize, p.id, d)].push(inst(m, tint, 1.0, [0.0; 3], SWAY));
        }
    }
    let n = by.iter().enumerate().filter(|(_, l)| !l.is_empty()).map(|(i, l)| (i, l.len() as u32)).collect();
    (by.concat(), n)
}

/// Parts of the first-person tools that only show while the beam is on (the tools themselves: `toolmodels.rs`).
const BEAMS: [(usize, Part); 3] = [
    (TORCH, Part { prim: Prim::Cone, size: [0.012, 0.16, 0.012], col: 0x66ccff, emis: 0x66aaff, pos: [0.0, 0.03, -0.52], rot: [-HP, 0.0, 0.0] }),
    (LANCE, Part { prim: Prim::Sph86, size: [0.03; 3], col: 0xffcc66, emis: 0xffaa33, pos: [0.0, 0.0, -0.86], rot: [0.0; 3] }),
    (smokesteel_core::tools::CUTTER, Part { prim: Prim::Cube, size: [0.02; 3], col: 0xffb050, emis: 0xffa040, pos: [0.0, -0.08, -0.45], rot: [0.0; 3] }),
];

pub fn hex(c: u32) -> [f32; 3] {
    [((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0]
}
/// Where acid fumes shimmer: acid particles binned into 0.5 m columns, each pool's surface patch raised into a box
/// `FUME_H` tall and projected to a screen rectangle (uv; bottom edge = the surface), nearest pools first.
fn acid_fumes(game: &Game, vp: Mat4) -> Vec<[f32; 4]> {
    const CELL: f32 = 0.5;
    const FUME_H: f32 = 0.3;
    const REACH: f32 = 25.0;
    // a real pool, not a thin film spread over the floor
    const MIN_N: u32 = 25;
    let w = &game.water;
    let acid = smokesteel_core::fluids::fluid::ACID;
    // (key) -> (count, min, max)
    let mut bins: std::collections::HashMap<(i32, i32), (u32, V3, V3)> = std::collections::HashMap::new();
    let cam = game.cam_pos;
    for i in 0..w.n {
        if w.kind[i] != acid {
            continue;
        }
        let p = w.p[i];
        if p.dist_sq(cam) > REACH * REACH {
            continue;
        }
        let e = bins.entry(((p.x / CELL).floor() as i32, (p.z / CELL).floor() as i32)).or_insert((0, p, p));
        e.0 += 1;
        e.1 = smokesteel_core::math::v3(e.1.x.min(p.x), e.1.y.min(p.y), e.1.z.min(p.z));
        e.2 = smokesteel_core::math::v3(e.2.x.max(p.x), e.2.y.max(p.y), e.2.z.max(p.z));
    }
    let mut out: Vec<(f32, [f32; 4])> = Vec::new();
    for (_, (n, lo, hi)) in bins {
        if n < MIN_N {
            continue;
        }
        let top = hi.y + 0.02;
        let (mut u0, mut v0, mut u1, mut v1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        let mut behind = false;
        for k in 0..8 {
            let x = if k & 1 == 0 { lo.x - 0.05 } else { hi.x + 0.05 };
            let y = if k & 2 == 0 { top } else { top + FUME_H };
            let z = if k & 4 == 0 { lo.z - 0.05 } else { hi.z + 0.05 };
            let c = vp * Vec4::new(x, y, z, 1.0);
            if c.w < 0.05 {
                behind = true;
                break;
            }
            let (u, v) = (c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5);
            u0 = u0.min(u);
            u1 = u1.max(u);
            v0 = v0.min(v);
            v1 = v1.max(v);
        }
        if behind || u1 < 0.0 || u0 > 1.0 || v1 < 0.0 || v0 > 1.0 {
            continue;
        }
        // the bottom edge sits at the surface's own screen height (its nearest point), not the box's lowest corner
        let mid = smokesteel_core::math::v3((lo.x + hi.x) * 0.5, top, (lo.z + hi.z) * 0.5);
        // the shimmer is drawn in screen space without depth: leave out a pool no line of sight reaches (behind a
        // wall), checked to its middle and two corners at fume height
        let seen = [mid + smokesteel_core::math::v3(0.0, FUME_H * 0.5, 0.0), smokesteel_core::math::v3(lo.x, top + 0.1, lo.z), smokesteel_core::math::v3(hi.x, top + 0.1, hi.z)].iter().any(|&q| {
            let d = q - cam;
            let l = d.len();
            l < 0.3 || game.raycast(cam, d * (1.0 / l), l - 0.25, None).is_none()
        });
        if !seen {
            continue;
        }
        let c = vp * Vec4::new(mid.x, mid.y, mid.z, 1.0);
        let vs = 0.5 - c.y / c.w * 0.5;
        out.push((mid.dist_sq(cam), [u0, v0, u1, vs.max(v0 + 1e-3).min(v1)]));
    }
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    out.into_iter().take(crate::post::HAZE_N).map(|(_, r)| r).collect()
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
/// An item's model boxes as cube instances under `base` (glowing boxes get emission); returns how many.
fn push_model(insts: &mut Vec<Inst>, base: Mat4, item: u16, flag: f32) -> u32 {
    let model = smokesteel_core::interact::ITEMS[item as usize].model;
    for b in model {
        let size = Vec3::new(b.hi[0] - b.lo[0], b.hi[1] - b.lo[1], b.hi[2] - b.lo[2]);
        let c = Vec3::new(b.hi[0] + b.lo[0], b.hi[1] + b.lo[1], b.hi[2] + b.lo[2]) * 0.5;
        let col = hex(b.col);
        insts.push(inst(base * Mat4::from_scale_rotation_translation(size, GQuat::IDENTITY, c), col, 1.0, col.map(|v| v * b.emit), flag));
    }
    model.len() as u32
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
    /// Glass layers: depth and linear depth of the nearest glass, and the scene with the panes behind it resolved.
    gz: wgpu::TextureView,
    gzl: wgpu::TextureView,
    scene_g: wgpu::TextureView,
    bg_gback: wgpu::BindGroup,
    bg_gfront: wgpu::BindGroup,
    /// Linear eye depth of the opaque scene.
    zbuf: wgpu::TextureView,
    /// Nearest fluid surface depth + look code, its depth buffer, thickness+foam, and two blur buffers.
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
    /// What all of them hold on the GPU.
    bytes: u64,
}

struct PostShared {
    bgl: wgpu::BindGroupLayout,
    smp: wgpu::Sampler,
    dummy_f: wgpu::TextureView,
    dummy_u: wgpu::TextureView,
    dummy_msd: wgpu::TextureView,
    /// One shading row per fluid (`FLUIDS[k].look`), read by the fluid composite.
    looks: wgpu::Buffer,
}

/// Liquid column pages farther than this (m) are not drawn; pages meshed again per frame at most.
const COL_DRAW_M: f32 = 900.0;
const COL_MESHES_PER_FRAME: usize = 48;
/// Longest a dropped near chunk is kept waiting for its cluster's far mesh (s).
const NEAR_HOLD_S: f32 = 3.0;

/// Fluid look rows for the GPU: 5 vec4s each, matching `Look` in fluid.wgsl.
const MAX_LOOKS: usize = 16;
/// Impact rings on liquid surfaces the shader draws (`fluid.wgsl` `FluidU.ripples`).
const RIPPLE_ROWS: usize = smokesteel_core::columns::RIPPLES;
/// Dynamic lights the shaders see (nearest first).
const MAX_LIGHTS: usize = 64;
/// u32 words of the chunk-ready bit mask (one bit per window render chunk).
const READY_WORDS: usize = ((CX * CY * CZ) as usize).div_ceil(32);
/// Instance flag of the far terrain (the shader hides it where voxels are drawn).
const FAR_FLAG: f32 = 0.05;
/// A stand-in segment this near (m) is never drawn, loaded clusters or not (it is a closed shell, 1.6 m fat).
const STANDIN_NEVER_M: f32 = 12.0;

/// A building slice drawn as one mesh.
struct SliceMesh {
    mesh: PoolMesh,
    at: [i32; 3],
    lo: [i32; 3],
    hi: [i32; 3],
    /// When it came in (`slice_mesh`) or was replaced (`slice_old`).
    t: std::time::Instant,
}
/// Seconds a far LOD cluster takes to cross-fade to a new mesh.
const LOD_FADE: f32 = 0.35;
/// Instance flag of the far heightfield: like `FAR_FLAG`, and its land is left out once the ground tiles cover it.
const FAR_LAND: f32 = 0.09;

/// One `Surf` row per material (see voxel.wgsl): a = rough, metal, emit, grain; b = vein rgb, vein strength;
/// c = vein frequency, grain texels per voxel, brush, kind (1 natural ground, -1 glass).
/// e = mean colour over its voxels, share of the voxel-to-voxel tone taken out close up (plain stuff reads as one
/// surface, not as cubes; bricks, boards and blocks keep theirs).
fn surf_rows() -> Vec<[f32; 20]> {
    let tools = crate::toolmodels::FINISHES.iter().map(|&(rough, metal, emit)| {
        let mut r = [0.0f32; 20];
        (r[0], r[1], r[2]) = (rough, metal, emit);
        r
    });
    smokesteel_core::material::MATERIALS
        .iter()
        .enumerate()
        .map(|(k, m)| {
            let f = m.surf;
            let v = hex(f.vein);
            let mut mean = [0.0f32; 3];
            const N: i32 = 24;
            for i in 0..N * N * N {
                let (x, y, z) = (i % N, i / N % N, i / (N * N));
                let c = smokesteel_core::material::color_of(k as u8, smokesteel_core::world::shade_for(k as u8, x, y, z), 0, 0);
                (0..3).for_each(|a| mean[a] += c[a] / (N * N * N) as f32);
            }
            use smokesteel_core::material::{id, Pattern};
            if k == 0 {
                // (row 0 is every plain-coloured part: tools, people, effects)
                mean = [0.0; 3];
            }
            let plain = if matches!(m.pattern, Pattern::Noise { .. } | Pattern::Mottle { .. }) { 0.55 } else { 0.0 };
            // c.w = natural ground: shaded by the one world-space ground texture (same near and far)
            let ground = if m.smooth && k == id::PAVING as usize { 2.0 } else if m.smooth { 1.0 } else if m.glass { -1.0 } else { 0.0 };
            [f.rough, f.metal, f.emit, f.grain, v[0], v[1], v[2], f.vein_k, f.vein_f, f.grain_res, f.brush, ground, f.haze, f.wave, f.wave_f, f.scuff, mean[0], mean[1], mean[2], plain]
        })
        .chain(tools)
        .collect()
}
fn fluid_looks() -> Vec<[f32; 4]> {
    use smokesteel_core::fluids::FLUIDS;
    let mut v = vec![[0.0f32; 4]; MAX_LOOKS * 5];
    for (k, f) in FLUIDS.iter().enumerate().take(MAX_LOOKS) {
        let l = &f.look;
        let (a, b) = match l.tex {
            Some(t) => (hex(t.a), hex(t.b)),
            None => (hex(l.col), hex(l.col)),
        };
        let e = hex(l.glow);
        v[k * 5] = [a[0], a[1], a[2], l.refract];
        v[k * 5 + 1] = [b[0], b[1], b[2], l.smooth];
        v[k * 5 + 2] = [l.absorb[0], l.absorb[1], l.absorb[2], l.f0];
        v[k * 5 + 3] = [l.spec_pow, l.spec, l.wrap, l.mirror];
        v[k * 5 + 4] = [e[0] * l.emit, e[1] * l.emit, e[2] * l.emit, if l.emit > 0.0 { 1.0 } else { 0.0 }];
    }
    v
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
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: B::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
            ],
        });
        let smp = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        // the fluid looks, then the impact rings (`RIPPLE_ROWS` rows, written each frame)
        let mut rows = fluid_looks();
        rows.extend(std::iter::repeat_n([0.0f32; 4], RIPPLE_ROWS + crate::cascade::ROWS_N));
        let looks = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("fluid looks"),
            contents: bytemuck::cast_slice(&rows),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        PostShared {
            looks,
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
        let bytes = std::cell::Cell::new(0u64);
        let tex2 = |device: &wgpu::Device, w: u32, h: u32, samples: u32, f: F, usage: U| {
            bytes.set(bytes.get() + w as u64 * h as u64 * samples as u64 * f.block_copy_size(None).unwrap_or(4) as u64);
            tex2(device, w, h, samples, f, usage)
        };
        let msaa = tex2(device, w, h, MSAA, format, U::RENDER_ATTACHMENT);
        let depth = tex2(device, w, h, MSAA, DEPTH, rt);
        let scene = tex2(device, w, h, 1, format, rt);
        let scene_g = tex2(device, w, h, 1, format, rt);
        let gz = tex2(device, w, h, 1, DEPTH, U::RENDER_ATTACHMENT);
        let gzl = tex2(device, w, h, 1, F::R32Float, rt);
        let zbuf = tex2(device, w, h, 1, F::R32Float, rt);
        let wd = tex2(device, w, h, 1, F::Rg32Float, rt);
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
                    wgpu::BindGroupEntry { binding: 5, resource: ps.looks.as_entire_binding() },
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
            bg_gback: bg(&scene, &zbuf, &gzl, dm),
            bg_gfront: bg(&scene_g, &zbuf, &gzl, dm),
            gz,
            gzl,
            scene_g,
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
            bytes: bytes.get(),
        }
    }
}

/// GPU timestamps between the frame's passes, read back a few frames later (needs timestamp-query support).
/// Stamps 0..=6 sit between the frame encoder's passes. Queue writes (`queue.write_*`) run before the first stamp
/// and are not timed here: their bytes are counted (`RenderStats::upload_kb`), and headless benches time the whole
/// submit to idle (`gpu_wall`).
const TS_N: u32 = 7;
pub const GPU_SEGMENTS: [&str; 6] = ["shadow", "gi", "opaque", "water", "main+smoke", "hud"];
struct GpuTimer {
    qs: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    /// Readback slots: buffer, state, and the frame number resolved into it.
    read: Vec<(wgpu::Buffer, std::sync::Arc<std::sync::atomic::AtomicU8>, std::cell::Cell<u64>)>,
    ring: usize,
    period_ns: f32,
    /// Last read frame: number and end stamp, for the frame-to-frame GPU period.
    last_end: Option<(u64, u64)>,
}

/// The GPU side of a frame, from timestamps.
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuTime {
    /// ms per `GPU_SEGMENTS` entry.
    pub seg: [f32; 6],
    /// The frame's passes on the GPU (ms), first stamp to last.
    pub busy: f32,
    /// End of one frame to the end of the next on the GPU (ms); `period - busy` is GPU idle (or untimed work).
    pub period: f32,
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
                        std::cell::Cell::new(0),
                    )
                })
                .collect(),
            ring: 0,
            period_ns: queue.get_timestamp_period(),
            last_end: None,
        }
    }
}

/// Bytes sent with queue writes since the last `take_uploads` (they run on the GPU before the frame's passes).
static UPLOAD_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// `queue.write_buffer`, counted.
pub fn wbuf(queue: &wgpu::Queue, buf: &wgpu::Buffer, off: u64, data: &[u8]) {
    UPLOAD_BYTES.fetch_add(data.len() as u64, std::sync::atomic::Ordering::Relaxed);
    queue.write_buffer(buf, off, data);
}
/// `queue.write_texture`, counted.
pub fn wtex(queue: &wgpu::Queue, tex: wgpu::ImageCopyTexture, data: &[u8], layout: wgpu::ImageDataLayout, size: wgpu::Extent3d) {
    UPLOAD_BYTES.fetch_add(data.len() as u64, std::sync::atomic::Ordering::Relaxed);
    queue.write_texture(tex, data, layout, size);
}
fn take_uploads() -> u64 {
    UPLOAD_BYTES.swap(0, std::sync::atomic::Ordering::Relaxed)
}

/// What the last frame cost on the render side, for the performance overlay.
#[derive(Clone, Copy, Debug, Default)]
pub struct RenderStats {
    /// Re-meshing changed chunks and bodies (ms) and how many.
    pub sync_ms: f32,
    /// `sync` split (ms): streaming/ground/LOD, chunk meshing, GI/fog/shadow chunk updates, body boxes, body meshing.
    pub sync_parts: [f32; 5],
    /// The streaming part of `sync` (ms): window streaming, ground tiles, LOD.
    pub stream_parts: [f32; 3],
    /// Big-world streaming: chunks still to mesh after a move, retired meshes still shown.
    pub stream: (usize, usize),
    /// Last whole-world load (ms): mesh, GI + occupancy, far terrain.
    pub load_ms: [f32; 3],
    pub chunks_remeshed: u32,
    pub bodies_remeshed: u32,
    /// Stale pieces left on their old mesh this frame (over `BODY_MESH_MS`).
    pub bodies_waiting: u32,
    /// Building the smoke volume (ms).
    pub smoke_vol_ms: f32,
    /// The view volume's corner (global cells) and how often it moved.
    pub view: (i32, i32, i32),
    pub view_moves: u32,
    /// Building people, props and blood instances (ms).
    pub chars_ms: f32,
    /// Building instance lists and recording commands (ms).
    pub record_ms: f32,
    /// record split: globals+lights, build draws, upload, encode passes (ms)
    pub record_parts: [f32; 4],
    /// build split: chunks+near, far lod, bodies..pieces, liquid column meshes, the rest (ms)
    pub build_parts: [f32; 5],
    /// Waiting for a swapchain image (ms): high when GPU-bound or vsync-limited.
    pub acquire_ms: f32,
    /// Building and recording the HUD (ms).
    pub hud_ms: f32,
    /// Submit + present (ms).
    pub present_ms: f32,
    pub draws: u32,
    /// Draw calls actually recorded (pooled runs count once each with multi-draw).
    pub calls: u32,
    /// Non-empty chunks skipped by camera frustum culling this frame.
    pub chunks_culled: u32,
    pub instances: u32,
    /// Queue writes this frame (KB): textures and buffers copied before the frame's passes.
    pub upload_kb: f32,
    /// GPU time from a few frames ago; None if unsupported.
    pub gpu: Option<GpuTime>,
    /// Dynamic lights sent to the GPU this frame.
    pub lights: u32,
    /// GI probes re-traced this frame.
    pub gi_probes: u32,
    /// Eye adaptation in use.
    pub exposure: f32,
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

fn shadow_tex(device: &wgpu::Device, size: u32) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow"),
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

/// What the main bind group is made of that never changes (it is rebuilt when the shadow map is resized).
struct MainBinds {
    bgl: wgpu::BindGroupLayout,
    /// Big world: one bit per window render chunk that is meshed (the far terrain hides there).
    ready_buf: wgpu::Buffer,
    shadow_smp: wgpu::Sampler,
    mats_buf: wgpu::Buffer,
    gi_smp: wgpu::Sampler,
    fine: wgpu::TextureView,
    cocc: wgpu::TextureView,
    cemi: wgpu::TextureView,
}

impl MainBinds {
    fn make(&self, device: &wgpu::Device, globals: &wgpu::Buffer, shadow_view: &wgpu::TextureView, shadow2_view: &wgpu::TextureView, lights_buf: &wgpu::Buffer, gi: &crate::gi::Gi, lsh: &crate::lshadow::LShadow) -> [wgpu::BindGroup; 2] {
        let lsh_view = lsh.tex.create_view(&Default::default());
        std::array::from_fn(|i| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("main"),
                layout: &self.bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(shadow_view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.shadow_smp) },
                    wgpu::BindGroupEntry { binding: 3, resource: self.mats_buf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 4, resource: lights_buf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&gi.views[i]) },
                    wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(&self.gi_smp) },
                    wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&self.fine) },
                    wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(&self.cocc) },
                    wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(&self.cemi) },
                    wgpu::BindGroupEntry { binding: 10, resource: lsh.info.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::TextureView(&lsh_view) },
                    wgpu::BindGroupEntry { binding: 12, resource: self.ready_buf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 13, resource: wgpu::BindingResource::TextureView(shadow2_view) },
                ],
            })
        })
    }
}

pub struct Renderer {
    /// Rain and snow drift: seconds of fall and the wind integrated over them (m), and the game time last seen.
    /// Drops sit at `seed + fall × t + ∫wind`, so a gust bends the field instead of jumping it.
    precip: (f64, [f64; 3], f32),
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub format: wgpu::TextureFormat,
    pub width: u32,
    pub height: u32,
    pub adapter_name: String,
    /// Adapter, backend and driver (developer log).
    pub adapter_info: String,
    pub adapter_kind: wgpu::DeviceType,
    /// Share of the window (each side) the 3D scene is drawn at, and what steps it (`set_render_share`); its size.
    share: f32,
    auto_share: Option<crate::budget::Auto>,
    scene_size: (u32, u32),
    /// Memory limits of the preset in use (`budget::MEMORY`).
    pub limits: crate::budget::Limits,
    pub window: Option<Arc<Window>>,
    surface: Option<(wgpu::Surface<'static>, wgpu::SurfaceConfiguration)>,
    /// Headless render target (read back after each frame).
    target: Option<wgpu::Texture>,
    post: Post,
    /// HDR target, metering, bloom and tone mapping.
    pub postfx: crate::post::PostFx,
    /// Shimmer over acid (off only for A/B shots).
    pub fumes: bool,
    post_shared: PostShared,
    p_zres: wgpu::RenderPipeline,
    p_wdepth: wgpu::RenderPipeline,
    p_wthick: wgpu::RenderPipeline,
    p_blur_h: wgpu::RenderPipeline,
    p_blur_v: wgpu::RenderPipeline,
    p_wcomp: wgpu::RenderPipeline,
    shadow_view: wgpu::TextureView,
    globals: wgpu::Buffer,
    /// Main bind group per GI texture (`gi.cur` picks the one holding the latest probes).
    bind: [wgpu::BindGroup; 2],
    lights_buf: wgpu::Buffer,
    pub gi: crate::gi::Gi,
    shadow_bind: wgpu::BindGroup,
    shadow2_view: wgpu::TextureView,
    shadow2_bind: wgpu::BindGroup,
    globals2: wgpu::Buffer,
    lit: wgpu::RenderPipeline,
    sky: wgpu::RenderPipeline,
    /// Draw the sky pass this frame (big worlds).
    big_sky: bool,
    glass: wgpu::RenderPipeline,
    glass_z: wgpu::RenderPipeline,
    glass_back: wgpu::RenderPipeline,
    add: wgpu::RenderPipeline,
    /// Soft smoke puffs (rocket trails, far blast clouds): alpha sprites, depth-tested.
    p_puff: wgpu::RenderPipeline,
    /// Falling sheets of water (`cols::falls_mesh`), and the mesh, made again every few frames.
    p_fall: wgpu::RenderPipeline,
    falls: Option<GpuMesh>,
    /// Water pouring into craters (`cascade.rs`), its mesh and the levels it was made for.
    cascades: crate::cascade::Cascades,
    cascade: Option<GpuMesh>,
    /// Ground heights under the water sheets by page: the beds' version, the grid's points a side, the heights.
    col_ground: std::collections::HashMap<(i32, i32), (u32, u32, Vec<f32>)>,
    /// Near flame cards on burning surfaces (additive, depth-tested).
    p_flame: wgpu::RenderPipeline,
    tmp_flames: Vec<smokesteel_core::fire::FlameSpot>,
    flat: wgpu::RenderPipeline,
    tint: wgpu::RenderPipeline,
    /// Debug-layer instances to draw this frame (filled by the app's `dbgview`).
    pub debug: Vec<crate::dbgview::DbgInst>,
    decal: wgpu::RenderPipeline,
    p_smoke: wgpu::RenderPipeline,
    p_fog: wgpu::RenderPipeline,
    fog: crate::fog::Fog,
    /// Per-light shadow grids (no light through walls).
    pub lshadow: crate::lshadow::LShadow,
    p_smoke_half: wgpu::RenderPipeline,
    p_smoke_up: wgpu::RenderPipeline,
    /// Raymarch the smoke at half resolution and upsample (default); false = full-res reference.
    pub smoke_half: bool,
    smoke_vol: crate::smoke_vol::SmokeVol,
    smoke_bind: wgpu::BindGroup,
    /// Big ray-marched clouds this frame (`Game::clouds`: shows, far fire plumes).
    cloud_buf: wgpu::Buffer,
    shadow: wgpu::RenderPipeline,
    chunks: Vec<GpuChunk>,
    /// Big world: the far terrain mesh and the window move it was built for (`Outskirts::moves`).
    far: Option<GpuMesh>,
    /// The view volume's corner (global cells): the GI, fog, reflection and lamp-shadow volumes cover `NX × NY ×
    /// NZ` cells from there. The test room's is (0, 0, 0); a big world's follows the player (`view_target`). Per
    /// chunk, how far (cells) its mesh must be moved to sit where it now is (test room: always 0).
    win_origin: Option<(i32, i32, i32)>,
    /// Frames synced so far (paces body re-meshing, `GpuBody::at`).
    frame_no: u64,
    chunk_off: Vec<[i32; 3]>,
    /// Big-world streaming (ENGINE-SPEC `[bigworld]`): chunks still to mesh after a move (nearest first, a time
    /// budget per frame), which window chunks are meshed (bits, for the shader: the far terrain hides there), the
    /// far mesh's anchor and offset from the window in cells, and the far mesh a worker is building for an anchor.
    pending: Vec<usize>,
    ready: Vec<u32>,
    ready_dirty: bool,
    far_anchor: Option<(i32, i32, i32)>,
    far_job: Option<((i32, i32, i32), std::sync::mpsc::Receiver<(MeshData, MeshData)>)>,
    far_done: Option<((i32, i32, i32), (MeshData, MeshData))>,
    /// Open water the generator made (river, lake), drawn by the water passes (from the far build).
    lake: Option<GpuMesh>,
    /// Water in the craters, and the levels and pages it was made for.
    pools: Option<GpuMesh>,
    pools_at: (f32, usize),
    /// Liquid column pages (`crate::cols`): their version and mesh.
    col_meshes: std::collections::HashMap<(i32, i32), (u32, Option<GpuMesh>)>,
    /// Drawn (eased) levels per column page, and when they were last eased.
    col_shown: std::collections::HashMap<(i32, i32), crate::cols::Shown>,
    col_shown_t: Option<std::time::Instant>,
    /// Column pages whose drawn levels are still easing (their and their neighbours' sheets rebuild each frame).
    col_ease: std::collections::HashSet<(i32, i32)>,
    /// Frame each water page's sheet was last made (rebuild pacing by distance).
    col_built: std::collections::HashMap<(i32, i32), u64>,
    /// Near chunks the near mesher dropped, kept drawn until their cluster's far mesh exists (`NEAR_HOLD_S` at most).
    near_hold: Vec<(smokesteel_core::store::Key, std::time::Instant)>,
    p_csdepth: wgpu::RenderPipeline,
    p_csthick: wgpu::RenderPipeline,
    /// Far LOD of structures and edits (`lod.rs`): its worker, the uploaded cluster meshes, and finished meshes still
    /// to upload.
    lod: Option<crate::lod::Lod>,
    lod_mesh: std::collections::HashMap<crate::lod::CKey, PoolMesh>,
    /// Stand-ins of tall structures (`standin.rs`): mesh and grid origin (global cells), by structure key.
    standins: Option<crate::standin::Standins>,
    standin_mesh: std::collections::HashMap<(usize, u16), (PoolMesh, crate::standin::Seg)>,
    /// World occupancy for the sky light baked into chunk meshes (`occ.rs`): the store's, and the window's own.
    occ: crate::occ::Occ,
    /// When each cluster's current mesh arrived (it fades in over `LOD_FADE`), and meshes it replaced (fading out).
    lod_born: std::collections::HashMap<crate::lod::CKey, std::time::Instant>,
    lod_old: std::collections::HashMap<crate::lod::CKey, (PoolMesh, std::time::Instant)>,
    lod_todo: Vec<crate::lod::Built>,
    /// Level each uploaded far cluster mesh was built at (a rebuild at the same level replaces it without a fade).
    lod_lv: std::collections::HashMap<crate::lod::CKey, u8>,
    /// Stand-in segments replaced by their clusters.
    standin_off: std::collections::HashSet<(usize, u16)>,
    /// Building slices drawn as one mesh (`segments.rs`): mesh, corner and box (global cells), when it came; and the
    /// ones fading out.
    slice_mesh: std::collections::HashMap<crate::segments::SegId, SliceMesh>,
    slice_old: std::collections::HashMap<crate::segments::SegId, SliceMesh>,
    slice_todo: Vec<(crate::segments::SegId, Option<([i32; 3], [i32; 3], [i32; 3], MeshData)>)>,
    standin_todo: Vec<crate::standin::Built>,
    /// Big world: the near mesher (`near.rs`), its uploaded chunk meshes (opaque, glass), finished meshes still to
    /// upload, store chunks the window changed this frame, and per cluster since when it is drawn near (fading in
    /// over the far mesh) or since when it stopped (fading out).
    near: Option<crate::near::Near>,
    /// Near store chunks meshed (opaque, glass). In the shared pools, so thousands of them are a few batched draws and an
    /// edited chunk only rewrites its own part (merged group buffers, before: hundreds of edits left a backlog of
    /// merges and a draw per chunk, 12 ms a frame).
    near_mesh: std::collections::HashMap<smokesteel_core::store::Key, (Option<PoolMesh>, Option<PoolMesh>)>,
    near_todo: Vec<crate::near::NearMesh>,
    /// Rubble that changed, meshed near once it has lain still a moment: box, last change, first change.
    /// Meshes of mounds cut to their surface: radius, `reach` they were made for.
    heap_cut: HashMap<u32, (f32, [u16; smokesteel_core::rubble::RAYS], GpuMesh)>,
    heap_wait: Vec<([i32; 3], [i32; 3], std::time::Instant, std::time::Instant)>,
    /// Big new pieces still being meshed (centre, reach in metres): near chunk meshes over them wait, so the world
    /// keeps drawing what broke off until the piece draws itself.
    piece_hold: Vec<(Vec3, f32)>,
    near_on: std::collections::HashMap<crate::lod::CKey, std::time::Instant>,
    near_off: std::collections::HashMap<crate::lod::CKey, std::time::Instant>,
    /// Natural ground tiles (`ground.rs`): the quadtree and its worker, uploaded tile meshes (with their height
    /// range), finished meshes still to upload.
    ground: Option<crate::ground::Ground>,
    ground_mesh: std::collections::HashMap<crate::ground::TKey, (PoolMesh, (f32, f32))>,
    /// Shared pools for ground tiles and far LOD clusters (one multi-draw per run).
    pool: crate::arena::Arena,
    /// The GPU takes many indirect draws in one call (`MULTI_DRAW_INDIRECT` + `INDIRECT_FIRST_INSTANCE`).
    pub multi_draw: bool,
    /// Indirect draw arguments for this frame's pooled runs.
    indirect_buf: wgpu::Buffer,
    indirect_cap: usize,
    ground_todo: Vec<crate::ground::Built>,
    /// Edited ground for the far terrain (`far::column_tops`), store columns still to scan, and whether the far
    /// mesh should be rebuilt with new tops.
    far_tops: crate::far::Tops,
    tops_todo: Vec<(i32, i32)>,
    /// The batch of columns being rescanned on its thread.
    tops_job: Option<std::sync::mpsc::Receiver<Vec<((i32, i32), std::sync::Arc<[(f32, u8)]>)>>>,
    /// Every column left in `tops_todo` waits only for the camera to leave (`TOPS_NEAR_M`): the far terrain may rebuild.
    tops_near_only: bool,
    far_force: bool,
    bodies: HashMap<u32, GpuBody>,
    body_groups: HashMap<u32, BodyGroups>,
    /// Character part meshes by (character id, part index), remeshed when the part's `rev` changes.
    parts: HashMap<(u32, usize), GpuBody>,
    /// Swinging hinged parts by hinge index, remeshed when the hinge's `rev` changes.
    hinges: HashMap<usize, GpuBody>,
    prims: Vec<GpuMesh>,
    quad: GpuMesh,
    inst_buf: wgpu::Buffer,
    inst_cap: usize,
    sprite_buf: wgpu::Buffer,
    sprite_cap: usize,
    /// Tool meshes: in the player's hands, on their own (dropped), and the empty hand.
    vms: Vec<GpuMesh>,
    vms_item: Vec<GpuMesh>,
    vm_hand: GpuMesh,
    /// Build mode: draw no first-person tool.
    pub hide_tool: bool,
    /// Vegetation instances (trunks, balls, cones) for `Vegetation::version`.
    /// Vegetation instances for `Vegetation::version` (trunks, balls, cones back to back, and their counts). They
    /// sit resident at `VEG_AT` in the instance buffer and are uploaded only when they change (`veg_dirty`).
    veg_cache: ((u64, i32, i32), Vec<Inst>, Vec<(usize, u32)>),
    veg_dirty: bool,
    flicker: Flicker,
    pub shadows: bool,
    /// Count draws by kind each frame (headless `draws`).
    pub count_kinds: bool,
    /// Draws by kind last frame, "kind main/shadow/far-shadow".
    pub draw_kinds: String,
    /// Reflection quality: 0 probes only, 1 short trace, 2 full trace.
    pub reflections: u32,
    /// Fog march: 0 coarse steps, 1 fine.
    pub fog_quality: u32,
    shadow_res: u32,
    mb: MainBinds,
    pub vsync: bool,
    pub stats: RenderStats,
    gpu_timer: Option<GpuTimer>,
    /// When the last frame was submitted (headless benches time submit → GPU idle).
    pub submit_t: Option<std::time::Instant>,
    // scratch
    tmp_mats: Vec<([[f32; 4]; 4], [f32; 3])>,
    tmp_sprites: Vec<(V3, f32, [f32; 4])>,
    tmp_props: Vec<(V3, Quat, V3, [f32; 3])>,
    tmp_dots: Vec<Inst>,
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

    fn build(adapter: &wgpu::Adapter, surf_format: wgpu::TextureFormat, w: u32, h: u32) -> Self {
        // the scene renders into a float target; only the tone pass (post.rs) writes the surface format
        let format = crate::post::HDR;
        let info = adapter.get_info();
        let adapter_name = info.name.clone();
        let adapter_kind = info.device_type;
        let adapter_info = format!("{} · {:?} · {:?} · driver {} {}", info.name, info.backend, info.device_type, info.driver, info.driver_info);
        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("smokesteel"),
                required_features: adapter.features() & (wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS | wgpu::Features::MULTI_DRAW_INDIRECT | wgpu::Features::INDIRECT_FIRST_INSTANCE),
                required_limits: wgpu::Limits::default(),
                // (small blocks: with the big ones a third of a gigabyte was held and never used; the meshes have their
                // own pools anyway)
                memory_hints: wgpu::MemoryHints::MemoryUsage,
            },
            None,
        ))
        .expect("request device");
        let multi_draw = device.features().contains(wgpu::Features::MULTI_DRAW_INDIRECT | wgpu::Features::INDIRECT_FIRST_INSTANCE) && std::env::var("SMOKESTEEL_NO_MDI").is_err();
        device.on_uncaptured_error(Box::new(|e| {
            crate::devlog::line("GPU", format!("error: {e}"));
            crate::devlog::flush();
            panic!("wgpu error: {e}");
        }));

        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shadow_view = shadow_tex(&device, SHADOW_SIZE);
        let shadow_smp = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let ubo = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let fc = wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::COMPUTE;
        let storage = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("main"),
            entries: &[
                ubo,
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: fc,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: fc, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison), count: None },
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: fc, ty: storage, count: None },
                wgpu::BindGroupLayoutEntry { binding: 4, visibility: fc, ty: storage, count: None },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: fc,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 6, visibility: fc, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                // reflection tracing: fine occupancy, coarse colour/coverage, coarse glow/glass
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: fc,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Uint, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: fc,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 9,
                    visibility: fc,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
                // light shadow grids: per-light info and the atlas
                wgpu::BindGroupLayoutEntry { binding: 10, visibility: fc, ty: storage, count: None },
                wgpu::BindGroupLayoutEntry {
                    binding: 11,
                    visibility: fc,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 12, visibility: fc, ty: storage, count: None },
                wgpu::BindGroupLayoutEntry {
                    binding: 13,
                    visibility: fc,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
            ],
        });
        let bgl_shadow = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("shadow"), entries: &[ubo] });
        // material surfaces (fixed) and the dynamic lights (rewritten each frame)
        let mats_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("materials"), contents: bytemuck::cast_slice(&surf_rows()), usage: wgpu::BufferUsages::STORAGE });
        let lights_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lights"),
            size: (MAX_LIGHTS * 48) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let gi = crate::gi::Gi::new(&device);
        let gi_smp = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("gi"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let fog = crate::fog::Fog::new(&device);
        let (fine_v, cocc_v, cemi_v) = (fog.occ.create_view(&Default::default()), gi.occ.create_view(&Default::default()), gi.emi.create_view(&Default::default()));
        let lshadow = crate::lshadow::LShadow::new(&device, MAX_LIGHTS);
        let ready_buf = device.create_buffer(&wgpu::BufferDescriptor { label: Some("chunk ready bits"), size: READY_WORDS as u64 * 4, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mb = MainBinds { ready_buf, bgl, shadow_smp, mats_buf, gi_smp, fine: fine_v, cocc: cocc_v, cemi: cemi_v };
        let shadow2_view = shadow_tex(&device, SHADOW2_SIZE);
        let bind = mb.make(&device, &globals, &shadow_view, &shadow2_view, &lights_buf, &gi, &lshadow);
        let shadow_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow"),
            layout: &bgl_shadow,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() }],
        });
        // the far cascade pass reads its own copy of the globals with `sun_vp` swapped for `sun_vp2`
        let globals2 = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals far shadow"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shadow2_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow far"),
            layout: &bgl_shadow,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals2.as_entire_binding() }],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("voxel"),
            source: wgpu::ShaderSource::Wgsl(concat!(include_str!("voxel.wgsl"), "\n", include_str!("fluid.wgsl"), "\n", include_str!("smoke.wgsl")).into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("main"), bind_group_layouts: &[&mb.bgl], push_constant_ranges: &[] });
        let layout_shadow =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("shadow"), bind_group_layouts: &[&bgl_shadow], push_constant_ranges: &[] });

        // lit geometry in packed vertices (`mesh::GpuVertex`); water surfaces carry data in full ones (`vlayout_full`)
        let vattrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm16x4, 2 => Unorm8x4];
        let vattrs_full = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 9 => Float32];
        let iattrs = wgpu::vertex_attr_array![3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4];
        let sattrs = wgpu::vertex_attr_array![3 => Float32x4, 4 => Float32x4];
        let vlayout = wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<mesh::GpuVertex>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &vattrs };
        let vlayout_full = wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<Vertex>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &vattrs_full };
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
        // the camera's depth is reversed (1 near, 0 far): nearer is greater
        use wgpu::CompareFunction::{Always, Greater};
        let alpha = Some(wgpu::BlendState::ALPHA_BLENDING);
        let lit = make("vs_main", "fs_main", false, None, true, Greater, None);
        // big-world sky: a full-screen triangle at the far plane, drawn after the opaque scene where nothing was
        let sky = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sky"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: "vs_sky", compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: "fs_sky",
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: false, depth_compare: wgpu::CompareFunction::GreaterEqual, stencil: Default::default(), bias: Default::default() }),
            multisample: wgpu::MultisampleState { count: MSAA, ..Default::default() },
            multiview: None,
            cache: None,
        });
        let add = make("vs_main", "fs_add", false, Some(additive), false, Greater, None);
        let p_puff = make("vs_puff", "fs_puff", true, alpha, false, wgpu::CompareFunction::GreaterEqual, None);
        let p_fall = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fall"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: "vs_fall", compilation_options: Default::default(), buffers: &[vlayout_full.clone()] },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: "fs_fall",
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: alpha, write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: false, depth_compare: wgpu::CompareFunction::GreaterEqual, stencil: Default::default(), bias: Default::default() }),
            multisample: wgpu::MultisampleState { count: MSAA, ..Default::default() },
            multiview: None,
            cache: None,
        });
        let p_flame = make("vs_flame", "fs_flame", true, Some(additive), false, wgpu::CompareFunction::GreaterEqual, None);
        let flat = make("vs_main", "fs_flat", false, alpha, false, Always, None);
        let tint = make("vs_main", "fs_flat", false, alpha, false, wgpu::CompareFunction::GreaterEqual, None);
        let decal = make("vs_decal", "fs_decal", false, alpha, false, wgpu::CompareFunction::GreaterEqual, None);
        // screen-space water
        let post_shared = PostShared::new(&device);
        let layout_post = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post"),
            bind_group_layouts: &[&mb.bgl, &post_shared.bgl],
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
        let p_wdepth = make_post("vs_wsphere", "fs_wdepth", true, F::Rg32Float, None, ds(true, Greater), 1);
        let p_wthick = make_post("vs_wsphere", "fs_wthick", true, F::Rg16Float, Some(additive), None, 1);
        // liquid surfaces (columns, open water) into the same two buffers as the particles
        let make_surf = |fs: &str, fmt: wgpu::TextureFormat, blend: Option<wgpu::BlendState>, depth: Option<wgpu::DepthStencilState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&layout_post),
                vertex: wgpu::VertexState { module: &shader, entry_point: "vs_wsurf", compilation_options: Default::default(), buffers: &[vlayout_full.clone()] },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: fs,
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: fmt, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: depth,
                multisample: wgpu::MultisampleState { count: 1, ..Default::default() },
                multiview: None,
                cache: None,
            })
        };
        let p_csdepth = make_surf("fs_wsdepth", F::Rg32Float, None, ds(true, Greater));
        // (the thickest of the sheets over a pixel: a lake and a flood over it are one water)
        let most = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Max };
        let p_csthick = make_surf("fs_wsthick", F::Rg16Float, Some(wgpu::BlendState { color: most, alpha: most }), None);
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
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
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
        let cloud_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("clouds"),
            size: std::mem::size_of::<CloudsU>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let smoke_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("smoke"),
            layout: &bgl_smoke,
            entries: &[
                wgpu::BindGroupEntry { binding: 3, resource: cloud_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&smoke_vol.view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&smoke_smp) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&smoke_vol.tint_view) },
            ],
        });
        let layout_smoke = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("smoke"),
            bind_group_layouts: &[&mb.bgl, &post_shared.bgl, &bgl_smoke],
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
        // glass: after the opaque scene is resolved (it samples it), premultiplied, depth-tested, no depth write
        let glass = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glass"),
            layout: Some(&layout_post),
            vertex: wgpu::VertexState { module: &shader, entry_point: "vs_main", compilation_options: Default::default(), buffers: &[vlayout.clone(), ilayout.clone()] },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: "fs_glass",
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(premul), write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
            depth_stencil: ds(false, Greater),
            multisample: wgpu::MultisampleState { count: MSAA, ..Default::default() },
            multiview: None,
            cache: None,
        });
        // glass layers: the nearest glass's depth (no MSAA), and the panes behind it (MSAA, over the opaque scene)
        let glass_z = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glass z"),
            layout: Some(&layout_post),
            vertex: wgpu::VertexState { module: &shader, entry_point: "vs_main", compilation_options: Default::default(), buffers: &[vlayout.clone(), ilayout.clone()] },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: "fs_glass_z",
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::R32Float, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
            depth_stencil: ds(true, Greater),
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        let glass_back = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glass back"),
            layout: Some(&layout_post),
            vertex: wgpu::VertexState { module: &shader, entry_point: "vs_main", compilation_options: Default::default(), buffers: &[vlayout.clone(), ilayout.clone()] },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: "fs_glass_back",
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(premul), write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
            depth_stencil: ds(false, Greater),
            multisample: wgpu::MultisampleState { count: MSAA, ..Default::default() },
            multiview: None,
            cache: None,
        });
        let p_wcomp = make_post("vs_full", "fs_wcomp", false, format, alpha, ds(true, wgpu::CompareFunction::GreaterEqual), MSAA);
        let shadow = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow"),
            layout: Some(&layout_shadow),
            vertex: wgpu::VertexState { module: &shader, entry_point: "vs_shadow", compilation_options: Default::default(), buffers: &[vlayout.clone(), ilayout.clone()] },
            fragment: None,
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::Less,
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 1.5, clamp: 0.0 },
            }),
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });

        // GI: the probe tracer shares voxel.wgsl's globals and helpers
        let mut gi = gi;
        let gi_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gi"),
            source: wgpu::ShaderSource::Wgsl(concat!(include_str!("voxel.wgsl"), "\n", include_str!("gi.wgsl")).into()),
        });
        let gi_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("gi"), bind_group_layouts: &[&mb.bgl, &gi.bgl], push_constant_ranges: &[] });
        gi.set_pipeline(device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("gi"),
            layout: Some(&gi_layout),
            module: &gi_shader,
            entry_point: "cs_gi",
            compilation_options: Default::default(),
            cache: None,
        }));

        // light shadow grids: traced through the fine occupancy with voxel.wgsl's helpers
        let mut lshadow = lshadow;
        let lsh_cs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("light shadows"),
            source: wgpu::ShaderSource::Wgsl(concat!(include_str!("voxel.wgsl"), "
", include_str!("lshadow.wgsl")).into()),
        });
        let lsh_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("light shadows"), bind_group_layouts: &[&mb.bgl, lshadow.bgl()], push_constant_ranges: &[] });
        lshadow.set_pipeline(device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("light shadows"),
            layout: Some(&lsh_layout),
            module: &lsh_cs,
            entry_point: "cs_lvis",
            compilation_options: Default::default(),
            cache: None,
        }));

        // fog volumes: in-scatter compute (voxel.wgsl globals) and the screen march (after fluid.wgsl's helpers)
        let mut fog = fog;
        let fog_cs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fog cs"),
            source: wgpu::ShaderSource::Wgsl(concat!(include_str!("voxel.wgsl"), "
", include_str!("fog_cs.wgsl")).into()),
        });
        let fog_cs_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("fog cs"), bind_group_layouts: &[&mb.bgl, &fog.bgl_cs], push_constant_ranges: &[] });
        fog.set_pipeline(device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("fog"),
            layout: Some(&fog_cs_layout),
            module: &fog_cs,
            entry_point: "cs_fog",
            compilation_options: Default::default(),
            cache: None,
        }));
        check_shader_dims();
        let fog_fs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fog"),
            source: wgpu::ShaderSource::Wgsl(concat!(include_str!("voxel.wgsl"), "
", include_str!("fluid.wgsl"), "
", include_str!("fog.wgsl")).into()),
        });
        let fog_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("fog"), bind_group_layouts: &[&mb.bgl, &post_shared.bgl, &fog.bgl_fs], push_constant_ranges: &[] });
        let p_fog = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fog"),
            layout: Some(&fog_layout),
            vertex: wgpu::VertexState { module: &fog_fs, entry_point: "vs_full", compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: &fog_fs,
                entry_point: "fs_fog",
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(premul), write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: ds(false, wgpu::CompareFunction::Always),
            multisample: wgpu::MultisampleState { count: MSAA, ..Default::default() },
            multiview: None,
            cache: None,
        });

        let upload = |m: &MeshData| -> GpuMesh {
            GpuMesh {
                vbuf: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&mesh::pack(&m.verts)), usage: wgpu::BufferUsages::VERTEX }),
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
                    Prim::Rock => mesh::rock(),
                    Prim::Heap(i) => mesh::heap(*i as u32 % smokesteel_core::rubble::SHAPES, smokesteel_core::rubble::RUBBLE[*i as usize / smokesteel_core::rubble::SHAPES as usize]),
                    Prim::Plant(i) => crate::plants::build(*i as usize),
                })
            })
            .collect();
        let vms: Vec<GpuMesh> = crate::toolmodels::build(true).iter().map(&upload).collect();
        let vms_item: Vec<GpuMesh> = crate::toolmodels::build(false).iter().map(&upload).collect();
        let vm_hand = upload(&crate::toolmodels::hand());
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
        let postfx = crate::post::PostFx::new(&device, surf_format, w, h);
        let ts = device.features().contains(wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);
        let gpu_timer = ts.then(|| GpuTimer::new(&device, &queue));
        let mut r = Renderer {
            chunks: (0..(CX * CY * CZ) as usize).map(|_| GpuChunk::default()).collect(),
            far: None,
            win_origin: None,
            frame_no: 0,
            chunk_off: vec![[0; 3]; (CX * CY * CZ) as usize],
            pending: Vec::new(),
            ready: vec![0; READY_WORDS],
            ready_dirty: true,
            far_anchor: None,
            far_job: None,
            lake: None,
            pools: None,
            pools_at: (0.0, 0),
            col_meshes: std::collections::HashMap::new(),
            col_shown: std::collections::HashMap::new(),
            col_shown_t: None,
            col_ease: std::collections::HashSet::new(),
            col_built: std::collections::HashMap::new(),
            near_hold: Vec::new(),
            p_csdepth,
            p_csthick,
            far_done: None,
            lod: None,
            lod_mesh: std::collections::HashMap::new(),
            standins: None,
            standin_mesh: std::collections::HashMap::new(),
            occ: Default::default(),
            lod_born: std::collections::HashMap::new(),
            lod_old: std::collections::HashMap::new(),
            lod_todo: Vec::new(),
            lod_lv: std::collections::HashMap::new(),
                    standin_off: std::collections::HashSet::new(),
            slice_mesh: Default::default(),
            slice_old: Default::default(),
            slice_todo: Vec::new(),
            standin_todo: Vec::new(),
            near: None,
            near_mesh: std::collections::HashMap::new(),
            near_todo: Vec::new(),
            heap_cut: HashMap::new(),
            heap_wait: Vec::new(),
            piece_hold: Vec::new(),
            near_on: std::collections::HashMap::new(),
            near_off: std::collections::HashMap::new(),
            ground: None,
            ground_mesh: std::collections::HashMap::new(),
            pool: crate::arena::Arena::new("mesh pool", std::mem::size_of::<mesh::GpuVertex>() as u64),
            multi_draw,
            indirect_buf: device.create_buffer(&wgpu::BufferDescriptor { label: Some("indirect"), size: 4096 * 20, usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }),
            indirect_cap: 4096,
            ground_todo: Vec::new(),
            far_tops: Default::default(),
            tops_todo: Vec::new(),
            tops_job: None,
            tops_near_only: false,
            far_force: false,
            bodies: HashMap::new(),
            body_groups: HashMap::new(),
            parts: HashMap::new(),
            hinges: HashMap::new(),
            prims,
            quad,
            device,
            queue,
            format: surf_format,
            width: w.max(1),
            height: h.max(1),
            adapter_name,
            adapter_info,
            adapter_kind,
            share: 1.0,
            auto_share: None,
            scene_size: (w.max(1), h.max(1)),
            limits: crate::budget::limits(crate::settings::HIGH),
            window: None,
            surface: None,
            target: None,
            post,
            postfx,
            fumes: true,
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
            lights_buf,
            gi,
            shadow_bind,
            shadow2_view,
            shadow2_bind,
            globals2,
            lit,
            sky,
            big_sky: false,
            glass,
            glass_z,
            glass_back,
            add,
            p_puff,
            p_fall,
            falls: None,
            cascades: Default::default(),
            cascade: None,
            col_ground: Default::default(),
            p_flame,
            tmp_flames: Vec::new(),
            flat,
            tint,
            debug: Vec::new(),
            decal,
            p_smoke,
            p_fog,
            fog,
            lshadow,
            p_smoke_half,
            p_smoke_up,
            smoke_half: true,
            smoke_vol,
            smoke_bind,
            cloud_buf,
            shadow,
            inst_buf,
            inst_cap,
            precip: (0.0, [0.0; 3], 0.0),
            sprite_buf,
            sprite_cap,
            vms,
            vms_item,
            vm_hand,
            hide_tool: false,
            veg_cache: ((u64::MAX, 0, 0), Vec::new(), Vec::new()),
            veg_dirty: true,
            flicker: Flicker(0x9e3779b9),
            shadows: true,
            count_kinds: false,
            draw_kinds: String::new(),
            reflections: 2,
            fog_quality: 1,
            shadow_res: SHADOW_SIZE,
            mb,
            vsync: true,
            stats: RenderStats::default(),
            gpu_timer: None,
            submit_t: None,
            tmp_mats: Vec::new(),
            tmp_sprites: Vec::new(),
            tmp_props: Vec::new(),
            tmp_dots: Vec::new(),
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
        self.size_scene();
    }

    /// Make the scene's targets for the window and the share in use (the HUD draws on the window itself).
    fn size_scene(&mut self) {
        let px = |v: u32| ((v as f32 * self.share).round() as u32).max(1);
        let (w, h) = (px(self.width), px(self.height));
        self.scene_size = (w, h);
        self.post = Post::new(&self.device, &self.post_shared, w, h, crate::post::HDR);
        self.postfx.resize(&self.device, w, h, self.share < 1.0);
    }

    /// Draw the scene at `share` of the window's width and height (`budget::AUTO`: stepped by the GPU's time).
    pub fn set_render_share(&mut self, share: f32) {
        if share == crate::budget::AUTO {
            self.auto_share.get_or_insert_with(Default::default);
        } else {
            self.auto_share = None;
            self.use_share(share.clamp(0.25, 1.0));
        }
    }

    fn use_share(&mut self, share: f32) {
        if share != self.share {
            self.share = share;
            self.size_scene();
        }
    }

    /// The share in use, whether it is stepped, and the scene's size in pixels.
    pub fn render_share(&self) -> (f32, bool, (u32, u32)) {
        (self.share, self.auto_share.is_some(), self.scene_size)
    }

    /// Resize the sun's shadow map (pixels per side) and rebuild what samples it.
    pub fn set_shadow_res(&mut self, n: u32) {
        let n = n.clamp(512, 8192);
        if n == self.shadow_res {
            return;
        }
        self.shadow_res = n;
        self.shadow_view = shadow_tex(&self.device, n);
        self.bind = self.mb.make(&self.device, &self.globals, &self.shadow_view, &self.shadow2_view, &self.lights_buf, &self.gi, &self.lshadow);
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
            vbuf: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&m.gpu_verts()), usage: wgpu::BufferUsages::VERTEX }),
            ibuf: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&m.idx), usage: wgpu::BufferUsages::INDEX }),
            count: m.idx.len() as u32,
        })
    }

    /// `upload` into the shared pool (ground tiles, far LOD clusters).
    fn upload_pool(&mut self, m: &MeshData) -> Option<PoolMesh> {
        if m.idx.is_empty() {
            return None;
        }
        let v = m.gpu_verts();
        let slot = self.pool.put(&self.device, &self.queue, bytemuck::cast_slice(&v), &m.idx)?;
        Some(PoolMesh { slot, count: m.idx.len() as u32 })
    }

    /// `upload` keeping full vertices: water surfaces (`vs_wsurf` reads their fields as data).
    fn upload_full(&self, m: &MeshData) -> Option<GpuMesh> {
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
            self.chunk_off[cm.chunk] = [0; 3];
            self.ready[cm.chunk >> 5] |= 1 << (cm.chunk & 31);
            self.ready_dirty = true;
        }
    }

    /// Big world: the window moved by `d` cells (whole chunks; a jump moves past the window and everything is new).
    /// Nothing here waits: chunk meshes move to their new index with an offset, GI and occupancy shift on the GPU,
    /// the new chunks are meshed over the next frames (`stream_step`), meshes that left stay on screen and the old far
    /// mesh stays (moved) until the new one, built on a worker, can replace them without a gap.
    /// The view volume's corner (global cells; the test room's is 0).
    fn vo(&self) -> (i32, i32, i32) {
        self.win_origin.unwrap_or((0, 0, 0))
    }
    /// The same in metres.
    fn vo_m(&self) -> smokesteel_core::math::V3 {
        let o = self.vo();
        smokesteel_core::math::v3(o.0 as f32 * VS, o.1 as f32 * VS, o.2 as f32 * VS)
    }
    /// Put the view volume's corner at `o` (every volume reads the world from there).
    fn set_view(&mut self, o: (i32, i32, i32)) {
        self.win_origin = Some(o);
        self.gi.o = o;
        self.fog.o = o;
        self.lshadow.o = o;
        if self.stats.view != o {
            self.stats.view_moves += 1;
        }
        self.stats.view = o;
    }
    /// World chunk ids → the view-volume chunk indices of those inside it.
    fn to_view(&self, list: &[usize]) -> Vec<usize> {
        let cs = smokesteel_core::world::CS;
        let o = self.vo();
        let (ox, oy, oz) = (o.0.div_euclid(cs), o.1.div_euclid(cs), o.2.div_euclid(cs));
        list.iter()
            .filter_map(|&ci| {
                let (x, y, z) = smokesteel_core::world::chunk_xyz(ci);
                let (x, y, z) = (x - ox, y - oy, z - oz);
                (x >= 0 && y >= 0 && z >= 0 && x < CX && y < CY && z < CZ).then(|| smokesteel_core::world::chunk_index(x, y, z))
            })
            .collect()
    }

    fn shift_world(&mut self, game: &mut Game, d: (i32, i32, i32)) {
        let t = std::time::Instant::now();
        let cs = smokesteel_core::world::CS;
        let dc = [d.0 / cs, d.1 / cs, d.2 / cs];
        let dims = [CX, CY, CZ];
        let n = (CX * CY * CZ) as usize;
        let coords = |i: usize| {
            let i = i as i32;
            [i % CX, i / (CX * CZ), (i / CX) % CZ]
        };
        let inside = |c: [i32; 3]| (0..3).all(|a| c[a] >= 0 && c[a] < dims[a]);
        let old_ready = std::mem::replace(&mut self.ready, vec![0; READY_WORDS]);
        self.ready_dirty = true;
        let mut old: Vec<GpuChunk> = std::mem::take(&mut self.chunks);
        let old_off = std::mem::take(&mut self.chunk_off);
        self.chunks = (0..n).map(|_| GpuChunk::default()).collect();
        self.chunk_off = vec![[0; 3]; n];
        let csm = cs as f32 * VS;
        for si in 0..n {
            let c = coords(si);
            let to = [c[0] - dc[0], c[1] - dc[1], c[2] - dc[2]];
            let o = old_off[si];
            let off = [o[0] - d.0, o[1] - d.1, o[2] - d.2];
            let gc = std::mem::take(&mut old[si]);
            // what leaves the window is dropped: the far terrain shows there at once
            if inside(to) {
                let ni = smokesteel_core::world::chunk_index(to[0], to[1], to[2]);
                self.chunks[ni] = gc;
                self.chunk_off[ni] = off;
                if old_ready[si >> 5] >> (si & 31) & 1 != 0 {
                    self.ready[ni >> 5] |= 1 << (ni & 31);
                }
            }
        }
        // chunks still waiting from an earlier move follow their cells; the world's list adds the new slab, the seam
        // and anything edited this step
        let mut pend: Vec<usize> = std::mem::take(&mut self.pending)
            .into_iter()
            .filter_map(|ci| {
                let c = coords(ci);
                let to = [c[0] - dc[0], c[1] - dc[1], c[2] - dc[2]];
                inside(to).then(|| smokesteel_core::world::chunk_index(to[0], to[1], to[2]))
            })
            .collect();
        // the volume's new cells: every chunk whose cells were outside it before
        for ni in 0..n {
            let c = coords(ni);
            if !inside([c[0] + dc[0], c[1] + dc[1], c[2] + dc[2]]) {
                pend.push(ni);
            }
        }
        let _ = &game;
        pend.sort_unstable();
        pend.dedup();
        // nearest first
        let cam = game.pl.p;
        let dist = |ci: usize| {
            let c = coords(ci);
            let m = Vec3::new(c[0] as f32 + 0.5, c[1] as f32 + 0.5, c[2] as f32 + 0.5) * csm;
            (m.x - cam.x).powi(2) + (m.y - cam.y).powi(2) * 4.0 + (m.z - cam.z).powi(2)
        };
        pend.sort_by(|&a, &b| dist(a).total_cmp(&dist(b)));
        self.pending = pend;
        self.gi.shift(d);
        self.fog.shift(d);
        let all: Vec<usize> = (0..n).collect();
        self.lshadow.chunks_changed(&all);
        self.stats.load_ms = [t.elapsed().as_secs_f32() * 1e3, 0.0, 0.0];
    }

    /// One frame of streaming after a move: mesh pending chunks nearest first within a time budget (with their GI
    /// summaries and occupancy), and keep the far terrain anchored near the window.
    fn stream_step(&mut self, game: &Game) {
        // far terrain: rebuilt on a worker for a new anchor once the window has moved far enough from the old one
        if let Some(os) = game.outskirts.as_ref() {
            let o = self.vo();
            let away = self.far_anchor.map_or(f32::MAX, |a| ((a.0 - o.0) as f32).hypot((a.2 - o.2) as f32) * VS + ((a.1 - o.1) as f32 * VS).abs());
            if self.far_job.is_none() && self.far_done.is_none() && (away > crate::far::REANCHOR || (self.far_force && (self.tops_todo.is_empty() || self.tops_near_only))) {
                self.far_force = false;
                let terrain = os.store.terrain.clone();
                let tops = self.far_tops.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::Builder::new()
                    .name("smokesteel-far".into())
                    .spawn(move || {
                        smokesteel_core::pool::behind();
                        let _ = tx.send(crate::far::build_at(&terrain, o, false, &tops));
                    })
                    .expect("spawn far worker");
                self.far_job = Some((o, rx));
            }
        }
        if let Some((o, rx)) = &self.far_job {
            if let Ok(m) = rx.try_recv() {
                self.far_done = Some((*o, m));
                self.far_job = None;
            }
        }
        if !self.pending.is_empty() {
            const BUDGET_MS: f32 = 3.0;
            const BATCH: usize = 8;
            let t = std::time::Instant::now();
            let mut done = 0;
            while !self.pending.is_empty() && t.elapsed().as_secs_f32() * 1e3 < BUDGET_MS {
                let k = BATCH.min(self.pending.len());
                let batch: Vec<usize> = self.pending.drain(..k).collect();
                if game.outskirts.is_none() {
                    let meshes = mesh::mesh_chunks(&game.world, &batch);
                    self.set_chunks(&meshes);
                }
                self.gi.chunks_changed(&self.queue, &game.world, &batch);
                self.fog.chunks_changed(&self.queue, &game.world, &batch);
                self.lshadow.chunks_changed(&batch);
                done += batch.len();
            }
            self.stats.chunks_remeshed += done as u32;
            self.stats.load_ms[1] = t.elapsed().as_secs_f32() * 1e3;
        }
        if let (Some((a, (m, lake))), Some(_)) = (self.far_done.take(), game.outskirts.as_ref()) {
            let t = std::time::Instant::now();
            self.far = self.upload(&m);
            self.lake = self.upload_full(&lake);
            self.far_anchor = Some(a);
            self.stats.load_ms[2] = t.elapsed().as_secs_f32() * 1e3;
        }
    }


    /// Use the memory limits of a preset; what is over them gives way over the next frames.
    pub fn set_limits(&mut self, limits: crate::budget::Limits) {
        use crate::budget::{FAR_DETAIL, FAR_LEAST_M, FAR_MB, FAR_MOST_M, NEAR_CHUNKS, NEAR_MB};
        self.limits = limits;
        if let Some(n) = &mut self.near {
            (n.max_mb, n.max_chunks) = (limits[NEAR_MB], limits[NEAR_CHUNKS] as usize);
        }
        if let Some(l) = &mut self.lod {
            if l.detail != limits[FAR_DETAIL] {
                l.rescan();
            }
            (l.max_mb, l.tall_min, l.tall_most, l.detail) = (limits[FAR_MB], limits[FAR_LEAST_M], limits[FAR_MOST_M], limits[FAR_DETAIL]);
            l.tall_m = l.tall_m.min(l.tall_most);
        }
    }

    /// What the renderer holds (name, MB): the GPU's parts first, then what is inside the mesh pools (part of their
    /// row, marked `in pools`) and the main-memory copies.
    pub fn mem_rows(&self) -> Vec<(&'static str, f64)> {
        let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
        let cpu = |m: &MeshData| (m.verts.len() * std::mem::size_of::<mesh::Vertex>() + m.packed.len() * std::mem::size_of::<mesh::GpuVertex>() + m.idx.len() * 4) as u64;
        let gpu = |m: &GpuMesh| m.vbuf.size() + m.ibuf.size();
        let gpu2 = |m: &(Option<GpuMesh>, Option<GpuMesh>)| m.0.as_ref().map_or(0, gpu) + m.1.as_ref().map_or(0, gpu);
        let vs = std::mem::size_of::<mesh::GpuVertex>() as u64;
        let own = |m: &PoolMesh| m.slot.bytes(vs);
        let (_, used, held) = self.pool.report();
        let (w, h) = (self.width as u64, self.height as u64);
        vec![
            ("scene targets", mb(self.post.bytes + self.postfx.bytes())),
            ("window image", mb(w * h * 4)),
            ("shadow maps", mb((self.shadow_res as u64).pow(2) * 4 + (SHADOW2_SIZE as u64).pow(2) * 4)),
            ("light, fog and smoke volumes", mb(crate::gi::BYTES + crate::fog::BYTES + crate::lshadow::BYTES + crate::smoke_vol::BYTES)),
            ("mesh pools", held),
            ("window chunks", mb(self.chunks.iter().map(|c| c.opaque.as_ref().map_or(0, gpu) + c.glass.as_ref().map_or(0, gpu) + c.bed.as_ref().map_or(0, gpu)).sum())),
            ("pieces", mb(self.bodies.values().map(|b| b.opaque.as_ref().map_or(0, gpu) + b.glass.as_ref().map_or(0, gpu) + b.pages.iter().map(gpu2).sum::<u64>()).sum())),
            ("far land and lakes", mb(self.far.iter().chain(self.lake.iter()).map(gpu).sum())),
            ("in pools: near", mb(self.near_mesh.values().flat_map(|m| [&m.0, &m.1]).flatten().map(own).sum())),
            ("in pools: far", mb(self.lod_mesh.values().map(own).sum::<u64>() + self.lod_old.values().map(|m| own(&m.0)).sum::<u64>() + self.slice_mesh.values().chain(self.slice_old.values()).map(|m| own(&m.mesh)).sum::<u64>())),
            ("in pools: stand-ins", mb(self.standin_mesh.values().map(|m| own(&m.0)).sum())),
            ("in pools: ground", mb(self.ground_mesh.values().map(|m| own(&m.0)).sum())),
            ("in pools: free", held - used),
            ("cpu: piece groups", mb(self.body_groups.values().flat_map(|e| e.mesh.iter()).map(|m| cpu(&m.0) + cpu(&m.1)).sum())),
        ]
    }

    /// The same as counts: pools, meshes and reaches.
    pub fn mem_report(&self) -> String {
        format!(
            "pools {} · near {} chunks, reach {:.0} m · far {} clusters, {} slices, tall to {:.0} m · stand-ins {} ({} to build) · ground {}",
            self.pool.report().0,
            self.near_mesh.len(),
            self.near.as_ref().map_or(0.0, |n| n.reach),
            self.lod_mesh.len(),
            self.slice_mesh.len(),
            self.lod.as_ref().map_or(0.0, |l| l.tall_m),
            self.standin_mesh.len(),
            self.standins.as_ref().map_or(0, |s| s.pending()),
            self.ground_mesh.len()
        )
    }

    /// Far LOD clusters drawn, and finished meshes waiting to upload.
    pub fn far_load(&self) -> (usize, f32) {
        self.lod.as_ref().map_or((0, 0.0), |l| (l.seg_pending() + self.lod_todo.len() + self.slice_todo.len(), l.used_mb))
    }
    pub fn lod_counts(&self) -> (usize, usize) {
        (self.lod_mesh.len(), self.lod_todo.len())
    }
    /// Far LOD clusters still fading in, and old meshes fading out.
    pub fn lod_fading(&self) -> (usize, usize) {
        let now = std::time::Instant::now();
        (self.lod_born.values().filter(|t| (now - **t).as_secs_f32() < LOD_FADE).count(), self.lod_old.len())
    }

    /// Ground tiles: feed the quadtree, upload finished tiles within a small budget, free dropped ones.
    fn ground_step(&mut self, game: &Game) {
        let Some(os) = game.outskirts.as_ref() else { return };
        let g = self.ground.get_or_insert_with(|| crate::ground::Ground::new(os.store.terrain.clone()));
        if !os.store.saved.is_empty() {
            g.chunks_saved(&os.store.saved);
        }
        let cam = [game.cam_pos.x, game.cam_pos.y, game.cam_pos.z];
        let done = g.step(&game.world, &os.store.edited, self.win_origin.unwrap_or((0, 0, 0)), cam);
        for k in std::mem::take(&mut g.dropped) {
            self.ground_mesh.remove(&k);
        }
        self.ground_todo.extend(done);
        // oldest (and within a batch nearest) first: a tile waiting here keeps the one it replaces drawn
        let t = std::time::Instant::now();
        let mut n = 0;
        let mut up = Vec::new();
        let mut todo = std::mem::take(&mut self.ground_todo);
        while n < todo.len() {
            let b = &todo[n];
            n += 1;
            match self.upload_pool(&b.mesh) {
                Some(m) => {
                    self.ground_mesh.insert(b.key, (m, b.y));
                }
                None => {
                    self.ground_mesh.remove(&b.key);
                }
            }
            up.push((b.key, b.y));
            if t.elapsed().as_secs_f32() * 1e3 > 2.0 {
                break;
            }
        }
        todo.drain(..n);
        self.ground_todo = todo;
        if let Some(g) = self.ground.as_mut() {
            g.uploaded(&up);
            for k in std::mem::take(&mut g.dropped) {
                self.ground_mesh.remove(&k);
            }
        }
    }

    /// Ground tiles drawn and waiting to upload.
    pub fn ground_counts(&self) -> (usize, usize) {
        (self.ground_mesh.len(), self.ground_todo.len())
    }

    /// Far LOD: feed the worker, upload what it finished within a small budget.
    fn lod_step(&mut self, game: &mut Game) {
        self.lod_step_inner(game);
        // stand-ins that arrived, uploaded (a few a frame)
        let t = std::time::Instant::now();
        while let Some(b) = self.standin_todo.pop() {
            // a rebuild replaces every segment of the structure
            self.standin_mesh.retain(|k, _| k.0 != b.key);
            for (i, mut seg) in b.segs.into_iter().enumerate() {
                if let Some(m) = self.upload_pool(&seg.mesh) {
                    seg.mesh = Default::default();
                    self.standin_mesh.insert((b.key, i as u16), (m, seg));
                }
            }
            if t.elapsed().as_secs_f32() * 1e3 > 1.0 {
                break;
            }
        }
    }

    fn lod_step_inner(&mut self, game: &mut Game) {
        let Some(os) = game.outskirts.as_mut() else { return };
        let lod = self.lod.get_or_insert_with(|| crate::lod::Lod::new(os.store.terrain.clone(), &self.limits));
        let cam = [game.cam_pos.x, game.cam_pos.y, game.cam_pos.z];
        // edited store chunks: their occupancy is stale
        self.occ.forget(&os.store.saved);
        // edited store columns: rescan their ground surface for the far terrain (a little each frame)
        for k in &os.store.saved {
            if !self.tops_todo.contains(&(k.0, k.2)) {
                self.tops_todo.push((k.0, k.2));
            }
        }
        let _tp = smokesteel_core::bodies::Tdbg::new("lod_tops");
        if let Some(Ok(v)) = self.tops_job.as_ref().map(|j| j.try_recv()) {
            self.tops_job = None;
            for (c, v) in v {
                if v.iter().any(|e| !e.0.is_nan()) || self.far_tops.contains_key(&c) {
                    self.far_tops.insert(c, v);
                    self.far_force = true;
                }
            }
        }
        if !self.tops_todo.is_empty() {
            // columns near the camera wait: there the near meshes and ground tiles hide the far terrain, and a
            // rescan through a burning house cost 2-9 ms a frame (each column walks its cells down to the ground)
            // far ones a batch at a time, rescanned on a thread: one rescan walks a whole column chunk
            // down through the store cell by cell (20-40 ms after a crater: the meteor-shower spikes)
            let g = os.to_global(game.cam_pos);
            let span = smokesteel_core::store::SC as f32 * VS;
            let mut keep = Vec::new();
            let mut batch = Vec::new();
            let mut near_n = 0;
            // (one batch at a time, on its own thread: rescanning the foot of a shot-up tower took 15 ms a frame)
            let busy = self.tops_job.is_some();
            while let Some(c) = self.tops_todo.pop() {
                let (dx, dz) = ((c.0 as f32 + 0.5) * span - g.x, (c.1 as f32 + 0.5) * span - g.z);
                let near = dx * dx + dz * dz < TOPS_NEAR_M * TOPS_NEAR_M;
                if near || busy || batch.len() >= TOPS_PER_FRAME {
                    near_n += near as usize;
                    keep.push(c);
                    continue;
                }
                batch.push(c);
            }
            self.tops_near_only = near_n == keep.len();
            if !batch.is_empty() {
                let edited = os.store.edited.iter().filter(|(k, _)| batch.contains(&(k.0, k.2))).map(|(k, c)| (*k, c.clone())).collect();
                let store = smokesteel_core::store::Store { terrain: os.store.terrain.clone(), edited, saved: Vec::new(), marks: Default::default() };
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::Builder::new()
                    .name("smokesteel-tops".into())
                    .spawn(move || {
                        smokesteel_core::pool::behind();
                        let _ = tx.send(batch.into_iter().map(|c| (c, crate::far::column_tops(&store, c.0, c.1))).collect::<Vec<_>>());
                    })
                    .expect("tops worker");
                self.tops_job = Some(rx);
            }
            self.tops_todo = keep;
        }
        // the near mesher: what the store changed (edits far from the window too), then its own step
        let near = self.near.get_or_insert_with(|| crate::near::Near::new(os.store.terrain.clone(), &self.limits));
        // big-event scars (`terrain::Scar`): the generator changed over a whole area: everything built from it there
        // is rebuilt (near meshes, far LOD clusters, ground tiles, the far terrain)
        let _ta = smokesteel_core::bodies::Tdbg::new("lod_scars");
        let scars = std::mem::take(&mut game.scar_boxes);
        let rings = if scars.is_empty() { Vec::new() } else { os.store.terrain.scars() };
        // a footprint (global metres) wholly inside a levelled ring holds no more than stumps: its old meshes go at
        // once rather than standing until the rebuild lands
        let levelled = |x0: f32, z0: f32, x1: f32, z1: f32| rings.iter().any(|sc| [(x0, z0), (x1, z0), (x0, z1), (x1, z1)].iter().all(|&(x, z)| sc.dist(x, z) < sc.level_r));
        for (lo, hi) in scars {
            // (occupancy is cheap to make again: dropped whole)
            { let _t = smokesteel_core::bodies::Tdbg::new("sc_occ"); self.occ.clear(); }
            { let _t = smokesteel_core::bodies::Tdbg::new("sc_near"); near.region_changed(lo, hi); }
            { let _t = smokesteel_core::bodies::Tdbg::new("sc_lod"); lod.region_changed(lo, hi); }
            { let _t = smokesteel_core::bodies::Tdbg::new("sc_standin"); self.standins.get_or_insert_with(|| crate::standin::Standins::new(os.store.terrain.clone())).region_changed(lo, hi); }
            let cs = crate::lod::CLC as f32 * smokesteel_core::world::VS;
            let gone: Vec<crate::lod::CKey> = self.lod_mesh.keys().chain(self.lod_old.keys()).copied().filter(|c| levelled(c.0 as f32 * cs, c.2 as f32 * cs, (c.0 + 1) as f32 * cs, (c.2 + 1) as f32 * cs)).collect();
            for c in gone {
                self.lod_mesh.remove(&c);
                self.lod_old.remove(&c);
                self.lod_born.remove(&c);
                self.lod_lv.remove(&c);
            }
            let ks = smokesteel_core::store::SC as f32 * smokesteel_core::world::VS;
            near.dropped.retain(|k| {
                if levelled(k.0 as f32 * ks, k.2 as f32 * ks, (k.0 + 1) as f32 * ks, (k.2 + 1) as f32 * ks) {
                    self.near_mesh.remove(k);
                    false
                } else {
                    true
                }
            });
            if let Some(gr) = self.ground.as_mut() {
                let _t = smokesteel_core::bodies::Tdbg::new("sc_ground"); gr.region_changed([lo[0], lo[2]], [hi[0], hi[2]]);
            }
            self.far_force = true;
        }
        // rubble: a mound still growing is drawn as one mesh over the voxels; they are meshed again when it lies still
        let now = std::time::Instant::now();
        for (lo, hi) in std::mem::take(&mut game.heap_boxes) {
            match self.heap_wait.iter_mut().find(|w| (0..3).all(|k| w.0[k] < hi[k] && w.1[k] > lo[k])) {
                Some(w) => *w = ([0, 1, 2].map(|k| w.0[k].min(lo[k])), [0, 1, 2].map(|k| w.1[k].max(hi[k])), now, w.3),
                None => self.heap_wait.push((lo, hi, now, now)),
            }
        }
        if let Some(i) = self.heap_wait.iter().position(|w| w.2.elapsed().as_secs_f32() > 0.5 || w.3.elapsed().as_secs_f32() > 4.0) {
            let w = self.heap_wait.swap_remove(i);
            near.heap_changed(w.0, w.1);
        }
        drop(_tp);
        let _tn = smokesteel_core::bodies::Tdbg::new("lod_near");
        near.changed(&os.store.saved, true);
        if self.frame_no % 240 == 0 {
            self.pool.trim(&self.device);
        }
        let slots = self
            .near_mesh
            .values_mut()
            .flat_map(|m| [&mut m.0, &mut m.1])
            .flatten()
            .chain(self.lod_mesh.values_mut())
            .chain(self.lod_old.values_mut().map(|m| &mut m.0))
            .chain(self.ground_mesh.values_mut().map(|m| &mut m.0))
            .chain(self.standin_mesh.values_mut().map(|m| &mut m.0))
            .chain(self.slice_mesh.values_mut().chain(self.slice_old.values_mut()).map(|m| &mut m.mesh))
            .map(|m| &mut m.slot);
        self.pool.compact(&self.device, &self.queue, self.limits[crate::budget::SLACK_MB] as f64, slots);
        if self.frame_no % 15 == 0 {
            let vs = std::mem::size_of::<mesh::GpuVertex>() as u64;
            if self.near_mesh.len() > 100 {
                near.chunk_mb = self.near_mesh.values().flat_map(|m| [&m.0, &m.1]).flatten().map(|m| m.slot.bytes(vs)).sum::<u64>() as f32 / (1 << 20) as f32 / self.near_mesh.len() as f32;
            }
        }
        let done = near.step(&os.store, cam, (0, 0, 0));
        self.near_todo.extend(done);
        // a chunk the near mesher let go keeps its mesh until its cluster's far mesh is there (round 6: flying fast,
        // an edited cluster went from near to dropped before its far mesh was rebuilt: a hole for a moment)
        let now_h = std::time::Instant::now();
        let mut drop_now: Vec<smokesteel_core::store::Key> = Vec::new();
        for k in std::mem::take(&mut near.dropped) {
            self.near_hold.push((k, now_h));
        }
        let lod_ref = &*lod;
        self.near_hold.retain(|&(k, t)| {
            let c = crate::lod::cluster_of(k);
            let ready = !lod_ref.has_content(c) || self.lod_lv.contains_key(&c) || self.lod_old.contains_key(&c) || (now_h - t).as_secs_f32() > NEAR_HOLD_S;
            // back in the near reach: the near mesher makes it again, or nothing is left of that chunk (its old mesh
            // stayed for good: a charged wall stood whole up close until the player walked off and came back)
            if near.has(c) {
                let r = near.remakes(k);
                if r == Some(false) {
                    drop_now.push(k);
                }
                return r.is_none();
            }
            if ready {
                drop_now.push(k);
            }
            !ready
        });
        for k in drop_now {
            self.near_mesh.remove(&k);
        }
        drop(_ta);
        let vs = std::mem::size_of::<mesh::GpuVertex>() as u64;
        if self.frame_no % 15 == 0 {
            lod.used_mb = (self.lod_mesh.values().map(|m| m.slot.bytes(vs)).chain(self.slice_mesh.values().map(|m| m.mesh.slot.bytes(vs))).sum::<u64>() / (1 << 20)) as f32;
        }
        drop(_tn);
        let _tl = smokesteel_core::bodies::Tdbg::new("lod_step");
        lod.near.clear();
        lod.near.extend(self.near_on.keys());
        let done = lod.step(&mut os.store, cam, [game.cam_dir.x, game.cam_dir.y, game.cam_dir.z], game.heavy);
        for c in std::mem::take(&mut lod.dropped) {
            self.lod_mesh.remove(&c);
            self.lod_old.remove(&c);
            self.lod_born.remove(&c);
            self.lod_lv.remove(&c);
        }
        drop(_tl);
        let _ts = smokesteel_core::bodies::Tdbg::new("lod_standins");
        // stand-ins: built on their worker, uploaded as they come
        let sti = self.standins.get_or_insert_with(|| crate::standin::Standins::new(os.store.terrain.clone()));
        let (sb, sgone) = sti.step(&os.store.terrain, cam);
        if !sgone.is_empty() {
            self.standin_mesh.retain(|k, _| !sgone.contains(&k.0));
        }
        self.standin_todo.extend(sb);
        drop(_ts);
        let _tw = smokesteel_core::bodies::Tdbg::new("lod_slices");
        // slices as one mesh: a new one fades in over what it replaces; one that turned into clusters goes once those
        // are uploaded
        self.slice_todo.extend(std::mem::take(&mut lod.whole));
        let t = std::time::Instant::now();
        let mut wait = Vec::new();
        for (id, m) in std::mem::take(&mut self.slice_todo) {
            // (a slice without its damaged clusters waits for their own meshes)
            let coming = |lo: &[i32; 3], hi: &[i32; 3]| {
                let s = 4 * smokesteel_core::store::SC;
                self.lod_todo.iter().any(|b| [b.key.0, b.key.1, b.key.2].iter().enumerate().all(|(k, c)| c * s < hi[k] && (c + 1) * s > lo[k]))
            };
            let hold = self.slice_mesh.contains_key(&id) && m.as_ref().map_or(!self.lod_todo.is_empty(), |(_, lo, hi, _)| coming(lo, hi));
            if t.elapsed().as_secs_f32() * 1e3 > 1.0 || hold {
                wait.push((id, m));
                continue;
            }
            let new = match m {
                Some((at, lo, hi, m)) if !m.idx.is_empty() => {
                    let slot = self.pool.put(&self.device, &self.queue, bytemuck::cast_slice(&m.gpu_verts()), &m.idx);
                    slot.map(|slot| SliceMesh { mesh: PoolMesh { slot, count: m.idx.len() as u32 }, at, lo, hi, t })
                }
                _ => None,
            };
            let old = match new {
                Some(n) => self.slice_mesh.insert(id, n),
                None => self.slice_mesh.remove(&id),
            };
            if let Some(o) = old {
                self.slice_old.insert(id, SliceMesh { t, ..o });
            }
        }
        self.slice_todo = wait;
        drop(_tw);
        let _to = smokesteel_core::bodies::Tdbg::new("lod_ready");
        // stand-in segments near enough to be drawn as clusters: the stand-in stays until all of them are in (a tower
        // used to vanish and come back two floors at a time)
        if self.frame_no % 6 == 0 {
            for (&k, (_, seg)) in &self.standin_mesh {
                let d = crate::standin::dist_box(seg.lo, seg.hi, cam);
                if d > lod.tall_m {
                    self.standin_off.remove(&k);
                } else if !self.standin_off.contains(&k) {
                    let Some(&(lo, hi)) = sti.tall.get(&k.0) else { continue };
                    let (a, b) = ([0, 1, 2].map(|i| seg.lo[i].max(lo[i])), [0, 1, 2].map(|i| seg.hi[i].min(hi[i])));
                    let shown = |c: &crate::lod::CKey| self.lod_lv.contains_key(c) || self.near_on.contains_key(c);
                    if d < STANDIN_NEVER_M || self.slice_mesh.contains_key(&crate::segments::SegId(k.0, k.1)) || lod.box_ready(a, b, shown) {
                        self.standin_off.insert(k);
                    }
                }
            }
        }
        drop(_to);
        let _tu = smokesteel_core::bodies::Tdbg::new("lod_upload");
        // (popped from the back: the newest batch's nearest first)
        self.lod_todo.extend(done.into_iter().rev());
        let t = std::time::Instant::now();
        while let Some(b) = self.lod_todo.pop() {
            // a new level cross-fades with what was there (dithered, both drawn) instead of popping; a rebuild after
            // an edit at the same level just replaces it
            let now = std::time::Instant::now();
            let new = self.upload_pool(&b.mesh);
            let same = self.lod_lv.insert(b.key, b.level) == Some(b.level);
            if let Some(old) = self.lod_mesh.remove(&b.key) {
                if !same {
                    self.lod_old.insert(b.key, (old, now));
                }
            }
            if let Some(m) = new {
                self.lod_mesh.insert(b.key, m);
                if !same {
                    self.lod_born.insert(b.key, now);
                }
            } else {
                self.lod_born.remove(&b.key);
            }
            if t.elapsed().as_secs_f32() * 1e3 > 1.5 {
                break;
            }
        }
        drop(_tu);
        let _tk = smokesteel_core::bodies::Tdbg::new("lod_take");
        // near chunk meshes: all of an edit's at once (no half-updated wall), the rest within a budget
        let t = std::time::Instant::now();
        let mut held = Vec::new();
        let ks = smokesteel_core::store::SC as f32 * VS;
        while let Some(m) = self.near_todo.pop() {
            let lo = Vec3::new(m.key.0 as f32, m.key.1 as f32, m.key.2 as f32) * ks;
            let near_hold = self.piece_hold.iter().any(|&(c, r)| {
                let q = c.clamp(lo, lo + Vec3::splat(ks));
                q.distance_squared(c) <= r * r
            });
            if near_hold {
                held.push(m);
                continue;
            }
            self.near_take(m);
            if t.elapsed().as_secs_f32() * 1e3 > 3.0 {
                break;
            }
        }
        self.near_todo.extend(held);
        drop(_tk);
        let _th = smokesteel_core::bodies::Tdbg::new("lod_handover");
        self.near_handover();
    }

    /// A near chunk mesh in, over the one it replaces.
    fn near_take(&mut self, m: crate::near::NearMesh) {
        let mut up = |m: &MeshData| {
            let slot = self.pool.put_back(&self.device, &self.queue, bytemuck::cast_slice(&m.gpu_verts()), &m.idx)?;
            Some(PoolMesh { slot, count: m.idx.len() as u32 })
        };
        let (opaque, glass) = (up(&m.opaque), up(&m.glass));
        if opaque.is_none() && glass.is_none() {
            self.near_mesh.remove(&m.key);
        } else {
            self.near_mesh.insert(m.key, (opaque, glass));
        }
    }

    /// Per cluster: drawn near once every chunk of it is meshed and it is inside the near reach; the far mesh fades
    /// out under it (and back in when the camera leaves).
    fn near_handover(&mut self) {
        let Some(near) = self.near.as_ref() else { return };
        let now = std::time::Instant::now();
        let past = now - std::time::Duration::from_secs(1);
        let cls: Vec<crate::lod::CKey> = near.clusters().collect();
        for c in cls {
            let on = near.shown(c);
            if on && !self.near_on.contains_key(&c) {
                let t = if self.lod_mesh.contains_key(&c) { now } else { past };
                self.near_on.insert(c, t);
                self.near_off.remove(&c);
            } else if !on && self.near_on.contains_key(&c) {
                // no far mesh for it yet: keep drawing it near until there is one (never an empty cluster)
                if !self.lod_lv.contains_key(&c) && !self.lod_old.contains_key(&c) {
                    continue;
                }
                self.near_on.remove(&c);
                self.near_off.insert(c, now);
            }
        }
        // dropped by the near mesher: hand over once the far mesh is there (its near meshes are held till then)
        let held: std::collections::HashSet<crate::lod::CKey> = self.near_hold.iter().map(|&(k, _)| crate::lod::cluster_of(k)).collect();
        let gone: Vec<_> = self.near_on.keys().copied().filter(|c| !near.has(*c) && !held.contains(c)).collect();
        for c in gone {
            self.near_on.remove(&c);
        }
        self.near_off.retain(|_, t| (now - *t).as_secs_f32() < LOD_FADE);
    }

    /// Near chunk meshes uploaded.
    pub fn near_count(&self) -> usize {
        self.near_mesh.len()
    }

    /// Near mesher work left (meshes queued or uploading).
    /// The near reach (m), and chunks of closed rooms asleep and made.
    pub fn near_rooms(&self) -> (f32, usize, usize) {
        self.near.as_ref().map_or((0.0, 0, 0), |n| { let r = n.rooms(); (n.reach, r.0, r.1) })
    }
    pub fn near_pending(&self) -> usize {
        self.near.as_ref().map_or(0, |n| n.pending()) + self.near_todo.len()
    }

    /// Mesh everything once (start-up).
    pub fn load_world(&mut self, game: &mut Game) {
        let t = std::time::Instant::now();
        self.ready.iter_mut().for_each(|w| *w = 0);
        self.occ.clear();
        // the view volume where the player is (the test room's is the room)
        let vo = if game.outskirts.is_some() { smokesteel_core::outskirts::window_origin(game.pl.p) } else { (0, 0, 0) };
        self.set_view(vo);
        self.chunks.iter_mut().for_each(|c| *c = GpuChunk::default());
        if game.outskirts.is_none() {
            let meshes = mesh::mesh_all(&game.world);
            self.set_chunks(&meshes);
        }
        game.world.take_dirty();
        let t_mesh = t.elapsed();
        self.gi.load(&self.queue, &game.world);
        self.fog.load(&self.queue, &game.world);
        let all: Vec<usize> = (0..(CX * CY * CZ) as usize).collect();
        self.lshadow.chunks_changed(&all);
        let t_gi = t.elapsed();
        self.far_tops.clear();
        self.tops_job = None;
        self.tops_todo = game.outskirts.as_ref().map(|os| {
            let mut v: Vec<(i32, i32)> = os.store.edited.keys().map(|k| (k.0, k.2)).collect();
            v.sort();
            v.dedup();
            v
        }).unwrap_or_default();
        self.far_force = !self.tops_todo.is_empty();
        let tops = std::mem::take(&mut self.far_tops);
        let (far, lake) = game.outskirts.as_ref().map(|os| crate::far::build(os, vo, &tops)).unzip();
        self.far = far.and_then(|m| self.upload(&m));
        self.lake = lake.and_then(|m| self.upload_full(&m));
        self.col_meshes.clear();
        self.col_shown.clear();
        self.far_tops = tops;
        self.chunk_off.iter_mut().for_each(|o| *o = [0; 3]);
        self.pending.clear();
        self.far_anchor = game.outskirts.as_ref().map(|_| vo);
        self.far_job = None;
        self.far_done = None;
        self.lod = None;
        self.lod_mesh.clear();
        self.lod_born.clear();
        self.lod_old.clear();
        self.lod_todo.clear();
        self.lod_lv.clear();
        self.standin_off.clear();
        self.slice_mesh.clear();
        self.slice_old.clear();
        self.slice_todo.clear();
        crate::lshadow::UNCLIPPED.store(game.outskirts.is_some(), std::sync::atomic::Ordering::Relaxed);
        self.near = None;
        self.near_mesh.clear();
        self.near_todo.clear();
        self.near_on.clear();
        self.near_off.clear();
        if let Some(os) = game.outskirts.as_ref() {
            // everything near is meshed before the first frame
            let cam = [game.cam_pos.x, game.cam_pos.y, game.cam_pos.z];
            let mut near = crate::near::Near::new(os.store.terrain.clone(), &self.limits);
            let ms = near.prime(&os.store, cam, (0, 0, 0));
            for m in ms {
                self.near_take(m);
            }
            self.near = Some(near);
            self.near_handover();
        }
        self.ground = None;
        self.ground_mesh.clear();
        self.ground_todo.clear();
        self.stats.load_ms = [t_mesh.as_secs_f32() * 1e3, (t_gi - t_mesh).as_secs_f32() * 1e3, (t.elapsed() - t_gi).as_secs_f32() * 1e3];
    }

    /// View distance (far plane, m) and linear fog start/end for the level being shown.
    fn view_range(game: &Game) -> (f32, f32, f32) {
        if game.outskirts.is_some() {
            (crate::far::REACH + 300.0, 90.0, crate::far::REACH)
        } else {
            (60.0, FOG_NEAR, FOG_FAR)
        }
    }

    /// Headless: make sure GI is baked (one throwaway frame) and the exposure fully adapted to where the camera is.
    pub fn settle_exposure(&mut self, game: &Game) {
        if !self.gi.baked() {
            self.render(game, &mut |_, _, _, _| {});
            self.device.poll(wgpu::Maintain::Wait);
        }
        let c = game.cam_pos;
        self.gi.eye_settle(&self.device, &self.queue, [c.x, c.y, c.z]);
    }

    pub fn triangle_count(&self) -> u64 {
        let c = |m: &Option<GpuMesh>| m.as_ref().map_or(0, |m| m.count as u64);
        (self.chunks.iter().map(|ch| c(&ch.opaque) + c(&ch.bed) + c(&ch.glass)).sum::<u64>() + self.ground_mesh.values().map(|m| m.0.count as u64).sum::<u64>()) / 3
    }

    /// Re-mesh changed chunks and bodies.
    pub fn sync(&mut self, game: &mut Game) {
        let t0 = std::time::Instant::now();
        self.frame_no += 1;
        self.stats.chunks_remeshed = 0;
        self.stats.bodies_remeshed = 0;
        self.stats.bodies_waiting = 0;
        // big world: the window moved (meshes, GI, occupancy, far terrain follow without waiting). Nothing else
        // touches the GPU textures on that frame: the shift is copied on the GPU first thing in the frame, and an
        // upload now would land before it.
        let mut moved_now = false;
        // big world: the view volume follows the player (GI, occupancy and lamp shadows move with it, without
        // waiting). Nothing else touches the GPU textures on that frame: the shift is copied on the GPU first thing in
        // the frame, and an upload now would land before it.
        if game.outskirts.is_some() {
            let t = smokesteel_core::outskirts::window_origin(game.pl.p);
            match self.win_origin {
                Some(c) => {
                    let cs = smokesteel_core::world::CS;
                    let d = (t.0 - c.0, t.1 - c.1, t.2 - c.2);
                    // a couple of chunks of slack sideways, one up and down: walking about does not move it each step
                    if d.0.abs() >= 3 * cs || d.2.abs() >= 3 * cs || d.1.abs() >= cs {
                        self.set_view(t);
                        self.shift_world(game, d);
                        moved_now = true;
                    }
                }
                None => {
                    self.load_world(game);
                    self.gi.spread_bake(2);
                }
            }
        }
        let mut sp = [0.0f32; 5];
        let mut lap = std::time::Instant::now();
        let mut tick = |i: usize, sp: &mut [f32; 5]| {
            sp[i] += lap.elapsed().as_secs_f32() * 1000.0;
            lap = std::time::Instant::now();
        };
        if !moved_now {
            let a = std::time::Instant::now();
            self.stream_step(game);
            let b = std::time::Instant::now();
            self.ground_step(game);
            let c = std::time::Instant::now();
            self.lod_step(game);
            self.stats.stream_parts = [(b - a).as_secs_f32() * 1e3, (c - b).as_secs_f32() * 1e3, c.elapsed().as_secs_f32() * 1e3];
        }
        tick(0, &mut sp);
        // P0 look test: cells part-way through acid or melting get a fill below 1 (surface styles only)
        if crate::pmesh::style() != 0 {
            let mut f = std::collections::HashMap::new();
            for (&(b, k), &(m, p)) in &game.reacting.map {
                if b == 0 && game.world.mat[k] == m && p > 0.02 {
                    f.insert(k, 1.0 - p);
                }
            }
            // part-way melted cells: listed by the thermal step (`Game::melting`)
            for (&k, &p) in &game.melting {
                if game.heat.contains_key(&k) {
                    f.insert(k, 1.0 - p.clamp(0.0, 0.95));
                }
            }
            for i in crate::pmesh::set_fill(f) {
                let (x, y, z) = smokesteel_core::world::xyz(i);
                game.world.mark_dirty(x, y, z);
            }
        }
        if !moved_now && game.world.has_dirty() {
            // world chunk ids; the volumes take the ones inside the view, by their index there
            let list = game.world.take_dirty();
            let view = self.to_view(&list);
            self.pending.retain(|c| !view.contains(c));
            let t = smokesteel_core::bodies::Tdbg::new("gi_fog_changed");
            self.gi.chunks_changed(&self.queue, &game.world, &view);
            self.fog.chunks_changed(&self.queue, &game.world, &view);
            self.lshadow.chunks_changed(&view);
            drop(t);
            tick(2, &mut sp);
            // big world: the changes go to the store now, and the store chunks they touch re-mesh
            if let Some(os) = game.outskirts.as_mut() {
                let mat = os.store.write_through(&game.world, &list);
                if let Some(g) = self.ground.as_mut() {
                    g.store_changed(&mat);
                }
                if let Some(near) = self.near.as_mut() {
                    let mut keys: Vec<smokesteel_core::store::Key> = Vec::new();
                    let cs = smokesteel_core::world::CS;
                    for &ci in &list {
                        let (cx, cy, cz) = smokesteel_core::world::chunk_xyz(ci);
                        let k = smokesteel_core::store::Store::key_of(cx * cs, cy * cs, cz * cs);
                        if !keys.contains(&k) {
                            keys.push(k);
                        }
                    }
                    let _t = smokesteel_core::bodies::Tdbg::new("near_changed");
                    near.changed(&keys, false);
                    near.changed(&mat, true);
                }
            } else {
                let meshes = mesh::mesh_chunks(&game.world, &view);
                self.stats.chunks_remeshed = meshes.len() as u32;
                self.set_chunks(&meshes);
            }
            tick(1, &mut sp);
        }
        if !moved_now {
            let moved = self.fog.sync_bodies(&self.queue, &game.world, &game.bodies);
            self.lshadow.boxes_changed(&moved);
        }
        tick(3, &mut sp);
        let mut seen = std::collections::HashSet::new();
        // stale pieces re-mesh within `BODY_MESH_MS` a frame: new pieces first (they have no mesh), then the nearest;
        // the rest keep their old mesh a few frames (a burning pile in a barrage re-meshed 7–19 ms a frame)
        let frame = self.frame_no;
        let mut todo: Vec<(bool, f32, usize)> = Vec::new();
        for (i, b) in game.bodies.iter().enumerate() {
            seen.insert(b.id);
            let have = self.bodies.get(&b.id);
            // marks (burn, crack) and small losses (a burning piece sheds ash every tick): big pieces wait longer, by
            // their grid box, which is what a mesh walks (a 60x85x38 burning wall: ~6 ms a mesh, re-meshed every tick)
            // far pieces wait longer still (a char mark 60 m off is a few pixels): up to 8x past 40 m
            let far = (b.pos.dist(game.cam_pos) / 40.0).powi(2).clamp(1.0, 8.0) as u64;
            // (a piece meshed by groups re-meshes only what changed: no wait for its size)
            let grouped = self.body_groups.get(&b.id).is_some_and(|e| e.dims == [b.w, b.h, b.d]);
            let wait = MARK_FRAMES * (if grouped { 1 } else { 1 + b.grid_len() as u64 / 20_000 }) * far;
            let small = have.map_or(false, |g| (g.m - b.m).abs() < g.m.max(1.0) * 0.1);
            let stale = have.map_or(true, |g| g.rev != b.rev && (g.m != b.m && !small || frame >= g.at + wait));
            if stale {
                todo.push((have.is_some(), b.pos.dist_sq(game.cam_pos), i));
            }
        }
        todo.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        // meshed in parallel on the pool: every new piece, then the nearest stale ones up to `BODY_MESH_N`
        let mut cells = 0.0f32;
        let mut pick: Vec<usize> = Vec::new();
        for &(had, _, i) in &todo {
            let b = &game.bodies[i];
            // a piece with group meshes costs a hash pass and what changed
            let grouped = self.body_groups.get(&b.id).is_some_and(|e| e.dims == [b.w, b.h, b.d]);
            let m = b.grid_len() as f32 / if grouped { 8.0 } else { 1.0 };
            // (a coarse piece is all edges: its cells mesh far slower than a wall's)
            let m = if b.scale > 1 && !grouped { m * 8.0 } else { m };
            // new pieces (no mesh yet) first, under their own larger budget: a collapse that cuts 60 pieces (4.7 M
            // grid cells) at once meshed 110 ms and uploaded 44 ms in one frame; the rest show a frame or two later
            let budget = if had { BODY_MESH_CELLS } else { BODY_NEW_CELLS };
            if had && pick.len() >= BODY_MESH_N || cells > 0.0 && cells + m > budget {
                self.stats.bodies_waiting += 1;
                continue;
            }
            cells += m;
            pick.push(i);
        }
        // big pieces mesh by 1 m groups: hash every group, re-mesh those that changed (all of them the first time);
        // the rest one task per body, cut into slabs along their longest side (a collapsing house section is millions
        // of grid cells: 150 ms on one thread); `par_each` is parallel from two tasks up
        let grouped: Vec<bool> = pick.iter().map(|&i| {
            let b = &game.bodies[i];
            b.grid_len() >= smokesteel_core::blocks::BLOCKS_FROM && !b.is_cold()
        }).collect();
        let mut hjobs: Vec<(usize, [i32; 3])> = Vec::new();
        for (k, &i) in pick.iter().enumerate() {
            if grouped[k] {
                let b = &game.bodies[i];
                let gd = mesh::group_dims(b.w, b.h, b.d);
                for gy in 0..gd[1] {
                    for gz in 0..gd[2] {
                        for gx in 0..gd[0] {
                            hjobs.push((k, [gx, gy, gz]));
                        }
                    }
                }
            }
        }
        // a big piece seen for the first time waits a frame before its groups mesh: it was just cut off in the step (a
        // chimney: 16 ms), and the world still draws it this frame anyway
        let first: Vec<bool> = pick
            .iter()
            .enumerate()
            .map(|(k, &i)| {
                let b = &game.bodies[i];
                grouped[k] && !self.bodies.contains_key(&b.id) && !self.body_groups.get(&b.id).is_some_and(|e| e.dims == [b.w, b.h, b.d])
            })
            .collect();
        let _t = smokesteel_core::bodies::Tdbg::new("bm_hash");
        let mut hashes: Vec<u64> = vec![0; hjobs.len()];
        smokesteel_core::pool::par_each(&mut hashes, |j, h| {
            let (k, g) = hjobs[j];
            *h = if first[k] { GROUP_LATER } else { mesh::group_hash(&game.bodies[pick[k]], g) };
        });
        enum Task {
            Slab(usize, usize, i32, i32),
            Group(usize, [i32; 3], usize),
        }
        let mut tasks: Vec<Task> = Vec::new();
        let mut keeps: Vec<Option<Vec<bool>>> = (0..pick.len()).map(|_| None).collect();
        let mut gchanged: Vec<Vec<usize>> = (0..pick.len()).map(|_| Vec::new()).collect();
        let mut gfresh: Vec<bool> = vec![true; pick.len()];
        let mut deferred: Vec<bool> = vec![false; pick.len()];
        let mut fresh_left = FRESH_GROUPS;
        let mut j = 0;
        for (k, &i) in pick.iter().enumerate() {
            let b = &game.bodies[i];
            let dims = [b.w, b.h, b.d];
            if grouped[k] {
                keeps[k] = b.blk.as_deref().filter(|_| b.blk_rev == b.rev).map(|bl| bl.surface_blocks(b.w, b.h, b.d));
                let gd = mesh::group_dims(b.w, b.h, b.d);
                let n = (gd[0] * gd[1] * gd[2]) as usize;
                let old = self.body_groups.get(&b.id).filter(|e| e.dims == dims);
                // not drawn yet: at most `FRESH_GROUPS` groups a frame over all such pieces; a group left for later
                // keeps a hash no group has, so it is meshed on a coming frame
                let undrawn = !self.bodies.contains_key(&b.id);
                for gi in 0..n {
                    if old.map_or(true, |e| e.hash[gi] != hashes[j + gi]) {
                        if undrawn && (fresh_left == 0 || first[k]) {
                            hashes[j + gi] = GROUP_LATER;
                            deferred[k] = true;
                            continue;
                        }
                        if undrawn {
                            fresh_left -= 1;
                        }
                        tasks.push(Task::Group(k, hjobs[j + gi].1, gi));
                        gchanged[k].push(gi);
                    }
                }

                gfresh[k] = old.is_none();

                j += n;
                continue;
            }
            let axis = (0..3).max_by_key(|&a| dims[a]).unwrap_or(1);
            let slabs = ((b.grid_len() / BODY_SLAB_CELLS) + 1).min(dims[axis].max(1) as usize / 4 + 1).max(1);
            let step = (dims[axis] as usize).div_ceil(slabs) as i32;
            for s in 0..slabs as i32 {
                // rounding the step up can leave the last slabs past the end (37 cells in 9 slabs of 5: the ninth
                // starts at 40): an empty slab is a negative box (the village-inferno panic), so stop at the end
                if s > 0 && s * step >= dims[axis] {
                    break;
                }
                tasks.push(Task::Slab(k, axis, s * step, ((s + 1) * step).min(dims[axis])));
            }
        }
        drop(_t);
        let _t = smokesteel_core::bodies::Tdbg::new("bm_mesh");
        if std::env::var_os("SMOKESTEEL_TDBG").is_some() && tasks.len() > 50 {
            let ng = tasks.iter().filter(|t| matches!(t, Task::Group(..))).count();
            let cells: usize = pick.iter().map(|&i| game.bodies[i].grid_len()).sum();
            println!("BODY MESH {} tasks ({} groups) over {} pieces, {} grid cells", tasks.len(), ng, pick.len(), cells);
        }
        let mut parts: Vec<Option<(mesh::MeshData, mesh::MeshData)>> = (0..tasks.len()).map(|_| None).collect();
        let long = std::sync::Mutex::new((0u128, String::new()));
        smokesteel_core::pool::par_each(&mut parts, |t, out| {
            let tt = std::time::Instant::now();
            let (mut o, mut g) = match tasks[t] {
                Task::Slab(k, axis, a0, a1) => mesh::mesh_body_slab(&game.bodies[pick[k]], axis, a0, a1),
                Task::Group(k, g, _) => mesh::mesh_body_group(&game.bodies[pick[k]], g, keeps[k].as_deref()),
            };
            // packed here, on the worker: joins and uploads then move 24-byte vertices (and kept groups are smaller)
            o.seal();
            g.seal();
            let us = tt.elapsed().as_micros();
            let mut l = long.lock().unwrap();
            if us > l.0 {
                let (k, what) = match tasks[t] { Task::Slab(k, a, x, y) => (k, format!("slab {a} {x}..{y}")), Task::Group(k, g, _) => (k, format!("group {g:?}")) };
                let b = &game.bodies[pick[k]];
                *l = (us, format!("{what} of {}x{}x{} scale {}", b.w, b.h, b.d, b.scale));
            }
            drop(l);
            *out = Some((o, g));
        });
        if std::env::var_os("SMOKESTEEL_TDBG").is_some() && tasks.len() > 20 { println!("BM LONG {:?}", long.lock().unwrap()); }
        let mut joined: Vec<(Vec<mesh::MeshData>, Vec<mesh::MeshData>)> = (0..pick.len()).map(|_| (Vec::new(), Vec::new())).collect();
        // group results into each piece's kept groups (new or same-size), the hashes with them
        let mut j = 0;
        for (k, &i) in pick.iter().enumerate() {
            if !grouped[k] {
                continue;
            }
            let b = &game.bodies[i];
            let dims = [b.w, b.h, b.d];
            let gd = mesh::group_dims(b.w, b.h, b.d);
            let n = (gd[0] * gd[1] * gd[2]) as usize;
            let e = self.body_groups.entry(b.id).or_insert_with(|| BodyGroups { dims, hash: Vec::new(), mesh: Vec::new(), at: frame });
            if e.dims != dims || e.hash.len() != n {
                *e = BodyGroups { dims, hash: vec![0; n], mesh: (0..n).map(|_| Default::default()).collect(), at: frame };
            }
            e.hash.copy_from_slice(&hashes[j..j + n]);
            e.at = frame;
            j += n;
        }
        for (t, m) in parts.into_iter().enumerate() {
            let Some((o, g)) = m else { continue };
            match tasks[t] {
                Task::Slab(k, ..) => {
                    joined[k].0.push(o);
                    joined[k].1.push(g);
                }
                Task::Group(k, _, gi) => {
                    if let Some(e) = self.body_groups.get_mut(&game.bodies[pick[k]].id) {
                        e.mesh[gi] = (o, g);
                    }
                }
            }
        }
        drop(_t);
        let _t = smokesteel_core::bodies::Tdbg::new("bm_join");
        // slab pieces: their joined mesh; grouped ones: the pages their changed groups are in (all when new)
        enum Out {
            Whole(mesh::MeshData, mesh::MeshData),
            Pages(usize, Vec<(usize, mesh::MeshData, mesh::MeshData)>),
        }
        let mut outs: Vec<Option<Out>> = Vec::with_capacity(pick.len());
        for (k, (o, g)) in joined.into_iter().enumerate() {
            let b = &game.bodies[pick[k]];
            if !grouped[k] {
                outs.push(Some(Out::Whole(mesh::join(o), mesh::join(g))));
                continue;
            }
            if deferred[k] {
                outs.push(None);
                continue;
            }
            let Some(e) = self.body_groups.get(&b.id) else {
                outs.push(None);
                continue;
            };
            let gd = mesh::group_dims(b.w, b.h, b.d);
            let np = mesh::page_of(gd, [0; 3]).0;
            let have = self.bodies.get(&b.id).is_some_and(|gb| gb.pages.len() == np);
            let mut dirty = vec![gfresh[k] || !have; np];
            let gxyz = |gi: usize| {
                let gi = gi as i32;
                [gi % gd[0], gi / (gd[0] * gd[2]), (gi / gd[0]) % gd[2]]
            };
            for &gi in &gchanged[k] {
                dirty[mesh::page_of(gd, gxyz(gi)).1] = true;
            }
            let mut pages = Vec::new();
            for p in 0..np {
                if !dirty[p] {
                    continue;
                }
                let inp = |gi: &usize| mesh::page_of(gd, gxyz(*gi)).1 == p;
                let os: Vec<&mesh::MeshData> = (0..e.mesh.len()).filter(inp).map(|gi| &e.mesh[gi].0).filter(|m| !m.idx.is_empty()).collect();
                let gs: Vec<&mesh::MeshData> = (0..e.mesh.len()).filter(inp).map(|gi| &e.mesh[gi].1).filter(|m| !m.idx.is_empty()).collect();
                pages.push((p, mesh::join_moved(&os, [0.0; 3]), mesh::join_moved(&gs, [0.0; 3])));
            }
            outs.push(Some(Out::Pages(np, pages)));
        }
        drop(_t);
        let _t = smokesteel_core::bodies::Tdbg::new("bm_upload");
        for (k, m) in outs.into_iter().enumerate() {
            let Some(m) = m else { continue };
            let b = &game.bodies[pick[k]];
            let gb = match m {
                Out::Whole(o, gl) => GpuBody { rev: b.rev, m: b.m, at: frame, opaque: self.upload(&o), glass: self.upload(&gl), pages: Vec::new() },
                Out::Pages(np, new) => {
                    let mut pages = self.bodies.remove(&b.id).map(|gb| gb.pages).filter(|p| p.len() == np).unwrap_or_else(|| (0..np).map(|_| (None, None)).collect());
                    for (p, o, gl) in new {
                        pages[p] = (self.upload(&o), self.upload(&gl));
                    }
                    GpuBody { rev: b.rev, m: b.m, at: frame, opaque: None, glass: None, pages }
                }
            };
            self.bodies.insert(b.id, gb);
            self.stats.bodies_remeshed += 1;
        }
        drop(_t);
        // group meshes go with their piece, when it goes cold, or after a while unchanged
        self.body_groups.retain(|id, e| seen.contains(id) && frame < e.at + GROUP_KEEP_FRAMES && game.bodies.iter().any(|b| b.id == *id && !b.is_cold()));
        self.bodies.retain(|id, _| seen.contains(id));
        // big pieces not drawn yet with groups still to mesh: the world keeps their old place drawn (`piece_hold`)
        self.piece_hold = game
            .bodies
            .iter()
            .filter(|b| !self.bodies.contains_key(&b.id) && self.body_groups.get(&b.id).is_some_and(|e| e.hash.contains(&GROUP_LATER)))
            .map(|b| (Vec3::new(b.pos.x, b.pos.y, b.pos.z), Vec3::new(b.w as f32, b.h as f32, b.d as f32).length() * b.vs()))
            .collect();
        let mut seen_p = std::collections::HashSet::new();
        for c in game.chars.iter() {
            for (i, p) in c.parts.iter().enumerate() {
                if p.n == 0 {
                    continue;
                }
                seen_p.insert((c.id, i));
                let stale = self.parts.get(&(c.id, i)).map_or(true, |g| g.rev != p.rev);
                if stale {
                    let o = mesh::mesh_part(p);
                    self.parts.insert((c.id, i), GpuBody { rev: p.rev, m: 0.0, at: 0, opaque: self.upload(&o), glass: None, pages: Vec::new() });
                    self.stats.bodies_remeshed += 1;
                }
            }
        }
        self.parts.retain(|k, _| seen_p.contains(k));
        for (k, h) in game.hinges.iter().enumerate() {
            if h.moving && self.hinges.get(&k).map_or(true, |g| g.rev != h.rev) {
                let (o, gl) = mesh::mesh_hinge(h);
                self.hinges.insert(k, GpuBody { rev: h.rev, m: 0.0, at: 0, opaque: self.upload(&o), glass: self.upload(&gl), pages: Vec::new() });
                self.stats.bodies_remeshed += 1;
            }
        }
        tick(4, &mut sp);
        self.stats.sync_parts = sp;
        self.stats.stream = (self.pending.len(), 0);
        self.stats.sync_ms = t0.elapsed().as_secs_f32() * 1000.0;
    }

    fn mesh(&self, r: MeshRef) -> Option<&GpuMesh> {
        match r {
            MeshRef::ChunkOpaque(i) => self.chunks[i].opaque.as_ref(),
            MeshRef::ChunkBed(i) => self.chunks[i].bed.as_ref(),
            MeshRef::ChunkGlass(i) => self.chunks[i].glass.as_ref(),
            MeshRef::BodyOpaque(id) => self.bodies.get(&id).and_then(|b| b.opaque.as_ref()),
            MeshRef::BodyGlass(id) => self.bodies.get(&id).and_then(|b| b.glass.as_ref()),
            MeshRef::BodyPage(id, p, gl) => self.bodies.get(&id).and_then(|b| b.pages.get(p as usize)).and_then(|pg| if gl { pg.1.as_ref() } else { pg.0.as_ref() }),
            MeshRef::CharPart(c, i) => self.parts.get(&(c, i)).and_then(|b| b.opaque.as_ref()),
            MeshRef::HingeOpaque(k) => self.hinges.get(&k).and_then(|b| b.opaque.as_ref()),
            MeshRef::HingeGlass(k) => self.hinges.get(&k).and_then(|b| b.glass.as_ref()),
            MeshRef::Far => self.far.as_ref(),
            MeshRef::HeapCut(id) => self.heap_cut.get(&id).map(|m| &m.2),
            MeshRef::Lod(_) | MeshRef::LodOld(_) | MeshRef::Ground(_) | MeshRef::Standin(_) | MeshRef::Slice(_) | MeshRef::SliceOld(_) | MeshRef::Near(_) | MeshRef::NearGlass(_) => None,
            MeshRef::Quad => Some(&self.quad),
            MeshRef::Tool(t) => self.vms.get(t),
            MeshRef::ToolItem(t) => self.vms_item.get(t),
            MeshRef::Hand => Some(&self.vm_hand),
            MeshRef::Prim(p) => Some(&self.prims[PRIMS.iter().position(|&q| q == p).unwrap()]),
        }
    }

    /// A pooled mesh: (pool, base vertex, first index, index count).
    fn pooled(&self, r: MeshRef) -> Option<(u16, i32, u32, u32)> {
        let m = match r {
            MeshRef::Lod(k) => self.lod_mesh.get(&k),
            MeshRef::LodOld(k) => self.lod_old.get(&k).map(|o| &o.0),
            MeshRef::Ground(k) => self.ground_mesh.get(&k).map(|m| &m.0),
            MeshRef::Standin(k) => self.standin_mesh.get(&k).map(|m| &m.0),
            MeshRef::Slice(k) => self.slice_mesh.get(&k).map(|m| &m.mesh),
            MeshRef::SliceOld(k) => self.slice_old.get(&k).map(|m| &m.mesh),
            MeshRef::Near(k) => self.near_mesh.get(&k).and_then(|m| m.0.as_ref()),
            MeshRef::NearGlass(k) => self.near_mesh.get(&k).and_then(|m| m.1.as_ref()),
            _ => None,
        }?;
        Some((m.slot.pool, m.slot.base as i32, m.slot.first, m.count))
    }

    /// Draw one mesh, pooled or with its own buffers (`bound`: the pool bound now).
    fn draw_one(&self, pass: &mut wgpu::RenderPass<'_>, d: &Draw, bound: &mut Option<u16>) {
        if let Some((pool, base, first, count)) = self.pooled(d.mesh) {
            let Some(p) = self.pool.pools.get(pool as usize) else { return };
            if *bound != Some(pool) {
                pass.set_vertex_buffer(0, p.vbuf.slice(..));
                pass.set_index_buffer(p.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                *bound = Some(pool);
            }
            pass.draw_indexed(first..first + count, base, d.first..d.first + d.count);
        } else if let Some(m) = self.mesh(d.mesh) {
            pass.set_vertex_buffer(0, m.vbuf.slice(..));
            pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
            *bound = None;
            pass.draw_indexed(0..m.count, 0, d.first..d.first + d.count);
        }
    }

    /// Turn a draw list into steps: runs of pooled meshes become one indirect multi-draw (or, without that feature,
    /// plain draws with no buffer switches); everything else draws on its own.
    fn plan(&self, list: &[Draw], args: &mut Vec<wgpu::util::DrawIndexedIndirectArgs>, near: Option<(&[Inst], Vec3)>) -> Vec<Step> {
        let mut out: Vec<Step> = Vec::with_capacity(list.len());
        // a stretch of pooled draws (opaque or depth only: their order does not matter) is sorted by pool so each
        // pool draws once per stretch; with `near` (instances, camera) in rough distance bands first, nearest first, so
        // what hides the rest is drawn before it
        let band = |first: u32| {
            let Some((insts, cam)) = near else { return 0u8 };
            let m = insts[first as usize].m[3];
            let d = (Vec3::new(m[0], m[1], m[2]) - cam).length();
            [8.0, 16.0, 30.0, 60.0, 150.0, 400.0].iter().filter(|&&e| d > e).count() as u8
        };
        let mut seg: Vec<(u8, u16, Pipe, wgpu::util::DrawIndexedIndirectArgs)> = Vec::new();
        let flush = |seg: &mut Vec<(u8, u16, Pipe, wgpu::util::DrawIndexedIndirectArgs)>, out: &mut Vec<Step>, args: &mut Vec<wgpu::util::DrawIndexedIndirectArgs>| {
            seg.sort_by_key(|e| (e.0, e.1, e.2 as u8));
            for (_, pool, pipe, a) in seg.drain(..) {
                match out.last_mut() {
                    Some(Step::Pool { pool: p, pipe: q, n, .. }) if *p == pool && *q == pipe => *n += 1,
                    _ => out.push(Step::Pool { pool, pipe, at: args.len() as u32, n: 1 }),
                }
                args.push(a);
            }
        };
        for (i, d) in list.iter().enumerate() {
            let Some((pool, base, first, count)) = self.pooled(d.mesh) else {
                flush(&mut seg, &mut out, args);
                out.push(Step::One(i));
                continue;
            };
            seg.push((band(d.first), pool, d.pipe, wgpu::util::DrawIndexedIndirectArgs { index_count: count, instance_count: d.count, first_index: first, base_vertex: base, first_instance: d.first }));
        }
        flush(&mut seg, &mut out, args);
        out
    }

    /// Record steps from `plan` (`pipe_of` switches pipelines; None keeps the pass's own).
    fn run_steps<'a>(&'a self, pass: &mut wgpu::RenderPass<'_>, list: &[Draw], steps: &[Step], args: &[wgpu::util::DrawIndexedIndirectArgs], pipe_of: Option<&dyn Fn(Pipe) -> &'a wgpu::RenderPipeline>) {
        let mut cur: Option<Pipe> = None;
        let mut bound: Option<u16> = None;
        let set_pipe = |pass: &mut wgpu::RenderPass<'_>, p: Pipe, cur: &mut Option<Pipe>| {
            if let Some(f) = pipe_of {
                if *cur != Some(p) {
                    pass.set_pipeline(f(p));
                    *cur = Some(p);
                    pass.set_vertex_buffer(1, self.inst_buf.slice(..));
                }
            }
        };
        for s in steps {
            match *s {
                Step::One(i) => {
                    let d = &list[i];
                    set_pipe(pass, d.pipe, &mut cur);
                    if let Some(m) = self.mesh(d.mesh) {
                        pass.set_vertex_buffer(0, m.vbuf.slice(..));
                        pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                        bound = None;
                        pass.draw_indexed(0..m.count, 0, d.first..d.first + d.count);
                    }
                }
                Step::Pool { pool, pipe, at, n } => {
                    set_pipe(pass, pipe, &mut cur);
                    let Some(p) = self.pool.pools.get(pool as usize) else { continue };
                    if bound != Some(pool) {
                        pass.set_vertex_buffer(0, p.vbuf.slice(..));
                        pass.set_index_buffer(p.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                        bound = Some(pool);
                    }
                    if self.multi_draw {
                        pass.multi_draw_indexed_indirect(&self.indirect_buf, at as u64 * 20, n);
                    } else {
                        for a in &args[at as usize..(at + n) as usize] {
                            pass.draw_indexed(a.first_index..a.first_index + a.index_count, a.base_vertex, a.first_instance..a.first_instance + a.instance_count);
                        }
                    }
                }
            }
        }
    }

    pub fn view_proj(&self, game: &Game) -> Mat4 {
        // reversed, endless depth (1 at 2 cm, 0 at infinity): with a float buffer the error is a millionth of the distance
        // everywhere. The usual way round left 3 m of error at 1 km (walls, windows and roofs flickered as you moved)
        let proj = Mat4::perspective_infinite_reverse_rh(game.fov.to_radians(), self.aspect(), 0.02);
        let view = Mat4::from_rotation_translation(gq(game.cam_q), gv(game.cam_pos)).inverse();
        proj * view
    }

    /// Render one frame of `game`; `overlay` records extra passes (the HUD) onto the same target.
    pub fn render(&mut self, game: &Game, overlay: &mut dyn FnMut(&wgpu::Device, &wgpu::Queue, &mut wgpu::CommandEncoder, &wgpu::TextureView)) {
        let t_rec = std::time::Instant::now();
        self.poll_gpu_timer();
        if let Some(a) = &mut self.auto_share {
            let share = a.step(self.stats.gpu.map(|g| g.busy));
            self.use_share(share);
        }
        self.postfx.update();
        // ---------- globals ----------
        let vp = self.view_proj(game);
        let cq = gq(game.cam_q);
        let proj_y = 1.0 / (game.fov.to_radians() * 0.5).tan();
        let proj_x = proj_y / self.aspect();
        let (right, up) = (cq * Vec3::X, cq * Vec3::Y);
        let (cxm, czm) = (NX as f32 * VS / 2.0, NZ as f32 * VS / 2.0);
        let sun_tgt = Vec3::new(cxm, 0.0, czm);
        // big world: a lower afternoon sun (long shadows, a sun disc you can see near the horizon); the test room
        // keeps the prototype's sun
        let big = game.outskirts.is_some();
        // big world: the sun follows the weather's time of day (kept above the horizon for shadows: at night its
        // light is scaled to nothing instead)
        let wsd = game.weather.sun_dir();
        let sun_pos = if big { sun_tgt + Vec3::new(wsd.x, wsd.y.max(0.12), wsd.z).normalize() * 40.0 } else { Vec3::new(cxm + 4.0, 14.0, czm - 5.0) };
        // the shadow box is fitted around the whole level (anything outside it would count as sunlit: light leaks)
        let sun_view = Mat4::look_at_rh(sun_pos, sun_tgt, Vec3::Y);
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for k in 0..8 {
            let c = Vec3::new(if k & 1 == 0 { 0.0 } else { cxm * 2.0 }, if k & 2 == 0 { 0.0 } else { smokesteel_core::world::NY as f32 * VS }, if k & 4 == 0 { 0.0 } else { czm * 2.0 });
            let v = sun_view.transform_point3(c);
            lo = lo.min(v);
            hi = hi.max(v);
        }
        let (zn, zf) = if big { ((-hi.z - 2.0).max(0.1), -lo.z + 2.0) } else { (1.0, 44.0) };
        let sun_vp = Mat4::orthographic_rh(lo.x - 0.2, hi.x + 0.2, lo.y - 0.2, hi.y + 0.2, zn, zf) * sun_view;
        let sd = (sun_pos - sun_tgt).normalize();
        // far cascade: a square around the camera in sun space, snapped to its texels so it does not shimmer
        let sun_vp2 = if big {
            let cam = gv(game.cam_pos);
            let view2 = Mat4::look_at_rh(cam + sd * 3000.0, cam, Vec3::Y);
            let texel = SHADOW2_HALF * 2.0 / SHADOW2_SIZE as f32;
            // snap in sun space: move the box by whole texels only
            let c0 = Mat4::look_at_rh(sd * 3000.0, Vec3::ZERO, Vec3::Y).transform_point3(cam);
            let (sx, sy) = ((c0.x / texel).round() * texel - c0.x, (c0.y / texel).round() * texel - c0.y);
            Mat4::orthographic_rh(-SHADOW2_HALF + sx, SHADOW2_HALF + sx, -SHADOW2_HALF + sy, SHADOW2_HALF + sy, 100.0, 6000.0) * view2
        } else {
            Mat4::ZERO
        };
        self.big_sky = big;
        let t_sv = std::time::Instant::now();
        let _tsv = smokesteel_core::bodies::Tdbg::new("rec_smoke_vol");
        let smoke_box = self.smoke_vol.update(&self.queue, &game.smoke, smokesteel_core::math::v3(sd.x, sd.y, sd.z), self.vo_m());
        self.stats.smoke_vol_ms = t_sv.elapsed().as_secs_f32() * 1000.0;
        drop(_tsv);
        let sky = hex(SKY);
        // dynamic lights, nearest first
        let cp = game.cam_pos;
        let tl = smokesteel_core::bodies::Tdbg::new("rec_game_lights");
        let mut ls = game.lights();
        drop(tl);
        ls.sort_by(|a, b| (a.pos - cp).len().total_cmp(&(b.pos - cp).len()));
        ls.truncate(MAX_LIGHTS);
        let rows: Vec<[f32; 12]> = ls
            .iter()
            .map(|l| {
                let i = l.intensity;
                [l.pos.x, l.pos.y, l.pos.z, l.range, l.color[0] * i, l.color[1] * i, l.color[2] * i, l.cone, l.dir.x, l.dir.y, l.dir.z, if l.kind == 1 { l.size } else { 0.0 }]
            })
            .collect();
        if !rows.is_empty() {
            crate::render::wbuf(&self.queue, &self.lights_buf, 0, bytemuck::cast_slice(&rows));
        }
        self.stats.lights = rows.len() as u32;
        let steady: Vec<bool> = ls.iter().map(|l| l.steady).collect();
        let tl = smokesteel_core::bodies::Tdbg::new("rec_lshadow");
        self.lshadow.update(&self.queue, &rows, &steady);
        drop(tl);
        let tl = smokesteel_core::bodies::Tdbg::new("rec_fog");
        let has_fog = self.fog.update(&self.queue, game, rows.len());
        drop(tl);
        // ground tiles cover everything: the far heightfield only draws its water
        let ground_ready = self.ground.as_ref().is_some_and(|g| g.complete);
        let g = Globals {
            view_proj: vp.to_cols_array_2d(),
            sun_vp: sun_vp.to_cols_array_2d(),
            cam_pos: [game.cam_pos.x, game.cam_pos.y, game.cam_pos.z, 1.0],
            cam_right: [right.x, right.y, right.z, 0.0],
            cam_up: [up.x, up.y, up.z, 0.0],
            sun_dir: [sd.x, sd.y, sd.z, if self.shadows { 1.0 } else { 0.0 }],
            fog: [sky[0], sky[1], sky[2], Self::view_range(game).1],
            fog_far: [Self::view_range(game).2, self.reflections as f32, if self.fog_quality == 0 { 0.11 } else { 0.06 }, Self::view_range(game).0],
            misc: [rows.len() as f32, if self.gi.on { 1.0 } else { 0.0 }, self.gi.strength, self.gi.eye_update()],
            cam_fwd: { let f = cq * Vec3::NEG_Z; [f.x, f.y, f.z, 0.0] },
            proj: [proj_x, proj_y, self.scene_size.0 as f32, self.scene_size.1 as f32],
            smoke_min: smoke_box.map_or([0.0; 4], |(a, _)| [a.x, a.y, a.z, 1.0]),
            smoke_max: smoke_box.map_or([0.0, 0.0, 0.0, game.now], |(_, b)| [b.x, b.y, b.z, game.now]),
            sun_vp2: sun_vp2.to_cols_array_2d(),
            origin: {
                let o = self.vo_m();
                [o.x, o.y, o.z, if game.outskirts.is_none() { 0.0 } else if ground_ready { 2.0 } else { 1.0 }]
            },
            wsun: if big { let s = game.weather.sun_light(); [s[0], s[1], s[2], game.weather.sky_light()] } else { [1.0; 4] },
            wx: { let w = &game.weather; [w.wet, w.snow_cover, if big { w.now.cloud } else { 0.25 }, game.now] },
            fogp: if big { let s = &game.weather.now; [s.ground_fog, s.ground_top, s.height_fog, s.height_base] } else { [0.0; 4] },
            fogq: { let s = &game.weather.now; [s.banks, if big { s.haze } else { 1.0 }, game.wind.x, game.wind.z] },
            under: game.open_water_level(game.cam_pos).filter(|l| game.cam_pos.y < *l).map_or([0.0; 4], |l| [1.0, l, 0.0, 0.0]),
        };
        crate::render::wbuf(&self.queue, &self.globals, 0, bytemuck::bytes_of(&g));
        if big {
            let g2 = Globals { sun_vp: sun_vp2.to_cols_array_2d(), ..g };
            crate::render::wbuf(&self.queue, &self.globals2, 0, bytemuck::bytes_of(&g2));
        }
        if self.ready_dirty {
            crate::render::wbuf(&self.queue, &self.mb.ready_buf, 0, bytemuck::cast_slice(&self.ready));
            self.ready_dirty = false;
        }

        let t_build = std::time::Instant::now();
        self.stats.record_parts[0] = (t_build - t_rec).as_secs_f32() * 1e3;
        // ---------- build instances and draws ----------
        // instance 1 draws the window's chunks: in a big world flagged so their ambient is the baked sky light
        let world_flag = if game.outskirts.is_some() { WORLD } else { RECV };
        let mut insts: Vec<Inst> = vec![inst(Mat4::IDENTITY, [1.0; 3], 1.0, [0.0; 3], RECV), inst(Mat4::IDENTITY, [1.0; 3], 1.0, [0.0; 3], world_flag)];
        // trees and bushes: rebuilt only when the plants change, resident in the buffer (their slots here are
        // placeholders: the upload skips them unless they changed)
        // (or the player has gone far enough for other levels of detail)
        let key = (game.veg.version, (game.pl.p.x / 12.0).floor() as i32, (game.pl.p.z / 12.0).floor() as i32);
        if self.veg_cache.0 != key && (game.veg.count > 0 || !self.veg_cache.1.is_empty()) {
            let (list, n) = veg_instances(game);
            self.veg_cache = (key, list, n);
            self.veg_dirty = true;
        }
        let veg_n = self.veg_cache.1.len();
        insts.resize(VEG_AT + veg_n, <Inst as Zeroable>::zeroed());
        let mut draws: Vec<Draw> = Vec::new();
        let mut shadow_draws: Vec<Draw> = Vec::new();
        // far cascade casters (far terrain, LOD clusters)
        let mut shadow2_draws: Vec<Draw> = Vec::new();
        let mut sprites: Vec<SpriteInst> = Vec::new();

        // world chunks, culled against the camera and the sun's shadow box (the room grows into a level: most
        // chunks are off screen at any time)
        let (fr_cam, fr_sun) = (Frustum::new(vp), Frustum::new(sun_vp));
        // far cascade casters outside its box (sideways) cast nothing into it
        let fr_sun2 = Frustum::new(sun_vp2);
        let cs = smokesteel_core::world::CS as f32 * VS;
        let chunk_box = |i: usize| {
            let (cx, cz, cy) = (i % CX as usize, (i / CX as usize) % CZ as usize, i / (CX * CZ) as usize);
            let lo = Vec3::new(cx as f32, cy as f32, cz as f32) * cs;
            (lo, lo + Vec3::splat(cs))
        };
        let mut seen = vec![false; self.chunks.len()];
        let mut culled = 0u32;
        // chunks carried over a window move keep their mesh and draw through an instance that moves it into place
        // (one instance per distinct offset; usually one or two)
        let mut chunk_inst = vec![1u32; self.chunks.len()];
        let mut off_inst: Vec<([i32; 3], u32)> = Vec::new();
        for i in 0..self.chunks.len() {
            let c = &self.chunks[i];
            if c.opaque.is_none() && c.bed.is_none() && c.glass.is_none() {
                continue;
            }
            let (lo, hi) = chunk_box(i);
            let o = self.chunk_off[i];
            if o != [0; 3] {
                chunk_inst[i] = match off_inst.iter().find(|(k, _)| *k == o) {
                    Some(&(_, f)) => f,
                    None => {
                        let f = insts.len() as u32;
                        let t = Vec3::new(o[0] as f32, o[1] as f32, o[2] as f32) * VS;
                        insts.push(inst(Mat4::from_translation(t), [1.0; 3], 1.0, [0.0; 3], world_flag));
                        off_inst.push((o, f));
                        f
                    }
                };
            }
            let ci = |pipe, mesh| Draw { pipe, mesh, first: chunk_inst[i], count: 1 };
            seen[i] = fr_cam.sees(lo, hi);
            if c.opaque.is_some() && fr_sun.sees(lo, hi) {
                shadow_draws.push(ci(Pipe::Lit, MeshRef::ChunkOpaque(i)));
            }
            if !seen[i] {
                culled += 1;
                continue;
            }
            if c.opaque.is_some() {
                draws.push(ci(Pipe::Lit, MeshRef::ChunkOpaque(i)));
            }
            if c.bed.is_some() {
                draws.push(ci(Pipe::Lit, MeshRef::ChunkBed(i)));
            }
        }
        self.stats.chunks_culled = culled;
        if self.far.is_some() {
            let o = self.far_anchor.unwrap_or((0, 0, 0));
            let first = insts.len() as u32;
            insts.push(inst(Mat4::from_translation(Vec3::new(o.0 as f32, o.1 as f32, o.2 as f32) * VS), [1.0; 3], 1.0, [0.0; 3], FAR_LAND));
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Far, first, count: 1 });
            if !ground_ready {
                shadow2_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Far, first, count: 1 });
            }
        }
        // natural ground tiles, moved into the window's frame
        if let (Some(_), Some(gr)) = (game.outskirts.as_ref(), self.ground.as_ref()) {
            let om = Vec3::ZERO;
            for &k in &gr.draw {
                let Some((_, yr)) = self.ground_mesh.get(&k) else { continue };
                let t = (crate::ground::C << k.0) as f32 * VS;
                let x0 = (k.1 as f32 * t) - om.x;
                let z0 = (k.2 as f32 * t) - om.z;
                let lo = Vec3::new(x0, yr.0 - om.y - 1.0, z0);
                let hi = Vec3::new(x0 + t, yr.1 - om.y + 0.1, z0 + t);
                let first = insts.len() as u32;
                let cam_sees = fr_cam.sees(lo, hi);
                let sun_sees = k.0 <= 3 && fr_sun.sees(lo, hi);
                let sun2_sees = fr_sun2.sees(lo, hi);
                if !cam_sees && !sun_sees && k.0 > 3 {
                    if !sun2_sees {
                        continue;
                    }
                    shadow2_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Ground(k), first, count: 1 });
                    insts.push(inst(Mat4::from_translation(Vec3::new(x0, -om.y, z0)), [1.0; 3], 1.0, [0.0; 3], WORLD));
                    continue;
                }
                insts.push(inst(Mat4::from_translation(Vec3::new(x0, -om.y, z0)), [1.0; 3], 1.0, [0.0; 3], WORLD));
                if cam_sees {
                    draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Ground(k), first, count: 1 });
                }
                if sun_sees {
                    shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Ground(k), first, count: 1 });
                }
                if sun2_sees {
                    shadow2_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Ground(k), first, count: 1 });
                }
            }
        }
        // near store chunks (`near.rs`), moved into the window's frame; a cluster handed over to or from the far mesh
        // fades (emis.x as for the far meshes)
        let mut near_glass: Vec<Draw> = Vec::new();
        if let Some(_) = game.outskirts.as_ref() {
            let now = std::time::Instant::now();
            let sc = smokesteel_core::store::SC;
            let fade_of = |c: &crate::lod::CKey| {
                if let Some(t) = self.near_on.get(c) {
                    let a = (now - *t).as_secs_f32() / LOD_FADE;
                    Some(if a >= 1.0 { 0.0 } else { a.clamp(0.001, 0.999) })
                } else if let Some(t) = self.near_off.get(c) {
                    Some(-((now - *t).as_secs_f32() / LOD_FADE).clamp(0.001, 0.999))
                } else if !self.lod_mesh.contains_key(c) && !self.lod_old.contains_key(c) {
                    // flying into a cluster whose far mesh is not built yet: the near chunks already meshed show
                    // (part of it) rather than a hole
                    Some(0.0)
                } else {
                    None
                }
            };
            let near = self.near.as_ref();
            for (&k, m) in &self.near_mesh {
                let Some(fade) = fade_of(&crate::lod::cluster_of(k)) else { continue };
                let lo = Vec3::new((k.0 * sc) as f32, (k.1 * sc) as f32, (k.2 * sc) as f32) * VS;
                let hi = lo + Vec3::splat(sc as f32 * VS);
                let cam_sees = fr_cam.sees(lo, hi);
                // (glass casts no shadow; a cluster fading out casts none)
                let casts = m.0.is_some() && fade >= 0.0;
                let (sun_sees, sun2_sees) = (casts && fr_sun.sees(lo, hi), casts && fr_sun2.sees(lo, hi));
                if !cam_sees && !sun_sees && !sun2_sees && m.0.is_some() {
                    continue;
                }
                let first = insts.len() as u32;
                let panes = if m.1.is_some() { near.map_or(0.0, |n| n.panes(k)) } else { 0.0 };
                insts.push(inst(Mat4::from_translation(lo), [1.0; 3], 1.0, [fade, panes, 0.0], WORLD));
                let d = Draw { pipe: Pipe::Lit, mesh: MeshRef::Near(k), first, count: 1 };
                if cam_sees && m.0.is_some() {
                    draws.push(Draw { ..d });
                }
                if sun_sees {
                    shadow_draws.push(Draw { ..d });
                }
                if sun2_sees {
                    shadow2_draws.push(d);
                }
                // (panes drawn as shaded rooms: nothing stands behind them to stop the sun, so they do)
                if panes > 0.5 && fade >= 0.0 && (lo + Vec3::splat(sc as f32 * VS * 0.5)).distance(Vec3::new(game.cam_pos.x, game.cam_pos.y, game.cam_pos.z)) > 12.0 {
                    let d = Draw { pipe: Pipe::Lit, mesh: MeshRef::NearGlass(k), first, count: 1 };
                    if fr_sun.sees(lo, hi) {
                        shadow_draws.push(Draw { ..d });
                    }
                    if fr_sun2.sees(lo, hi) {
                        shadow2_draws.push(d);
                    }
                }
                if cam_sees && m.1.is_some() && fade == 0.0 {
                    near_glass.push(Draw { pipe: Pipe::Glass, mesh: MeshRef::NearGlass(k), first, count: 1 });
                }
            }
        }
        // far LOD clusters, moved into the window's frame
        if let Some(_) = game.outskirts.as_ref() {
            let cs = crate::lod::CLC;
            // fade (emis.x of a far instance): 0 drawn whole, t in (0, 1) fading in, -t fading out (the two cover
            // complementary pixels of one dither pattern)
            let now = std::time::Instant::now();
            let age = |t: Option<&std::time::Instant>| t.map_or(1.0, |t| (now - *t).as_secs_f32() / LOD_FADE);
            self.stats.build_parts[0] = t_build.elapsed().as_secs_f32() * 1e3;
            self.lod_old.retain(|_, o| (now - o.1).as_secs_f32() < LOD_FADE);
            let keys: Vec<_> = self.lod_mesh.keys().map(|k| (*k, false)).chain(self.lod_old.keys().map(|k| (*k, true))).collect();
            for (k, old) in keys {
                let o = [k.0 * cs, k.1 * cs, k.2 * cs];
                let lo = Vec3::new(o[0] as f32, o[1] as f32, o[2] as f32) * VS;
                if !fr_cam.sees(lo, lo + Vec3::splat(cs as f32 * VS)) {
                    continue;
                }
                // drawn near: the far mesh only shows while it fades out under the near one, or back in after
                let hand = if let Some(t) = self.near_on.get(&k) {
                    let a = age(Some(t));
                    if old || a >= 1.0 {
                        continue;
                    }
                    Some(-a.clamp(0.001, 0.999))
                } else if let Some(t) = self.near_off.get(&k) {
                    if old {
                        continue;
                    }
                    Some(age(Some(t)).clamp(0.001, 0.999))
                } else {
                    None
                };
                let fade = if let Some(h) = hand {
                    h
                } else if old {
                    -age(self.lod_old.get(&k).map(|o| &o.1)).clamp(0.001, 0.999)
                } else {
                    // solid from its first frame; what it replaced fades out over it (fading in over something already
                    // gone, or built as another kind of mesh, let the sky through whole tower sides)
                    0.0
                };
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_translation(lo), [1.0; 3], 1.0, [fade, 0.0, 0.0], FAR_FLAG));
                if old {
                    draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::LodOld(k), first, count: 1 });
                } else {
                    draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Lod(k), first, count: 1 });
                    if (hand.is_none() || fade > 0.0) && fr_sun2.sees(lo, lo + Vec3::splat(cs as f32 * VS)) {
                        shadow2_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Lod(k), first, count: 1 });
                    }
                }
            }
            // building slices drawn whole
            self.slice_old.retain(|_, o| (now - o.t).as_secs_f32() < LOD_FADE);
            let slices = self.slice_mesh.iter().map(|(k, m)| (*k, m, false)).chain(self.slice_old.iter().map(|(k, m)| (*k, m, true)));
            for (k, m, old) in slices {
                let (a, b) = (Vec3::from(m.lo.map(|v| v as f32)) * VS, Vec3::from(m.hi.map(|v| v as f32)) * VS);
                if !fr_cam.sees(a, b) {
                    continue;
                }
                let f = age(Some(&m.t));
                let fade = if old { -f.clamp(0.001, 0.999) } else { 0.0 };
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_translation(Vec3::from(m.at.map(|v| v as f32)) * VS), [1.0; 3], 1.0, [fade, 0.0, 0.0], FAR_FLAG));
                draws.push(Draw { pipe: Pipe::Lit, mesh: if old { MeshRef::SliceOld(k) } else { MeshRef::Slice(k) }, first, count: 1 });
                if !old && fr_sun2.sees(a, b) {
                    shadow2_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Slice(k), first, count: 1 });
                }
            }
            // stand-ins of tall structures past the reach of their LOD clusters
            if let Some(sti) = self.standins.as_ref() {
                for (&k, (_, seg)) in &self.standin_mesh {
                    if !sti.tall.contains_key(&k.0) {
                        continue;
                    }
                    let (blo, bhi, origin) = (seg.lo, seg.hi, seg.origin);
                    if self.standin_off.contains(&k) {
                        continue;
                    }
                    let (a, b) = (Vec3::new(blo[0] as f32, blo[1] as f32, blo[2] as f32) * VS, Vec3::new(bhi[0] as f32, bhi[1] as f32, bhi[2] as f32) * VS);
                    if !fr_cam.sees(a, b) {
                        continue;
                    }
                    let lo = Vec3::new(origin[0] as f32, origin[1] as f32, origin[2] as f32) * VS;
                    let first = insts.len() as u32;
                    insts.push(inst(Mat4::from_translation(lo), [1.0; 3], 1.0, [0.0, 1.0, 0.0], FAR_FLAG));
                    draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Standin(k), first, count: 1 });
                    if fr_sun2.sees(a, b) {
                        shadow2_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Standin(k), first, count: 1 });
                    }
                }
            }
        }
        // loose bodies
        let mut body_glass = Vec::new();
        let t_b1 = std::time::Instant::now();
        self.stats.build_parts[1] = (t_b1 - t_build).as_secs_f32() * 1e3 - self.stats.build_parts[0];
        for b in &game.bodies {
            let first = insts.len() as u32;
            if let Some(gb) = self.bodies.get(&b.id).filter(|gb| !gb.pages.is_empty()) {
                // paged: grid-space meshes moved by the centre of mass
                let s = b.scale as f32;
                let m = Mat4::from_scale_rotation_translation(Vec3::splat(s), gq(b.q), gv(b.pos)) * Mat4::from_translation(Vec3::new(-b.c.x, -b.c.y, -b.c.z) / s);
                insts.push(inst(m, [1.0; 3], 1.0, [0.0; 3], RECV));
                for (p, (o, gl)) in gb.pages.iter().enumerate() {
                    if o.is_some() {
                        draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::BodyPage(b.id, p as u16, false), first, count: 1 });
                        shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::BodyPage(b.id, p as u16, false), first, count: 1 });
                    }
                    if gl.is_some() {
                        body_glass.push(Draw { pipe: Pipe::Glass, mesh: MeshRef::BodyPage(b.id, p as u16, true), first, count: 1 });
                    }
                }
                continue;
            }
            insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::splat(b.scale as f32), gq(b.q), gv(b.pos)), [1.0; 3], 1.0, [0.0; 3], RECV));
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
        // hinged parts mid-swing (at rest their voxels are in the world)
        for (k, h) in game.hinges.iter().enumerate() {
            let Some(gb) = self.hinges.get(&k).filter(|_| h.moving) else { continue };
            let axis = [Vec3::X, Vec3::Y, Vec3::Z][h.axis];
            let first = insts.len() as u32;
            insts.push(inst(Mat4::from_rotation_translation(GQuat::from_axis_angle(axis, h.angle()), gv(h.pivot_m())), [1.0; 3], 1.0, [0.0; 3], RECV));
            if gb.opaque.is_some() {
                draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::HingeOpaque(k), first, count: 1 });
                shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::HingeOpaque(k), first, count: 1 });
            }
            if gb.glass.is_some() {
                body_glass.push(Draw { pipe: Pipe::Glass, mesh: MeshRef::HingeGlass(k), first, count: 1 });
            }
        }
        // items lying in the world: a tool's own mesh (its -z runs along the item's long x axis), else model boxes
        for it in &game.items {
            let base = Mat4::from_rotation_translation(GQuat::from_rotation_y(it.yaw), gv(it.p));
            let first = insts.len() as u32;
            if let smokesteel_core::interact::Use::Tool(t) = smokesteel_core::interact::ITEMS[it.item as usize].use_ {
                insts.push(inst(base * Mat4::from_rotation_y(-HP) * Mat4::from_translation(Vec3::Z * 0.22), [1.0; 3], 1.0, [0.0; 3], RECV));
                draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::ToolItem(t as usize), first, count: 1 });
                shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::ToolItem(t as usize), first, count: 1 });
                continue;
            }
            let n = push_model(&mut insts, base, it.item, RECV);
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cube), first, count: n });
            shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cube), first, count: n });
        }
        // placed lights: a small housing with a glowing face (an area light is its whole glowing panel)
        if !game.lamps.is_empty() {
            use smokesteel_core::sandbox::{LKind, LIGHT_KINDS};
            let first = insts.len() as u32;
            let mut dots = Vec::new();
            for l in &game.lamps {
                let def = &LIGHT_KINDS[l.def];
                let q = z_to(gv(l.dir));
                let p = gv(l.pos);
                let glow = l.color.map(|c| c * 1.4);
                match def.kind {
                    LKind::Point => insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::splat(0.07), q, p), l.color, 1.0, glow, NO_RECV)),
                    LKind::Area => {
                        insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(def.size, def.size, 0.03), q, p - gv(l.dir) * 0.02), [0.15; 3], 1.0, [0.0; 3], NO_RECV));
                        insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(def.size * 0.94, def.size * 0.94, 0.01), q, p), l.color, 1.0, glow, NO_RECV));
                    }
                    _ => {
                        let w = if def.kind == LKind::Laser { 0.05 } else { 0.12 };
                        insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(w, w, w * 1.6), q, p - gv(l.dir) * w * 0.5), [0.12; 3], 1.0, [0.0; 3], NO_RECV));
                        insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(w * 0.8, w * 0.8, 0.01), q, p + gv(l.dir) * w * 0.32), l.color, 1.0, glow, NO_RECV));
                        if def.kind == LKind::Laser {
                            dots.push(inst(Mat4::from_scale_rotation_translation(Vec3::splat(0.018), q, gv(l.end) - gv(l.dir) * 0.01), l.color.map(|c| c * 2.0), 1.0, [0.0; 3], 0.0));
                        }
                    }
                }
            }
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cube), first, count: insts.len() as u32 - first });
            self.tmp_dots = dots;
        } else {
            self.tmp_dots.clear();
        }
        // people: one mesh per part, plus their props (pistol, phone, radio) as boxes
        let t_ch = std::time::Instant::now();
        self.tmp_props.clear();
        for c in &game.chars {
            for (i, p) in c.parts.iter().enumerate() {
                if p.n == 0 || !self.parts.contains_key(&(c.id, i)) {
                    continue;
                }
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_rotation_translation(gq(p.q), gv(p.pos)), [1.0; 3], 1.0, [0.0; 3], RECV));
                let d = Draw { pipe: Pipe::Lit, mesh: MeshRef::CharPart(c.id, i), first, count: 1 };
                shadow_draws.push(Draw { ..d });
                draws.push(d);
            }
            c.props(&mut self.tmp_props);
        }
        if !self.tmp_props.is_empty() {
            let first = insts.len() as u32;
            for (p, q, sz, col) in &self.tmp_props {
                insts.push(inst(Mat4::from_scale_rotation_translation(gv(*sz), gq(*q), gv(*p)), *col, 1.0, [0.0; 3], RECV));
            }
            let n = self.tmp_props.len() as u32;
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cube), first, count: n });
            shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cube), first, count: n });
        }
        // blood in flight: short dark-red streaks along the velocity
        let first = insts.len() as u32;
        for (p, v, vol) in game.blood.drops() {
            let s = 0.011 * (vol / smokesteel_core::fluids::DROP_L).cbrt().clamp(0.6, 1.6);
            let len = s + v.len() * 0.012;
            insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(s, s, len), z_to(gv(v)), gv(p)), [0.45, 0.02, 0.025], 1.0, [0.0; 3], NO_RECV));
        }
        let n = insts.len() as u32 - first;
        if n > 0 {
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cube), first, count: n });
        }
        // rain and snow around the camera (drawn only: nothing simulated). Each drop has a fixed spot in a box that
        // wraps around the camera, moves with its fall speed and the wind, and is hidden under anything solid.
        let (rain, snow) = (game.weather.now.rain, game.weather.now.snow);
        if rain > 0.01 || snow > 0.01 {
            use smokesteel_core::world::VS;
            let cam = gv(game.cam_pos);
            let wind = Vec3::new(game.wind.x, 0.0, game.wind.z);
            let dt = (game.now - self.precip.2).clamp(0.0, 0.1) as f64;
            self.precip.2 = game.now;
            self.precip.0 += dt;
            for a in 0..3 {
                self.precip.1[a] += wind[a] as f64 * dt;
            }
            let (ft, wi) = (self.precip.0, self.precip.1);
            // open sky over a point: nothing solid in the 20 m above it
            let open = |p: Vec3| {
                let (x, y, z) = ((p.x / VS).floor() as i32, (p.y / VS).floor() as i32, (p.z / VS).floor() as i32);
                (y..y + 400).step_by(2).all(|yy| game.world.get(x, yy, z) == 0)
            };
            let hash = |i: u32, k: u32| {
                let mut h = i.wrapping_mul(374761393) ^ k.wrapping_mul(668265263);
                h = (h ^ (h >> 13)).wrapping_mul(1274126177);
                (h ^ (h >> 16)) as f32 / 4294967296.0
            };
            for (amount, fall, n_max, size, col, add) in [(rain, 9.0f32, 2600.0, 0.008f32, [0.22, 0.24, 0.27], true), (snow, 1.1, 3000.0, 0.03, [0.9, 0.92, 0.95], false)] {
                let n = (amount * n_max) as u32;
                if n == 0 {
                    continue;
                }
                let first = insts.len() as u32;
                let b = Vec3::new(36.0, 22.0, 36.0);
                let lo = cam - b * 0.5;
                for i in 0..n {
                    let seed = Vec3::new(hash(i, 1), hash(i, 2), hash(i, 3)) * b;
                    let sway = if add { Vec3::ZERO } else { Vec3::new((game.now * 0.9 + i as f32).sin(), 0.0, (game.now * 0.7 + i as f32 * 1.3).cos()) * 0.4 };
                    let fs = fall * (0.85 + 0.3 * hash(i, 4));
                    let wk = if add { 0.6 } else { 1.0 };
                    let vel = Vec3::new(0.0, -fs, 0.0) + wind * wk;
                    // drift in f64, wrapped into the box before it meets f32 (long sessions keep their precision)
                    let wrap = |v: f64, m: f32| v.rem_euclid(m as f64) as f32;
                    let drift = Vec3::new(wrap(wi[0] * wk as f64, b.x), wrap(-(fs as f64) * ft, b.y), wrap(wi[2] * wk as f64, b.z));
                    let q = seed + drift + sway - lo;
                    let p = lo + Vec3::new(q.x.rem_euclid(b.x), q.y.rem_euclid(b.y), q.z.rem_euclid(b.z));
                    if !open(p) {
                        continue;
                    }
                    let m = if add {
                        Mat4::from_scale_rotation_translation(Vec3::new(size, size, 0.45), z_to(vel), p)
                    } else {
                        Mat4::from_scale_rotation_translation(Vec3::splat(size), GQuat::IDENTITY, p)
                    };
                    insts.push(inst(m, col, 1.0, [0.0; 3], NO_RECV));
                }
                let n = insts.len() as u32 - first;
                if n > 0 {
                    draws.push(Draw { pipe: if add { Pipe::Add } else { Pipe::Lit }, mesh: MeshRef::Prim(Prim::Cube), first, count: n });
                }
            }
        }
        // blood on surfaces: procedural splat decals
        let first = insts.len() as u32;
        for d in &game.blood.decals {
            let n = gv(d.n);
            let x = gv(d.dir).normalize_or(if n.y.abs() > 0.9 { Vec3::X } else { Vec3::Y });
            let y = n.cross(x);
            let rot = GQuat::from_mat3(&glam::Mat3::from_cols(x, y, n));
            let m = Mat4::from_scale_rotation_translation(Vec3::new(d.r * d.stretch, d.r, 1.0), rot, gv(d.p) + n * 0.003);
            insts.push(Inst { m: m.to_cols_array_2d(), col: [1.0; 4], emis: [d.seed, d.age, d.vol, 0.0] });
        }
        let n_dec = insts.len() as u32 - first;
        let decal_draw = (n_dec > 0).then(|| Draw { pipe: Pipe::Decal, mesh: MeshRef::Quad, first, count: n_dec });
        self.stats.chars_ms = t_ch.elapsed().as_secs_f32() * 1000.0;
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
        // shards of what broke, flying and lying about
        self.tmp_mats.clear();
        game.fx.debris.instances(&mut self.tmp_mats);
        if !self.tmp_mats.is_empty() {
            let first = insts.len() as u32;
            for (m, c) in &self.tmp_mats {
                insts.push(Inst { m: *m, col: [c[0], c[1], c[2], 1.0], emis: [0.0, 0.0, 0.0, NO_RECV] });
            }
            let n = self.tmp_mats.len() as u32;
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Rock), first, count: n });
            shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Rock), first, count: n });
        }
        // rubble: lumps coming down (a handful of rocks each), and mounds where they are not drawn as voxels
        let first = insts.len() as u32;
        for l in &game.rubble.lumps {
            let c = hex(smokesteel_core::material::material(l.mat).color);
            let r = l.r();
            for k in 0..14u32 {
                let h = |i: u32| smokesteel_core::world::hash(l.seed as i32, k as i32, i as i32);
                // (a falling mass strings out behind itself)
                let back = h(10) * h(10);
                let o = Vec3::new(h(1) - 0.5, h(2) - 0.5, h(3) - 0.5) * (1.9 * r) - gv(l.v) * (0.1 * back * l.age.min(1.5));
                let q = GQuat::from_euler(glam::EulerRot::XYZ, h(4) * 6.0 + l.age * (h(5) - 0.5) * 6.0, h(6) * 6.0, l.age * (h(7) - 0.5) * 6.0);
                let s = r * (0.2 + h(8) * h(8) * 0.75) * (1.0 - back * 0.4);
                let k = 0.75 + h(9) * 0.35;
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(s, s * 0.8, s * 0.9), q, gv(l.p) + o), c.map(|v| v * k), 1.0, [0.0; 3], NO_RECV));
            }
        }
        let n = insts.len() as u32 - first;
        if n > 0 {
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Rock), first, count: n });
            shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Rock), first, count: n });
        }
        if let Some(t) = game.outskirts.as_ref().map(|o| &o.store.terrain) {
            let mut rocks: Vec<Inst> = Vec::new();
            let heaps = t.heaps();
            self.heap_cut.retain(|id, _| heaps.iter().any(|h| h.id == *id));
            for h in heaps {
                let growing = h.more > h.vol * 0.02;
                let h = h.grown();
                let (lo, hi) = h.cells();
                let (a, b) = (lo.map(|v| v.div_euclid(crate::lod::CLC)), hi.map(|v| (v - 1).div_euclid(crate::lod::CLC)));
                let voxels = !growing && !self.heap_wait.iter().any(|w| (0..3).all(|k| w.0[k] < hi[k] && w.1[k] > lo[k]))
                    && (a[1]..=b[1]).all(|y| (a[2]..=b[2]).all(|z| (a[0]..=b[0]).all(|x| self.near_on.contains_key(&(x, y, z)))));
                let (c0, c1) = (Vec3::new(h.x - h.r, h.y - h.skirt, h.z - h.r), Vec3::new(h.x + h.r, h.y + h.h, h.z + h.r));
                if !fr_cam.sees(c0, c1) {
                    continue;
                }
                // broken blocks half buried in it (where its surface has not been dug away)
                if (c0 + c1).distance(gv(game.cam_pos) * 2.0) < 160.0 {
                    let c = hex(smokesteel_core::material::material(h.mat).color);
                    for k in 0..(4.0 + h.r * 4.0) as i32 {
                        let q = |i: i32| smokesteel_core::world::hash(h.id as i32, k, i);
                        let (a, d) = (q(1) * std::f32::consts::TAU, q(2).sqrt() * h.r * 0.9);
                        let (x, z) = (h.x + a.cos() * d, h.z + a.sin() * d);
                        let Some(y) = h.top(x, z) else { continue };
                        let u = smokesteel_core::math::v3(x, y - 0.15, z).cell();
                        if game.world.get(u.0, u.1, u.2) == 0 {
                            continue;
                        }
                        let s = (0.12 + q(3) * q(3) * 0.09 * h.r).min(1.6);
                        let r = GQuat::from_euler(glam::EulerRot::XYZ, q(4) * 6.0, q(5) * 6.0, q(6) * 6.0);
                        rocks.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(s, s * (0.3 + q(7) * 0.6), s * 0.8), r, Vec3::new(x, y, z)), c.map(|v| v * (0.75 + q(8) * 0.4)), 1.0, [0.0; 3], RECV));
                    }
                }
                if voxels {
                    continue;
                }
                let m = smokesteel_core::rubble::RUBBLE.iter().position(|&m| m == h.mat).unwrap_or(0) as u32;
                let p = Prim::Heap((h.id % smokesteel_core::rubble::SHAPES + m * smokesteel_core::rubble::SHAPES) as u8);
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(h.r, h.h, h.r), GQuat::IDENTITY, Vec3::new(h.x, h.y - VS, h.z)), [1.0; 3], 1.0, [0.0; 3], RECV));
                let mut mesh = MeshRef::Prim(p);
                if h.cut() {
                    // (made anew when it has grown enough to see)
                    if self.heap_cut.get(&h.id).is_none_or(|m| m.1 != h.reach || h.r > m.0 * 1.06 || h.r < m.0) {
                        if let Some(m) = self.upload(&mesh::heap_cut(&h)) {
                            self.heap_cut.insert(h.id, (h.r, h.reach, m));
                        }
                    }
                    mesh = MeshRef::HeapCut(h.id);
                }
                draws.push(Draw { pipe: Pipe::Lit, mesh, first, count: 1 });
                shadow_draws.push(Draw { pipe: Pipe::Lit, mesh, first, count: 1 });
            }
            if !rocks.is_empty() {
                let (first, n) = (insts.len() as u32, rocks.len() as u32);
                insts.extend(rocks);
                draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Rock), first, count: n });
                shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Rock), first, count: n });
            }
        }
        // rockets in flight (global metres: drawn wherever they are)
        let om = game.world_origin();
        for r in &game.rockets {
            let k = &smokesteel_core::rocket::ROCKETS[r.kind];
            let p = gv(r.p - om);
            let d = gv(r.v).normalize_or_zero();
            let q = y_to(d);
            let s = k.size / 0.7;
            if r.kind == smokesteel_core::rocket::METEOR {
                // a dark, glowing-hot rock
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::splat(k.size * 0.5), q, p), hex(k.col), 1.0, hex(k.glow).map(|v| v * 0.6), NO_RECV));
                draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Sph86), first, count: 1 });
                continue;
            }
            let first = insts.len() as u32;
            insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(0.045 * s, k.size, 0.045 * s), q, p - d * 0.2 * s), hex(k.col), 1.0, [0.0; 3], NO_RECV));
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cyl), first, count: 1 });
            let first = insts.len() as u32;
            insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(0.07 * s, 0.22 * s, 0.07 * s), q, p + d * 0.24 * s), hex(k.col).map(|v| v * 1.2), 1.0, [0.0; 3], NO_RECV));
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cone), first, count: 1 });
        }
        // flying blades: plasma bolts (a glowing flat edge), discs (a spinning flat disc), spears (a shaft and a point)
        for sl in &game.slicers {
            let k = &smokesteel_core::slicer::SLICERS[sl.kind];
            let p = gv(sl.p);
            let d = gv(sl.v).normalize_or_zero();
            let e = gv(sl.edge);
            if k.plasma {
                // the edge lies across the flight, level with the ground: a thin bright blade
                let up = d.cross(e).normalize_or_zero();
                let rot = GQuat::from_mat3(&glam::Mat3::from_cols(e, up, d));
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(k.half_w * 2.0, 0.03, 0.12), rot, p), hex(k.col), 1.0, hex(k.glow).map(|v| v * 4.0), NO_RECV));
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(k.half_w * 2.4, 0.08, 0.3), rot, p - d * 0.1), hex(k.col), 1.0, hex(k.glow).map(|v| v * 1.2), NO_RECV));
                draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cube), first, count: 2 });
            } else if sl.kind == smokesteel_core::slicer::DISC {
                // the disc lies in the plane of its flight and its level edge (tilts with the aim), spinning about its normal
                let spin = if sl.stuck.is_none() { sl.age * k.spin } else { 0.0 };
                let n = d.cross(e).normalize_or_zero();
                let base = if n.length_squared() > 0.5 { GQuat::from_mat3(&glam::Mat3::from_cols(e, n, d)) } else { GQuat::IDENTITY };
                let q = base * GQuat::from_rotation_y(spin);
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(k.half_w, 0.012, k.half_w), q, p), hex(k.col), 1.0, [0.0; 3], NO_RECV));
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(k.half_w * 0.35, 0.03, k.half_w * 0.35), q, p), hex(0x3a3f46), 1.0, [0.0; 3], NO_RECV));
                draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cyl), first, count: 2 });
                shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cyl), first, count: 2 });
            } else {
                // a spear: its point at `p`, the shaft (unit cylinder, scaled to full length) running from the point's base back
                let q = y_to(d);
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(0.018, k.size, 0.018), q, p - d * (k.size * 0.5 + 0.12)), hex(k.col), 1.0, [0.0; 3], NO_RECV));
                draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cyl), first, count: 1 });
                shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cyl), first, count: 1 });
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(0.03, 0.12, 0.03), q, p - d * 0.06), hex(0x9aa0a6), 1.0, [0.0; 3], NO_RECV));
                draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cone), first, count: 1 });
            }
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
        // trees and bushes (resident at `VEG_AT`, see above)
        {
            use smokesteel_core::vegetation::{Form, PLANTS};
            let mut first = VEG_AT as u32;
            for &(i, count) in &self.veg_cache.2 {
                let d = || Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Plant(i as u8)), first, count };
                if PLANTS[i / crate::plants::LODS / crate::plants::SHAPES].form != Form::Bush {
                    shadow_draws.push(d());
                }
                draws.push(d());
                first += count;
            }
        }
        // residents walking their routines (`people.rs`): one draw a shape
        if !game.people.crowd.is_empty() {
            let mut parts = crate::people::Parts::default();
            let eye = game.cam_pos;
            for w in &game.people.crowd {
                crate::people::figure(&mut parts, w, w.pos.dist(eye));
            }
            for (list, prim) in [(&parts.cyl, Prim::Cyl), (&parts.ball, Prim::Sph86), (&parts.cube, Prim::Cube)] {
                if list.is_empty() {
                    continue;
                }
                let (first, count) = (insts.len() as u32, list.len() as u32);
                insts.extend(list.iter().map(|&(m, c)| inst(m, hex(c), 1.0, [0.0; 3], 0.0)));
                draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(prim), first, count });
                shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(prim), first, count });
            }
        }
        // vehicles: the chassis as a few boxes (body, bonnet, roll bar, seats, bumpers, lights) and four wheels
        for vh in &game.vehicles {
            let k = vh.def();
            let m0 = Mat4::from_rotation_translation(gq(vh.q), gv(vh.pos));
            let [hx, hy, hz] = k.half;
            let bx = |c: [f32; 3], s: [f32; 3]| m0 * Mat4::from_scale_rotation_translation(Vec3::from(s), GQuat::IDENTITY, Vec3::from(c));
            let first = insts.len() as u32;
            let (body, trim) = (hex(k.col), hex(k.trim));
            insts.push(inst(bx([0.0, -0.05, 0.0], [hx * 2.0, hy * 1.1, hz * 2.0]), body, 1.0, [0.0; 3], NO_RECV));
            insts.push(inst(bx([0.0, hy * 0.6, -hz * 0.55], [hx * 1.9, hy * 0.35, hz * 0.85]), body, 1.0, [0.0; 3], NO_RECV));
            insts.push(inst(bx([0.0, hy * 0.75, 0.0], [hx * 1.8, 0.12, 0.1]), trim, 1.0, [0.0; 3], NO_RECV));
            insts.push(inst(bx([-hx * 0.9, hy + 0.35, 0.3], [0.08, 0.9, 0.08]), trim, 1.0, [0.0; 3], NO_RECV));
            insts.push(inst(bx([hx * 0.9, hy + 0.35, 0.3], [0.08, 0.9, 0.08]), trim, 1.0, [0.0; 3], NO_RECV));
            insts.push(inst(bx([0.0, hy + 0.8, 0.3], [hx * 1.88, 0.08, 0.08]), trim, 1.0, [0.0; 3], NO_RECV));
            insts.push(inst(bx([0.0, hy * 0.7, 0.45], [hx * 1.4, 0.35, 0.5]), hex(0x3a2a20), 1.0, [0.0; 3], NO_RECV));
            insts.push(inst(bx([0.0, -hy * 0.3, -hz - 0.08], [hx * 2.0, 0.2, 0.16]), trim, 1.0, [0.0; 3], NO_RECV));
            insts.push(inst(bx([0.0, -hy * 0.3, hz + 0.08], [hx * 2.0, 0.2, 0.16]), trim, 1.0, [0.0; 3], NO_RECV));
            insts.push(inst(bx([-hx * 0.6, hy * 0.2, -hz - 0.02], [0.22, 0.16, 0.05]), hex(0xfff2d0), 1.0, hex(0xfff2d0), NO_RECV));
            insts.push(inst(bx([hx * 0.6, hy * 0.2, -hz - 0.02], [0.22, 0.16, 0.05]), hex(0xfff2d0), 1.0, hex(0xfff2d0), NO_RECV));
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cube), first, count: 11 });
            shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cube), first, count: 9 });
            let first = insts.len() as u32;
            let steer = vh.steer;
            for wi in 0..4 {
                let c = gv(vh.wheel_pos(wi));
                let yaw = if wi < 2 { steer } else { 0.0 };
                let q = gq(vh.q) * GQuat::from_rotation_y(yaw) * GQuat::from_rotation_x(-vh.spin) * GQuat::from_rotation_z(std::f32::consts::FRAC_PI_2);
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(k.wheel_r, 0.16, k.wheel_r), q, c), hex(0x1c1c1e), 1.0, [0.0; 3], NO_RECV));
            }
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cyl), first, count: 4 });
            shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cyl), first, count: 4 });
        }
        // ropes, chains, cloth and blobs: one instance per piece, grouped by shape
        {
            let mut pieces = Vec::new();
            game.soft_pieces(&mut pieces);
            for (shape, prim) in [(0u8, Prim::Cube), (1, Prim::Cyl), (2, Prim::Sph108)] {
                let first = insts.len() as u32;
                for p in pieces.iter().filter(|p| p.shape == shape) {
                    // cubes are full extents, cylinders and spheres radii
                    let k = if shape == 2 { 0.5 } else { 1.0 };
                    let m = Mat4::from_cols(
                        (gv(p.ax[0]) * k).extend(0.0),
                        (gv(p.ax[1]) * if shape == 0 { 1.0 } else if shape == 1 { 1.0 } else { k }).extend(0.0),
                        (gv(p.ax[2]) * k).extend(0.0),
                        gv(p.c).extend(1.0),
                    );
                    insts.push(inst(m, hex(p.col), 1.0, [0.0; 3], 0.0));
                }
                let count = insts.len() as u32 - first;
                if count > 0 {
                    draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(prim), first, count });
                    shadow_draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(prim), first, count });
                }
            }
        }
        // first-person tool
        let cam_m = Mat4::from_rotation_translation(cq, gv(game.cam_pos));
        let vm_m = cam_m * Mat4::from_rotation_translation(gq(game.vm_q), gv(game.vm_pos));
        if self.hide_tool || game.driving.is_some() {
            // (build mode: no tool in hand)
        } else if !game.armed && game.bare_fist() {
            // bare hands: a fist low right that jabs forward on a punch or a throw
            let k = (game.punch_t / smokesteel_core::hands::PUNCH_SHOW).clamp(0.0, 1.0);
            let jab = (k * std::f32::consts::PI).sin();
            let hand = cam_m * Mat4::from_rotation_translation(GQuat::from_rotation_x(-0.15), Vec3::new(0.22 - 0.12 * jab, -0.2 + 0.06 * jab, -0.5 - 0.3 * jab));
            let first = insts.len() as u32;
            insts.push(inst(hand, [1.0; 3], 1.0, [0.0; 3], VIEW_MODEL));
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Hand, first, count: 1 });
        } else if !game.armed {
            // holding an item that is not a tool (a key): its model, pointing forward, low right
            if let Some(st) = game.inv.selected() {
                let hold = Mat4::from_rotation_translation(GQuat::from_rotation_y(1.35) * GQuat::from_rotation_z(0.25), Vec3::new(0.2, -0.17, -0.38));
                let first = insts.len() as u32;
                let n = push_model(&mut insts, cam_m * hold, st.item, VIEW_MODEL);
                draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Prim(Prim::Cube), first, count: n });
            }
        } else {
            let beam_vis = game.beam_on && BEAMS.iter().any(|b| b.0 == game.cur);
            let t = game.cur.min(self.vms.len() - 1);
            let first = insts.len() as u32;
            insts.push(inst(vm_m, [1.0; 3], 1.0, [0.0; 3], VIEW_MODEL));
            draws.push(Draw { pipe: Pipe::Lit, mesh: MeshRef::Tool(t), first, count: 1 });
            for (_, p) in BEAMS.iter().filter(|b| b.0 == t && beam_vis) {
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

        let t_b2 = std::time::Instant::now();
        self.stats.build_parts[2] = (t_b2 - t_b1).as_secs_f32() * 1e3;
        // liquid columns: a page's mesh is made again when its version changed, nearest first, a budget per frame
        {
            let cam = game.cam_pos;
            let now = std::time::Instant::now();
            let dt = self.col_shown_t.map_or(0.0, |t| (now - t).as_secs_f32().min(0.1));
            self.col_shown_t = Some(now);
            let mut todo: Vec<(f32, usize, u32)> = Vec::new();
            let mut live = std::collections::HashSet::new();
            let dist = |pg: &smokesteel_core::columns::Page| {
                let (ox, oz) = pg.origin();
                (ox + 8.0 - cam.x).hypot(oz + 8.0 - cam.z)
            };
            for pg in game.cols.pages.iter() {
                live.insert(pg.key);
                let d = dist(pg);
                if d > COL_DRAW_M {
                    continue;
                }
                // drawn levels ease toward the simulated ones (near pages only: far away the steps are below a pixel)
                let easing = self.col_shown.entry(pg.key).or_default().ease(pg, if d < 120.0 { dt } else { 1.0 });
                if easing {
                    self.col_ease.insert(pg.key);
                } else {
                    self.col_ease.remove(&pg.key);
                }
            }
            // a page's sheet reads its neighbours (blend across the border, edge stitching): it is made again when
            // its own or a neighbour's surface or drawn levels changed, or its grid spacing did
            for (i, pg) in game.cols.pages.iter().enumerate() {
                let d = dist(pg);
                if d > COL_DRAW_M {
                    continue;
                }
                let mut sig = (crate::cols::spacing(d).to_bits()).wrapping_mul(2654435761);
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        let k = (pg.key.0 + dx, pg.key.1 + dz);
                        if let Some(o) = game.cols.page_at(k.0 as f32 * 16.0 + 1.0, k.1 as f32 * 16.0 + 1.0) {
                            sig = sig.rotate_left(5) ^ o.ver ^ (crate::cols::spacing(dist(o)).to_bits() >> 16);
                            if self.col_ease.contains(&o.key) {
                                sig = sig.wrapping_add(self.frame_no as u32);
                            }
                        }
                    }
                }
                // a sheet that exists is made again at most every few frames by distance: a deep pit filling slowly
                // from a lake kept every page and its neighbours rebuilding each frame (16-20 ms, play-test 8)
                let every = if d < 32.0 { 1 } else if d < 80.0 { 3 } else if d < 200.0 { 8 } else { 20 };
                let due = self.col_built.get(&pg.key).is_none_or(|&f| self.frame_no as u64 >= f + every);
                match self.col_meshes.get(&pg.key) {
                    None => todo.push((d, i, sig)),
                    Some(e) if e.0 != sig && due => todo.push((d, i, sig)),
                    _ => {}
                }
            }
            self.col_meshes.retain(|k, _| live.contains(k));
            self.col_shown.retain(|k, _| live.contains(k));
            self.col_ease.retain(|k| live.contains(k));
            self.col_built.retain(|k, _| live.contains(k));
            todo.sort_by(|a, b| a.0.total_cmp(&b.0));
            let shown_map = &self.col_shown;
            let shown = |p: &smokesteel_core::columns::Page, c: usize| shown_map.get(&p.key).and_then(|s| s.lv.get(c).copied()).unwrap_or_else(|| p.level(c));
            let cols = &game.cols;
            let h_of = |k: (i32, i32)| cols.page_at(k.0 as f32 * 16.0 + 1.0, k.1 as f32 * 16.0 + 1.0).map_or(0.0, |o| crate::cols::spacing(dist(o)));
            // built on every core (2026-12-17, play-test 7: one thread spent 18-22 ms a frame on these near water)
            todo.truncate(COL_MESHES_PER_FRAME);
            let mut made: Vec<((i32, i32), u32, crate::mesh::MeshData)> = todo.iter().map(|&(_, i, sig)| (game.cols.pages[i].key, sig, crate::mesh::MeshData::default())).collect();
            // the ground under them, once per page and grid (thin water on a slope lies on it)
            if let Some(os) = game.outskirts.as_ref() {
                let t = &os.store.terrain;
                let mut new: Vec<(usize, u32, Vec<f32>)> = todo
                    .iter()
                    .filter_map(|&(d, i, _)| {
                        let (pg, n) = (&cols.pages[i], (16.0 / crate::cols::spacing(d)).round() as u32);
                        self.col_ground.get(&pg.key).is_none_or(|g| (g.0, g.1) != (pg.gver, n)).then(|| (i, n, Vec::new()))
                    })
                    .collect();
                smokesteel_core::pool::par_each(&mut new, |_, g| g.2 = crate::cols::ground_of(&cols.pages[g.0], 16.0 / g.1 as f32, t));
                for (i, n, g) in new {
                    self.col_ground.insert(cols.pages[i].key, (cols.pages[i].gver, n, g));
                }
                self.col_ground.retain(|k, _| live.contains(k));
            }
            let ground = &self.col_ground;
            smokesteel_core::pool::par_each(&mut made, |q, out| {
                let (d, i, _) = todo[q];
                out.2 = crate::cols::page_mesh(&cols.pages[i], &shown, cols, crate::cols::spacing(d), &h_of, ground.get(&out.0).map(|g| &g.2[..]));
            });
            for (k, sig, m) in made {
                let gm = self.upload_full(&m);
                self.col_meshes.insert(k, (sig, gm));
                self.col_built.insert(k, self.frame_no as u64);
            }
        }
        if self.frame_no % 3 == 0 && (self.falls.is_some() || !game.cols.falls.is_empty()) {
            self.falls = self.upload_full(&crate::cols::falls_mesh(&game.cols));
        }
        let t_b3 = std::time::Instant::now();
        self.stats.build_parts[3] = (t_b3 - t_b2).as_secs_f32() * 1e3;
        // the water in craters: again when its level moved 2 cm, or the pages over it changed
        // (or a new world without any replaced one with some)
        if let Some(os) = game.outskirts.as_ref().filter(|os| os.store.terrain.pool_version() != 0 || self.pools_at.1 != 0) {
            let t = &os.store.terrain;
            let pools = t.pools();
            let now = (pools.iter().map(|p| p.level + p.r).sum::<f32>(), t.pool_version());
            if (now.0 - self.pools_at.0).abs() > 0.02 || now.1 != self.pools_at.1 {
                self.pools_at = now;
                self.pools = self.upload_full(&crate::far::pool_water(&pools));
                let m = self.cascades.build(t, &pools);
                self.cascade = self.upload_full(&m);
                self.queue.write_buffer(&self.post_shared.looks, ((MAX_LOOKS * 5 + RIPPLE_ROWS) * 16) as u64, bytemuck::cast_slice(&crate::cascade::rows(&pools)));
            }
        }
        let surf_on = self.lake.is_some() || self.pools.is_some() || self.col_meshes.values().any(|e| e.1.is_some());
        // every fluid's particles (screen-space fluid passes; each pixel is shaded by its fluid's look row)
        self.tmp_sprites.clear();
        game.water.sprites(&mut self.tmp_sprites);
        // fluid wholly off screen: skip the fluid passes (full-screen blurs) altogether
        let on_screen = self.tmp_sprites.iter().any(|(p, d, _)| {
            let c = vp * glam::Vec4::new(p.x, p.y, p.z, 1.0);
            let m = d * 4.0 + 0.1;
            c.w > -m && c.x.abs() <= c.w + m && c.y.abs() <= c.w + m
        });
        let water_range = (sprites.len() as u32, if on_screen { self.tmp_sprites.len() as u32 } else { 0 });
        for (p, d, c) in &self.tmp_sprites {
            sprites.push(SpriteInst { center: [p.x, p.y, p.z, *d], col: *c });
        }
        // smoke puffs, farthest first (alpha blended)
        let puff_range = {
            let om = smokesteel_core::math::V3::ZERO;
            let cam = game.cam_pos;
            let mut ps: Vec<(f32, SpriteInst)> = game
                .puffs
                .iter()
                .filter_map(|p| {
                    let a = p.alpha();
                    if a < 0.01 {
                        return None;
                    }
                    let k = &smokesteel_core::rocket::PUFFS[p.kind as usize];
                    let lp = p.p - om;
                    let shade = 0.9 + 0.2 * p.seed;
                    let c = [k.col[0] * shade, k.col[1] * shade, k.col[2] * shade, a];
                    Some((lp.dist_sq(cam), SpriteInst { center: [lp.x, lp.y, lp.z, p.r * 2.0], col: c }))
                })
                .collect();
            // smoke past the volumetric grid (a big world's far fires): the same puffs as soft sprites; the governor's
            // `smoke_sprites` level keeps the nearest share (effects only)
            let mut far: Vec<(f32, SpriteInst)> = self
                .smoke_vol
                .outside
                .iter()
                .filter(|o| o.2[3] >= 0.01)
                .map(|&(p, s, c)| (p.dist_sq(cam), SpriteInst { center: [p.x, p.y, p.z, s], col: [c[0], c[1], c[2], c[3].min(0.85)] }))
                .collect();
            let keep = (far.len() as f32 * game.gov.get(smokesteel_core::governor::knob::SMOKE_SPRITES)).ceil() as usize;
            if keep < far.len() {
                far.select_nth_unstable_by(keep, |a, b| a.0.total_cmp(&b.0));
                far.truncate(keep);
            }
            ps.extend(far);
            // dust off whatever broke; one the camera is inside thins out instead of whiting out the view (and filling
            // the screen many times over)
            ps.extend(game.fx.debris.dust.iter().filter_map(|d| {
                let (d2, r) = (d.p.dist_sq(cam), d.radius());
                let a = d.opacity() * ((d2.sqrt() - r * 0.35) / (r * 0.9)).clamp(0.0, 1.0);
                (a > 0.01).then(|| (d2, SpriteInst { center: [d.p.x, d.p.y, d.p.z, r * 2.0], col: [d.col[0], d.col[1], d.col[2], a] }))
            }));
            ps.extend(game.fx.flares.iter().map(|f| (f.p.dist_sq(cam), SpriteInst { center: [f.p.x, f.p.y, f.p.z, f.radius() * 2.0], col: [2.0 + f.heat(), f.hue, 0.0, f.opacity()] })));
            ps.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            let start = sprites.len() as u32;
            sprites.extend(ps.into_iter().map(|(_, s)| s));
            (start, sprites.len() as u32 - start)
        };
        // near flames: cards on the burning faces near the camera, faded out by `FLAME_NEAR_M` where the plume's
        // flame tongues take over
        let flame_range = {
            // where the flames stand changes at the fire tick (0.1 s): found every 3rd frame (they move by noise)
            if self.frame_no % 3 == 0 || self.tmp_flames.is_empty() {
                game.flame_spots(&mut self.tmp_flames);
            }
            let cam = game.cam_pos;
            let start = sprites.len() as u32;
            let far = smokesteel_core::fire::FLAME_NEAR_M;
            for f in &self.tmp_flames {
                let d = f.at.dist_sq(cam).sqrt();
                let fade = 1.0 - ((d - far * 0.55) / (far * 0.45)).clamp(0.0, 1.0);
                if fade > 0.01 {
                    // col.y: the wall's facing angle, or -1000 for a card turned to the camera (floors, tops)
                    let yaw = if f.n.y > 0.5 { -1000.0 } else { f.n.z.atan2(f.n.x) };
                    sprites.push(SpriteInst { center: [f.at.x, f.at.y, f.at.z, f.h], col: [f.w, yaw, f.k, fade] });
                }
            }
            (start, sprites.len() as u32 - start)
        };
        draws.extend(decal_draw);
        // glass: world then bodies
        for i in 0..self.chunks.len() {
            if self.chunks[i].glass.is_some() && seen[i] {
                draws.push(Draw { pipe: Pipe::Glass, mesh: MeshRef::ChunkGlass(i), first: chunk_inst[i], count: 1 });
            }
        }
        draws.extend(near_glass);
        draws.extend(body_glass);
        // additive: hot voxels, sparks/fire, beam, tracers
        self.tmp_mats.clear();
        game.hot_instances(&mut self.tmp_mats);
        game.fx.glow.instances(&mut self.tmp_mats);
        for d in &self.tmp_dots {
            self.tmp_mats.push((d.m, [d.col[0], d.col[1], d.col[2]]));
        }
        if !self.tmp_mats.is_empty() {
            let first = insts.len() as u32;
            for (m, c) in &self.tmp_mats {
                insts.push(Inst { m: *m, col: [c[0], c[1], c[2], 1.0], emis: [0.0; 4] });
            }
            draws.push(Draw { pipe: Pipe::Add, mesh: MeshRef::Prim(Prim::Cube), first, count: self.tmp_mats.len() as u32 });
        }
        // rocket motors: a bright exhaust glow, kept a few pixels wide however far the rocket is
        {
            let om = game.world_origin();
            let first = insts.len() as u32;
            for r in game.rockets.iter().filter(|r| r.burning()) {
                let k = &smokesteel_core::rocket::ROCKETS[r.kind];
                let p = gv(r.p - om);
                let d = gv(r.v).normalize_or_zero();
                let dist = (p - gv(game.cam_pos)).length();
                let s = (dist * 0.006).max(0.16) * k.size / 0.7;
                let flick = 0.85 + 0.15 * ((game.now * 61.0 + r.age * 17.0).sin());
                let g = hex(k.glow);
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::splat(s * flick), GQuat::IDENTITY, p - d * (0.5 + s * 0.4)), g, 1.6, [0.0; 3], 0.0));
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(s * 0.6, s * 2.2, s * 0.6), y_to(-d), p - d * (0.5 + s * 1.4)), [g[0], g[1] * 0.6, g[2] * 0.3], 1.0, [0.0; 3], 0.0));
            }
            let n = insts.len() as u32 - first;
            if n > 0 {
                draws.push(Draw { pipe: Pipe::Add, mesh: MeshRef::Prim(Prim::Sph86), first, count: n });
            }
        }
        // a flame tool's flame: from its nozzle to where it ends (its own length, or what it touches)
        let tl = smokesteel_core::tools::TOOLS[game.cur];
        let s = if tl.spool > 0.0 { game.lance_spool } else { 1.0 };
        if tl.flame_len > 0.0 && game.beam_on && s > 0.35 {
            let tip = gv(game.nozzle());
            let d = gv(game.beam_end) - tip;
            let l = d.length();
            if l > 0.01 {
                let q = y_to(d / l);
                let mid = tip + d * 0.5;
                let wc = (1.0 + self.flicker.f() * 0.6) * s;
                let ws = (0.7 + self.flicker.f() * 0.8) * s;
                let sheath_a = 0.18 + self.flicker.f() * 0.18;
                // flames thin with the tool's spot: a torch's is a pencil, a lance's a fat jet
                let wc = wc * tl.r / 0.15;
                let ws = ws * tl.r / 0.15 * 0.7;
                // the bright core is the inner part of the flame; the sheath runs its whole length
                let lc = l.min(tl.flame_len * 0.6);
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(0.007 * wc, lc, 0.007 * wc), q, tip + d / l * (lc * 0.5)), hex(tl.core_col), 1.0, [0.0; 3], 0.0));
                draws.push(Draw { pipe: Pipe::Add, mesh: MeshRef::Prim(Prim::OCyl6), first, count: 1 });
                let first = insts.len() as u32;
                insts.push(inst(Mat4::from_scale_rotation_translation(Vec3::new(0.03 * ws, l, 0.03 * ws), q, mid), hex(tl.sheath_col), sheath_a, [0.0; 3], 0.0));
                draws.push(Draw { pipe: Pipe::Add, mesh: MeshRef::Prim(Prim::OCyl8), first, count: 1 });
            }
        }
        // 1-pixel-ish lines become thin boxes sized to the screen
        let pix = 2.0 * (game.fov.to_radians() * 0.5).tan() / self.scene_size.1 as f32;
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
            // the round flies the path in the first part of its time: a white-hot core in a coloured glow, both a few
            // pixels wide however far; the thread of vapour behind it hangs a little longer
            let (a, b) = (gv(t.a), gv(t.b));
            let l = (b - a).length();
            let u = 1.0 - (t.t / smokesteel_core::game::TRACER_S).clamp(0.0, 1.0);
            let head = (u / 0.45 * l.max(6.0)).min(l);
            let tail = (u / 0.45 * l.max(6.0) - 7.0).clamp(0.0, l);
            let dir = (b - a) / l.max(1e-4);
            let glow = hex(if t.ap { 0x7fc4ff } else { 0xffa040 });
            // (never fatter than a finger beside the muzzle)
            let line = |a: Vec3, b: Vec3, px: f32| line(a, b, px.min(0.012 / (((a + b) * 0.5 - cam).length().max(0.05) * pix)));
            let first = insts.len() as u32;
            if let Some(m) = line(a + dir * tail, a + dir * head, 5.0) {
                insts.push(inst(m, glow, 0.7, [0.0; 3], 0.0));
            }
            if let Some(m) = line(a + dir * (tail + (head - tail) * 0.4), a + dir * head, 2.0) {
                insts.push(inst(m, [1.0, 0.96, 0.85], 3.0, [0.0; 3], 0.0));
            }
            if let Some(m) = line(a, a + dir * head, 2.5) {
                insts.push(inst(m, [0.5, 0.52, 0.55], 0.16 * (1.0 - u), [0.0; 3], 0.0));
            }
            let n = insts.len() as u32 - first;
            if n > 0 {
                draws.push(Draw { pipe: Pipe::Add, mesh: MeshRef::Prim(Prim::Cube), first, count: n });
            }
        }
        // Field radio: where a call would land (an area ring, or a column at a flood's entry point), drawn through
        // walls; running calls keep their ring, fading as they finish
        {
            use smokesteel_core::calls::{scaled, CALLS};
            let om = gv(game.world_origin());
            let mut rings: Vec<(Vec3, f32, u32, bool, f32)> = Vec::new();
            if game.cur == smokesteel_core::tools::RADIO && game.armed && !game.holstered {
                if let Some((at, _)) = game.call_aim() {
                    let kind = game.opt[smokesteel_core::tools::RADIO].min(CALLS.len() - 1);
                    let (r, _) = scaled(kind, game.call_size);
                    rings.push((gv(at) - om, r, CALLS[kind].col, CALLS[kind].point, 0.9));
                }
            }
            for c in &game.calls {
                let left = 1.0 - c.done as f32 / c.n.max(1) as f32;
                rings.push((gv(c.at) - om, c.r, CALLS[c.kind].col, CALLS[c.kind].point, 0.35 + 0.45 * left));
            }
            let first = insts.len() as u32;
            for (at, r, col, point, a) in rings {
                let at = at + Vec3::Y * 0.15;
                let col = hex(col);
                const SEG: usize = 72;
                let ring = |k: usize, rr: f32| at + Vec3::new((k as f32 / SEG as f32 * std::f32::consts::TAU).cos() * rr, 0.0, (k as f32 / SEG as f32 * std::f32::consts::TAU).sin() * rr);
                for k in 0..SEG {
                    if let Some(m) = line(ring(k, r), ring(k + 1, r), 3.0) {
                        insts.push(inst(m, col, a, [0.0; 3], 0.0));
                    }
                    // a dashed inner ring for areas
                    if !point && k % 2 == 0 {
                        if let Some(m) = line(ring(k, r * 0.5), ring(k + 1, r * 0.5), 1.5) {
                            insts.push(inst(m, col, a * 0.6, [0.0; 3], 0.0));
                        }
                    }
                }
                // centre cross, and for floods a tall column of light at the entry point
                let cr = if point { 0.6 } else { (r * 0.08).clamp(0.4, 4.0) };
                for (u, v) in [(Vec3::X, -Vec3::X), (Vec3::Z, -Vec3::Z)] {
                    if let Some(m) = line(at + u * cr, at + v * cr, 2.5) {
                        insts.push(inst(m, col, a, [0.0; 3], 0.0));
                    }
                }
                let h = if point { 8.0 } else { (r * 0.4).clamp(3.0, 25.0) };
                if let Some(m) = line(at, at + Vec3::Y * h, if point { 6.0 } else { 2.0 }) {
                    insts.push(inst(m, col, a * 0.8, [0.0; 3], 0.0));
                }
            }
            let n = insts.len() as u32 - first;
            if n > 0 {
                draws.push(Draw { pipe: Pipe::Flat, mesh: MeshRef::Prim(Prim::Cube), first, count: n });
            }
        }
        // the particle gun's Lay spot: a soft ring of light on the surface where the drops go
        if let Some(p) = game.lay_preview() {
            let first = insts.len() as u32;
            let pulse = 0.6 + 0.4 * (game.now * 5.0).sin();
            let c = gv(p) + Vec3::Y * 0.006;
            for k in 0..12 {
                let a = k as f32 / 12.0 * std::f32::consts::TAU;
                let q = GQuat::from_rotation_y(-a);
                let o = Vec3::new(a.cos(), 0.0, a.sin()) * 0.07;
                let m = Mat4::from_scale_rotation_translation(Vec3::new(0.012, 0.006, 0.038), q, c + o);
                let b = 0.5 * pulse;
                insts.push(Inst { m: m.to_cols_array_2d(), col: [0.75 * b, 0.95 * b, 1.0 * b, 1.0], emis: [0.0; 4] });
            }
            draws.push(Draw { pipe: Pipe::Add, mesh: MeshRef::Prim(Prim::Cube), first, count: 12 });
        }
        // electricity: current as blue light running along what carries it (brighter with more amps, pulses that
        // travel from high potential to low), arcs as jagged blue-white bolts with a soft glow
        {
            let e = &game.elec;
            let vmax = e.v.iter().fold(1.0f64, |m, v| m.max(v.abs())) as f32;
            let first = insts.len() as u32;
            let cam = gv(game.cam_pos);
            let t = game.now;
            for (i, &k) in e.cells.iter().enumerate() {
                let a = e.amps.get(i).copied().unwrap_or(0.0);
                if a < 0.003 {
                    continue;
                }
                let p = gv(smokesteel_core::probe::cell_pos(k));
                if (p - cam).length_squared() > 30.0 * 30.0 {
                    continue;
                }
                // a glowing filament shows its own light, not the current's
                if game.heat.contains_key(&k) && game.cell_temp(k) > 450.0 {
                    continue;
                }
                let vn = e.v[i] as f32 / vmax;
                let pulse = 0.5 + 0.5 * (vn * 18.0 + t * 9.0).sin();
                let k_a = (a / 3.0).sqrt().clamp(0.12, 1.0);
                let b = k_a * (0.35 + 0.65 * pulse) * 0.55;
                let m = Mat4::from_scale_rotation_translation(Vec3::splat(smokesteel_core::world::VS * 1.12), GQuat::IDENTITY, p);
                insts.push(Inst { m: m.to_cols_array_2d(), col: [0.18 * b, 0.45 * b, 1.0 * b, 1.0], emis: [0.0; 4] });
            }
            for &(a, b, life) in &e.arcs {
                let (a, b) = (gv(a), gv(b));
                let d = b - a;
                let len = d.length();
                if len < 1e-3 {
                    continue;
                }
                let side = d.cross(Vec3::Y).normalize_or(Vec3::X);
                let up = side.cross(d / len);
                let n = ((len / 0.05) as usize).clamp(3, 12);
                let fade = (life / 0.12).clamp(0.2, 1.0);
                let mut prev = a;
                for s in 1..=n {
                    let f = s as f32 / n as f32;
                    let j = if s == n { Vec3::ZERO } else { (side * (self.flicker.f() - 0.5) + up * (self.flicker.f() - 0.5)) * len * 0.18 };
                    let q = a + d * f + j;
                    if let Some(m) = line(prev, q, 2.5) {
                        insts.push(Inst { m: m.to_cols_array_2d(), col: [0.75 * fade, 0.88 * fade, 1.0 * fade, 1.0], emis: [0.0; 4] });
                    }
                    if let Some(m) = line(prev, q, 9.0) {
                        insts.push(Inst { m: m.to_cols_array_2d(), col: [0.08 * fade, 0.22 * fade, 0.7 * fade, 1.0], emis: [0.0; 4] });
                    }
                    prev = q;
                }
            }
            let n = insts.len() as u32 - first;
            if n > 0 {
                draws.push(Draw { pipe: Pipe::Add, mesh: MeshRef::Prim(Prim::Cube), first, count: n });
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

        // debug overlays last, grouped by (x-ray, ball)
        for (xr, ball) in [(false, false), (false, true), (true, false), (true, true)] {
            let first = insts.len() as u32;
            for d in self.debug.iter().filter(|d| d.xray == xr && d.ball == ball) {
                insts.push(Inst { m: d.m, col: d.col, emis: [0.0; 4] });
            }
            let count = insts.len() as u32 - first;
            if count > 0 {
                draws.push(Draw { pipe: if xr { Pipe::Flat } else { Pipe::Tint }, mesh: MeshRef::Prim(if ball { Prim::Sph86 } else { Prim::Cube }), first, count });
            }
        }

        self.stats.build_parts[4] = t_b3.elapsed().as_secs_f32() * 1e3;
        let t_up = std::time::Instant::now();
        self.stats.record_parts[1] = (t_up - t_build).as_secs_f32() * 1e3;
        // ---------- upload ----------
        if insts.len() > self.inst_cap {
            self.inst_cap = insts.len().next_power_of_two();
            self.inst_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("instances"),
                size: (self.inst_cap * std::mem::size_of::<Inst>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.veg_dirty = true;
        }
        // the resident vegetation block is written only when it changed (it is most of the instances)
        let sz = std::mem::size_of::<Inst>() as u64;
        let veg_end = VEG_AT + self.veg_cache.1.len();
        crate::render::wbuf(&self.queue, &self.inst_buf, 0, bytemuck::cast_slice(&insts[..VEG_AT]));
        if self.veg_dirty && !self.veg_cache.1.is_empty() {
            crate::render::wbuf(&self.queue, &self.inst_buf, VEG_AT as u64 * sz, bytemuck::cast_slice(&self.veg_cache.1));
        }
        self.veg_dirty = false;
        if insts.len() > veg_end {
            crate::render::wbuf(&self.queue, &self.inst_buf, veg_end as u64 * sz, bytemuck::cast_slice(&insts[veg_end..]));
        }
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
            crate::render::wbuf(&self.queue, &self.sprite_buf, 0, bytemuck::cast_slice(&sprites));
        }

        let t_enc = std::time::Instant::now();
        self.stats.record_parts[2] = (t_enc - t_up).as_secs_f32() * 1e3;
        // ---------- target ----------
        self.stats.draws = (draws.len() + shadow_draws.len()) as u32;
        if self.count_kinds {
            let mut k: Vec<(&'static str, [u32; 3])> = Vec::new();
            for (j, list) in [&draws, &shadow_draws, &shadow2_draws].into_iter().enumerate() {
                for d in list.iter() {
                    let name = d.mesh.kind();
                    match k.iter_mut().find(|e| e.0 == name) {
                        Some(e) => e.1[j] += 1,
                        None => {
                            let mut c = [0; 3];
                            c[j] = 1;
                            k.push((name, c));
                        }
                    }
                }
            }
            self.draw_kinds = k.iter().map(|(n, c)| format!("{n} {}/{}/{}", c[0], c[1], c[2])).collect::<Vec<_>>().join(", ");
        }
        self.stats.instances = (insts.len() + sprites.len()) as u32;
        // pooled runs (ground tiles, far LOD clusters) → indirect arguments, one upload for all three lists
        let n_lit = draws.iter().take_while(|d| matches!(d.pipe, Pipe::Lit | Pipe::Decal)).count();
        let mut args = Vec::new();
        let steps_sh = self.plan(&shadow_draws, &mut args, None);
        let steps_sh2 = self.plan(&shadow2_draws, &mut args, None);
        let steps_lit = self.plan(&draws[..n_lit], &mut args, Some((&insts, gv(game.cam_pos))));
        if self.multi_draw && !args.is_empty() {
            if args.len() > self.indirect_cap {
                self.indirect_cap = args.len().next_power_of_two();
                self.indirect_buf = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("indirect"), size: self.indirect_cap as u64 * 20, usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            }
            let bytes: Vec<u8> = args.iter().flat_map(|a| a.as_bytes().iter().copied()).collect();
            crate::render::wbuf(&self.queue, &self.indirect_buf, 0, &bytes);
        }
        self.stats.calls = steps_sh.len() as u32 + steps_sh2.len() as u32 + steps_lit.len() as u32 + (draws.len() - n_lit) as u32;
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
        self.fog.encode_shift(&mut enc);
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
            self.run_steps(&mut pass, &shadow_draws, &steps_sh, &args, None);
        }
        if self.shadows && !shadow2_draws.is_empty() {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow far"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow2_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.shadow);
            pass.set_bind_group(0, &self.shadow2_bind, &[]);
            pass.set_vertex_buffer(1, self.inst_buf.slice(..));
            self.run_steps(&mut pass, &shadow2_draws, &steps_sh2, &args, None);
        }
        ts(&mut enc, 1, &self.gpu_timer);
        // GI probe updates (read the shadow pass's output; the passes below sample the result)
        self.gi.encode(&self.queue, &mut enc, &self.bind);
        self.gi.eye_record(&mut enc, [game.cam_pos.x, game.cam_pos.y, game.cam_pos.z]);
        self.lshadow.encode(&mut enc, &self.bind[self.gi.cur]);
        self.fog.encode(&mut enc, &self.bind[self.gi.cur]);
        self.stats.gi_probes = self.gi.probes;
        self.stats.exposure = self.gi.exposure;
        ts(&mut enc, 2, &self.gpu_timer);
        // glass is drawn after the scene is resolved (it bends and blurs what is behind it)
        let draw_list = |pass: &mut wgpu::RenderPass, list: &[Draw]| {
            let mut cur: Option<Pipe> = None;
            let mut bound: Option<u16> = None;
            for d in list {
                if cur != Some(d.pipe) {
                    pass.set_pipeline(match d.pipe {
                        Pipe::Lit => &self.lit,
                        Pipe::Glass => &self.glass,
                        Pipe::Decal => &self.decal,
                        Pipe::Add => &self.add,
                        Pipe::Flat => &self.flat,
                        Pipe::Tint => &self.tint,
                    });
                    cur = Some(d.pipe);
                    pass.set_vertex_buffer(1, self.inst_buf.slice(..));
                }
                self.draw_one(pass, d, &mut bound);
            }
        };
        let pp = &self.post;
        // 1. opaque scene (MSAA), resolved for refraction (water, glass); depth kept for the passes that follow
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
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_bind_group(0, &self.bind[self.gi.cur], &[]);
            let pipe_of = |p: Pipe| match p {
                Pipe::Lit => &self.lit,
                Pipe::Glass => &self.glass,
                Pipe::Decal => &self.decal,
                Pipe::Add => &self.add,
                Pipe::Flat => &self.flat,
                Pipe::Tint => &self.tint,
            };
            self.run_steps(&mut pass, &draws[..n_lit], &steps_lit, &args, Some(&pipe_of));
            if self.big_sky {
                pass.set_pipeline(&self.sky);
                pass.set_bind_group(0, &self.bind[self.gi.cur], &[]);
                pass.draw(0..3, 0..1);
            }
        }
        ts(&mut enc, 3, &self.gpu_timer);
        // 2. screen-space water
        let has_water = water_range.1 > 0 || surf_on;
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
            pass.set_bind_group(0, &self.bind[self.gi.cur], &[]);
            pass.set_bind_group(1, bg, &[]);
            pass.draw(0..3, 0..1);
        };
        // big clouds (shows, far plumes): marched in the same half-res pass as the near smoke
        let clouds = game.clouds();
        {
            let mut cu: CloudsU = bytemuck::Zeroable::zeroed();
            cu.n = [clouds.len() as u32, 0, 0, 0];
            for (i, c) in clouds.iter().enumerate() {
                cu.c[i] = CloudU {
                    p: [c.at.x, c.at.y, c.at.z, c.kind as f32],
                    a: c.a,
                    b: c.b,
                    c0: [c.smoke[0], c.smoke[1], c.smoke[2], c.t],
                    c1: [c.fire[0], c.fire[1], c.fire[2], 0.0],
                    c2: [c.dust[0], c.dust[1], c.dust[2], 0.0],
                };
            }
            self.queue.write_buffer(&self.cloud_buf, 0, bytemuck::bytes_of(&cu));
            // impact rings on liquid (x, z, start time, radius); empty rows have radius 0
            let mut rp = [[0.0f32; 4]; RIPPLE_ROWS];
            for (k, r) in game.cols.ripples.iter().rev().take(RIPPLE_ROWS).enumerate() {
                rp[k] = *r;
            }
            self.queue.write_buffer(&self.post_shared.looks, (MAX_LOOKS * 5 * 16) as u64, bytemuck::cast_slice(&rp));
        }
        let has_smoke = smoke_box.is_some() || !clouds.is_empty();
        let has_glass = draws[n_lit..].iter().any(|d| d.pipe == Pipe::Glass);
        if has_water || has_smoke || has_fog || has_glass {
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
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, &self.bind[self.gi.cur], &[]);
                pass.set_bind_group(1, &pp.bg_w, &[]);
                pass.set_vertex_buffer(0, self.quad.vbuf.slice(..));
                pass.set_vertex_buffer(1, self.sprite_buf.slice(..));
                pass.set_index_buffer(self.quad.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.quad.count, 0, water_range.0..water_range.0 + water_range.1);
                // liquid surfaces: open water, then column pages
                pass.set_pipeline(if k == 0 { &self.p_csdepth } else { &self.p_csthick });
                for m in self.lake.iter().chain(self.pools.iter()).chain(self.col_meshes.values().filter_map(|e| e.1.as_ref())) {
                    pass.set_vertex_buffer(0, m.vbuf.slice(..));
                    pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..m.count, 0, 0..1);
                }
            }
            full(&mut enc, "blur h", &pp.fa, &self.p_blur_h, &pp.bg_bh);
            full(&mut enc, "blur v", &pp.fb, &self.p_blur_v, &pp.bg_bv);
        }
        ts(&mut enc, 4, &self.gpu_timer);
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
            pass.set_bind_group(0, &self.bind[self.gi.cur], &[]);
            pass.set_bind_group(1, &pp.bg_w, &[]);
            pass.set_bind_group(2, &self.smoke_bind, &[]);
            pass.draw(0..3, 0..1);
        }
        // glass behind glass: the nearest layer's depth, then the panes behind it over the opaque scene, resolved
        // again for the front layer to sample (`fluid.wgsl` glass layers)
        if has_glass {
            let glass: Vec<&Draw> = draws[n_lit..].iter().filter(|d| d.pipe == Pipe::Glass).collect();
            let list = |pass: &mut wgpu::RenderPass| {
                let mut bound: Option<u16> = None;
                pass.set_vertex_buffer(1, self.inst_buf.slice(..));
                for d in &glass {
                    self.draw_one(pass, d, &mut bound);
                }
            };
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("glass z"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &pp.gzl,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: 1e9, g: 0.0, b: 0.0, a: 0.0 }), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &pp.gz,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&self.glass_z);
                pass.set_bind_group(0, &self.bind[self.gi.cur], &[]);
                pass.set_bind_group(1, &pp.bg_w, &[]);
                list(&mut pass);
            }
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("glass back"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &pp.msaa,
                        resolve_target: Some(&pp.scene_g),
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &pp.depth,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&self.glass_back);
                pass.set_bind_group(0, &self.bind[self.gi.cur], &[]);
                pass.set_bind_group(1, &pp.bg_gback, &[]);
                list(&mut pass);
            }
        }
        // 3. water surface, glow, smoke, overlays on top of the scene
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &pp.msaa,
                    resolve_target: Some(self.postfx.hdr()),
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
            pass.set_bind_group(0, &self.bind[self.gi.cur], &[]);
            if has_water {
                pass.set_pipeline(&self.p_wcomp);
                pass.set_bind_group(1, &pp.bg_comp, &[]);
                pass.draw(0..3, 0..1);
            }
            let rest = &draws[n_lit..];
            // the front glass layer samples the scene with the panes behind it (only glass reads this group's
            // extra textures among these draws)
            pass.set_bind_group(1, if has_glass { &pp.bg_gfront } else { &pp.bg_comp }, &[]);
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
            if has_fog {
                pass.set_pipeline(&self.p_fog);
                pass.set_bind_group(1, &pp.bg_comp, &[]);
                pass.set_bind_group(2, &self.fog.bind_fs, &[]);
                pass.draw(0..3, 0..1);
            }
            for m in self.cascade.iter().chain(self.falls.iter()) {
                pass.set_pipeline(&self.p_fall);
                pass.set_vertex_buffer(0, m.vbuf.slice(..));
                pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..m.count, 0, 0..1);
            }
            if puff_range.1 > 0 {
                pass.set_pipeline(&self.p_puff);
                pass.set_vertex_buffer(0, self.quad.vbuf.slice(..));
                pass.set_vertex_buffer(1, self.sprite_buf.slice(..));
                pass.set_index_buffer(self.quad.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.quad.count, 0, puff_range.0..puff_range.0 + puff_range.1);
            }
            if flame_range.1 > 0 {
                pass.set_pipeline(&self.p_flame);
                pass.set_vertex_buffer(0, self.quad.vbuf.slice(..));
                pass.set_vertex_buffer(1, self.sprite_buf.slice(..));
                pass.set_index_buffer(self.quad.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.quad.count, 0, flame_range.0..flame_range.0 + flame_range.1);
            }
            draw_list(&mut pass, &rest[n_before_smoke..]);
        }
        // 4. meter, bloom and tone map onto the screen (with fumes shimmering over acid)
        self.postfx.haze = if self.fumes { acid_fumes(game, vp) } else { Vec::new() };
        self.postfx.time = game.now;
        self.postfx.encode(&self.queue, &mut enc, &view);
        ts(&mut enc, 5, &self.gpu_timer);
        let rec = t_rec.elapsed().as_secs_f32() * 1000.0 - acquire_ms;
        let t_hud = std::time::Instant::now();
        overlay(&self.device, &self.queue, &mut enc, &view);
        self.stats.hud_ms = t_hud.elapsed().as_secs_f32() * 1000.0;
        self.stats.record_ms = rec;
        self.stats.record_parts[3] = rec - self.stats.record_parts[0] - self.stats.record_parts[1] - self.stats.record_parts[2];
        ts(&mut enc, 6, &self.gpu_timer);
        // resolve timestamps into a free readback slot (skipped if all are still in flight)
        let mut mapped_slot = None;
        if let Some(g) = &mut self.gpu_timer {
            let slot = g.ring % g.read.len();
            if g.read[slot].1.load(std::sync::atomic::Ordering::Acquire) == RB_FREE {
                enc.resolve_query_set(&g.qs, 0..TS_N, &g.resolve, 0);
                enc.copy_buffer_to_buffer(&g.resolve, 0, &g.read[slot].0, 0, TS_N as u64 * 8);
                g.read[slot].2.set(self.frame_no);
                mapped_slot = Some(slot);
                g.ring += 1;
            }
        }
        let t_pr = std::time::Instant::now();
        self.submit_t = Some(t_pr);
        self.stats.upload_kb = take_uploads() as f32 / 1024.0;
        let tf = smokesteel_core::bodies::Tdbg::new("f_finish");
        let cb = enc.finish();
        drop(tf);
        let tf = smokesteel_core::bodies::Tdbg::new("f_submit");
        self.queue.submit(Some(cb));
        drop(tf);
        self.gi.eye_after_submit();
        self.postfx.after_submit();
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
        let Some(g) = &mut self.gpu_timer else {
            self.stats.gpu = None;
            return;
        };
        self.device.poll(wgpu::Maintain::Poll);
        // oldest ready slot first, so the frame-to-frame period runs forward
        let mut ready: Vec<usize> = (0..g.read.len()).filter(|&i| g.read[i].1.load(std::sync::atomic::Ordering::Acquire) == RB_READY).collect();
        ready.sort_by_key(|&i| g.read[i].2.get());
        for i in ready {
            let (buf, flag, frame) = &g.read[i];
            {
                let data = buf.slice(..).get_mapped_range();
                let t: &[u64] = bytemuck::cast_slice(&data);
                let ms = |a: usize, b: usize| (t[b].wrapping_sub(t[a])) as f32 * g.period_ns / 1e6;
                if t[6] > t[0] {
                    let seg = [ms(0, 1), ms(1, 2), ms(2, 3), ms(3, 4), ms(4, 5), ms(5, 6)];
                    let busy = ms(0, 6);
                    let f = frame.get();
                    let period = match g.last_end {
                        Some((lf, le)) if f > lf && t[6] > le => (t[6] - le) as f32 * g.period_ns / 1e6 / (f - lf) as f32,
                        _ => busy,
                    };
                    g.last_end = Some((f, t[6]));
                    if seg.iter().all(|v| v.is_finite() && *v < 1000.0) && busy < 1000.0 {
                        self.stats.gpu = Some(GpuTime { seg, busy, period: period.max(busy) });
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

/// The shaders carry the world and grid sizes as literals; fail loudly at start if the world was resized and a
/// shader was not (a stale size reads past the occupancy and paints black patches).
fn check_shader_dims() {
    use smokesteel_core::world::{NX, NY, NZ};
    let want = [
        (include_str!("voxel.wgsl"), format!("c.x >= {NX} || c.y >= {NY} || c.z >= {NZ}")),
        (include_str!("voxel.wgsl"), format!("vec3<f32>({}.0, {}.0, {}.0)", NX / 4, NY / 4, NZ / 4)),
        (include_str!("gi.wgsl"), format!("vec3<i32>({}, {}, {})", NX / 4, NY / 4, NZ / 4)),
        (include_str!("fog_cs.wgsl"), format!("vec3<i32>({NX}, {NY}, {NZ})")),
    ];
    for (src, s) in want {
        assert!(src.contains(&s), "shader world size out of date: expected `{s}`");
    }
    let room = format!("vec3<f32>({:.1}, {:.1}, {:.1})", NX as f32 * 0.05, smokesteel_core::fluids::SMOKE_TOP, NZ as f32 * 0.05);
    assert!(include_str!("smoke.wgsl").contains(&room), "smoke.wgsl ROOM out of date: expected `{room}`");
}
