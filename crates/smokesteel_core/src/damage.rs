//! Destruction: sheet-metal dents/fatigue/tears (`deformSheet`, `rasterSheet`, `sheetLoss`), surface wear and chipping,
//! carving the world and loose bodies, glass shattering, metal impacts and explosions. Ported 1:1 from the prototype.

use crate::feedback::Act;
use std::collections::HashSet;

use crate::bodies::Body;
use crate::fx::{mat_rgb, DUSTC};
use crate::game::Game;
use crate::material::{class, color_of, id, material};
use crate::math::{v3, V3};
use crate::raycast::Hit;
use crate::tools::{can_break, chip_at, TOOLS};
use crate::world::{hash, idx, in_bounds, shade_for, xyz, VS};

/// Options for a metal impact (prototype `o`).
#[derive(Clone, Copy, Debug, Default)]
pub struct MetalOpts {
    pub cap: f32,
    pub r: f32,
    pub pc: u8,
    pub bullet: bool,
    pub no_tear: bool,
    pub step: f32,
    pub fat: f32,
    pub wear: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DeformResult {
    pub scratch: bool,
    pub tore: bool,
    pub holes: u32,
    pub inc: i32,
    pub at_cap: bool,
    pub fat: f32,
    pub chips: u32,
}

/// Options for carving (prototype `o`).
#[derive(Clone, Copy, Debug, Default)]
pub struct CarveOpts {
    pub shell: f32,
    pub chunks: f32,
    pub expl: bool,
    pub burn: f32,
    pub push: f32,
    /// What is cut comes away as loose pieces (mining) instead of being gone.
    pub keep: bool,
    /// Area detail (`Tool::detail` 1): the hole's edge is rough in `AREA_BLOCK` blocks, up to `AREA_CHUNKS` material-sized
    /// chunks from its rim fly out as real pieces, the rest of the broken mass goes as dust.
    pub area: bool,
    /// Leave natural ground below this height (m) alone: a big blast's crater is the terrain scar's job.
    pub ground_below: Option<f32>,
    /// Which level layer of the hole, of how many (0 or 1: all of it at once).
    pub layer: (u8, u8),
}

/// Cells per side of an area blast's edge blocks (20 cm) and how far each block's edge wanders (share of the radius).
const AREA_BLOCK: i32 = 4;
const AREA_JITTER: f32 = 0.08;
/// Real chunks an area blast throws out of its rim (before the burst cap and the governor's `live_pieces`).
pub const AREA_CHUNKS: usize = 6;

#[derive(Clone, Copy, Debug, Default)]
pub struct CarveResult {
    pub n: u32,
    pub blocked: u8,
    pub last_m: u8,
}

const CHP: f32 = 0.18;
/// Edge (cells) of the blocks mined rock and ore come away in.
pub const MINE_PIECE: i32 = 2;

fn is_metal(m: u8) -> bool {
    m != 0 && material(m).class & class::METAL != 0
}

/// Blast work a tick in a big world (radius³ in m³, about a millisecond each; never the clock, which would make the
/// same barrage come out differently on a busy machine); the blasts past it wait for the next tick.
const BLAST_WORK: f32 = 5.0;
/// Blasts this big (m) clear their inside as block voids before the cell pass; the cell pass keeps a rim this thick.
pub const BIG_BLAST_R: f32 = 2.5;

/// What is left to do of a big blast after its first tick (hole, crater, the push and the look), one stage a tick:
/// the rim cell by cell, metal bent and torn, fires lit. Global points.
#[derive(Clone, Debug)]
pub(crate) enum Stage {
    /// Panes the rim broke, which shatter whole (finding them on a glass front was half of a 33 ms tick).
    Glass(Vec<usize>),
    /// The part of a big blast under the ground, then its inside: each is a tick of its own.
    Crater(crate::terrain::Scar),
    Hole { p: V3, r: f32 },
    Rim { p: V3, t: usize, r: f32, tier: u8, ground_below: Option<f32>, layer: (u8, u8) },
    Metal { p: V3, t: usize, r: f32, cap: f32, tier: u8 },
    Fire { p: V3, t: usize, r: f32 },
}

pub const BIG_BLAST_RIM: f32 = 1.0;
/// A big blast's rim is carved in level layers, a tick each: one for this much radius (m).
const RIM_LAYER_M: f32 = 1.2;

impl Game {
    /// Forget a sheet voxel that something else removed so redraws never bring it back.
    pub fn sheet_loss(&mut self, i: usize) {
        let sid = self.world.owner[i];
        if sid == 0 {
            return;
        }
        self.world.owner[i] = 0;
        let (x, y, z) = xyz(i);
        let p = [x, y, z];
        let s = &mut self.sheets.list[sid as usize - 1];
        let (u, v, k) = (p[s.ua] - s.u0, p[s.va] - s.v0, p[s.ax] - s.b0);
        if u < 0 || v < 0 || u >= s.u_len || v >= s.v_len {
            return;
        }
        let c = s.col(u, v);
        let a = s.d[c].round() as i32;
        if k >= a && k < a + s.t {
            s.mask[c] |= 1 << (k - a);
        } else {
            s.mask[c] |= 128;
        }
    }

    /// Redraw a sheet's voxels from its height field over a column range.
    pub fn raster_sheet(&mut self, sid: u8, u0: i32, u1: i32, v0: i32, v1: i32) {
        let si = sid as usize - 1;
        let (u0, v0) = (u0.max(0), v0.max(0));
        let (u1, v1) = {
            let s = &self.sheets.list[si];
            (u1.min(s.u_len - 1), v1.min(s.v_len - 1))
        };
        // clear what this sheet drew
        for v in v0..=v1 {
            for u in u0..=u1 {
                let (lo, hi, c) = {
                    let s = &self.sheets.list[si];
                    let c = s.col(u, v);
                    (s.lo[c], s.hi[c], c)
                };
                let _ = c;
                for k in lo as i32..=hi as i32 {
                    if let Some(i) = self.sheets.list[si].cell(u, v, k) {
                        if self.world.owner[i] == sid {
                            self.world.mat[i] = 0;
                            self.world.owner[i] = 0;
                            self.world.crack[i] = 0;
                            self.world.burn[i] = 0;
                            self.heat.remove(&i);
                            let (x, y, z) = xyz(i);
                            self.world.mark_dirty(x, y, z);
                        }
                    }
                }
            }
        }
        let s = &mut self.sheets.list[si];
        let full = |s: &crate::sheet::Sheet, c: usize| (s.mask[c] & s.core) == s.core;
        let w = &mut self.world;
        for v in v0..=v1 {
            for u in u0..=u1 {
                let c = s.col(u, v);
                let m = s.mask[c];
                if full(s, c) {
                    s.lo[c] = 1;
                    s.hi[c] = 0;
                    continue;
                }
                let a = s.d[c].round() as i32;
                let b = a + s.t - 1;
                let mut a2 = a;
                if m & 128 == 0 {
                    for (du, dv) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        let (nu, nv) = (u + du, v + dv);
                        if nu < 0 || nv < 0 || nu >= s.u_len || nv >= s.v_len {
                            continue;
                        }
                        let nc = s.col(nu, nv);
                        if full(s, nc) {
                            continue;
                        }
                        let nb = s.d[nc].round() as i32 + s.t - 1;
                        if a2 > nb + 1 {
                            a2 = nb + 1;
                        }
                    }
                }
                for k in a2..=b {
                    if k >= a && m & (1 << (k - a)) != 0 {
                        continue;
                    }
                    let mut p = [0i32; 3];
                    p[s.ax] = s.b0 + k;
                    p[s.ua] = s.u0 + u;
                    p[s.va] = s.v0 + v;
                    if !in_bounds(p[0], p[1], p[2]) {
                        continue;
                    }
                    let i = idx(p[0], p[1], p[2]);
                    if w.mat[i] != 0 && w.owner[i] != s.id {
                        continue;
                    }
                    w.mat[i] = s.mat;
                    w.shade[i] = shade_for(s.mat, p[0] + w.shade_origin.0, p[1] + w.shade_origin.1, p[2] + w.shade_origin.2);
                    w.crack[i] = s.crack[c];
                    w.owner[i] = s.id;
                    w.mark_dirty(p[0], p[1], p[2]);
                }
                s.lo[c] = a2 as i16;
                s.hi[c] = b as i16;
            }
        }
        let mut q = [0i32; 3];
        q[s.ua] = s.u0 + u0;
        q[s.va] = s.v0 + v0;
        q[s.ax] = s.b0;
        w.mark_stab(q[0], q[1], q[2]);
        q[s.ua] = s.u0 + u1;
        q[s.va] = s.v0 + v1;
        w.mark_stab(q[0], q[1], q[2]);
    }

    /// Push a sheet at `cell` from side `sg` (see docs `[sheets]`).
    pub fn deform_sheet(&mut self, sid: u8, cell: usize, sg: f32, o: &MetalOpts) -> DeformResult {
        let si = sid as usize - 1;
        let (x, y, z) = xyz(cell);
        let p = [x, y, z];
        let (uc, vc, smat) = {
            let s = &self.sheets.list[si];
            (p[s.ua] - s.u0, p[s.va] - s.v0, s.mat)
        };
        let mt = material(smat);
        let sp = mt.sheet.unwrap_or(crate::material::SheetProps { k: 1.0, tear: 99.0, pierce: 9 });
        let dmax = o.cap * sp.k;
        let rr = o.r;
        let rc = rr.ceil() as i32;
        let pc = o.pc;
        let step = if o.step > 0.0 { o.step } else { 1.0 };
        if dmax < 0.95 && !(o.bullet && pc >= sp.pierce) {
            return DeformResult { scratch: true, at_cap: true, ..Default::default() };
        }
        let tough = if mt.tough > 0.0 { mt.tough } else { 1.0 };
        let (mut tore, mut holes, mut inc, mut at_cap, mut any, mut fat, mut fat_changed) = (false, 0u32, 0i32, true, false, 0f32, false);
        for dv in -rc..=rc {
            for du in -rc..=rc {
                let r = (du as f32).hypot(dv as f32);
                if r > rr {
                    continue;
                }
                let (u, v) = (uc + du, vc + dv);
                let s = &mut self.sheets.list[si];
                if u < 0 || v < 0 || u >= s.u_len || v >= s.v_len {
                    continue;
                }
                let c = s.col(u, v);
                if s.mask[c] & s.core == s.core {
                    continue;
                }
                any = true;
                let want = dmax * (1.0 - (r / rr).powi(2)).powi(2);
                let pierce = o.bullet && pc >= sp.pierce && r < 0.8;
                let rip = !o.no_tear && want > sp.tear * (0.92 + 0.16 * hash(u, v, s.id as i32));
                let mut hole = |s: &mut crate::sheet::Sheet, c: usize| {
                    if s.mask[c] & s.core != s.core {
                        s.mask[c] |= s.core | 128;
                        tore = true;
                        holes += 1;
                    }
                };
                if pierce || rip {
                    hole(s, c);
                    continue;
                }
                let cur = s.d[c] * sg;
                if want <= cur + 0.05 {
                    if o.fat > 0.0 && want > 0.5 {
                        let fr = (1.0 - (r / 2.2).powi(2)).max(0.0);
                        if fr > 0.0 {
                            s.fatigue[c] += o.fat / tough * fr;
                            fat = fat.max(s.fatigue[c]);
                            fat_changed = true;
                            let cr = (1 + (s.fatigue[c] * 3.0) as i32).min(3) as u8;
                            if cr > s.crack[c] {
                                s.crack[c] = cr;
                            }
                            if s.fatigue[c] >= 1.0 + 0.15 * hash(u, v, s.id as i32 + 7) {
                                hole(s, c);
                                for (a, b) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                                    let (nu, nv) = (u + a, v + b);
                                    if nu >= 0 && nv >= 0 && nu < s.u_len && nv < s.v_len {
                                        let nc = s.col(nu, nv);
                                        s.fatigue[nc] += 0.3;
                                    }
                                }
                            }
                        }
                    }
                    continue;
                }
                at_cap = false;
                let mut nd = want.min(cur + (want * step).max(0.5));
                let (from, to) = (cur.round() as i32, nd.round() as i32);
                for st in from + 1..=to {
                    let k = if sg > 0.0 { st + s.t - 1 } else { -st };
                    match s.cell(u, v, k) {
                        None => {
                            nd = (st - 1) as f32;
                            break;
                        }
                        Some(i) => {
                            if self.world.mat[i] != 0 && self.world.owner[i] != s.id {
                                nd = (st - 1) as f32;
                                break;
                            }
                        }
                    }
                }
                if nd > cur {
                    inc = inc.max(nd.round() as i32 - from);
                    s.d[c] = nd * sg;
                    if r < rr * 0.6 && s.crack[c] < 3 && want > 0.6 {
                        s.crack[c] += 1;
                    }
                }
            }
        }
        if holes > 0 {
            let mut fxs = Vec::new();
            {
                let s = &self.sheets.list[si];
                for dv in -rc..=rc {
                    for du in -rc..=rc {
                        let (u, v) = (uc + du, vc + dv);
                        if u < 0 || v < 0 || u >= s.u_len || v >= s.v_len {
                            continue;
                        }
                        let c = s.col(u, v);
                        if s.mask[c] & s.core != s.core {
                            continue;
                        }
                        for k in s.lo[c] as i32..=s.hi[c] as i32 {
                            if let Some(i) = s.cell(u, v, k) {
                                if self.world.owner[i] == s.id && self.fx.rng.f() < 0.4 {
                                    fxs.push(i);
                                }
                            }
                        }
                    }
                }
            }
            for i in fxs {
                let (x, y, z) = xyz(i);
                let col = color_of(smat, self.world.shade[i], 2, 0);
                self.fx.chunk(cell_center(x, y, z), col, 0.0, 0.0, 0.0, 1.5);
            }
        }
        if inc > 0 || holes > 0 || fat_changed {
            self.raster_sheet(sid, uc - rc - 1, uc + rc + 1, vc - rc - 1, vc + rc + 1);
        }
        DeformResult { scratch: false, tore, holes, inc, at_cap: any && at_cap && holes == 0, fat, chips: 0 }
    }

    /// Weak blows crack the skin at once and slowly chip single voxels off (never breaking through).
    pub fn surface_wear(&mut self, h: &Hit, gain: f32, rad: f32) -> u32 {
        if h.body.is_some() || gain <= 0.0 {
            return 0;
        }
        let n = h.ln;
        let ax = if n[0] != 0 { 0 } else if n[1] != 0 { 1 } else { 2 };
        let sg = n[ax];
        let rr = rad.ceil() as i32;
        let mut chips = 0;
        for a in -rr..=rr {
            for b in -rr..=rr {
                for c in -rr..=rr {
                    let d = ((a * a + b * b + c * c) as f32).sqrt();
                    if d > rad {
                        continue;
                    }
                    let (x, y, z) = (h.x + a, h.y + b, h.z + c);
                    if !in_bounds(x, y, z) {
                        continue;
                    }
                    let i = idx(x, y, z);
                    let m = self.world.mat[i];
                    if m == 0 || m == id::BEDROCK || material(m).class & class::LOOT != 0 {
                        continue;
                    }
                    let mut q = [x, y, z];
                    q[ax] += sg;
                    if self.world.solid(q[0], q[1], q[2]) {
                        continue;
                    }
                    let f = 1.0 - d / (rad + 0.6);
                    if self.world.crack[i] < 3 {
                        self.world.crack[i] += 1;
                        self.world.mark_dirty(x, y, z);
                    }
                    // worn past its chip limit, an exposed voxel comes off, whatever is behind it: repeated hits on one
                    // spot dig a crater and, given enough of them, a hole
                    let w = self.wear.get(&i).copied().unwrap_or(0.0) + gain * f;
                    if w >= chip_at(m) {
                        let p = cell_center(x, y, z);
                        if material(m).loose > 0 {
                            let v = v3(n[0] as f32, n[1] as f32, n[2] as f32) * 1.2;
                            if !self.knock_loose(i, p, m, v) {
                                continue;
                            }
                            chips += 1;
                            continue;
                        }
                        let col = color_of(m, self.world.shade[i], 3, self.world.burn[i]);
                        self.fx.chunk(p, col, n[0] as f32, n[1] as f32, n[2] as f32, 1.2);
                        self.fx.dust(p, mat_rgb(m), 2, 0.03, 0.3);
                        self.sheet_loss(i);
                        self.world.clear_cell(i);
                        self.wear.remove(&i);
                        chips += 1;
                    } else {
                        self.wear.insert(i, w.min(chip_at(m)));
                    }
                }
            }
        }
        chips
    }

    /// Every metal impact goes through here: sheets dent/tear, loose or solid metal is punched only when the hit can.
    pub fn metal_hit(&mut self, h: &Hit, hp: V3, dir: V3, o: &MetalOpts) -> DeformResult {
        let m = self.cell_mat(h);
        let mt = material(m);
        let mut res;
        let sheet_id = h.win_cell().map_or(0, |k| self.world.owner[k]);
        if sheet_id != 0 {
            let ax = self.sheets.list[sheet_id as usize - 1].ax;
            let mut sg = -h.n.get(ax).signum();
            if h.n.get(ax) == 0.0 {
                sg = if dir.get(ax) != 0.0 { dir.get(ax).signum() } else { 1.0 };
            }
            res = self.deform_sheet(sheet_id, idx(h.x, h.y, h.z), sg, o);
            if res.scratch {
                res.chips = self.surface_wear(h, o.wear, if o.bullet { 0.8 } else { 1.5 });
            }
        } else {
            let sp = mt.sheet;
            let pierce = o.bullet && o.pc >= sp.map_or(9, |s| s.pierce);
            let rip = !o.no_tear && sp.is_some_and(|s| o.cap * s.k > s.tear);
            res = DeformResult { at_cap: true, ..Default::default() };
            if pierce || rip {
                let c = hp + dir * 0.03;
                let r = if pierce { 0.035 } else { (0.03 + o.cap * sp.map_or(0.0, |s| s.k) * 0.02).min(0.2) };
                let q = self.carve_at(h, c, r, 5, 5, &CarveOpts { shell: 0.05, chunks: 0.5, ..Default::default() });
                res.tore = q.n > 0;
                res.holes = q.n;
            } else {
                res.scratch = true;
                res.chips = self.surface_wear(h, o.wear, if o.bullet { 0.8 } else { 1.5 });
            }
        }
        let n = h.n;
        if res.tore {
            self.fx.at(hp, |fx| fx.tear());
            self.fx.feedback(Act::Tear, m.max(1), hp, -dir, if o.bullet { 0.6 } else { 1.0 });
            self.fx.jet(hp + dir * 0.1, dir, 8.0, 0xffc070, 5.0, 0.5, 0.4);
        } else if res.inc > 0 {
            self.fx.at(hp, |fx| fx.dent(res.inc as f32));
            self.fx.feedback(if o.bullet { Act::Shoot } else { Act::Bend }, m.max(1), hp, n, 0.7 + res.inc as f32 * 0.3);
        } else {
            if !o.bullet {
                self.fx.at(hp, |fx| fx.clang());
            }
            self.fx.feedback(if o.bullet { Act::Shoot } else { Act::Hit }, m.max(1), hp, n, if res.chips > 0 { 1.0 } else { 0.6 });
        }
        if let Some(bid) = h.body {
            if let Some(b) = self.body_mut(bid) {
                b.wake();
                let r = hp - b.pos;
                let j = (b.m * 2.0).min((if o.cap > 0.0 { o.cap } else { 1.0 }) * 60.0);
                b.impulse(dir, j, r);
            }
        }
        res
    }

    /// Carve a sphere out of the world: breakable cells go, the rest crack (and burn for explosions). One brush pass:
    /// the box's materials are read at once, removed cells are cleared together (`World::clear_many`). Area detail
    /// (`CarveOpts::area`) roughens the edge in blocks, throws a few rim chunks out as pieces and the rest as dust.
    #[allow(clippy::too_many_arguments)]
    pub fn carve_world(&mut self, c: V3, r: f32, t: usize, p: u8, o: &CarveOpts) -> CarveResult {
        let sh = if o.shell > 0.0 { o.shell } else { 0.08 };
        let rr = r + sh;
        let r2_out = rr * rr;
        let x0 = ((c.x - rr) / VS).floor() as i32;
        let x1 = ((c.x + rr) / VS).floor() as i32;
        let mut y0 = ((c.y - rr) / VS).floor().max(0.0) as i32;
        let mut y1 = ((c.y + rr) / VS).floor() as i32;
        let z0 = ((c.z - rr) / VS).floor() as i32;
        let z1 = ((c.z + rr) / VS).floor() as i32;
        let of = o.layer.1.max(1) as i32;
        if of > 1 {
            let (h, k) = (y1 - y0 + 1, o.layer.0 as i32);
            (y0, y1) = (y0 + h * k / of, y0 + h * (k + 1) / of - 1);
        }
        let mut res = CarveResult::default();
        if y1 < y0 {
            return res;
        }
        let n = [x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1];
        let mut mb = vec![0u8; (n[0] * n[1] * n[2]) as usize];
        let tread = crate::bodies::Tdbg::new("cw_read");
        // (not the box's corners: half its pages lie outside the sphere)
        let reach = (rr + 2.0 * VS).powi(2);
        self.world.mat.read_box_where([x0, y0, z0], n, &mut mb, &|a, b| {
            let d = [(c.x, 0), (c.y, 1), (c.z, 2)].map(|(v, k)| v - v.clamp(a[k] as f32 * VS, b[k] as f32 * VS));
            d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= reach
        });
        drop(tread);
        // what the box held (chunks are cut from it); `mb` loses the removed cells as the pass goes
        let mut orig = mb.clone();
        let bi = |x: i32, y: i32, z: i32| ((x - x0) + n[0] * ((z - z0) + n[2] * (y - y0))) as usize;
        // area detail: each block's edge sits at its own radius (stays inside the shell)
        let jit = if o.area { (AREA_JITTER * r).min(sh * 0.9) } else { 0.0 };
        let mut glass = Vec::new();
        let mut kept: Vec<usize> = Vec::new();
        let mut gone: Vec<usize> = Vec::new();
        // area: removed rim cells (box index) that may leave as chunks
        let mut rim: Vec<usize> = Vec::new();
        // cells left standing in the shell: cracked (and charred) after the pass, where they face the hole or air
        let mut shell: Vec<(i32, i32, i32, f32, bool)> = Vec::new();
        let mut mass: std::collections::BTreeMap<u8, u32> = Default::default();
        // which cells break is worked out a layer at a time on every core (3 M cells for a 3.6 m reach took one core
        // 30 ms); what they do to the world follows here in layer order, so every run and every player gets the same
        let tscan = crate::bodies::Tdbg::new("cw_scan");
        // (tools break by tier; a blast by its strength against each material's hold)
        let mats = 0..crate::material::MATERIALS.len() as u8;
        let brk: Vec<bool> = mats.clone().map(|m| !o.expl && can_break(t, m, p)).collect();
        let beat: Vec<f32> = mats.map(|m| if o.expl { crate::blast::beats(m, p) } else { 0.0 }).collect();
        let world = &self.world;
        let breaks = |m: u8, k2: f32, i: usize| -> bool {
            let b = beat[m as usize];
            if b == 0.0 {
                return brk[m as usize];
            }
            // (cracks are only looked up where they decide)
            let e = crate::blast::bite(b, 0);
            k2 <= e * e || (b < 1.0 && k2 <= crate::blast::bite(b, world.crack[i]).powi(2))
        };
        #[derive(Default)]
        struct Layer {
            /// Broken cells: box index, squared distance; loose grains among them stay in the box until thrown.
            out: Vec<(u32, f32)>,
            shell: Vec<(i32, i32, i32, f32, bool)>,
            /// Grains and loot the pass met (loot: inside the hole).
            grain: Vec<usize>,
            loot: Vec<(usize, u8)>,
        }
        let layer = (n[0] * n[2]) as usize;
        let mut layers: Vec<(&mut [u8], Layer)> = mb.chunks_mut(layer).map(|b| (b, Layer::default())).collect();
        crate::pool::par_each(&mut layers, |ly, (cells, out)| {
            let y = y0 + ly as i32;
            let dy = (y as f32 + 0.5) * VS - c.y;
            for z in z0..=z1 {
                let dz = (z as f32 + 0.5) * VS - c.z;
                let half = r2_out - dy * dy - dz * dz;
                if half < 0.0 {
                    continue;
                }
                // the row's part inside the sphere (a cell more each side; the exact test is below)
                let half = half.sqrt();
                let xa = (((c.x - half) / VS).floor() as i32 - 1).max(x0);
                let xb = (((c.x + half) / VS).floor() as i32 + 1).min(x1);
                let row = (n[0] * (z - z0)) as usize;
                for x in xa..=xb {
                    let q = row + (x - x0) as usize;
                    let m = cells[q];
                    if m == 0 || m == id::BEDROCK {
                        continue;
                    }
                    if o.ground_below.is_some_and(|g| ((y as f32) * VS) < g && crate::edit::natural(m)) {
                        continue;
                    }
                    let dx = (x as f32 + 0.5) * VS - c.x;
                    let d2 = dx * dx + dy * dy + dz * dz;
                    if d2 > r2_out {
                        continue;
                    }
                    let rb = if jit > 0.0 { r + jit * (hash(x.div_euclid(AREA_BLOCK), y.div_euclid(AREA_BLOCK), z.div_euclid(AREA_BLOCK)) * 2.0 - 1.0) } else { r };
                    let inside = d2 <= rb * rb;
                    let mt = material(m);
                    if inside && breaks(m, d2 / (rb * rb).max(1e-9), idx(x, y, z)) {
                        // the far part of the hole is marked by the sign (it may leave as chunks)
                        let e = crate::blast::bite(beat[m as usize], 0);
                        let edge = if e > 0.0 { e * e * 0.5 } else { 0.5 };
                        out.out.push(((ly * layer + q) as u32, if d2 > rb * rb * edge { -d2 } else { d2 }));
                        if mt.loose == 0 {
                            cells[q] = 0;
                        }
                    } else if mt.class & class::GRAIN != 0 {
                        out.grain.push(idx(x, y, z));
                    } else if mt.class & class::LOOT == 0 {
                        out.shell.push((x, y, z, d2, inside));
                    } else if inside {
                        out.loot.push((idx(x, y, z), m));
                    }
                }
            }
        });
        let layers: Vec<Layer> = layers.into_iter().map(|l| l.1).collect();
        drop(tscan);
        let tapply = crate::bodies::Tdbg::new("cw_apply");
        for l in layers {
            for (q, d2) in l.out {
                let (far, d2, q) = (d2 < 0.0, d2.abs(), q as usize);
                let m = orig[q];
                let so = q as i32;
                let (x, z, y) = (x0 + so % n[0], z0 + (so / n[0]) % n[2], y0 + so / (n[0] * n[2]));
                let i = idx(x, y, z);
                let mt = material(m);
                let dir = || {
                    let l = d2.sqrt().max(1e-6);
                    v3((x as f32 + 0.5) * VS - c.x, (y as f32 + 0.5) * VS - c.y, (z as f32 + 0.5) * VS - c.z) / l
                };
                if mt.loose > 0 {
                    // grains keep their mass: thrown out as particles that land and settle again
                    let sp = if o.expl { 1.0 + 4.0 * (1.0 - d2.sqrt() / r.max(1e-3)) } else { 0.6 + o.push };
                    if self.knock_loose(i, cell_center(x, y, z), m, dir() * sp + v3(0.0, if o.expl { 1.5 } else { 0.4 }, 0.0)) {
                        mb[q] = 0;
                        res.n += 1;
                        res.last_m = m;
                    }
                    continue;
                }
                res.n += 1;
                res.last_m = m;
                if o.keep && !mt.glass {
                    kept.push(i);
                    continue;
                }
                if mt.glass {
                    glass.push(i);
                } else if o.area {
                    *mass.entry(m).or_default() += 1;
                    if far && mt.class & class::LOOT == 0 {
                        rim.push(q);
                    }
                } else if self.fx.rng.f() < (if o.chunks > 0.0 { o.chunks } else { 0.5 }) * CHP {
                    let u = dir();
                    let w = &self.world;
                    let col = color_of(m, w.shade[i], w.crack[i], w.burn[i]);
                    self.fx.chunk(cell_center(x, y, z), col, u.x, u.y, u.z, if o.expl { 5.0 } else { 1.2 + o.push });
                }
                self.sheet_loss(i);
                gone.push(i);
            }
            // a grain beside the hole may now fall into it
            self.world.grain_wake.extend(l.grain);
            for (i, m) in l.loot {
                if self.world.owner[i] != 0 {
                    res.blocked = m;
                }
            }
            shell.extend(l.shell);
        }
        drop(tapply);
        let tshell = crate::bodies::Tdbg::new("cw_shell");
        // cracks and char only where they can be seen (a face on air or the hole): buried cells stay as generated
        // (which ones is worked out on every core, what happens to them follows in order)
        let mut parts: Vec<(&[(i32, i32, i32, f32, bool)], Vec<u32>)> = shell.chunks(16_384).map(|c| (c, Vec::new())).collect();
        crate::pool::par_each(&mut parts, |_, (cells, open)| {
            for (k, &(x, y, z, _, _)) in cells.iter().enumerate() {
                let seen = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)].iter().any(|&(a, b, d)| {
                    let (nx, ny, nz) = (x + a, y + b, z + d);
                    nx >= x0 && nx <= x1 && ny >= y0 && ny <= y1 && nz >= z0 && nz <= z1 && mb[bi(nx, ny, nz)] == 0
                });
                if seen {
                    open.push(k as u32);
                }
            }
        });
        let open: Vec<(i32, i32, i32, f32, bool)> = parts.iter().flat_map(|(c, o)| o.iter().map(|&k| c[k as usize])).collect();
        for (x, y, z, d2, inside) in open {
            if !in_bounds(x, y, z) {
                continue;
            }
            let i = idx(x, y, z);
            if self.world.owner[i] != 0 {
                if inside {
                    res.blocked = orig[bi(x, y, z)];
                }
                continue;
            }
            let k = 1.0 - d2.sqrt() / rr;
            if inside {
                res.blocked = orig[bi(x, y, z)];
            }
            let bump = inside || self.fx.rng.f() < k * 1.6;
            let nc = (self.world.crack[i] + bump as u8).min(3);
            if nc != self.world.crack[i] {
                self.world.crack[i] = nc;
                self.world.mark_dirty(x, y, z);
            }
            if o.burn > 0.0 {
                let nb = (self.world.burn[i] as f32 + (o.burn * k).ceil()).min(15.0) as u8;
                if nb != self.world.burn[i] {
                    self.world.burn[i] = nb;
                    self.world.mark_dirty(x, y, z);
                }
            }
        }
        drop(tshell);
        // area: material-sized chunks from the rim, taken before the cells are cleared
        let mut chunks: Vec<Vec<crate::bodies::Cell>> = Vec::new();
        if o.area && !rim.is_empty() {
            use crate::governor::knob;
            if self.now - self.piece_burst.0 > crate::bodies::PIECE_BURST_S {
                self.piece_burst = (self.now, 0);
            }
            let room = crate::bodies::PIECES_PER_EVENT.saturating_sub(self.piece_burst.1) as usize;
            let want = ((AREA_CHUNKS as f32 / of as f32 * self.gov.get(knob::LIVE_PIECES)).ceil() as usize).min(room);
            for _ in 0..want * 3 {
                if chunks.len() >= want {
                    break;
                }
                let s = rim[(self.fx.rng.f() * rim.len() as f32) as usize % rim.len()];
                let m = orig[s];
                if m == 0 {
                    continue;
                }
                let so = s as i32;
                let (sx, sz, sy) = (x0 + so % n[0], z0 + (so / n[0]) % n[2], y0 + so / (n[0] * n[2]));
                let fr = (material(m).frag as i32).max(AREA_BLOCK);
                let (bx, by, bz) = (sx.div_euclid(fr) * fr, sy.div_euclid(fr) * fr, sz.div_euclid(fr) * fr);
                let mut piece = Vec::new();
                for y in by.max(y0)..(by + fr).min(y1 + 1) {
                    for z in bz.max(z0)..(bz + fr).min(z1 + 1) {
                        for x in bx.max(x0)..(bx + fr).min(x1 + 1) {
                            let k = bi(x, y, z);
                            // removed by this blast, same material, not in another chunk yet
                            if orig[k] != m || mb[k] != 0 {
                                continue;
                            }
                            orig[k] = 0;
                            let i = idx(x, y, z);
                            let w = &self.world;
                            piece.push(crate::bodies::Cell { i: x, j: y, k: z, m, s: w.shade[i], cr: w.crack[i], bu: w.burn[i], heat: self.heat.get(&i).copied().unwrap_or(f32::NAN), fire: 0.0 });
                        }
                    }
                }
                if piece.len() >= 20 {
                    chunks.push(piece);
                }
            }
        }
        let tclear = crate::bodies::Tdbg::new("cw_clear");
        self.world.clear_many(&gone);
        drop(tclear);
        if !glass.is_empty() {
            /// Glass cells broken at once that make the rest of their panes work of its own tick.
            const PANE_CELLS: usize = 400;
            let _t = crate::bodies::Tdbg::new("cw_glass");
            if o.area && glass.len() > PANE_CELLS && self.outskirts.is_some() {
                self.blast_stages.push_front(Stage::Glass(glass));
            } else {
                self.shatter(&glass);
            }
        }
        if !kept.is_empty() {
            self.mine_out(kept, c);
        }
        if o.area {
            let _t = crate::bodies::Tdbg::new("cw_bodies");
            self.piece_burst.1 += chunks.len() as u32;
            let flew: usize = chunks.iter().map(|c| c.len()).sum();
            for piece in chunks {
                let np = piece.len() as f32;
                let (sx, sy, sz) = piece.iter().fold((0.0, 0.0, 0.0), |a, q| (a.0 + q.i as f32, a.1 + q.j as f32, a.2 + q.k as f32));
                let pc = v3((sx / np + 0.5) * VS, (sy / np + 0.5) * VS, (sz / np + 0.5) * VS);
                let d = pc - c;
                let out = if d.len() > 1e-4 { d.norm() } else { v3(0.0, 1.0, 0.0) };
                let rng = &mut self.fx.rng;
                let v = out * ((4.0 + rng.f() * 3.0) * crate::blast::fling(beat[piece[0].m as usize]) / (np / 64.0).powf(0.15)) + v3(rng.r(0.8), 1.5, rng.r(0.8));
                let w = v3(rng.r(6.0), rng.r(6.0), rng.r(6.0));
                if let Some(id) = self.create_body(&piece, crate::bodies::WORLD_FRAME, Some(v), Some(w)) {
                    self.gov.pieces_made += 1;
                    if let Some(b) = self.body_mut(id) {
                        b.debris = true;
                    }
                }
            }
            // what did not fly off as a chunk comes down as rubble
            let total: u32 = mass.iter().filter(|(&m, _)| !crate::edit::natural(m)).map(|(_, &n)| n).sum();
            if let Some((&m, _)) = mass.iter().filter(|(&m, _)| !crate::edit::natural(m)).max_by_key(|e| *e.1) {
                self.spill(c, r * 0.5, (total as usize).saturating_sub(flew) as f32 * VS.powi(3), m, v3(0.0, r.sqrt(), 0.0));
            }
            // the rest of the broken mass: dust in the material's colour, more for a bigger hole
            if let Some((&m, _)) = mass.iter().max_by_key(|e| *e.1) {
                let total: u32 = mass.values().sum();
                // what it was made of, thrown out in shares of what broke
                let mut by: Vec<(u32, u8)> = mass.iter().map(|(&m, &n)| (n, m)).collect();
                by.sort_unstable_by(|a, b| b.cmp(a));
                let amount = (total as f32 / 40.0).clamp(10.0, 160.0);
                for &(n, bm) in by.iter().take(3) {
                    let k = n as f32 / total as f32;
                    self.throw(c, r, 9.0 + 5.0 * r.sqrt(), bm, (amount * k) as usize, (amount * k * 0.25) as usize);
                }
                if by.is_empty() {
                    self.fx.dust(c, mat_rgb(m), 6, r, 0.6);
                }
            }
        }
        if res.n > 0 {
            self.wake_near(c, rr + 0.3);
        }
        res
    }

    /// Something of radius `r` made of `mat` broke at `p`: shards fly at up to about `speed` m/s and dust hangs
    /// (`debris.rs`; drawn only).
    pub fn throw(&mut self, p: V3, r: f32, speed: f32, mat: u8, shards: usize, dust: usize) {
        let t = self.outskirts.as_ref().map(|o| o.store.terrain.clone());
        self.fx.debris.burst(crate::debris::Burst { p, r, speed, dir: V3::ZERO, up: 0.45, mat, shards, dust }, t.as_deref());
    }

    /// Mined cells come away as pieces to pick up: each material on its own (ore apart from the rock around it), cut
    /// into blocks of up to `MINE_PIECE`³ cells, each a loose body tumbling out of the face it came from.
    pub(crate) fn mine_out(&mut self, cells: Vec<usize>, from: V3) {
        let mut groups: std::collections::BTreeMap<(u8, i32, i32, i32), Vec<crate::bodies::Cell>> = Default::default();
        for i in cells {
            let m = self.world.mat[i];
            if m == 0 {
                continue;
            }
            let (x, y, z) = xyz(i);
            let w = &self.world;
            let cell = crate::bodies::Cell { i: x, j: y, k: z, m, s: w.shade[i], cr: w.crack[i], bu: w.burn[i], heat: self.heat.get(&i).copied().unwrap_or(f32::NAN), fire: 0.0 };
            groups.entry((m, x.div_euclid(MINE_PIECE), y.div_euclid(MINE_PIECE), z.div_euclid(MINE_PIECE))).or_default().push(cell);
            self.sheet_loss(i);
            self.fires.remove(&i);
            self.heat.remove(&i);
            self.world.clear_cell(i);
        }
        for (_, piece) in groups {
            let n = piece.len() as f32;
            let (sx, sy, sz) = piece.iter().fold((0.0, 0.0, 0.0), |a, c| (a.0 + c.i as f32, a.1 + c.j as f32, a.2 + c.k as f32));
            let p = v3((sx / n + 0.5) * VS, (sy / n + 0.5) * VS, (sz / n + 0.5) * VS);
            let r = &mut self.fx.rng;
            let d = p - from;
            let out = if d.len() > 1e-4 { d.norm() } else { v3(0.0, 1.0, 0.0) };
            let v = out * (0.8 + r.f() * 0.8) + v3(r.r(0.4), 0.6, r.r(0.4));
            let w = v3(r.r(4.0), r.r(4.0), r.r(4.0));
            self.build_body(&piece, crate::bodies::WORLD_FRAME, Some(v), Some(w));
        }
    }

    /// Carve a sphere out of a loose body (it may split).
    pub fn carve_body(&mut self, bid: u32, c: V3, r: f32, t: usize, p: u8, o: &CarveOpts) -> CarveResult {
        let Some(bi) = self.body_index(bid) else { return CarveResult::default() };
        self.bodies[bi].thaw();
        let sh = if o.shell > 0.0 { o.shell } else { 0.08 };
        let rr = r + sh;
        let (r2_out, r2) = (rr * rr, r * r);
        let mut res = CarveResult::default();
        let mut dmg = false;
        let mut fxs: Vec<(V3, [f32; 3], V3)> = Vec::new();
        {
            let b: &mut Body = &mut self.bodies[bi];
            let (l, bvs) = (b.to_grid(c), b.vs());
            let x0 = ((l.x - rr) / bvs).floor().max(0.0) as i32;
            let x1 = (((l.x + rr) / bvs).floor() as i32).min(b.w - 1);
            let y0 = ((l.y - rr) / bvs).floor().max(0.0) as i32;
            let y1 = (((l.y + rr) / bvs).floor() as i32).min(b.h - 1);
            let z0 = ((l.z - rr) / bvs).floor().max(0.0) as i32;
            let z1 = (((l.z + rr) / bvs).floor() as i32).min(b.d - 1);
            for y in y0..=y1 {
                for z in z0..=z1 {
                    for x in x0..=x1 {
                        let (dx, dy, dz) = ((x as f32 + 0.5) * bvs - l.x, (y as f32 + 0.5) * bvs - l.y, (z as f32 + 0.5) * bvs - l.z);
                        let d2 = dx * dx + dy * dy + dz * dz;
                        if d2 > r2_out {
                            continue;
                        }
                        let k = b.idx(x, y, z);
                        let m = b.gm[k];
                        if m == 0 {
                            continue;
                        }
                        let broken = if o.expl {
                            let e = r * crate::blast::bite(crate::blast::beats(m, p), b.gc[k]);
                            d2 <= e * e
                        } else {
                            d2 <= r2 && can_break(t, m, p)
                        };
                        if broken {
                            let odds = if material(m).glass { 0.4 } else if o.chunks > 0.0 { o.chunks } else { 0.5 };
                            if self.fx.rng.f() < odds * CHP {
                                let wp = b.to_world(v3(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) * bvs);
                                let ln = d2.sqrt().max(1e-6);
                                let dirw = b.q.rot(v3(dx / ln, dy / ln, dz / ln));
                                fxs.push((wp, b.color(k), dirw));
                            }
                            b.gm[k] = 0;
                            res.n += 1;
                            res.last_m = m;
                        } else if material(m).class & class::LOOT == 0 {
                            let f = 1.0 - d2.sqrt() / rr;
                            if d2 <= r2 {
                                res.blocked = m;
                            }
                            let bump = d2 <= r2 || self.fx.rng.f() < f * 1.6;
                            let nc = (b.gc[k] + bump as u8).min(3);
                            if nc != b.gc[k] {
                                b.gc[k] = nc;
                                dmg = true;
                            }
                            if o.burn > 0.0 {
                                let nb = (b.gb[k] as f32 + (o.burn * f).ceil()).min(15.0) as u8;
                                if nb != b.gb[k] {
                                    b.gb[k] = nb;
                                    dmg = true;
                                }
                            }
                        }
                    }
                }
            }
        }
        for (p, col, d) in fxs {
            self.fx.chunk(p, col, d.x, d.y, d.z, if o.expl { 5.0 } else { 1.2 });
        }
        if res.n > 0 {
            let (pos, rad) = (self.bodies[bi].pos, self.bodies[bi].rad);
            self.wake_near(pos, rad + 0.3);
            self.bodies[bi].wake();
            self.split_body(bid);
        } else if dmg {
            self.bodies[bi].rev += 1;
        }
        res
    }

    pub fn carve_at(&mut self, h: &Hit, c: V3, r: f32, t: usize, p: u8, o: &CarveOpts) -> CarveResult {
        match h.body {
            Some(b) => self.carve_body(b, c, r, t, p, o),
            None => self.carve_world(c, r, t, p, o),
        }
    }

    /// Flood-fill cells of the world from `i0` matching `pred`, up to `cap` cells.
    pub fn flood(&self, i0: usize, pred: impl Fn(usize) -> bool, cap: usize) -> Vec<usize> {
        let mut out = vec![i0];
        let mut seen = HashSet::new();
        seen.insert(i0);
        let mut k = 0;
        while k < out.len() && out.len() < cap {
            let (x, y, z) = xyz(out[k]);
            k += 1;
            for (a, b, c) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                let (nx, ny, nz) = (x + a, y + b, z + c);
                if !in_bounds(nx, ny, nz) {
                    continue;
                }
                let j = idx(nx, ny, nz);
                if !seen.contains(&j) && pred(j) {
                    seen.insert(j);
                    out.push(j);
                }
            }
        }
        out
    }

    /// Breaking any glass shatters the whole connected pane.
    pub fn shatter(&mut self, seed: &[usize]) {
        let tf = crate::bodies::Tdbg::new("sg_find");
        // (in the order found: a set's own order changed from run to run, and with it every random number after it)
        let mut seen: crate::coarse::FxSet<usize> = Default::default();
        let mut all: Vec<usize> = Vec::with_capacity(seed.len());
        for &s in seed {
            if seen.insert(s) {
                all.push(s);
            }
        }
        const SIDES: [(i32, i32, i32); 6] = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)];
        // cells one break may take beyond those hit: a glass-fronted tower is one pane, and a blast took all of it
        const PANE: usize = 5_000;
        let most = all.len() + PANE;
        // the pages the search starts in, made on every core first: a glass tower's untouched ones were generated one by one
        // as it reached them (60 ms)
        let mat = &self.world.mat;
        {
            let mut have: crate::coarse::FxSet<u64> = Default::default();
            let mut pages: Vec<usize> = Vec::new();
            let mut want = |i: usize| {
                if have.insert(crate::world::page_of(i)) {
                    pages.push(i);
                }
            };
            let e = crate::world::CS;
            for &s in seed {
                want(s);
                let (x, y, z) = xyz(s);
                for (a, b, c) in SIDES {
                    let n = [x + a, y + b, z + c];
                    if (n[0].div_euclid(e), n[1].div_euclid(e), n[2].div_euclid(e)) != (x.div_euclid(e), y.div_euclid(e), z.div_euclid(e)) && in_bounds(n[0], n[1], n[2]) {
                        want(idx(n[0], n[1], n[2]));
                    }
                }
            }
            if pages.len() > 16 {
                crate::pool::par_each(&mut pages, |_, i| {
                    let _ = mat.page_ref(*i).cell(*i);
                });
            }
        }
        // (cells asked for lie side by side: the last page is kept)
        let mut last: Option<(u64, crate::world::PageRef<'_>)> = None;
        let mut at = |i: usize| -> u8 {
            let k = crate::world::page_of(i);
            if last.as_ref().map_or(true, |l| l.0 != k) {
                last = Some((k, mat.page_ref(i)));
            }
            last.as_ref().unwrap().1.cell(i)
        };
        for &s in seed {
            // (full: nothing more to find, and asking after every other cell's sides was 40 ms on a glass tower)
            if all.len() >= most {
                break;
            }
            let (x, y, z) = xyz(s);
            for (a, b, c) in SIDES {
                let (nx, ny, nz) = (x + a, y + b, z + c);
                if !in_bounds(nx, ny, nz) {
                    continue;
                }
                let j = idx(nx, ny, nz);
                let mj = at(j);
                if mj == 0 || !material(mj).glass || all.len() >= most || !seen.insert(j) {
                    continue;
                }
                // the rest of the pane, at most 8000 cells of it
                let first = all.len();
                all.push(j);
                let mut k = first;
                while k < all.len() && all.len() - first < 8000 && all.len() < most {
                    let (x, y, z) = xyz(all[k]);
                    k += 1;
                    for (a, b, c) in SIDES {
                        let (nx, ny, nz) = (x + a, y + b, z + c);
                        if in_bounds(nx, ny, nz) {
                            let q = idx(nx, ny, nz);
                            if at(q) == mj && seen.insert(q) {
                                all.push(q);
                            }
                        }
                    }
                }
            }
        }
        drop(tf);
        let tc = crate::bodies::Tdbg::new("sg_clear");
        let a = self.cam_dir;
        if all.len() > 2000 {
            self.world.clear_many(&all);
        } else {
            all.iter().for_each(|&k| self.world.clear_cell(k));
        }
        drop(tc);
        let _tx = crate::bodies::Tdbg::new("sg_fx");
        for k in all {
            let (x, y, z) = xyz(k);
            let p = cell_center(x, y, z);
            let r = &mut self.fx.rng;
            if r.f() < 0.1 {
                let v = v3(r.r(1.5) + a.x * 2.0, r.f() * 1.2, r.r(1.5) + a.z * 2.0);
                let s = 0.015 + r.f() * 0.025;
                let l = 1.5 + r.f();
                let sr = r.r(25.0);
                self.fx.chunks.spawn(r, p, v, crate::fx::hex(0xd6f2ff), s, l, crate::fx::POpt { dr: 0.2, sr: Some(sr), ..Default::default() });
            }
            let r = &mut self.fx.rng;
            if r.f() < 0.02 {
                let v = v3(r.r(1.0), r.f(), r.r(1.0));
                let l = 0.3 + r.f() * 0.4;
                self.fx.glow.spawn(r, p, v, crate::fx::hex(0x99ccff), 0.012, l, crate::fx::POpt { g: 6.0, sr: Some(0.0), ..Default::default() });
            }
        }
        let here = seed.first().map_or(self.fx.ear, |&k| {
            let (x, y, z) = xyz(k);
            cell_center(x, y, z)
        });
        self.fx.at(here, |fx| {
            fx.mat_sound(id::GLASS, 1.0);
            fx.mat_sound_at(id::GLASS, 0.5, 0.09);
        });
    }

    /// Blasts push the nearest metal of every sheet around them (rays would slip through mesh gaps).
    pub fn blast_metal(&mut self, p: V3, t: usize, primary: Option<Hit>) {
        self.blast_metal_tl(p, TOOLS[t], primary);
    }
    /// `blast_metal` with the blast's own numbers (a warhead heavier than its tool's).
    pub fn blast_metal_tl(&mut self, p: V3, tl: crate::tools::Tool, primary: Option<Hit>) {
        // reach grows with strength, but no farther than the blast's own size (a heavy missile's 7 m box was 21 M
        // owner reads, 37 ms)
        let rs = (tl.cap * 0.06 + 0.3).min(tl.r * 1.8 + 0.3);
        let mut done = HashSet::new();
        if let Some(pr) = primary {
            let sid = pr.win_cell().map_or(0, |k| self.world.owner[k]);
            if sid != 0 {
                done.insert(sid);
            }
            self.metal_hit(&pr, p, -pr.n, &MetalOpts { cap: tl.cap, r: tl.dr, ..Default::default() });
        }
        let (cx, cy, cz, rc) = (p.x / VS, p.y / VS, p.z / VS, rs / VS);
        let mut near: std::collections::BTreeMap<u8, (f32, i32, i32, i32)> = Default::default();
        // only where a sheet is: its plane's box (with room for dents) against the blast's
        let any_sheet = self.sheets.list.iter().any(|s| {
            let mut lo = [0f32; 3];
            let mut hi = [0f32; 3];
            lo[s.ax] = (s.b0 - 24) as f32;
            hi[s.ax] = (s.b0 + s.t + 24) as f32;
            lo[s.ua] = s.u0 as f32;
            hi[s.ua] = (s.u0 + s.u_len) as f32;
            lo[s.va] = s.v0 as f32;
            hi[s.va] = (s.v0 + s.v_len) as f32;
            let c = [cx, cy, cz];
            (0..3).all(|a| c[a] + rc >= lo[a] && c[a] - rc <= hi[a])
        });
        let (y0, y1) = if any_sheet { ((cy - rc).floor().max(0.0) as i32, (cy + rc).floor() as i32) } else { (1, 0) };
        for y in y0..=y1 {
            for z in ((cz - rc).floor() as i32)..=((cz + rc).floor() as i32) {
                for x in ((cx - rc).floor() as i32)..=((cx + rc).floor() as i32) {
                    let sid = self.world.owner[idx(x, y, z)];
                    if sid == 0 || done.contains(&sid) {
                        continue;
                    }
                    let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2) + (z as f32 + 0.5 - cz).powi(2)).sqrt();
                    let e = near.entry(sid).or_insert((f32::MAX, 0, 0, 0));
                    if d < e.0 {
                        *e = (d, x, y, z);
                    }
                }
            }
        }
        for (sid, (d, x, y, z)) in near {
            let ax = self.sheets.list[sid as usize - 1].ax;
            let e = 1.0 - d / rc;
            if e < 0.12 {
                continue;
            }
            let c = [x, y, z];
            let sgn = {
                let s = ([cx, cy, cz][ax] - (c[ax] as f32 + 0.5)).signum();
                if s == 0.0 { 1.0 } else { s }
            };
            let mut n = V3::ZERO;
            n.set(ax, sgn);
            let mut ln = [0; 3];
            ln[ax] = sgn as i32;
            let h = Hit { body: None, x, y, z, t: d * VS, n, ln };
            let cap = tl.cap * e * if primary.is_some() { 0.6 } else { 1.0 };
            self.metal_hit(&h, cell_center(x, y, z), -n, &MetalOpts { cap, r: (tl.dr * e.sqrt()).max(4.0), ..Default::default() });
        }
        let mut hit_b = HashSet::new();
        for d in blast_dirs() {
            let Some(h) = self.raycast(p, d, rs, None) else { continue };
            let Some(bid) = h.body else { continue };
            if hit_b.contains(&bid) || !is_metal(self.cell_mat(&h)) {
                continue;
            }
            hit_b.insert(bid);
            let e = 1.0 - h.t / rs;
            if e < 0.12 {
                continue;
            }
            self.metal_hit(&h, p + d * h.t, d, &MetalOpts { cap: tl.cap * e, r: (tl.dr * e.sqrt()).max(4.0), ..Default::default() });
        }
    }

    /// Detonate tool `t` (pipe bomb or charge) at `p`.
    pub fn explode(&mut self, p: V3, t: usize, primary: Option<Hit>) {
        self.explode_r(p, t, TOOLS[t].r, primary);
    }

    /// A blast of tool `t`'s kind (power tier, fireball) with radius `r` m (artillery shells, meteors).
    pub fn explode_r(&mut self, p: V3, t: usize, r: f32, primary: Option<Hit>) {
        let tl = TOOLS[t];
        self.explode_with(p, t, r, tl.cap, tl.p, primary);
    }

    /// A blast of tool `t`'s kind with radius `r` m, metal strength `cap` (dent depth in cells) and breaking tier `p`
    /// (heavier warheads: `rocket::ROCKETS`).
    /// In a big world blasts past `BLAST_WORK` in one tick go off in the next ticks, in order (a barrage landing
    /// all at once); one that hit something directly always goes off now.
    pub fn explode_with(&mut self, p: V3, t: usize, r: f32, cap: f32, tier: u8, primary: Option<Hit>) {
        let Some(om) = self.outskirts.as_ref().map(|o| o.origin_m()) else { return self.blast_now(p, t, r, cap, tier, primary) };
        if primary.is_none() && self.blast_work > BLAST_WORK {
            self.blast_q.push_back((p + om, t, r, cap, tier));
            return;
        }
        self.blast_now(p, t, r, cap, tier, primary);
        self.blast_work += 0.3 + r * r * r;
    }

    /// A new tick: the next stage of a big blast under way, else waiting blasts within the budget.
    pub(crate) fn blast_tick(&mut self) {
        self.blast_work = 0.0;
        self.heavy = !self.blast_stages.is_empty();
        if let Some(s) = self.blast_stages.pop_front() {
            self.blast_stage(s);
            // (blasts landing meanwhile wait for the tick after: `explode_with`)
            self.blast_work = BLAST_WORK * 2.0;
        }
        while self.blast_work <= BLAST_WORK {
            let Some((p, t, r, cap, tier)) = self.blast_q.pop_front() else { return };
            let om = self.outskirts.as_ref().map_or(V3::ZERO, |o| o.origin_m());
            self.explode_with(p - om, t, r, cap, tier, None);
        }
    }

    /// One of the later stages of a big blast (`blast_now`), at global points.
    fn blast_stage(&mut self, s: Stage) {
        let om = self.outskirts.as_ref().map_or(V3::ZERO, |o| o.origin_m());
        match s {
            Stage::Glass(cells) => self.shatter(&cells),
            Stage::Crater(sc) => {
                let _t = crate::bodies::Tdbg::new("bn_scar");
                self.apply_scar(sc);
            }
            Stage::Hole { p, r } => {
                self.void_sphere(p - om, r);
            }
            Stage::Rim { p, t, r, tier, ground_below, layer } => {
                let _t = crate::bodies::Tdbg::new("blast_carve");
                let o = CarveOpts { expl: true, shell: 0.4, burn: 9.0, chunks: 0.22, push: 0.0, keep: false, area: TOOLS[t].detail > 0, ground_below, layer };
                self.carve_world(p - om, r, t, tier, &o);
                self.stab_t = 1.0;
            }
            Stage::Metal { p, t, r, cap, tier } => {
                let _t = crate::bodies::Tdbg::new("bn_metal");
                let mut tl = TOOLS[t];
                (tl.r, tl.cap, tl.p) = (r, cap, tier);
                self.blast_metal_tl(p - om, tl, None);
                self.blast_solid_metal(p - om, r, cap);
            }
            Stage::Fire { p, t, r } => {
                let _t = crate::bodies::Tdbg::new("bn_ignite");
                let tl = &TOOLS[t];
                self.blast_ignite(p - om, r * crate::fire::FIREBALL_R, tl.fire_t, tl.fire_h, tl.detail > 0);
            }
        }
    }

    fn blast_now(&mut self, p: V3, t: usize, r: f32, cap: f32, tier: u8, primary: Option<Hit>) {
        let mut tl = TOOLS[t];
        tl.r = r;
        tl.cap = cap;
        tl.p = tier;
        self.events.log(self.now, "Blast", "explode", p, || format!("{} went off (radius {:.2} m)", tl.name, tl.r));
        let mut o = CarveOpts { expl: true, shell: 0.4, burn: 9.0, chunks: 0.22, push: 0.0, keep: false, area: tl.detail > 0, ground_below: None, layer: (0, 1) };
        { let _t = crate::bodies::Tdbg::new("bn_softs"); self.blast_softs(p, tl.r * 3.0, 18.0); }
        let wet = self.splash_look(p, tl.r * 2.0);
        // bodies there before the blast (the rim chunks it throws out are not carved again)
        let ids: Vec<(u32, V3, f32)> = self.bodies.iter().map(|b| (b.id, b.pos, b.rad)).collect();
        // a big blast in a big world: its inside goes as block voids first (`void_sphere`, what mega missiles do), so
        // the cell pass only finds the rim (a 5 m building charge carved ~4 M cells on the main thread: 250 ms)
        // and the part of it under the ground is a crater (the terrain scar, as for big events): carving it cell by
        // cell was most of the cost (a charge at a wall's foot digs a half sphere of ground)
        if tl.r >= BIG_BLAST_R && self.outskirts.is_some() {
            let y = self.outskirts.as_ref().map_or(p.y, |os| os.store.terrain.height(p.x, p.z));
            let h = p.y - y;
            if h < tl.r {
                let cut = (tl.r * tl.r - h * h).sqrt();
                let sc = crate::terrain::Scar { x: p.x, z: p.z, y, r: cut * 0.8, depth: (tl.r - h) * 0.5, level_r: cut, stump: 0.0, ball: Some((p.y, tl.r)) };
                if primary.is_none() {
                    self.blast_stages.push_back(Stage::Crater(sc));
                } else {
                    self.apply_scar(sc);
                }
                o.ground_below = Some(y + 0.1);
            }
            let om = self.outskirts.as_ref().map_or(V3::ZERO, |o| o.origin_m());
            if primary.is_none() {
                self.blast_stages.push_back(Stage::Hole { p: p + om, r: tl.r - BIG_BLAST_RIM });
            } else {
                self.void_sphere(p, tl.r - BIG_BLAST_RIM);
            }
        }
        // a big one's rim, its fires and its metal are the next ticks' work (a 3.2 m meteor was 35 ms in one tick, up
        // to 60: a shower of a hundred stuttered where a storm of far bigger holes did not)
        let om = self.outskirts.as_ref().map(|os| os.origin_m());
        let staged = om.filter(|_| tl.r >= BIG_BLAST_R && primary.is_none());
        if let Some(om) = staged {
            self.heavy = true;
            let of = (tl.r / RIM_LAYER_M).ceil().clamp(1.0, 6.0) as u8;
            for k in 0..of {
                self.blast_stages.push_back(Stage::Rim { p: p + om, t, r: tl.r, tier: tl.p, ground_below: o.ground_below, layer: (k, of) });
            }
            self.blast_stages.push_back(Stage::Metal { p: p + om, t, r: tl.r, cap: tl.cap, tier: tl.p });
            self.blast_stages.push_back(Stage::Fire { p: p + om, t, r: tl.r });
        } else {
            let _t = crate::bodies::Tdbg::new("blast_carve");
            self.carve_world(p, tl.r, t, tl.p, &o);
        }
        { let _t = crate::bodies::Tdbg::new("bn_chars"); self.blast_chars(p, tl.r); }
        { let _t = crate::bodies::Tdbg::new("bn_veh"); self.blast_vehicles(p, tl.r); }
        { let _t = crate::bodies::Tdbg::new("bn_veg"); self.blast_vegetation(p, tl.r); }
        { let _t = crate::bodies::Tdbg::new("bn_people"); self.blast_people(p, tl.r); }
        if staged.is_none() { let _t = crate::bodies::Tdbg::new("bn_ignite"); self.blast_ignite(p, tl.r * crate::fire::FIREBALL_R, tl.fire_t, tl.fire_h, tl.detail > 0); }
        { let _t = crate::bodies::Tdbg::new("bn_alert"); self.alert(p, 25.0); }
        let tcb = crate::bodies::Tdbg::new("bn_bodies");
        for (id, pos, rad) in ids {
            if pos.dist(p) < rad + tl.r + 0.4 {
                self.carve_body(id, p, tl.r, t, tl.p, &o);
            }
        }
        drop(tcb);
        let _t2 = crate::bodies::Tdbg::new("blast_rest");
        if staged.is_none() {
            { let _t = crate::bodies::Tdbg::new("bn_sheet"); self.blast_metal_tl(p, tl, primary); }
            // solid metal (beams, legs, plates, armour) bends and tears by the blast's strength against its own numbers
            { let _t = crate::bodies::Tdbg::new("bn_metal"); self.blast_solid_metal(p, tl.r, tl.cap); }
        }
        self.last_boom = Some((p, self.now, tl.r));
        self.stab_t = 1.0;
        self.fx.blast_fire(p, tl.r, wet);
        // (one in the water throws water, not smoke)
        if wet < 0.8 {
            self.smoke.blast(p, tl.r / 0.85 * (1.0 - 0.7 * wet), &mut self.fx.rng);
        }
        self.push_fluids(p, tl.r * 3.0, 7.0);
        self.splash_cols(p, tl.r * 2.0);
        for i in 0..36 {
            let a = i as f32 / 36.0 * std::f32::consts::TAU;
            let r = &mut self.fx.rng;
            let sr = r.r(2.0);
            let col = [DUSTC[0] * 0.8, DUSTC[1] * 0.8, DUSTC[2] * 0.8];
            self.fx.chunks.spawn(r, p - v3(0.0, 0.2, 0.0), v3(a.cos() * 5.0, 0.3, a.sin() * 5.0), col, 0.12, 0.7, crate::fx::POpt { g: 0.0, dr: 3.5, gr: true, bo: false, sr: Some(sr) });
        }
        self.flash.pos = p;
        self.flash.intensity = 9.0;
        let d = self.cam_pos.dist(p);
        let fall = (1.0 - d / 10.0).max(0.0);
        self.trauma = (self.trauma + 0.9 * fall).min(1.0);
        self.fov_k += 10.0 * fall;
        self.stop_t = self.stop_t.max(0.06 * fall);
        self.fx.at_reach(p, 8.0, |fx| fx.boom());
        for i in 0..self.bodies.len() {
            let dp = self.bodies[i].pos - p;
            let dd = dp.len();
            if dd < tl.r * 3.0 {
                let r = &mut self.fx.rng;
                let spin = v3(r.r(4.0), r.r(4.0), r.r(4.0));
                let b = &mut self.bodies[i];
                b.wake();
                b.v += dp.norm() * (7.0 * (1.0 - dd / (tl.r * 3.0)) / (b.m / 8.0).powf(0.2));
                b.wv += spin;
            }
        }
        let pp = v3(self.pl.p.x, self.pl.p.y + 1.0, self.pl.p.z) - p;
        if pp.len() < tl.r * 2.5 {
            self.pl.v += pp.norm() * 4.0;
            self.pl.v.y += 2.0;
        }
    }
}

impl Game {
    /// A loose-grain voxel knocked out keeps its mass: it leaves the world as one particle of its `loose` fluid kind
    /// (which lands, comes to rest and settles back into a voxel). Returns false, leaving the voxel, when the fluid
    /// pool is too full to take it.
    pub(crate) fn knock_loose(&mut self, i: usize, p: V3, m: u8, v: V3) -> bool {
        if self.water.n >= crate::fluids::WMAX {
            return false;
        }
        let r = &mut self.fx.rng;
        let j = v3(r.r(0.3), r.r(0.3), r.r(0.3));
        self.world.clear_cell(i);
        self.wear.remove(&i);
        self.heat.remove(&i);
        self.water.add_kind(p, v + j, material(m).loose - 1, V3::ZERO);
        true
    }
}


pub fn cell_center(x: i32, y: i32, z: i32) -> V3 {
    v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS)
}

fn blast_dirs() -> Vec<V3> {
    let mut v = Vec::with_capacity(26);
    for x in -1..=1 {
        for y in -1..=1 {
            for z in -1..=1 {
                if x != 0 || y != 0 || z != 0 {
                    v.push(v3(x as f32, y as f32, z as f32).norm());
                }
            }
        }
    }
    v
}
