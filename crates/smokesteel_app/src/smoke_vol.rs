//! Volumetric smoke: every frame the live smoke particles are splatted into a 10 cm density grid over the room
//! (extinction + albedo), each filled voxel gets its sun transmittance through the smoke above it, and the occupied
//! region is uploaded to a 3D texture that `fs_smoke_vol` raymarches against the scene depth.
//!
//! Smoke in places far apart (fires in two rooms) is worked out as separate boxes: one box around all of it would be
//! mostly empty air, and every voxel of it is cleared, shaded and uploaded each frame.

use smokesteel_core::math::{v3, V3};
use smokesteel_core::pool::par_for;
use smokesteel_core::world::{NX, NZ, VS};

/// Grid cell size (m) and dimensions.
pub const G: f32 = 0.1;
pub const GX: usize = (NX as f32 * VS / G) as usize;
/// The volume reaches `SMOKE_TOP` m up, well over the 4 m window, so smoke rises into open air instead of meeting
/// the window top; puffs thin out before any edge of it (`Smoke::sprites`).
pub const GY: usize = (smokesteel_core::fluids::SMOKE_TOP / G) as usize;
pub const GZ: usize = (NZ as f32 * VS / G) as usize;
/// Extinction (1/m) that maps to 1.0 in the texture (stored as sqrt for precision in thin smoke).
pub const SIGMA_MAX: f32 = 60.0;
/// Smoke is grouped by bricks of this many voxels a side; bricks within one of each other share a box.
const BRICK: usize = 8;
/// More separate boxes than this and they are worked as one (each box is its own upload).
const MAX_BOXES: usize = 12;
/// What the volume and its tint hold on the GPU.
pub const BYTES: u64 = GX as u64 * GY as u64 * GZ as u64 * 4 * 2;
/// Most voxels made again a frame (splat, sun and upload; ~1.2 ms per 100k on 16 threads). A bigger cloud is made in
/// slabs of `SLAB` voxels across the level axis the sun lies least along, over a few frames; each slab splats the
/// smoke on its sun side too, as far as the march reaches along that axis (`SUN_STEPS` × `SUN_STEP` = 4 m times the
/// sun's part on it), so its sun shading is whole. A heavy missile's cloud after a few hits was ~1-5 M voxels: 8-50
/// ms a frame.
const VOX_FRAME: usize = 250_000;
const SLAB: usize = 32;
/// The march toward the sun for each voxel's light: step (m) and most steps (4 m).
const SUN_STEP: f32 = 2.0 * G;
const SUN_STEPS: usize = 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Box3 {
    lo: [usize; 3],
    hi: [usize; 3],
}
impl Box3 {
    fn overlaps(&self, o: &Box3) -> bool {
        (0..3).all(|k| self.lo[k] < o.hi[k] && o.lo[k] < self.hi[k])
    }
    fn union(self, o: Box3) -> Box3 {
        Box3 { lo: [0, 1, 2].map(|k| self.lo[k].min(o.lo[k])), hi: [0, 1, 2].map(|k| self.hi[k].max(o.hi[k])) }
    }
    fn size(&self) -> [usize; 3] {
        [0, 1, 2].map(|k| self.hi[k] - self.lo[k])
    }
}

pub struct SmokeVol {
    pub view: wgpu::TextureView,
    tex: wgpu::Texture,
    /// Albedo colour per voxel (rgb), so tinted gases keep their tint.
    pub tint_view: wgpu::TextureView,
    tint: wgpu::Texture,
    out_tint: Vec<[u8; 4]>,
    /// The boxes that held smoke last frame (cleared this frame where nothing is left).
    last: Vec<Box3>,
    zeros: Vec<[u8; 4]>,
    /// Puffs' voxel boxes, the occupied bricks, and their labels while grouping.
    pbox: Vec<Box3>,
    occ: Vec<u32>,
    sig: Vec<f32>,
    alb: Vec<[f32; 3]>,
    out: Vec<[u8; 4]>,
    parts: Vec<(V3, f32, [f32; 4])>,
    /// Puffs (global position, size, rgba) outside the grid this frame: the renderer draws them as soft sprites.
    pub outside: Vec<(V3, f32, [f32; 4])>,
    /// (centre, radius, peak extinction, albedo) per puff; kept between frames so the hot path does not allocate.
    sp: Vec<(V3, f32, f32, [f32; 3])>,
    /// Where the next slab starts (voxel, on the slab axis) when a cloud is made over several frames (`VOX_FRAME`).
    slab_z: usize,
}

impl SmokeVol {
    pub fn new(device: &wgpu::Device) -> Self {
        let mk = |label| device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: GX as u32, height: GY as u32, depth_or_array_layers: GZ as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let tex = mk("smoke volume");
        let tint = mk("smoke tint");
        SmokeVol {
            view: tex.create_view(&Default::default()),
            tex,
            tint_view: tint.create_view(&Default::default()),
            tint,
            out_tint: Vec::new(),
            last: Vec::new(),
            zeros: Vec::new(),
            pbox: Vec::new(),
            occ: Vec::new(),
            sig: Vec::new(),
            alb: Vec::new(),
            out: Vec::new(),
            parts: Vec::new(),
            outside: Vec::new(),
            sp: Vec::new(),
            slab_z: 0,
        }
    }

    /// Rebuild and upload the volume from the smoke sprites. Returns the world-space box holding smoke, if any.
    /// `o`: the view volume's corner (global metres); the grid covers the room-sized box from there and the box
    /// returned is in global metres.
    pub fn update(&mut self, queue: &wgpu::Queue, smoke: &smokesteel_core::fluids::Smoke, sun_dir: V3, o: V3) -> Option<(V3, V3)> {
        self.parts.clear();
        smoke.sprites(&mut self.parts);
        // the grid's box (view-volume metres): puffs outside it are drawn as sprites instead (`outside`). A puff
        // goes in the grid only when its whole ball fits (one crossing a face was cut flat there: a seam), and over
        // `BLEND_M` inside the faces it is shared between the two by optical depth, so smoke drifting out of the
        // grid fades from one look to the other instead of switching
        const BLEND_M: f32 = 1.0;
        let (ex, ey, ez) = (GX as f32 * G, GY as f32 * G, GZ as f32 * G);
        self.outside.clear();
        let mut k = 0;
        for j in 0..self.parts.len() {
            let (p, s, c) = self.parts[j];
            let l = p - o;
            let inside = l.x.min(l.y).min(l.z).min(ex - l.x).min(ey - l.y).min(ez - l.z);
            let re = (s * 0.5).max(0.12);
            let w = ((inside - re) / BLEND_M).clamp(0.0, 1.0);
            if w <= 0.0 {
                self.outside.push((p, s, c));
            } else if w >= 1.0 {
                self.parts[k] = (l, s, c);
                k += 1;
            } else {
                // split the puff's optical depth: (1 - a) = (1 - a_grid)(1 - a_sprite)
                let t = 1.0 - c[3].min(0.999);
                let (ag, asp) = (1.0 - t.powf(w), 1.0 - t.powf(1.0 - w));
                self.outside.push((p, s, [c[0], c[1], c[2], asp]));
                self.parts[k] = (l, s, [c[0], c[1], c[2], ag]);
                k += 1;
            }
        }
        self.parts.truncate(k);
        // particles as (centre, radius, peak extinction, albedo), small ones spread over at least ~1 voxel
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        let mut sp = std::mem::take(&mut self.sp);
        sp.clear();
        for &(p, s, c) in &self.parts {
            let a = c[3];
            if a < 0.004 {
                continue;
            }
            let r = (s * 0.5).max(0.01);
            let tau = -(1.0 - a.min(0.95)).ln() * 1.4;
            let re = r.max(0.12);
            let peak = tau / (r * 16.0 / 15.0) * (r / re).powi(3);
            for k in 0..3 {
                lo[k] = lo[k].min(p.get(k) - re);
                hi[k] = hi[k].max(p.get(k) + re);
            }
            sp.push((p, re, peak, [c[0], c[1], c[2]]));
        }
        let _ = (lo, hi);
        let dims = [GX, GY, GZ];
        // each puff's voxel box, and the bricks it touches
        let bd = dims.map(|d| d.div_ceil(BRICK));
        let bi = |b: [usize; 3]| (b[2] * bd[1] + b[1]) * bd[0] + b[0];
        self.pbox.clear();
        self.occ.clear();
        self.occ.resize(bd[0] * bd[1] * bd[2], 0);
        let mut filled: Vec<usize> = Vec::new();
        for &(p, re, ..) in &sp {
            let bx = Box3 {
                lo: [0, 1, 2].map(|k| (((p.get(k) - re) / G).floor().max(0.0) as usize).min(dims[k] - 1)),
                hi: [0, 1, 2].map(|k| (((p.get(k) + re) / G).ceil().max(1.0) as usize).min(dims[k])),
            };
            for z in bx.lo[2] / BRICK..=(bx.hi[2] - 1) / BRICK {
                for y in bx.lo[1] / BRICK..=(bx.hi[1] - 1) / BRICK {
                    for x in bx.lo[0] / BRICK..=(bx.hi[0] - 1) / BRICK {
                        let i = bi([x, y, z]);
                        if self.occ[i] == 0 {
                            self.occ[i] = u32::MAX;
                            filled.push(i);
                        }
                    }
                }
            }
            self.pbox.push(bx);
        }
        // group bricks within one of each other into boxes
        let mut cur: Vec<Box3> = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        for &f in &filled {
            if self.occ[f] != u32::MAX {
                continue;
            }
            let label = cur.len() as u32 + 1;
            self.occ[f] = label;
            stack.push(f);
            let mut bb = Box3 { lo: [usize::MAX; 3], hi: [0; 3] };
            while let Some(i) = stack.pop() {
                let b = [i % bd[0], (i / bd[0]) % bd[1], i / (bd[0] * bd[1])];
                for k in 0..3 {
                    bb.lo[k] = bb.lo[k].min(b[k] * BRICK);
                    bb.hi[k] = bb.hi[k].max(((b[k] + 1) * BRICK).min(dims[k]));
                }
                for dz in -2i32..=2 {
                    for dy in -2i32..=2 {
                        for dx in -2i32..=2 {
                            let n = [b[0] as i32 + dx, b[1] as i32 + dy, b[2] as i32 + dz];
                            if (0..3).any(|k| n[k] < 0 || n[k] >= bd[k] as i32) {
                                continue;
                            }
                            let j = bi(n.map(|v| v as usize));
                            if self.occ[j] == u32::MAX {
                                self.occ[j] = label;
                                stack.push(j);
                            }
                        }
                    }
                }
            }
            cur.push(bb);
        }
        let merge = |v: &mut Vec<Box3>| loop {
            let mut hit = None;
            'f: for i in 0..v.len() {
                for j in i + 1..v.len() {
                    if v[i].overlaps(&v[j]) {
                        hit = Some((i, j));
                        break 'f;
                    }
                }
            }
            let Some((i, j)) = hit else { break };
            let b = v.swap_remove(j);
            v[i] = v[i].union(b);
        };
        merge(&mut cur);
        if cur.len() > MAX_BOXES {
            let all = cur.iter().skip(1).fold(cur[0], |a, &b| a.union(b));
            cur = vec![all];
        }
        // this frame's boxes also clear what last frame left in them; last frame's boxes away from all smoke now are
        // cleared on their own
        let mut regions = cur.clone();
        let mut stale: Vec<Box3> = Vec::new();
        for &l in &self.last {
            match regions.iter_mut().find(|r| r.overlaps(&l)) {
                Some(r) => *r = r.union(l),
                None => stale.push(l),
            }
        }
        merge(&mut regions);
        let total: usize = regions.iter().map(|r| r.size().iter().product::<usize>()).sum();
        if total <= VOX_FRAME {
            for r in &regions {
                let mine: Vec<usize> = (0..sp.len()).filter(|&i| self.pbox[i].overlaps(r)).collect();
                self.region(queue, *r, (2, r.lo[2], r.hi[2]), &sp, &mine, sun_dir);
            }
        } else {
            // a big cloud: slabs from where the last frame stopped, up to the budget (at least one)
            let ax = if sun_dir.x.abs() < sun_dir.z.abs() { 0 } else { 2 };
            let sc = if ax == 0 { sun_dir.x } else { sun_dir.z };
            let reach = ((SUN_STEPS as f32 * SUN_STEP * sc.abs()) / G).ceil() as usize + 1;
            let mut slabs: Vec<(usize, usize, usize)> = Vec::new(); // (a0, a1, region)
            for (ri, r) in regions.iter().enumerate() {
                let mut a = r.lo[ax];
                while a < r.hi[ax] {
                    slabs.push((a, (a + SLAB).min(r.hi[ax]), ri));
                    a += SLAB;
                }
            }
            slabs.sort_unstable();
            let start = slabs.iter().position(|s| s.0 >= self.slab_z).unwrap_or(0);
            let mut used = 0;
            for n in 0..slabs.len() {
                let (a0, a1, ri) = slabs[(start + n) % slabs.len()];
                let r = regions[ri];
                let mut splat = r;
                // its own slices, and the march's reach toward the sun
                let (lo, hi) = if sc >= 0.0 { (a0, a1 + reach) } else { (a0.saturating_sub(reach), a1) };
                splat.lo[ax] = lo.max(r.lo[ax]);
                splat.hi[ax] = hi.min(r.hi[ax]);
                let cost = splat.size().iter().product::<usize>();
                if n > 0 && used + cost > VOX_FRAME {
                    break;
                }
                used += cost;
                let mine: Vec<usize> = (0..sp.len()).filter(|&i| self.pbox[i].overlaps(&splat)).collect();
                self.region(queue, splat, (ax, a0, a1), &sp, &mine, sun_dir);
                self.slab_z = a1;
            }
        }
        for r in stale {
            let [sx, sy, sz] = r.size();
            self.zeros.clear();
            self.zeros.resize(sx * sy * sz, [0; 4]);
            for tex in [&self.tex, &self.tint] {
                upload(queue, tex, r, &self.zeros);
            }
        }
        self.sp = sp;
        let all = cur.iter().copied().reduce(|a, b| a.union(b));
        self.last = cur;
        let c = all?;
        Some((v3(c.lo[0] as f32 * G, c.lo[1] as f32 * G, c.lo[2] as f32 * G) + o, v3(c.hi[0] as f32 * G, c.hi[1] as f32 * G, c.hi[2] as f32 * G) + o))
    }

    /// Splat the puffs `mine` (of `sp`) into box `region`, shade it and upload its slices `keep` (axis, from, to; the
    /// rest is smoke around them, for their sun shading).
    fn region(&mut self, queue: &wgpu::Queue, region: Box3, keep: (usize, usize, usize), sp: &[(V3, f32, f32, [f32; 3])], mine: &[usize], sun_dir: V3) {
        let [sx, sy, sz] = region.size();
        let n = sx * sy * sz;
        // (the buffers only grow; each task clears its own row)
        if self.sig.len() < n {
            self.sig.resize(n, 0.0);
            self.alb.resize(n, [0.0; 3]);
            self.out.resize(n, [0; 4]);
            self.out_tint.resize(n, [0; 4]);
        }
        let _ts = smokesteel_core::bodies::Tdbg::new("sm_splat");
        // which puffs reach each z-slice, then splat one row per task
        let mut by_z: Vec<Vec<u32>> = vec![Vec::new(); sz];
        for &i in mine {
            let b = &self.pbox[i];
            for z in b.lo[2].max(region.lo[2])..b.hi[2].min(region.hi[2]) {
                by_z[z - region.lo[2]].push(i as u32);
            }
        }
        {
            let mut rows: Vec<(&mut [f32], &mut [[f32; 3]])> = self.sig[..n].chunks_mut(sx).zip(self.alb[..n].chunks_mut(sx)).collect();
            let by_z = &by_z;
            par_for(&mut rows, |ri, (sig, alb)| {
                let (y, z) = (region.lo[1] + ri % sy, region.lo[2] + ri / sy);
                let (wy, wz) = ((y as f32 + 0.5) * G, (z as f32 + 0.5) * G);
                sig.fill(0.0);
                alb.fill([0.0; 3]);
                for &pi in &by_z[z - region.lo[2]] {
                    let (p, r, peak, al) = sp[pi as usize];
                    let (dy, dz) = (wy - p.y, wz - p.z);
                    let r2 = r * r;
                    let dyz = dy * dy + dz * dz;
                    if dyz >= r2 {
                        continue;
                    }
                    let x0 = (((p.x - r) / G).floor().max(region.lo[0] as f32) as usize).max(region.lo[0]);
                    let x1 = (((p.x + r) / G).ceil() as usize).min(region.hi[0]);
                    for x in x0..x1 {
                        let dx = (x as f32 + 0.5) * G - p.x;
                        let q = (dx * dx + dyz) / r2;
                        if q < 1.0 {
                            let w = (1.0 - q) * (1.0 - q) * peak;
                            let i = x - region.lo[0];
                            sig[i] += w;
                            alb[i][0] += w * al[0];
                            alb[i][1] += w * al[1];
                            alb[i][2] += w * al[2];
                        }
                    }
                }
            });
        }
        drop(_ts);
        let _ts = smokesteel_core::bodies::Tdbg::new("sm_sun");
        // sun transmittance through the smoke, then encode
        {
            let (sig, alb) = (&self.sig, &self.alb);
            let at = |x: f32, y: f32, z: f32| -> f32 {
                let (cx, cy, cz) = ((x / G) as isize - region.lo[0] as isize, (y / G) as isize - region.lo[1] as isize, (z / G) as isize - region.lo[2] as isize);
                if cx < 0 || cy < 0 || cz < 0 || cx >= sx as isize || cy >= sy as isize || cz >= sz as isize {
                    return -1.0;
                }
                sig[(cz as usize * sy + cy as usize) * sx + cx as usize]
            };
            // one row per task; the march to the sun takes two-voxel steps (the light through smoke is soft anyway)
            let mut rows: Vec<(&mut [[u8; 4]], &mut [[u8; 4]])> = self.out[..n].chunks_mut(sx).zip(self.out_tint[..n].chunks_mut(sx)).collect();
            par_for(&mut rows, |ri, (o, ot)| {
                let (y, z) = (ri % sy, ri / sy);
                if keep.0 == 2 && (z + region.lo[2] < keep.1 || z + region.lo[2] >= keep.2) {
                    return;
                }
                let py = ((y + region.lo[1]) as f32 + 0.5) * G;
                let pz = ((z + region.lo[2]) as f32 + 0.5) * G;
                o.fill([0; 4]);
                ot.fill([0; 4]);
                for x in 0..sx {
                    let i = ri * sx + x;
                    let s = sig[i];
                    if s <= 1e-4 {
                        continue;
                    }
                    let px = ((x + region.lo[0]) as f32 + 0.5) * G;
                    let mut od = s * G * 0.5;
                    for k in 1..SUN_STEPS {
                        let t = k as f32 * SUN_STEP;
                        let v = at(px + sun_dir.x * t, py + sun_dir.y * t, pz + sun_dir.z * t);
                        if v < 0.0 {
                            break;
                        }
                        od += v * SUN_STEP;
                        if od > 6.0 {
                            break;
                        }
                    }
                    let enc = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    let al = alb[i];
                    o[x] = [enc((s / SIGMA_MAX).sqrt()), enc((al[0] + al[1] + al[2]) / (3.0 * s)), enc((-od).exp()), 255];
                    ot[x] = [enc(al[0] / s), enc(al[1] / s), enc(al[2] / s), 255];
                }
            });
        }
        drop(_ts);
        let _ts = smokesteel_core::bodies::Tdbg::new("sm_upload");
        if keep.0 == 2 {
            // z slices are whole runs of the buffer
            let (a, b) = ((keep.1 - region.lo[2]) * sx * sy, (keep.2 - region.lo[2]) * sx * sy);
            let ub = Box3 { lo: [region.lo[0], region.lo[1], keep.1], hi: [region.hi[0], region.hi[1], keep.2] };
            upload(queue, &self.tex, ub, &self.out[a..b]);
            upload(queue, &self.tint, ub, &self.out_tint[a..b]);
        } else {
            // x slices: gathered row by row
            let (x0, x1) = (keep.1 - region.lo[0], keep.2 - region.lo[0]);
            let w = x1 - x0;
            let mut o = Vec::with_capacity(w * sy * sz);
            let mut t = Vec::with_capacity(w * sy * sz);
            for row in 0..sy * sz {
                o.extend_from_slice(&self.out[row * sx + x0..row * sx + x1]);
                t.extend_from_slice(&self.out_tint[row * sx + x0..row * sx + x1]);
            }
            let ub = Box3 { lo: [keep.1, region.lo[1], region.lo[2]], hi: [keep.2, region.hi[1], region.hi[2]] };
            upload(queue, &self.tex, ub, &o);
            upload(queue, &self.tint, ub, &t);
        }
    }
}

/// Write `data` (one texel per voxel of box `r`) into 3D texture `tex`.
fn upload(queue: &wgpu::Queue, tex: &wgpu::Texture, r: Box3, data: &[[u8; 4]]) {
    let [sx, sy, sz] = r.size();
    crate::render::wtex(queue, 
        wgpu::ImageCopyTexture {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d { x: r.lo[0] as u32, y: r.lo[1] as u32, z: r.lo[2] as u32 },
            aspect: wgpu::TextureAspect::All,
        },
        bytemuck::cast_slice(data),
        wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(sx as u32 * 4), rows_per_image: Some(sy as u32) },
        wgpu::Extent3d { width: sx as u32, height: sy as u32, depth_or_array_layers: sz as u32 },
    );
}
