//! Sparse chunk store for big worlds (ENGINE-SPEC `[bigworld]`).
//!
//! The whole map lives here as 32³-cell chunks (1.6 m) in global cell coordinates. A chunk nobody changed is never
//! stored: it is generated again from the terrain function on demand. Chunks that are all one material (open air,
//! deep rock) are one byte. Only edited chunks keep their own voxels.
//!
//! The full simulation still runs on the dense `World` grid, which becomes the *active window* over this store
//! (the Active state of `[simlod]`): `load_window` fills it from the store at an origin, `save_window` writes the
//! chunks the edit log marked back into the store before the window moves.

use std::collections::HashMap;

use crate::terrain::Terrain;
use crate::world::{self, shade_for, World};

/// Store chunk edge in cells.
pub const SC: i32 = 32;
const SC3: usize = (SC * SC * SC) as usize;

#[derive(Clone)]
pub enum Chunk {
    /// Every cell the same material.
    Uniform(u8),
    /// Materials, index `x + SC * (z + SC * y)`.
    Dense(Box<[u8]>),
}

impl Chunk {
    #[inline]
    pub fn get(&self, x: i32, y: i32, z: i32) -> u8 {
        match self {
            Chunk::Uniform(m) => *m,
            Chunk::Dense(v) => v[(x + SC * (z + SC * y)) as usize],
        }
    }
    /// Bytes this chunk holds.
    pub fn bytes(&self) -> usize {
        match self {
            Chunk::Uniform(_) => 1,
            Chunk::Dense(_) => SC3,
        }
    }
    /// Collapse to `Uniform` when every cell is the same.
    fn compact(v: Box<[u8]>) -> Chunk {
        let m = v[0];
        if v.iter().all(|&c| c == m) {
            Chunk::Uniform(m)
        } else {
            Chunk::Dense(v)
        }
    }
}

pub type Key = (i32, i32, i32);

pub struct Store {
    pub terrain: Terrain,
    /// Chunks that differ from what the terrain generates (edits, stamped prefabs).
    pub edited: HashMap<Key, Chunk>,
}

impl Store {
    pub fn new(terrain: Terrain) -> Self {
        Store { terrain, edited: HashMap::new() }
    }

    /// Chunk key holding global cell (x, y, z).
    #[inline]
    pub fn key_of(x: i32, y: i32, z: i32) -> Key {
        (x.div_euclid(SC), y.div_euclid(SC), z.div_euclid(SC))
    }

    /// Generate a chunk from the terrain function alone.
    pub fn generate(&self, k: Key) -> Chunk {
        let (x0, y0, z0) = (k.0 * SC, k.1 * SC, k.2 * SC);
        let vs = world::VS;
        // one terrain column per (x, z): quick reject for chunks wholly above or below the surface band
        let mut cols = Vec::with_capacity((SC * SC) as usize);
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for z in 0..SC {
            for x in 0..SC {
                let (wx, wz) = ((x0 + x) as f32 * vs + vs * 0.5, (z0 + z) as f32 * vs + vs * 0.5);
                let c = self.terrain.column(wx, wz);
                lo = lo.min(c.h);
                hi = hi.max(c.h);
                cols.push((wx, wz, c));
            }
        }
        let (bot, top) = (y0 as f32 * vs, (y0 + SC) as f32 * vs);
        if bot >= hi {
            return Chunk::Uniform(0);
        }
        // deeper than every layer boundary (+ wobble + any top layer): all bedrock material
        let deepest = crate::terrain::STRATA.iter().filter(|s| s.depth.is_finite()).map(|s| s.depth + s.wobble).fold(0.0, f32::max) + 1.0;
        if top < lo - deepest && cols.iter().all(|c| c.2.strip == 0.0) {
            return Chunk::Uniform(crate::terrain::STRATA[crate::terrain::STRATA.len() - 1].mat);
        }
        let mut v = vec![0u8; SC3].into_boxed_slice();
        for y in 0..SC {
            let wy = (y0 + y) as f32 * vs + vs * 0.5;
            for (j, (wx, wz, c)) in cols.iter().enumerate() {
                v[(y * SC * SC) as usize + j] = self.terrain.mat_below(c, *wx, *wz, c.h - wy);
            }
        }
        Chunk::compact(v)
    }

    /// The chunk at `k` (edited copy or freshly generated).
    pub fn chunk(&self, k: Key) -> Chunk {
        match self.edited.get(&k) {
            Some(c) => c.clone(),
            None => self.generate(k),
        }
    }

    /// Material of global cell (x, y, z).
    pub fn cell(&self, x: i32, y: i32, z: i32) -> u8 {
        let k = Self::key_of(x, y, z);
        match self.edited.get(&k) {
            Some(c) => c.get(x - k.0 * SC, y - k.1 * SC, z - k.2 * SC),
            None => self.terrain.cell(x, y, z),
        }
    }

    /// Bytes held by edited chunks.
    pub fn edited_bytes(&self) -> usize {
        self.edited.values().map(|c| c.bytes()).sum()
    }

    /// Fill the dense active window from the store, with its cell (0, 0, 0) at global cell `o`. Clears damage state
    /// (crack, burn, sheet owner) and marks every render chunk for remeshing. Shade uses global coordinates, so a
    /// wall looks the same wherever the window sits.
    pub fn load_window(&self, w: &mut World, o: (i32, i32, i32)) {
        use world::{idx, NX, NY, NZ};
        let (kx0, ky0, kz0) = Self::key_of(o.0, o.1, o.2);
        let (kx1, ky1, kz1) = Self::key_of(o.0 + NX - 1, o.1 + NY - 1, o.2 + NZ - 1);
        for ky in ky0..=ky1 {
            for kz in kz0..=kz1 {
                for kx in kx0..=kx1 {
                    let c = self.chunk((kx, ky, kz));
                    for ly in 0..SC {
                        let y = ky * SC + ly - o.1;
                        if y < 0 || y >= NY {
                            continue;
                        }
                        for lz in 0..SC {
                            let z = kz * SC + lz - o.2;
                            if z < 0 || z >= NZ {
                                continue;
                            }
                            for lx in 0..SC {
                                let x = kx * SC + lx - o.0;
                                if x < 0 || x >= NX {
                                    continue;
                                }
                                let m = c.get(lx, ly, lz);
                                let i = idx(x, y, z);
                                w.mat[i] = m;
                                w.shade[i] = if m != 0 { shade_for(m, x + o.0, y + o.1, z + o.2) } else { 0 };
                                w.crack[i] = 0;
                                w.burn[i] = 0;
                                w.owner[i] = 0;
                            }
                        }
                    }
                }
            }
        }
        w.mark_all_dirty();
        w.clear_edits();
        w.stab_boxes.clear();
    }

    /// Write the window's edited render chunks back into the store (window cell (0,0,0) = global cell `o`).
    /// Returns how many store chunks changed.
    pub fn save_window(&mut self, w: &mut World, o: (i32, i32, i32)) -> usize {
        use world::{idx, CS, CX, CZ, CHUNKS};
        let mut keys: Vec<Key> = Vec::new();
        for ci in 0..CHUNKS {
            if !w.is_edited(ci) {
                continue;
            }
            let i = ci as i32;
            let (cx, cz, cy) = (i % CX, (i / CX) % CZ, i / (CX * CZ));
            let (gx, gy, gz) = (o.0 + cx * CS, o.1 + cy * CS, o.2 + cz * CS);
            // the store chunks this render chunk overlaps (one when the window origin is store-aligned)
            let a = Self::key_of(gx, gy, gz);
            let b = Self::key_of(gx + CS - 1, gy + CS - 1, gz + CS - 1);
            for ky in a.1..=b.1 {
                for kz in a.2..=b.2 {
                    for kx in a.0..=b.0 {
                        if !keys.contains(&(kx, ky, kz)) {
                            keys.push((kx, ky, kz));
                        }
                    }
                }
            }
        }
        let (nx, ny, nz) = (world::NX, world::NY, world::NZ);
        let mut changed = 0;
        for k in keys {
            let base = self.chunk(k);
            let mut v: Box<[u8]> = match base {
                Chunk::Uniform(m) => vec![m; SC3].into_boxed_slice(),
                Chunk::Dense(v) => v,
            };
            for ly in 0..SC {
                let y = k.1 * SC + ly - o.1;
                if y < 0 || y >= ny {
                    continue;
                }
                for lz in 0..SC {
                    let z = k.2 * SC + lz - o.2;
                    if z < 0 || z >= nz {
                        continue;
                    }
                    for lx in 0..SC {
                        let x = k.0 * SC + lx - o.0;
                        if x < 0 || x >= nx {
                            continue;
                        }
                        v[(lx + SC * (lz + SC * ly)) as usize] = w.mat[idx(x, y, z)];
                    }
                }
            }
            let c = Chunk::compact(v);
            // identical to what the terrain makes: drop the stored copy instead of keeping it
            let gen = self.generate(k);
            let same = match (&c, &gen) {
                (Chunk::Uniform(a), Chunk::Uniform(b)) => a == b,
                (Chunk::Dense(a), Chunk::Dense(b)) => a == b,
                _ => false,
            };
            if same {
                self.edited.remove(&k);
            } else {
                self.edited.insert(k, c);
            }
            changed += 1;
        }
        w.clear_edits();
        changed
    }
}
