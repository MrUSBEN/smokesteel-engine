//! Block hierarchy, support level (ENGINE-SPEC `[blocks]`, research in docs/RESEARCH-SCALE.md). Support is found on
//! **bricks** of 16³ cells (one world page, 0.8 m) instead of 5 cm cells: a brick far from any change is one node
//! (solid or not, anchored in the ground or not), read from the generator's shapes, the terrain or a stored page and
//! cached; a brick near a change is split into its cell-connected parts, each a node with the cells it shows on each
//! face. Island detection (Blast's support graph, Chaos clusters) floods from the changed bricks: a part that
//! reaches the ground stands, one that cannot is an unsupported component, found in milliseconds where the 5 cm solve
//! over everything stacked on the change took seconds (a 25-floor tower: 255 M cells).
//!
//! Bonds are generous away from the change (two solid bricks side by side hold each other): a far brick's inside is
//! not looked at, and holding a little too much beats dropping a wall that stands. Near the change bonds are exact
//! (cells touching across the face). Spans (how far a floor may reach from its support) stay the 5 cm solve's job,
//! inside the change's reach.
use std::collections::{HashMap, VecDeque};

use crate::terrain::Terrain;
use crate::world::{idx, World, CS, VS};

/// Brick size (cells): one world page.
pub const B: i32 = CS;
const B3: usize = (B * B * B) as usize;
/// At most this many nodes per flood; a bigger structure counts as standing (it is checked again, coarser, when
/// the block hierarchy grows levels above bricks).
pub const MAX_NODES: usize = 2_000_000;

/// Occupancy of a far brick: bit 0 solid, bit 1 anchored (holds solid ground: part of the terrain body).
const SOLID: u8 = 1;
const ANCHOR: u8 = 2;

/// One cell-connected part of a brick near a change.
struct Part {
    /// Cells (index in the brick, `x + 16 (z + 16 y)`).
    cells: Vec<u16>,
    /// Cells on each face (−x, +x, −y, +y, −z, +z), as 16×16 bit rows (u, v).
    faces: [[u16; 16]; 6],
    anchor: bool,
}

/// A brick near a change: its parts.
struct Fine {
    parts: Vec<Part>,
}

#[derive(Default)]
pub struct Coarse {
    /// Far bricks' occupancy (bits `SOLID`, `ANCHOR`), valid while `gen` matches the generator's version.
    cache: HashMap<[i32; 3], u8>,
    gen: usize,
    /// Bricks looked at and nodes flooded in the last `find` (F3 / tests).
    pub last_bricks: usize,
    pub last_nodes: usize,
}

/// An unsupported component: global cell indices.
pub type Comp = Vec<usize>;

impl Coarse {
    /// Forget cached occupancy (the generator changed: a building placed, a void cut).
    pub fn clear(&mut self) {
        self.cache.clear();
    }
    /// A stored page changed: its brick is read again.
    pub fn touch(&mut self, x: i32, y: i32, z: i32) {
        self.cache.remove(&[x.div_euclid(B), y.div_euclid(B), z.div_euclid(B)]);
    }

    /// Unsupported components around the changed boxes `fine` (inclusive global cell boxes x0, x1, z0, z1, y0, y1,
    /// as `World::stab_boxes`), each grown by `reach` cells: bricks touching a grown box are split into parts, the
    /// rest are read coarse. Every part of a changed brick that cannot reach the ground is returned with everything
    /// it holds up.
    pub fn find(&mut self, w: &World, t: &Terrain, boxes: &[[i32; 6]], reach: i32) -> Vec<Comp> {
        let ver = t.structures.version() + t.version();
        if ver != self.gen {
            self.cache.clear();
            self.gen = ver;
        }
        // the changed bricks
        let mut fine: HashMap<[i32; 3], Fine> = HashMap::new();
        for b in boxes {
            let lo = [(b[0] - reach).div_euclid(B), (b[4] - reach).max(0).div_euclid(B), (b[2] - reach).div_euclid(B)];
            let hi = [(b[1] + reach).div_euclid(B), (b[5] + reach).div_euclid(B), (b[3] + reach).div_euclid(B)];
            for by in lo[1]..=hi[1] {
                for bz in lo[2]..=hi[2] {
                    for bx in lo[0]..=hi[0] {
                        let k = [bx, by, bz];
                        if !fine.contains_key(&k) {
                            fine.insert(k, split(w, t, k));
                            self.cache.remove(&k);
                        }
                    }
                }
            }
        }
        // flood from every part of every changed brick
        #[derive(Clone, Copy, PartialEq, Eq, Hash)]
        struct Node {
            b: [i32; 3],
            /// Part index for a fine brick; 0 for a far one.
            p: u16,
        }
        let mut held: HashMap<Node, bool> = HashMap::new();
        let mut out = Vec::new();
        let seeds: Vec<Node> = fine.iter().flat_map(|(k, f)| (0..f.parts.len()).map(move |p| Node { b: *k, p: p as u16 })).collect();
        let mut nodes = 0usize;
        const DIRS: [[i32; 3]; 6] = [[-1, 0, 0], [1, 0, 0], [0, -1, 0], [0, 1, 0], [0, 0, -1], [0, 0, 1]];
        for seed in seeds {
            if held.contains_key(&seed) {
                continue;
            }
            let mut seen: Vec<Node> = vec![seed];
            let mut q = VecDeque::from([seed]);
            let mut local: std::collections::HashSet<Node> = [seed].into_iter().collect();
            let mut stands = false;
            while let Some(n) = q.pop_front() {
                let anchor = match fine.get(&n.b) {
                    Some(f) => f.parts[n.p as usize].anchor,
                    None => self.occ(w, t, n.b) & ANCHOR != 0,
                };
                if anchor || held.get(&n) == Some(&true) || seen.len() > MAX_NODES {
                    stands = true;
                    break;
                }
                for (f, d) in DIRS.iter().enumerate() {
                    let nb = [n.b[0] + d[0], n.b[1] + d[1], n.b[2] + d[2]];
                    if nb[1] < 0 {
                        stands = true;
                        continue;
                    }
                    let opp = f ^ 1;
                    let my_face = fine.get(&n.b).map(|fb| &fb.parts[n.p as usize].faces[f]);
                    if let Some(fb) = fine.get(&nb) {
                        for (pi, part) in fb.parts.iter().enumerate() {
                            let touch = match my_face {
                                Some(mf) => (0..16).any(|r| mf[r] & part.faces[opp][r] != 0),
                                None => part.faces[opp].iter().any(|&r| r != 0),
                            };
                            let m = Node { b: nb, p: pi as u16 };
                            if touch && local.insert(m) {
                                seen.push(m);
                                if f == 2 {
                                    q.push_front(m);
                                } else {
                                    q.push_back(m);
                                }
                            }
                        }
                    } else {
                        let open = my_face.map_or(true, |mf| mf.iter().any(|&r| r != 0));
                        if open && self.occ(w, t, nb) & SOLID != 0 {
                            let m = Node { b: nb, p: 0 };
                            if local.insert(m) {
                                seen.push(m);
                                // down first: a standing structure finds the ground in about its height, not a
                                // sphere of that radius
                                if f == 2 {
                                    q.push_front(m);
                                } else {
                                    q.push_back(m);
                                }
                            }
                        }
                    }
                }
                if stands {
                    break;
                }
            }
            nodes += seen.len();
            if stands {
                for n in seen {
                    held.insert(n, true);
                }
                continue;
            }
            // unsupported: every cell of every node
            let mut cells = Vec::new();
            for n in &seen {
                held.insert(*n, false);
                let o = [n.b[0] * B, n.b[1] * B, n.b[2] * B];
                match fine.get(&n.b) {
                    Some(f) => {
                        for &c in &f.parts[n.p as usize].cells {
                            let c = c as i32;
                            cells.push(idx(o[0] + c % B, o[1] + c / (B * B), o[2] + (c / B) % B));
                        }
                    }
                    None => {
                        let mut m = vec![0u8; B3];
                        w.mat.read_box(o, [B; 3], &mut m);
                        for (c, &v) in m.iter().enumerate() {
                            if v != 0 && v != 1 {
                                let c = c as i32;
                                cells.push(idx(o[0] + c % B, o[1] + c / (B * B), o[2] + (c / B) % B));
                            }
                        }
                    }
                }
            }
            if !cells.is_empty() {
                out.push(cells);
            }
        }
        self.last_bricks = fine.len() + self.cache.len();
        self.last_nodes = nodes;
        out
    }

    /// Occupancy of a far brick (cached).
    fn occ(&mut self, w: &World, t: &Terrain, b: [i32; 3]) -> u8 {
        // a stored page is read every time (rubble settling, fire, edits change it without a support check); only
        // what the generator gives is cached
        if w.mat.has_page(idx(b[0] * B, b[1] * B, b[2] * B)) {
            return occ(w, t, b);
        }
        if let Some(&v) = self.cache.get(&b) {
            return v;
        }
        let v = occ(w, t, b);
        self.cache.insert(b, v);
        v
    }
}

/// Ground height (cells) under a brick: lowest and highest of its corners and centre.
fn ground(t: &Terrain, b: [i32; 3]) -> (i32, i32) {
    let (x0, z0) = (b[0] * B, b[2] * B);
    let (mut lo, mut hi) = (i32::MAX, i32::MIN);
    for (dx, dz) in [(0, 0), (B, 0), (0, B), (B, B), (B / 2, B / 2)] {
        let h = (t.height((x0 + dx) as f32 * VS, (z0 + dz) as f32 * VS) / VS).floor() as i32;
        lo = lo.min(h);
        hi = hi.max(h);
    }
    (lo, hi)
}

/// Occupancy of a brick, without reading its cells where the generator can tell: stored page → exact; else the
/// terrain (anchor where the brick reaches under the ground) and samples inside each shape of a structure overlapping
/// it (a 5 cm wall inside a 0.8 m brick is found).
fn occ(w: &World, t: &Terrain, b: [i32; 3]) -> u8 {
    let o = [b[0] * B, b[1] * B, b[2] * B];
    let (glo, ghi) = ground(t, b);
    if let Some(p) = w.mat.page(idx(o[0], o[1], o[2])) {
        let mut v = 0;
        for (c, &m) in p.iter().enumerate() {
            if m != 0 {
                v |= SOLID;
                let y = o[1] + c as i32 / (B * B);
                if m == 1 || y < glo {
                    return SOLID | ANCHOR;
                }
            }
        }
        return v;
    }
    let mut v = 0;
    // under the ground: solid ground anchors
    if o[1] < ghi {
        let y = (glo - 1).min(o[1] + B - 1).max(o[1]);
        for (dx, dz) in [(B / 2, B / 2), (1, 1), (B - 2, B - 2)] {
            if w.mat.gen_cell(o[0] + dx, y, o[2] + dz) != 0 {
                if y < glo {
                    return SOLID | ANCHOR;
                }
                v |= SOLID;
            }
        }
    }
    // shapes of structures overlapping the brick
    let hi = [o[0] + B, o[1] + B, o[2] + B];
    for s in t.structures.overlapping(o, hi) {
        for p in s.prims_in(o, hi) {
            if p.mat == 0 {
                continue;
            }
            let a = [p.lo[0].max(o[0]), p.lo[1].max(o[1]), p.lo[2].max(o[2])];
            let z = [p.hi[0].min(hi[0]) - 1, p.hi[1].min(hi[1]) - 1, p.hi[2].min(hi[2]) - 1];
            let m = [(a[0] + z[0]) / 2, (a[1] + z[1]) / 2, (a[2] + z[2]) / 2];
            for q in [m, a, z, [a[0], m[1], z[2]], [z[0], m[1], a[2]]] {
                if w.mat.gen_cell(q[0], q[1], q[2]) != 0 {
                    return v | SOLID;
                }
            }
        }
    }
    v
}

/// A brick near a change, split into its cell-connected parts (6-neighbour, inside the brick).
fn split(w: &World, t: &Terrain, b: [i32; 3]) -> Fine {
    let o = [b[0] * B, b[1] * B, b[2] * B];
    let mut m = vec![0u8; B3];
    w.mat.read_box(o, [B; 3], &mut m);
    let (glo, _) = ground(t, b);
    let mut part = vec![u16::MAX; B3];
    let mut parts = Vec::new();
    let mut stack = Vec::new();
    for s in 0..B3 {
        if m[s] == 0 || part[s] != u16::MAX {
            continue;
        }
        let pi = parts.len() as u16;
        let mut p = Part { cells: Vec::new(), faces: [[0; 16]; 6], anchor: false };
        part[s] = pi;
        stack.push(s);
        while let Some(c) = stack.pop() {
            p.cells.push(c as u16);
            let (x, y, z) = (c as i32 % B, c as i32 / (B * B), (c as i32 / B) % B);
            if m[c] == 1 || o[1] + y < glo {
                p.anchor = true;
            }
            for (f, on) in [(0, x == 0), (1, x == B - 1), (2, y == 0), (3, y == B - 1), (4, z == 0), (5, z == B - 1)] {
                if on {
                    // face rows: x faces use (z, y), y faces (x, z), z faces (x, y)
                    let (u, v) = match f {
                        0 | 1 => (z, y),
                        2 | 3 => (x, z),
                        _ => (x, y),
                    };
                    p.faces[f][v as usize] |= 1 << u;
                }
            }
            for (dx, dy, dz) in [(-1, 0, 0), (1, 0, 0), (0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1)] {
                let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                if nx < 0 || ny < 0 || nz < 0 || nx >= B || ny >= B || nz >= B {
                    continue;
                }
                let n = (nx + B * (nz + B * ny)) as usize;
                if m[n] != 0 && part[n] == u16::MAX {
                    part[n] = pi;
                    stack.push(n);
                }
            }
        }
        parts.push(p);
    }
    Fine { parts }
}
