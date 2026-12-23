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

/// A vertex as the GPU holds it for lit geometry (24 bytes, `Vertex` is 44): position as is, the normal as signed
/// 16-bit with the surface row in w (`surf / 256`), colour as the square root of the linear value in 8 bits (dark
/// shades keep their steps) with corner shade in alpha. Water surfaces use `Vertex` itself (their fields are data).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuVertex {
    pub pos: [f32; 3],
    pub nrm: [i16; 4],
    pub col: [u8; 4],
}

/// `Vertex` → `GpuVertex`.
pub fn pack(v: &[Vertex]) -> Vec<GpuVertex> {
    // (no `round`: a library call per channel here, most of the cost)
    let sn = |x: f32| {
        let x = x.clamp(-1.0, 1.0) * 32767.0;
        (x + if x < 0.0 { -0.5 } else { 0.5 }) as i16
    };
    let un = |x: f32| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    v.iter()
        .map(|v| {
            // meshers give unit normals; a longer one is scaled back so it is not clipped per axis
            let l2 = v.nrm[0] * v.nrm[0] + v.nrm[1] * v.nrm[1] + v.nrm[2] * v.nrm[2];
            let k = if l2 > 1.0001 { 1.0 / l2.sqrt() } else { 1.0 };
            GpuVertex {
                pos: v.pos,
                nrm: [sn(v.nrm[0] * k), sn(v.nrm[1] * k), sn(v.nrm[2] * k), sn(v.surf * (1.0 / 256.0))],
                col: [un(v.col[0].max(0.0).sqrt()), un(v.col[1].max(0.0).sqrt()), un(v.col[2].max(0.0).sqrt()), un(v.col[3])],
            }
        })
        .collect()
}

#[derive(Default, Clone)]
pub struct MeshData {
    pub verts: Vec<Vertex>,
    pub idx: Vec<u32>,
    /// The vertices packed for the GPU (`seal`, on the worker that built the mesh; `verts` is then empty).
    pub packed: Vec<GpuVertex>,
}

impl MeshData {
    /// Packs the vertices for upload and drops the full ones: done on the worker that built the mesh, so the frame
    /// thread only uploads (round 12 step 3: packing at upload was ~3 ms a frame in a burning village).
    pub fn seal(&mut self) {
        if !self.verts.is_empty() {
            self.packed = pack(&self.verts);
            self.verts = Vec::new();
        }
    }

    /// Vertices as uploaded.
    pub fn gpu_verts(&self) -> std::borrow::Cow<'_, [GpuVertex]> {
        if self.verts.is_empty() {
            std::borrow::Cow::Borrowed(&self.packed)
        } else {
            std::borrow::Cow::Owned(pack(&self.verts))
        }
    }

    /// Packed (`seal`) and not empty.
    pub fn is_sealed(&self) -> bool {
        self.verts.is_empty() && !self.packed.is_empty()
    }

    pub fn vert_count(&self) -> usize {
        self.verts.len().max(self.packed.len())
    }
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
    // a standalone grid (a loose piece, a door, a part) has no neighbour to own the faces on its low side: the surface
    // mesher makes a face from a cell towards +x/+y/+z only, so mesh one cell of air around it
    mesh_grid_ex(get, false, col, x0 - 1, y0 - 1, z0 - 1, x1 + 1, y1 + 1, z1 + 1, offset, plain, opaque_out, glass_out, bed_out)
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
                            // (a far wall is plain, but its windows are shaded as windows)
                            surf: if plain && !glass { 0.0 } else { m as f32 },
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

/// Cells of margin read around a chunk (the surface mesher and its shading look this far past the chunk's edge).
const PAD: i32 = 2;

/// Mesh one render chunk of the test room (chunk index `ci` of the `NX × NY × NZ` volume at the world's corner). A
/// big world draws its voxels from the store instead (`near.rs`).
pub fn mesh_chunk(w: &World, ci: usize) -> ChunkMesh {
    let cx = ci as i32 % CX;
    let cz = (ci as i32 / CX) % CZ;
    let cy = ci as i32 / (CX * CZ);
    let mut out = ChunkMesh { chunk: chunk_index(cx, cy, cz), opaque: MeshData::default(), bed: MeshData::default(), glass: MeshData::default() };
    mesh_chunk_into(w, ci, &mut out);
    out
}

fn mesh_chunk_into(w: &World, ci: usize, out: &mut ChunkMesh) {
    let cx = ci as i32 % CX;
    let cz = (ci as i32 / CX) % CZ;
    let cy = ci as i32 / (CX * CZ);
    let y0 = if cy == 0 { -1 } else { cy * CS };
    let inside = |x: i32, y: i32, z: i32| x >= 0 && z >= 0 && x < NX && z < NZ && y >= 0 && y < NY;
    // the chunk and its margin, read once
    let lo = [cx * CS - PAD, y0 - PAD, cz * CS - PAD];
    let n = [CS + 2 * PAD, (cy + 1) * CS - y0 + 2 * PAD, CS + 2 * PAD];
    let mut cache = vec![0u8; (n[0] * n[1] * n[2]) as usize];
    w.mat.read_box(lo, n, &mut cache);
    let get = |x: i32, y: i32, z: i32| {
        let (a, b, c) = (x - lo[0], y - lo[1], z - lo[2]);
        if a >= 0 && b >= 0 && c >= 0 && a < n[0] && b < n[1] && c < n[2] {
            cache[(a + n[0] * (c + n[2] * b)) as usize]
        } else {
            w.get(x, y, z)
        }
    };
    let col = |x: i32, y: i32, z: i32, m: u8| {
        if !inside(x, y, z) {
            return color_of(m, if material(m).smooth { 128 } else { smokesteel_core::world::shade_for(m, x, y, z) }, 0, 0);
        }
        let i = idx(x, y, z);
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
    mesh_styled(&get, false, &col, &fill, None, cx * CS, y0, cz * CS, (cx + 1) * CS, (cy + 1) * CS, (cz + 1) * CS, [0.0; 3], false, &mut out.opaque, &mut out.glass, Some(&mut out.bed));
}

/// Mesh a list of chunks in parallel on all cores.
pub fn mesh_chunks(w: &World, list: &[usize]) -> Vec<ChunkMesh> {
    if list.len() <= 2 {
        return list.iter().map(|&c| mesh_chunk(w, c)).collect();
    }
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).max(1);
    let per = list.len().div_ceil(threads);
    std::thread::scope(|s| {
        let handles: Vec<_> = list.chunks(per).map(|part| s.spawn(move || part.iter().map(|&c| mesh_chunk(w, c)).collect::<Vec<_>>())).collect();
        handles.into_iter().flat_map(|h| h.join().expect("mesher thread panicked")).collect()
    })
}

pub fn mesh_all(w: &World) -> Vec<ChunkMesh> {
    let all: Vec<usize> = (0..(CX * CY * CZ) as usize).collect();
    mesh_chunks(w, &all)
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

/// One slab of a body's mesh: cells `a0..a1` along `axis` (0 x, 1 y, 2 z), the whole box across. Slabs of one body
/// meshed apart and joined give the body's mesh (the mesher owns the faces of its own range, as chunks do); the first
/// and last slab take the air margin a standalone grid needs.
pub fn mesh_body_slab(b: &Body, axis: usize, a0: i32, a1: i32) -> (MeshData, MeshData) {
    let mut lo = [0, 0, 0];
    let mut hi = [b.w, b.h, b.d];
    lo[axis] = a0;
    hi[axis] = a1;
    let keep = b.blk.as_deref().filter(|_| b.blk_rev == b.rev).map(|bl| bl.surface_blocks(b.w, b.h, b.d));
    // grid space in cells of `VS`: a coarse piece's instance scales it up (`scale`)
    let s = b.scale as f32;
    mesh_body_box(b, lo, hi, keep.as_deref(), [-b.c.x / s, -b.c.y / s, -b.c.z / s])
}

/// Cells a side of a big piece's mesh group (1 m): its mesh is kept per group and a change re-meshes only the groups
/// whose cells changed (`group_hash`), joined again (`render.rs`).
pub const GROUP: i32 = 20;

/// Groups along x, y, z for a `w`×`h`×`d` grid.
pub fn group_dims(w: i32, h: i32, d: i32) -> [i32; 3] {
    [w, h, d].map(|n| (n + GROUP - 1) / GROUP)
}

/// Pages a big piece's mesh is drawn in (along its longest side): a change re-joins and uploads only its page.
pub const PAGES: i32 = 8;

/// Page count and the page of group `g` for group dims `gd`.
pub fn page_of(gd: [i32; 3], g: [i32; 3]) -> (usize, usize) {
    let a = (0..3).max_by_key(|&a| gd[a]).unwrap_or(1);
    let np = PAGES.min(gd[a]).max(1);
    (np as usize, (g[a] * np / gd[a].max(1)) as usize)
}

/// Hash of every cell group `g`'s mesh reads (its cells and two around: faces, corner shade and surface normals):
/// the same hash, the same mesh. A warm piece only.
pub fn group_hash(b: &Body, g: [i32; 3]) -> u64 {
    let dims = [b.w, b.h, b.d];
    let lo: [i32; 3] = [0, 1, 2].map(|a| (g[a] * GROUP - 2).max(0));
    let hi: [i32; 3] = [0, 1, 2].map(|a| ((g[a] + 1) * GROUP + 2).min(dims[a]));
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    if lo.iter().zip(hi.iter()).any(|(l, h)| l >= h) {
        return h;
    }
    let n = (hi[0] - lo[0]) as usize;
    for y in lo[1]..hi[1] {
        for z in lo[2]..hi[2] {
            let k0 = b.idx(lo[0], y, z);
            for k in k0..k0 + n {
                let v = b.gm[k] as u64 | (b.gs[k] as u64) << 8 | (b.gc[k] as u64) << 16 | (b.gb[k] as u64) << 24;
                h = (h ^ v).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    h
}

/// Mesh group `g` of a big piece in grid space (no centre offset: the join adds it, so a piece whose centre moved
/// keeps its group meshes). `keep` is the piece's `surface_blocks`, when current.
pub fn mesh_body_group(b: &Body, g: [i32; 3], keep: Option<&[bool]>) -> (MeshData, MeshData) {
    let dims = [b.w, b.h, b.d];
    let lo: [i32; 3] = [0, 1, 2].map(|a| g[a] * GROUP);
    let hi: [i32; 3] = [0, 1, 2].map(|a| ((g[a] + 1) * GROUP).min(dims[a]));
    mesh_body_box(b, lo, hi, keep, [0.0; 3])
}

/// Mesh cells `lo..hi` of a piece's grid, offset by `off` (metres). The mesher owns the faces of its own range, so
/// boxes that tile the grid join into the whole mesh; boxes at the grid's sides take the air margin past them.
pub fn mesh_body_box(b: &Body, lo: [i32; 3], hi: [i32; 3], keep: Option<&[bool]>, off: [f32; 3]) -> (MeshData, MeshData) {
    let (mut o, mut g) = (MeshData::default(), MeshData::default());
    let get = |x: i32, y: i32, z: i32| b.get(x, y, z);
    let col = |x: i32, y: i32, z: i32, _m: u8| b.color(b.idx(x, y, z));
    let dims = [b.w, b.h, b.d];
    let mut l0 = lo;
    let mut h0 = hi;
    for a in 0..3 {
        if lo[a] <= 0 {
            l0[a] = -1;
        }
        if hi[a] >= dims[a] {
            h0[a] = dims[a] + 1;
        }
    }
    // a big piece with a current block summary: only runs of blocks that can hold surface are walked (a fallen
    // chimney's box is mostly air inside and solid wall; walking all of it was 20-25 ms a mesh)
    if let (Some(bl), Some(keep)) = (b.blk.as_deref().filter(|_| b.blk_rev == b.rev), keep) {
        use smokesteel_core::blocks::BK;
        let b0: [i32; 3] = [0, 1, 2].map(|a| lo[a].max(0) / BK);
        let b1: [i32; 3] = [0, 1, 2].map(|a| (hi[a].min(dims[a]) + BK - 1) / BK);
        let bn = [bl.nx, bl.ny, bl.nz];
        let b1: [i32; 3] = [0, 1, 2].map(|a| b1[a].min(bn[a]));
        for by in b0[1]..b1[1] {
            for bz in b0[2]..b1[2] {
                let mut bx = b0[0];
                while bx < b1[0] {
                    if !keep[bl.idx(bx, by, bz)] {
                        bx += 1;
                        continue;
                    }
                    let bx0 = bx;
                    while bx < b1[0] && keep[bl.idx(bx, by, bz)] {
                        bx += 1;
                    }
                    let mut l = [bx0 * BK, by * BK, bz * BK];
                    let mut h = [(bx * BK).min(b.w), ((by + 1) * BK).min(b.h), ((bz + 1) * BK).min(b.d)];
                    for a in 0..3 {
                        if l[a] == 0 {
                            l[a] = -1;
                        }
                        if h[a] == dims[a] {
                            h[a] = dims[a] + 1;
                        }
                        l[a] = l[a].max(l0[a]);
                        h[a] = h[a].min(h0[a]);
                    }
                    if (0..3).all(|a| l[a] < h[a]) {
                        mesh_grid_ex(&get, false, &col, l[0], l[1], l[2], h[0], h[1], h[2], off, false, &mut o, &mut g, None);
                    }
                }
            }
        }
        return (o, g);
    }
    mesh_grid_ex(&get, false, &col, l0[0], l0[1], l0[2], h0[0], h0[1], h0[2], off, false, &mut o, &mut g, None);
    (o, g)
}

/// Join meshes moved by `off` (metres).
pub fn join_moved(parts: &[&MeshData], off: [f32; 3]) -> MeshData {
    let mut m = MeshData::default();
    if parts.iter().any(|p| p.is_sealed()) {
        // packed parts join packed (the piece meshers seal on their workers)
        m.packed.reserve(parts.iter().map(|p| p.vert_count()).sum());
        m.idx.reserve(parts.iter().map(|p| p.idx.len()).sum());
        for p in parts {
            let base = m.packed.len() as u32;
            m.packed.extend(p.gpu_verts().iter().map(|v| GpuVertex { pos: [v.pos[0] + off[0], v.pos[1] + off[1], v.pos[2] + off[2]], ..*v }));
            m.idx.extend(p.idx.iter().map(|i| i + base));
        }
        return m;
    }
    m.verts.reserve(parts.iter().map(|p| p.verts.len()).sum());
    m.idx.reserve(parts.iter().map(|p| p.idx.len()).sum());
    for p in parts {
        let base = m.verts.len() as u32;
        m.verts.extend(p.verts.iter().map(|v| Vertex { pos: [v.pos[0] + off[0], v.pos[1] + off[1], v.pos[2] + off[2]], ..*v }));
        m.idx.extend(p.idx.iter().map(|i| i + base));
    }
    m
}

/// Join meshes (indices shifted).
pub fn join(mut parts: Vec<MeshData>) -> MeshData {
    if parts.len() == 1 {
        return parts.pop().unwrap();
    }
    if parts.iter().any(|p| p.is_sealed()) {
        let refs: Vec<&MeshData> = parts.iter().collect();
        return join_moved(&refs, [0.0; 3]);
    }
    let mut m = MeshData::default();
    m.verts.reserve(parts.iter().map(|p| p.verts.len()).sum());
    m.idx.reserve(parts.iter().map(|p| p.idx.len()).sum());
    for p in parts {
        let base = m.verts.len() as u32;
        m.verts.extend(p.verts);
        m.idx.extend(p.idx.into_iter().map(|i| i + base));
    }
    m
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

/// A broken lump about 1 across: a cube's corners pulled about and its faces split, flat-shaded.
pub fn rock() -> MeshData {
    let c: [[f32; 3]; 8] = [[-0.42, -0.5, -0.36], [0.5, -0.4, -0.45], [0.36, -0.46, 0.5], [-0.5, -0.36, 0.4], [-0.34, 0.44, -0.5], [0.42, 0.32, -0.36], [0.46, 0.5, 0.32], [-0.38, 0.36, 0.46]];
    let faces: [[usize; 4]; 6] = [[0, 1, 2, 3], [4, 7, 6, 5], [0, 4, 5, 1], [1, 5, 6, 2], [2, 6, 7, 3], [3, 7, 4, 0]];
    let mut m = MeshData::default();
    for f in faces {
        for t in [[f[0], f[1], f[2]], [f[0], f[2], f[3]]] {
            let p = t.map(|i| c[i]);
            let (u, v) = ([0, 1, 2].map(|k| p[1][k] - p[0][k]), [0, 1, 2].map(|k| p[2][k] - p[0][k]));
            let n = norm([u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]);
            let b = m.verts.len() as u32;
            m.verts.extend(p.map(|pos| Vertex { pos, nrm: n, col: [1.0; 4], surf: 0.0 }));
            m.idx.extend_from_slice(&[b, b + 1, b + 2]);
        }
    }
    m
}

/// A mound of rubble of unit radius and height, the shape its voxels have (`rubble::profile`), with a foot below 0.
pub fn heap(shape: u32, mat: u8) -> MeshData {
    mound(mat, 0.6, 28, |x, z| smokesteel_core::rubble::profile(x, z, shape))
}

/// The same for a mound whose surface ends within it (`Heap::cut`): its own shape, scaled like the others.
pub fn heap_cut(h: &smokesteel_core::rubble::Heap) -> MeshData {
    mound(h.mat, h.h / h.r, 40, |x, z| h.top(h.x + x * h.r, h.z + z * h.r).map_or(0.0, |y| (y - h.y) / h.h))
}

fn mound(mat: u8, steep: f32, n: u32, f: impl Fn(f32, f32) -> f32) -> MeshData {
    #[allow(non_snake_case)]
    let N = n;
    let h = smokesteel_core::material::material(mat).color;
    let col = [16, 8, 0].map(|s| ((h >> s) & 255) as f32 / 255.0);
    let mut m = MeshData::default();
    for j in 0..=N {
        for i in 0..=N {
            let (x, z) = (i as f32 / N as f32 * 2.0 - 1.0, j as f32 / N as f32 * 2.0 - 1.0);
            let y = f(x, z);
            let e = 0.04;
            let n = norm([f(x - e, z) - f(x + e, z), 2.0 * e / steep, f(x, z - e) - f(x, z + e)]);
            m.verts.push(Vertex { pos: [x, if y > 0.0 { y } else { -0.35 }, z], nrm: n, col: [col[0], col[1], col[2], 1.0], surf: mat as f32 });
        }
    }
    for j in 0..N {
        for i in 0..N {
            let a = i + j * (N + 1);
            let q = [a, a + 1, a + N + 1, a + N + 2];
            if q.iter().any(|&k| m.verts[k as usize].pos[1] > 0.0) {
                m.idx.extend_from_slice(&[q[0], q[2], q[1], q[1], q[2], q[3]]);
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use smokesteel_core::bodies::{Cell, WORLD_FRAME};
    use smokesteel_core::game::Game;

    /// `pmesh::set_style` is global: tests that mesh bodies hold this so one's style switch never lands in another.
    static STYLE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The block-skipping body mesh is the same mesh as the full walk (same triangles), cubes and surfaces both.
    #[test]
    fn big_body_mesh_by_blocks_matches_the_full_walk() {
        let _style = STYLE.lock().unwrap_or_else(|e| e.into_inner());
        let mut g = Game::new_with(1, false);
        let mut cells = Vec::new();
        // a hollow tower with a bite and a lump: 34x60x30 box, over `BLOCKS_FROM` cells
        for y in 0..60 {
            for z in 0..30 {
                for x in 0..34 {
                    let wall = x < 4 || z < 4 || x >= 30 || z >= 26;
                    let bite = y > 20 && y < 33 && x < 4 && z > 8 && z < 17;
                    if wall && !bite || (x > 12 && x < 18 && y < 9 && z > 10 && z < 20) {
                        cells.push(Cell { i: x + 400, j: y + 10, k: z + 300, m: if (x + y) % 9 == 0 { 3 } else { 2 }, s: 128, cr: 0, bu: 0, heat: f32::NAN, fire: 0.0 });
                    }
                }
            }
        }
        let id = g.build_body(&cells, WORLD_FRAME, None, None).unwrap();
        let b = g.body(id).unwrap();
        assert!(b.blk.is_some() && b.blk_rev == b.rev, "a big piece has a current block summary");
        for style in [0u8, 1, 2] {
            crate::pmesh::set_style(style);
            let (o1, g1) = mesh_body_slab(b, 1, 0, b.h);
            let mut nb = Body { blk: None, ..clone_body(b) };
            nb.blk_rev = 0;
            let (o2, g2) = mesh_body_slab(&nb, 1, 0, nb.h);
            let tris = |m: &MeshData| {
                let mut t: Vec<[[i32; 3]; 3]> = m
                    .idx
                    .chunks(3)
                    .map(|c| {
                        let mut v = [0, 1, 2].map(|k| m.verts[c[k] as usize].pos.map(|p| (p * 4096.0).round() as i32));
                        v.sort();
                        v
                    })
                    .collect();
                t.sort();
                t
            };
            assert!(!o2.idx.is_empty(), "style {style}: something meshed");
            // the same surface: same vertices and triangle count; a surface quad may be split along its other
            // diagonal where a box edge passes (16 of ~25k here), nothing else
            let (t1, t2) = (tris(&o1), tris(&o2));
            let verts = |t: &Vec<[[i32; 3]; 3]>| {
                let mut v: Vec<[i32; 3]> = t.iter().flatten().copied().collect();
                v.sort();
                v.dedup();
                v
            };
            assert_eq!(t1.len(), t2.len(), "style {style}: triangle count");
            assert_eq!(verts(&t1), verts(&t2), "style {style}: same vertices");
            let s2: std::collections::HashSet<_> = t2.iter().collect();
            let differ = t1.iter().filter(|t| !s2.contains(t)).count();
            assert!(differ * 200 < t1.len(), "style {style}: {differ} of {} triangles differ", t1.len());
            assert_eq!(tris(&g1), tris(&g2), "style {style}: same glass triangles");
        }
    }

    /// A big piece meshed by groups joins into its whole mesh, and after a carve, re-meshing only the groups whose
    /// hash changed gives the same mesh as re-meshing all of them.
    #[test]
    fn big_body_groups_join_into_the_whole_mesh_and_rebuild_only_what_changed() {
        let _style = STYLE.lock().unwrap_or_else(|e| e.into_inner());
        crate::pmesh::set_style(0);
        let mut g = Game::new_with(1, false);
        let mut cells = Vec::new();
        for y in 0..64 {
            for z in 0..30 {
                for x in 0..44 {
                    let wall = x < 4 || z < 4 || x >= 40 || z >= 26;
                    if wall || y < 3 {
                        cells.push(Cell { i: x + 400, j: y + 10, k: z + 300, m: if (x + y) % 9 == 0 { 3 } else { 2 }, s: (x * 7 % 13) as u8, cr: 0, bu: 0, heat: f32::NAN, fire: 0.0 });
                    }
                }
            }
        }
        let id = g.build_body(&cells, WORLD_FRAME, None, None).unwrap();
        let tris = |m: &MeshData| {
            let mut t: Vec<[[i32; 3]; 3]> = m
                .idx
                .chunks(3)
                .map(|c| {
                    let mut v = [0, 1, 2].map(|k| m.verts[c[k] as usize].pos.map(|p| (p * 4096.0).round() as i32));
                    v.sort();
                    v
                })
                .collect();
            t.sort();
            t
        };
        let groups = |b: &Body| -> (Vec<u64>, Vec<(MeshData, MeshData)>) {
            let gd = group_dims(b.w, b.h, b.d);
            let keep = b.blk.as_deref().filter(|_| b.blk_rev == b.rev).map(|bl| bl.surface_blocks(b.w, b.h, b.d));
            let mut hs = Vec::new();
            let mut ms = Vec::new();
            for gy in 0..gd[1] {
                for gz in 0..gd[2] {
                    for gx in 0..gd[0] {
                        hs.push(group_hash(b, [gx, gy, gz]));
                        ms.push(mesh_body_group(b, [gx, gy, gz], keep.as_deref()));
                    }
                }
            }
            (hs, ms)
        };
        let whole = |gm: &[(MeshData, MeshData)], b: &Body| {
            let off = [-b.c.x, -b.c.y, -b.c.z];
            join_moved(&gm.iter().map(|m| &m.0).collect::<Vec<_>>(), off)
        };
        crate::pmesh::set_style(0);
        let b = g.body(id).unwrap();
        let (h0, m0) = groups(b);
        let (full, _) = mesh_body_slab(b, 1, 0, b.h);
        // cube style: faces cut at group edges are the same faces
        assert_eq!(tris(&whole(&m0, b)), tris(&full), "groups join into the whole mesh");
        // carve a hole through one wall: the centre of mass moves, a few groups change
        {
            let b = g.body_mut(id).unwrap();
            for y in 26..36 {
                for z in 10..19 {
                    for x in 0..4 {
                        let k = b.idx(x, y, z);
                        b.gm[k] = 0;
                    }
                }
            }
            let k = b.idx(41, 50, 27);
            b.gs[k] ^= 0x55;
        }
        let bi = g.bodies.iter().position(|b| b.id == id).unwrap();
        g.refresh_body(bi);
        let b = g.body(id).unwrap();
        assert_eq!((b.w, b.h, b.d), (44, 64, 30), "same grid after a small carve");
        let (h1, m1) = groups(b);
        let changed: Vec<usize> = (0..h1.len()).filter(|&i| h0[i] != h1[i]).collect();
        assert!(!changed.is_empty() && changed.len() * 3 < h1.len(), "{} of {} groups changed", changed.len(), h1.len());
        let mut kept = m0;
        for &i in &changed {
            kept[i] = (m1[i].0.clone(), m1[i].1.clone());
        }
        assert_eq!(tris(&whole(&kept, b)), tris(&whole(&m1, b)), "rebuilding only changed groups gives the same mesh");
        let (full, _) = mesh_body_slab(b, 1, 0, b.h);
        assert_eq!(tris(&whole(&kept, b)), tris(&full), "and the same as meshing the piece whole");
    }

    fn clone_body(b: &Body) -> Body {
        Body {
            id: b.id,
            w: b.w,
            h: b.h,
            d: b.d,
            gm: b.gm.clone(),
            gs: b.gs.clone(),
            gc: b.gc.clone(),
            gb: b.gb.clone(),
            c: b.c,
            pos: b.pos,
            q: b.q,
            v: b.v,
            wv: b.wv,
            sleep: b.sleep,
            rest: b.rest,
            age: b.age,
            snd: b.snd,
            bump: b.bump,
            landed: b.landed,
            seated: b.seated,
            feet: b.feet.clone(),
            m: b.m,
            rad: b.rad,
            rho: b.rho,
            inv: b.inv,
            samp: b.samp.clone(),
            bsamp: b.bsamp.clone(),
            heat: b.heat.clone(),
            fire: b.fire.clone(),
            zones: None,
            ash: Vec::new(),
            ash_t: 0.0,
            rev: b.rev,
            hits: b.hits,
            e: b.e,
            debris: b.debris,
            still: b.still,
            blk: None,
            blk_rev: 0,
            cold: None,
            scale: b.scale,
        }
    }
}

#[cfg(test)]
mod pack_tests {
    use super::*;

    #[test]
    fn packed_vertices_keep_normal_colour_and_surface() {
        let v = Vertex { pos: [1.5, -2.0, 3.25], nrm: [0.0, -1.0, 0.0], col: [0.25, 0.0, 1.0, 0.6], surf: 37.0 };
        let p = pack(&[v])[0];
        assert_eq!(p.pos, v.pos);
        assert_eq!([p.nrm[0], p.nrm[1], p.nrm[2]], [0, -32767, 0]);
        let surf = p.nrm[3] as f32 / 32767.0 * 256.0;
        assert_eq!((surf + 0.5) as u32, 37);
        let lin = |c: u8| (c as f32 / 255.0).powi(2);
        assert!((lin(p.col[0]) - 0.25).abs() < 0.005 && lin(p.col[1]) == 0.0 && lin(p.col[2]) == 1.0);
        assert!((p.col[3] as f32 / 255.0 - 0.6).abs() < 0.003);
        let t = std::time::Instant::now();
        let many = vec![v; 1_000_000];
        let n = pack(&many).len();
        eprintln!("pack 1M vertices: {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
        assert_eq!(n, 1_000_000);
    }
}
