//! Meshing: one quad per exposed voxel face with per-corner ambient occlusion (same rule as the prototype), for
//! world chunks and loose bodies alike, plus simple primitive meshes (box, cylinder, cone, sphere) for tools.

use bytemuck::{Pod, Zeroable};
use smokesteel_core::bodies::Body;
use smokesteel_core::material::{color_of, material};
use smokesteel_core::world::{chunk_index, idx, World, CS, CX, CY, CZ, NX, NY, NZ, VS};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub nrm: [f32; 3],
    /// sRGB colour plus ambient occlusion (0..1) in w.
    pub col: [f32; 4],
    /// Material row whose `Surface` shades this vertex (0 = plain: tools, props, people).
    pub surf: f32,
}

#[derive(Default)]
pub struct MeshData {
    pub verts: Vec<Vertex>,
    pub idx: Vec<u32>,
}

pub struct ChunkMesh {
    pub chunk: usize,
    pub opaque: MeshData,
    /// Bedrock faces: lit and shadowed like the rest but never cast shadows (prototype draws bedrock as planes).
    pub bed: MeshData,
    pub glass: MeshData,
}

/// (normal, U, V) with U x V = normal so quads wind counter-clockwise seen from outside.
const FACES: [([i32; 3], [i32; 3], [i32; 3]); 6] = [
    ([1, 0, 0], [0, 1, 0], [0, 0, 1]),
    ([-1, 0, 0], [0, 0, 1], [0, 1, 0]),
    ([0, 1, 0], [0, 0, 1], [1, 0, 0]),
    ([0, -1, 0], [1, 0, 0], [0, 0, 1]),
    ([0, 0, 1], [1, 0, 0], [0, 1, 0]),
    ([0, 0, -1], [0, 1, 0], [1, 0, 0]),
];
const AOF: [f32; 4] = [0.52, 0.7, 0.85, 1.0];

fn lin3(c: [f32; 3]) -> [f32; 3] {
    c
}

/// Mesh cells [x0,x1)×[y0,y1)×[z0,z1) of any grid. `get` returns the material (outside cells too), `col` the sRGB colour.
#[allow(clippy::too_many_arguments)]
pub fn mesh_grid(
    get: &dyn Fn(i32, i32, i32) -> u8,
    col: &dyn Fn(i32, i32, i32, u8) -> [f32; 3],
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    offset: [f32; 3],
    plain: bool,
    opaque_out: &mut MeshData,
    glass_out: &mut MeshData,
    bed_out: Option<&mut MeshData>,
) {
    mesh_grid_ex(get, false, col, x0, y0, z0, x1, y1, z1, offset, plain, opaque_out, glass_out, bed_out)
}

/// `mesh_grid`; with `no_ground` natural ground (`smooth` materials) is left out, it is drawn by the ground tiles
/// (`ground.rs`), and faces of other solids against it stay (a wall's foot meets the smooth ground surface).
#[allow(clippy::too_many_arguments)]
pub fn mesh_grid_ex(
    get: &dyn Fn(i32, i32, i32) -> u8,
    no_ground: bool,
    col: &dyn Fn(i32, i32, i32, u8) -> [f32; 3],
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    offset: [f32; 3],
    plain: bool,
    opaque_out: &mut MeshData,
    glass_out: &mut MeshData,
    bed_out: Option<&mut MeshData>,
) {
    mesh_styled(get, no_ground, col, &|_, _, _, _| 1.0, None, x0, y0, z0, x1, y1, z1, offset, plain, opaque_out, glass_out, bed_out)
}

/// `mesh_grid_ex` with each cell's fill (P0 look test, `pmesh.rs`): in a surface style the opaque cells are meshed as
/// a surface through their fill; glass and bedrock stay cubes. Plain meshes (people) always stay cubes.
#[allow(clippy::too_many_arguments)]
pub fn mesh_styled(
    get: &dyn Fn(i32, i32, i32) -> u8,
    no_ground: bool,
    col: &dyn Fn(i32, i32, i32, u8) -> [f32; 3],
    fill: &dyn Fn(i32, i32, i32, u8) -> f32,
    sky: Option<&dyn Fn([f32; 3], [f32; 3]) -> f32>,
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    offset: [f32; 3],
    plain: bool,
    opaque_out: &mut MeshData,
    glass_out: &mut MeshData,
    bed_out: Option<&mut MeshData>,
) {
    if plain || crate::pmesh::style() == 0 {
        return mesh_faces(get, no_ground, col, x0, y0, z0, x1, y1, z1, offset, plain, opaque_out, glass_out, bed_out);
    }
    // glass (panes, ice) and bedrock stay cube faces; every other solid is a surface
    let mut skip = MeshData::default();
    mesh_faces_ex(get, no_ground, col, x0, y0, z0, x1, y1, z1, offset, plain, true, &mut skip, glass_out, bed_out);
    crate::pmesh::nets_box(get, no_ground, col, fill, [x0, y0, z0], [x1, y1, z1], offset, false, sky, opaque_out);
}

#[allow(clippy::too_many_arguments)]
fn mesh_faces(
    get: &dyn Fn(i32, i32, i32) -> u8,
    no_ground: bool,
    col: &dyn Fn(i32, i32, i32, u8) -> [f32; 3],
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    offset: [f32; 3],
    plain: bool,
    opaque_out: &mut MeshData,
    glass_out: &mut MeshData,
    bed_out: Option<&mut MeshData>,
) {
    mesh_faces_ex(get, no_ground, col, x0, y0, z0, x1, y1, z1, offset, plain, false, opaque_out, glass_out, bed_out)
}

/// `mesh_faces`; with `special_only` only glass and bedrock (the rest is meshed as a surface).
#[allow(clippy::too_many_arguments)]
fn mesh_faces_ex(
    get: &dyn Fn(i32, i32, i32) -> u8,
    no_ground: bool,
    col: &dyn Fn(i32, i32, i32, u8) -> [f32; 3],
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    offset: [f32; 3],
    plain: bool,
    special_only: bool,
    opaque_out: &mut MeshData,
    glass_out: &mut MeshData,
    mut bed_out: Option<&mut MeshData>,
) {
    let occ = |x: i32, y: i32, z: i32| {
        let m = get(x, y, z);
        m != 0 && !material(m).glass
    };
    // natural ground: corner darkening only from things that are not ground themselves (a wall on the grass still
    // shades it; the grass's own 5 cm steps do not)
    let occ_hard = |x: i32, y: i32, z: i32| {
        let m = get(x, y, z);
        m != 0 && !material(m).glass && !material(m).smooth
    };
    // smooth slope normal at lattice corner (x, y, z): minus the solid cells' centroid offset over the 4³ cells
    // around it, memoised per corner
    let mut normals: std::collections::HashMap<(i32, i32, i32), [f32; 3]> = std::collections::HashMap::new();
    let mut corner_normal = |x: i32, y: i32, z: i32| -> [f32; 3] {
        *normals.entry((x, y, z)).or_insert_with(|| {
            let mut g = [0.0f32; 3];
            for dy in -2..2 {
                for dz in -2..2 {
                    for dx in -2..2 {
                        if get(x + dx, y + dy, z + dz) != 0 {
                            g[0] -= dx as f32 + 0.5;
                            g[1] -= dy as f32 + 0.5;
                            g[2] -= dz as f32 + 0.5;
                        }
                    }
                }
            }
            let l = (g[0] * g[0] + g[1] * g[1] + g[2] * g[2]).sqrt();
            if l < 1e-3 {
                [0.0, 1.0, 0.0]
            } else {
                [g[0] / l, g[1] / l, g[2] / l]
            }
        })
    };
    for y in y0..y1 {
        for z in z0..z1 {
            for x in x0..x1 {
                let m = get(x, y, z);
                if m == 0 {
                    continue;
                }
                let glass = material(m).glass;
                if no_ground && !glass && material(m).smooth {
                    continue;
                }
                if special_only && !glass && !(m == smokesteel_core::material::id::BEDROCK && bed_out.is_some()) {
                    continue;
                }
                let smooth = !plain && material(m).smooth;
                let lin = lin3(col(x, y, z, m));
                for (n, u, v) in FACES {
                    let (nx, ny, nz) = (x + n[0], y + n[1], z + n[2]);
                    let nm = get(nx, ny, nz);
                    let visible = if glass { nm == 0 } else { nm == 0 || material(nm).glass || (no_ground && material(nm).smooth) };
                    if !visible {
                        continue;
                    }
                    let dst = if glass {
                        &mut *glass_out
                    } else if m == smokesteel_core::material::id::BEDROCK && bed_out.is_some() {
                        bed_out.as_deref_mut().unwrap()
                    } else {
                        &mut *opaque_out
                    };
                    let base = dst.verts.len() as u32;
                    let mut ao = [3u8; 4];
                    for (k, (cu, cv)) in [(0, 0), (1, 0), (1, 1), (0, 1)].into_iter().enumerate() {
                        if !glass {
                            let su = if cu == 1 { 1 } else { -1 };
                            let sv = if cv == 1 { 1 } else { -1 };
                            let o = |a: i32, b: i32, c: i32| if smooth { occ_hard(a, b, c) } else { occ(a, b, c) };
                            let s1 = o(nx + u[0] * su, ny + u[1] * su, nz + u[2] * su);
                            let s2 = o(nx + v[0] * sv, ny + v[1] * sv, nz + v[2] * sv);
                            let cc = o(nx + u[0] * su + v[0] * sv, ny + u[1] * su + v[1] * sv, nz + u[2] * su + v[2] * sv);
                            ao[k] = if s1 && s2 { 0 } else { 3 - (s1 as u8 + s2 as u8 + cc as u8) };
                        }
                        let mut p = [x, y, z];
                        for a in 0..3 {
                            if n[a] > 0 {
                                p[a] += 1;
                            }
                            p[a] += u[a] * cu + v[a] * cv;
                        }
                        let nrm = if smooth {
                            // the slope normal, kept on the face's side so a riser never lights from behind
                            let c = corner_normal(p[0], p[1], p[2]);
                            let f = [n[0] as f32, n[1] as f32, n[2] as f32];
                            let k = c[0] * f[0] + c[1] * f[1] + c[2] * f[2];
                            if k > 0.05 {
                                c
                            } else {
                                let t = [c[0] + f[0] * (0.05 - k), c[1] + f[1] * (0.05 - k), c[2] + f[2] * (0.05 - k)];
                                let l = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt().max(1e-4);
                                [t[0] / l, t[1] / l, t[2] / l]
                            }
                        } else {
                            [n[0] as f32, n[1] as f32, n[2] as f32]
                        };
                        dst.verts.push(Vertex {
                            pos: [p[0] as f32 * VS + offset[0], p[1] as f32 * VS + offset[1], p[2] as f32 * VS + offset[2]],
                            nrm,
                            col: [lin[0], lin[1], lin[2], AOF[ao[k] as usize]],
                            surf: if plain { 0.0 } else { m as f32 },
                        });
                    }
                    // flip the diagonal so AO interpolates without the usual anisotropy
                    if ao[0] as u16 + ao[2] as u16 > ao[1] as u16 + ao[3] as u16 {
                        dst.idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
                    } else {
                        dst.idx.extend_from_slice(&[base + 1, base + 2, base + 3, base + 1, base + 3, base]);
                    }
                }
            }
        }
    }
}

/// What lies outside the voxel window in a big world: the world store, and the window's origin (global cells).
pub struct Outside<'a> {
    pub store: &'a smokesteel_core::store::Store,
    pub origin: (i32, i32, i32),
    /// Occupancy for the baked sky light (`occ.rs`).
    pub occ: &'a crate::occ::Occ,
    pub win: &'a crate::occ::WinOcc,
}

/// Cells of margin read around a chunk (the surface mesher and its shading look this far past the chunk's edge).
const PAD: i32 = 2;

pub fn mesh_chunk(w: &World, ci: usize, big: Option<&Outside>) -> ChunkMesh {
    let cx = ci as i32 % CX;
    let cz = (ci as i32 / CX) % CZ;
    let cy = ci as i32 / (CX * CZ);
    let mut out = ChunkMesh { chunk: chunk_index(cx, cy, cz), opaque: MeshData::default(), bed: MeshData::default(), glass: MeshData::default() };
    // a big world draws its voxels from the store (`near.rs`), not from the window
    if big.is_some() && !MESH_WINDOW.load(std::sync::atomic::Ordering::Relaxed) {
        return out;
    }
    mesh_chunk_into(w, ci, big, &mut out);
    out
}

/// Mesh the window's own chunks in a big world too (`mtime` timing only).
pub static MESH_WINDOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn mesh_chunk_into(w: &World, ci: usize, big: Option<&Outside>, out: &mut ChunkMesh) {
    let no_ground = big.is_some();
    let cx = ci as i32 % CX;
    let cz = (ci as i32 / CX) % CZ;
    let cy = ci as i32 / (CX * CZ);
    let y0 = if cy == 0 { -1 } else { cy * CS };
    let inside = |x: i32, y: i32, z: i32| x >= 0 && z >= 0 && x < NX && z < NZ && y >= 0 && y < NY;
    // the bottom row also meshes the layer just under the window (`World::floor`): dig down to the window floor and
    // the hole shows the ground that continues below, never the sky. In a big world everything else past the
    // window's edge comes from the store, so a surface carries on across the edge instead of closing there.
    let raw = |x: i32, y: i32, z: i32| {
        if inside(x, y, z) {
            return w.mat[idx(x, y, z)];
        }
        if y == -1 && x >= 0 && z >= 0 && x < NX && z < NZ {
            return w.floor[(x + NX * z) as usize];
        }
        match big {
            Some(b) => b.store.cell(x + b.origin.0, y + b.origin.1, z + b.origin.2),
            None => w.get(x, y, z),
        }
    };
    // the chunk and its margin, read once; past the window, one terrain column per (x, z) (the terrain's noise is
    // the costly part of a stored cell)
    let lo = [cx * CS - PAD, y0 - PAD, cz * CS - PAD];
    let n = [CS + 2 * PAD, (cy + 1) * CS - y0 + 2 * PAD, CS + 2 * PAD];
    let mut cache = vec![0u8; (n[0] * n[1] * n[2]) as usize];
    for z in 0..n[2] {
        for x in 0..n[0] {
            let (wx, wz) = (lo[0] + x, lo[2] + z);
            let mut col_info: Option<smokesteel_core::terrain::Column> = None;
            for y in 0..n[1] {
                let wy = lo[1] + y;
                let m = match big {
                    Some(b) if !inside(wx, wy, wz) && !(wy == -1 && wx >= 0 && wz >= 0 && wx < NX && wz < NZ) => {
                        let (gx, gy, gz) = (wx + b.origin.0, wy + b.origin.1, wz + b.origin.2);
                        let k = smokesteel_core::store::Store::key_of(gx, gy, gz);
                        if let Some(ch) = b.store.edited.get(&k) {
                            let sc = smokesteel_core::store::SC;
                            ch.get(gx - k.0 * sc, gy - k.1 * sc, gz - k.2 * sc)
                        } else if let Some(m) = b.store.terrain.structures.cell(gx, gy, gz) {
                            m
                        } else {
                            let t = &b.store.terrain;
                            let (fx, fz) = ((gx as f32 + 0.5) * VS, (gz as f32 + 0.5) * VS);
                            let c = col_info.get_or_insert_with(|| t.column(fx, fz));
                            t.mat_below(c, fx, fz, c.h - (gy as f32 + 0.5) * VS)
                        }
                    }
                    _ => raw(wx, wy, wz),
                };
                cache[(x + n[0] * (z + n[2] * y)) as usize] = m;
            }
        }
    }
    let get = |x: i32, y: i32, z: i32| {
        let (a, b, c) = (x - lo[0], y - lo[1], z - lo[2]);
        if a >= 0 && b >= 0 && c >= 0 && a < n[0] && b < n[1] && c < n[2] {
            cache[(a + n[0] * (c + n[2] * b)) as usize]
        } else {
            raw(x, y, z)
        }
    };
    let col = |x: i32, y: i32, z: i32, m: u8| {
        if !inside(x, y, z) {
            let o = big.map_or(w.shade_origin, |b| b.origin);
            return color_of(m, if material(m).smooth { 128 } else { smokesteel_core::world::shade_for(m, x + o.0, y + o.1, z + o.2) }, 0, 0);
        }
        let i = idx(x, y, z);
        // natural ground takes its cell-to-cell tone from the shader's world-space ground texture (the same at every
        // distance and level of detail), so its vertices carry the plain material colour
        color_of(m, if material(m).smooth { 128 } else { w.shade[i] }, w.crack[i], w.burn[i])
    };
    // wood thins as it chars; cells part-way through acid or melting carry their own fill
    let fill = |x: i32, y: i32, z: i32, m: u8| {
        if !inside(x, y, z) {
            return 1.0;
        }
        let i = idx(x, y, z);
        let mut f = crate::pmesh::fill_of(i).unwrap_or(1.0);
        if material(m).ignite > 0.0 {
            f = f.min(1.0 - 0.45 * w.burn[i] as f32 / 15.0);
        }
        f
    };
    // big world: sky light baked from world occupancy (the same rule as the far meshes, so no light band at the
    // window's edge)
    let block = big.map(|b| {
        let src = crate::occ::Src { store: b.store, occ: b.occ, win: Some((b.win, b.origin)) };
        let o = b.origin;
        (crate::occ::Block::around(&src, [lo[0] + PAD + o.0, lo[1] + PAD + o.1, lo[2] + PAD + o.2], [(cx + 1) * CS + o.0, (cy + 1) * CS + o.1, (cz + 1) * CS + o.2]), [o.0 as f32 * VS, o.1 as f32 * VS, o.2 as f32 * VS])
    });
    let sky_fn = |p: [f32; 3], nr: [f32; 3]| {
        let (b, om) = block.as_ref().unwrap();
        b.vis([p[0] + om[0], p[1] + om[1], p[2] + om[2]], nr)
    };
    let sky: Option<&dyn Fn([f32; 3], [f32; 3]) -> f32> = if block.is_some() { Some(&sky_fn) } else { None };
    mesh_styled(&get, no_ground, &col, &fill, sky, cx * CS, y0, cz * CS, (cx + 1) * CS, (cy + 1) * CS, (cz + 1) * CS, [0.0; 3], false, &mut out.opaque, &mut out.glass, Some(&mut out.bed));
}

/// Mesh a list of chunks in parallel on all cores.
pub fn mesh_chunks(w: &World, list: &[usize], big: Option<&Outside>) -> Vec<ChunkMesh> {
    if list.len() <= 2 {
        return list.iter().map(|&c| mesh_chunk(w, c, big)).collect();
    }
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).max(1);
    let per = list.len().div_ceil(threads);
    std::thread::scope(|s| {
        let handles: Vec<_> = list.chunks(per).map(|part| s.spawn(move || part.iter().map(|&c| mesh_chunk(w, c, big)).collect::<Vec<_>>())).collect();
        handles.into_iter().flat_map(|h| h.join().expect("mesher thread panicked")).collect()
    })
}

pub fn mesh_all(w: &World, big: Option<&Outside>) -> Vec<ChunkMesh> {
    let all: Vec<usize> = (0..(CX * CY * CZ) as usize).collect();
    mesh_chunks(w, &all, big)
}

/// Mesh a hinged part (door, lid) in its own frame: cells at their closed-pose offsets from the pivot.
pub fn mesh_hinge(h: &smokesteel_core::interact::Hinge) -> (MeshData, MeshData) {
    let (mut o, mut g) = (MeshData::default(), MeshData::default());
    if h.cells.is_empty() {
        return (o, g);
    }
    let mut lo = [i32::MAX; 3];
    let mut hi = [i32::MIN; 3];
    let mut map = std::collections::HashMap::new();
    for c in &h.cells {
        for a in 0..3 {
            lo[a] = lo[a].min(c.o[a]);
            hi[a] = hi[a].max(c.o[a] + 1);
        }
        map.insert((c.o[0], c.o[1], c.o[2]), *c);
    }
    let get = |x: i32, y: i32, z: i32| map.get(&(x, y, z)).map_or(0, |c| c.m);
    let col = |x: i32, y: i32, z: i32, _m: u8| {
        let c = map[&(x, y, z)];
        color_of(c.m, c.s, c.c, c.b)
    };
    mesh_grid(&get, &col, lo[0], lo[1], lo[2], hi[0], hi[1], hi[2], [0.0; 3], false, &mut o, &mut g, None);
    (o, g)
}

/// Mesh a loose body in its own space, centred on its centre of mass.
pub fn mesh_body(b: &Body) -> (MeshData, MeshData) {
    let (mut o, mut g) = (MeshData::default(), MeshData::default());
    let get = |x: i32, y: i32, z: i32| b.get(x, y, z);
    let col = |x: i32, y: i32, z: i32, _m: u8| b.color(b.idx(x, y, z));
    mesh_grid(&get, &col, 0, 0, 0, b.w, b.h, b.d, [-b.c.x, -b.c.y, -b.c.z], false, &mut o, &mut g, None);
    (o, g)
}

/// Mesh one character part in its own frame (pivot at the origin). Tissue ids are not world materials, so every
/// filled cell meshes as a plain opaque solid and takes its colour (with soaked blood) from the part.
pub fn mesh_part(p: &smokesteel_core::character::Part) -> MeshData {
    let (mut o, mut g) = (MeshData::default(), MeshData::default());
    let get = |x: i32, y: i32, z: i32| if p.get(x, y, z) != 0 { smokesteel_core::material::id::WOOD } else { 0 };
    let col = |x: i32, y: i32, z: i32, _m: u8| p.color(p.idx(x, y, z));
    let off = [p.o[0] as f32 * VS, p.o[1] as f32 * VS, p.o[2] as f32 * VS];
    mesh_grid(&get, &col, 0, 0, 0, p.gw, p.gh, p.gd, off, true, &mut o, &mut g, None);
    o
}

// ---------------- primitives (white, unit AO; colour comes from the instance) ----------------

fn push_quad(m: &mut MeshData, p: [[f32; 3]; 4], n: [f32; 3]) {
    let base = m.verts.len() as u32;
    for q in p {
        m.verts.push(Vertex { pos: q, nrm: n, col: [1.0; 4], surf: 0.0 });
    }
    m.idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Axis-aligned box centred on the origin.
pub fn cube(sx: f32, sy: f32, sz: f32) -> MeshData {
    let (x, y, z) = (sx / 2.0, sy / 2.0, sz / 2.0);
    let mut m = MeshData::default();
    push_quad(&mut m, [[x, -y, -z], [x, y, -z], [x, y, z], [x, -y, z]], [1.0, 0.0, 0.0]);
    push_quad(&mut m, [[-x, -y, z], [-x, y, z], [-x, y, -z], [-x, -y, -z]], [-1.0, 0.0, 0.0]);
    push_quad(&mut m, [[-x, y, -z], [-x, y, z], [x, y, z], [x, y, -z]], [0.0, 1.0, 0.0]);
    push_quad(&mut m, [[-x, -y, z], [-x, -y, -z], [x, -y, -z], [x, -y, z]], [0.0, -1.0, 0.0]);
    push_quad(&mut m, [[x, -y, z], [x, y, z], [-x, y, z], [-x, -y, z]], [0.0, 0.0, 1.0]);
    push_quad(&mut m, [[-x, -y, -z], [-x, y, -z], [x, y, -z], [x, -y, -z]], [0.0, 0.0, -1.0]);
    m
}

/// Cylinder along y (three.js CylinderGeometry), radii top/bottom, open ends optional.
pub fn cylinder(rt: f32, rb: f32, h: f32, seg: u32, caps: bool) -> MeshData {
    let mut m = MeshData::default();
    let hy = h / 2.0;
    let slope = (rb - rt) / h;
    for i in 0..seg {
        let a0 = i as f32 / seg as f32 * std::f32::consts::TAU;
        let a1 = (i + 1) as f32 / seg as f32 * std::f32::consts::TAU;
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = a1.sin_cos();
        let n0 = norm([s0, slope, c0]);
        let n1 = norm([s1, slope, c1]);
        let base = m.verts.len() as u32;
        m.verts.push(Vertex { pos: [rb * s0, -hy, rb * c0], nrm: n0, col: [1.0; 4], surf: 0.0 });
        m.verts.push(Vertex { pos: [rb * s1, -hy, rb * c1], nrm: n1, col: [1.0; 4], surf: 0.0 });
        m.verts.push(Vertex { pos: [rt * s1, hy, rt * c1], nrm: n1, col: [1.0; 4], surf: 0.0 });
        m.verts.push(Vertex { pos: [rt * s0, hy, rt * c0], nrm: n0, col: [1.0; 4], surf: 0.0 });
        m.idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        if caps {
            for (r, y, ny) in [(rt, hy, 1.0f32), (rb, -hy, -1.0)] {
                if r <= 0.0 {
                    continue;
                }
                let b = m.verts.len() as u32;
                m.verts.push(Vertex { pos: [0.0, y, 0.0], nrm: [0.0, ny, 0.0], col: [1.0; 4], surf: 0.0 });
                m.verts.push(Vertex { pos: [r * s0, y, r * c0], nrm: [0.0, ny, 0.0], col: [1.0; 4], surf: 0.0 });
                m.verts.push(Vertex { pos: [r * s1, y, r * c1], nrm: [0.0, ny, 0.0], col: [1.0; 4], surf: 0.0 });
                if ny > 0.0 {
                    m.idx.extend_from_slice(&[b, b + 1, b + 2]);
                } else {
                    m.idx.extend_from_slice(&[b, b + 2, b + 1]);
                }
            }
        }
    }
    m
}

pub fn sphere(r: f32, ws: u32, hs: u32) -> MeshData {
    let mut m = MeshData::default();
    for j in 0..=hs {
        let v = j as f32 / hs as f32;
        let th = v * std::f32::consts::PI;
        for i in 0..=ws {
            let u = i as f32 / ws as f32;
            let ph = u * std::f32::consts::TAU;
            let n = [-ph.cos() * th.sin(), th.cos(), ph.sin() * th.sin()];
            m.verts.push(Vertex { pos: [n[0] * r, n[1] * r, n[2] * r], nrm: n, col: [1.0; 4], surf: 0.0 });
        }
    }
    for j in 0..hs {
        for i in 0..ws {
            let a = j * (ws + 1) + i;
            let b = a + ws + 1;
            m.idx.extend_from_slice(&[a, b, a + 1, b, b + 1, a + 1]);
        }
    }
    m
}

fn norm(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / l, v[1] / l, v[2] / l]
}

/// Camera-facing unit quad for sprites (corners in -1..1).
pub fn quad() -> MeshData {
    let mut m = MeshData::default();
    push_quad(&mut m, [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [1.0, 1.0, 0.0], [-1.0, 1.0, 0.0]], [0.0, 0.0, 1.0]);
    m
}
