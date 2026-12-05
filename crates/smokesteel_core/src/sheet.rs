//! Sheet metal as height fields.
//!
//! A metal panel is not a loose set of voxels: every column (u, v) across the panel remembers how far it has been
//! pushed along the panel's thickness axis (`d`). Its voxels are redrawn from that field, so dents are smooth and
//! repeatable, each tool can push a column only to its own maximum, and columns split only past a limit.
//! This module holds the data and the initial rasterisation. Deformation (dents, fatigue, tears, rasterSheet) is
//! specified in docs/ENGINE-SPEC.md `[sheets]` and lives in the prototype as `deformSheet` / `rasterSheet`.

use crate::world::{idx, in_bounds, shade_for, World};

pub struct Sheet {
    pub id: u8,
    pub mat: u8,
    /// Thickness axis (0 = x, 1 = y, 2 = z); `ua`, `va` are the two in-plane axes.
    pub ax: usize,
    pub ua: usize,
    pub va: usize,
    /// Cell coordinate of the front layer along `ax` at zero displacement.
    pub b0: i32,
    pub u0: i32,
    pub v0: i32,
    pub u_len: i32,
    pub v_len: i32,
    /// Thickness in cells (1..=4).
    pub t: i32,
    /// Bitmask with one bit per thickness layer.
    pub core: u8,
    /// Displacement per column (cells, signed along `ax`).
    pub d: Vec<f32>,
    /// Fatigue per column (splits at about 1.0).
    pub fatigue: Vec<f32>,
    /// Gone layers per column (bit t) and bit 7 = bridge voxels gone.
    pub mask: Vec<u8>,
    /// Currently drawn range along `ax` per column (relative to `b0`).
    pub lo: Vec<i16>,
    pub hi: Vec<i16>,
    pub crack: Vec<u8>,
}

impl Sheet {
    #[inline]
    pub fn col(&self, u: i32, v: i32) -> usize {
        (u + self.u_len * v) as usize
    }
    /// World cell of column (u, v) at layer k (relative to `b0`).
    pub fn cell(&self, u: i32, v: i32, k: i32) -> Option<usize> {
        let mut p = [0i32; 3];
        p[self.ax] = self.b0 + k;
        p[self.ua] = self.u0 + u;
        p[self.va] = self.v0 + v;
        if in_bounds(p[0], p[1], p[2]) { Some(idx(p[0], p[1], p[2])) } else { None }
    }
}

/// All sheets in a world. Index 0 is unused so that `owner == 0` means "no sheet".
#[derive(Default)]
pub struct Sheets {
    pub list: Vec<Sheet>,
}

impl Sheets {
    pub fn get(&self, id: u8) -> Option<&Sheet> {
        if id == 0 { None } else { self.list.get(id as usize - 1) }
    }
    pub fn len(&self) -> usize {
        self.list.len()
    }
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Create a plate filling the box `[x0,x1) x [y0,y1) x [z0,z1)` whose thickness runs along `ax`.
    /// `hole(x,y,z)` marks columns that start empty (wire mesh gaps).
    #[allow(clippy::too_many_arguments)]
    pub fn plate(&mut self, w: &mut World, m: u8, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32, ax: usize, hole: Option<&dyn Fn(i32, i32, i32) -> bool>) -> u8 {
        let ua = (ax + 1) % 3;
        let va = (ax + 2) % 3;
        let a = [x0, y0, z0];
        let b = [x1, y1, z1];
        let id = (self.list.len() + 1) as u8;
        assert!(self.list.len() < 255, "too many sheets for a u8 owner id");
        let (u_len, v_len, t) = (b[ua] - a[ua], b[va] - a[va], b[ax] - a[ax]);
        let n = (u_len * v_len) as usize;
        let core = ((1u16 << t) - 1) as u8;
        let mut s = Sheet {
            id, mat: m, ax, ua, va, b0: a[ax], u0: a[ua], v0: a[va], u_len, v_len, t, core,
            d: vec![0.0; n], fatigue: vec![0.0; n], mask: vec![0; n], lo: vec![0; n], hi: vec![0; n], crack: vec![0; n],
        };
        let mut p = [0i32; 3];
        for v in 0..v_len {
            for u in 0..u_len {
                let c = s.col(u, v);
                p[ua] = s.u0 + u;
                p[va] = s.v0 + v;
                if let Some(h) = hole {
                    if h(p[0], p[1], p[2]) {
                        s.mask[c] = core | 128;
                        s.lo[c] = 1;
                        s.hi[c] = 0;
                        continue;
                    }
                }
                s.lo[c] = 0;
                s.hi[c] = (t - 1) as i16;
                for k in 0..t {
                    p[ax] = s.b0 + k;
                    let i = idx(p[0], p[1], p[2]);
                    w.mat[i] = m;
                    w.shade[i] = shade_for(m, p[0] + w.shade_origin.0, p[1] + w.shade_origin.1, p[2] + w.shade_origin.2);
                    w.owner[i] = id;
                }
            }
        }
        self.list.push(s);
        id
    }

    /// A closed box of plates: four walls of thickness `t` plus a roof. `hole` applies to the walls.
    #[allow(clippy::too_many_arguments)]
    pub fn metal_box(&mut self, w: &mut World, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32, t: i32, m: u8, hole: Option<&dyn Fn(i32, i32, i32) -> bool>) {
        self.plate(w, m, x0, y0, z0, x1, y1 - t, z0 + t, 2, hole);
        self.plate(w, m, x0, y0, z1 - t, x1, y1 - t, z1, 2, hole);
        self.plate(w, m, x0, y0, z0 + t, x0 + t, y1 - t, z1 - t, 0, hole);
        self.plate(w, m, x1 - t, y0, z0 + t, x1, y1 - t, z1 - t, 0, hole);
        self.plate(w, m, x0, y1 - t, z0, x1, y1, z1, 1, None);
    }
}
