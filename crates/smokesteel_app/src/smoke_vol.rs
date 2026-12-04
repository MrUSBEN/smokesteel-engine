//! Volumetric smoke: every frame the live smoke particles are splatted into a 10 cm density grid over the room
//! (extinction + albedo), each filled voxel gets its sun transmittance through the smoke above it, and the occupied
//! region is uploaded to a 3D texture that `fs_smoke_vol` raymarches against the scene depth.

use smokesteel_core::math::{v3, V3};
use smokesteel_core::pool::par_for;
use smokesteel_core::world::{NX, NY, NZ, VS};

/// Grid cell size (m) and dimensions.
pub const G: f32 = 0.1;
pub const GX: usize = (NX as f32 * VS / G) as usize;
pub const GY: usize = (NY as f32 * VS / G) as usize;
pub const GZ: usize = (NZ as f32 * VS / G) as usize;
/// Extinction (1/m) that maps to 1.0 in the texture (stored as sqrt for precision in thin smoke).
pub const SIGMA_MAX: f32 = 60.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Box3 {
    lo: [usize; 3],
    hi: [usize; 3],
}
impl Box3 {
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
    last: Option<Box3>,
    sig: Vec<f32>,
    alb: Vec<[f32; 3]>,
    out: Vec<[u8; 4]>,
    parts: Vec<(V3, f32, [f32; 4])>,
    /// (centre, radius, peak extinction, albedo) per puff; kept between frames so the hot path does not allocate.
    sp: Vec<(V3, f32, f32, [f32; 3])>,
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
            last: None,
            sig: Vec::new(),
            alb: Vec::new(),
            out: Vec::new(),
            parts: Vec::new(),
            sp: Vec::new(),
        }
    }

    /// Rebuild and upload the volume from the smoke sprites. Returns the world-space box holding smoke, if any.
    pub fn update(&mut self, queue: &wgpu::Queue, smoke: &smokesteel_core::fluids::Smoke, sun_dir: V3) -> Option<(V3, V3)> {
        self.parts.clear();
        smoke.sprites(&mut self.parts);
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
        let dims = [GX, GY, GZ];
        let cur = if sp.is_empty() {
            None
        } else {
            Some(Box3 {
                lo: [0, 1, 2].map(|k| ((lo[k] / G).floor().max(0.0) as usize).min(dims[k] - 1)),
                hi: [0, 1, 2].map(|k| ((hi[k] / G).ceil().max(1.0) as usize).min(dims[k])),
            })
        };
        let region = match (cur, self.last) {
            (Some(a), Some(b)) => a.union(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => {
                self.sp = sp;
                return None;
            }
        };
        self.last = cur;
        let [sx, sy, sz] = region.size();
        let n = sx * sy * sz;
        self.sig.clear();
        self.sig.resize(n, 0.0);
        self.alb.clear();
        self.alb.resize(n, [0.0; 3]);
        // splat, one z-slice per task
        {
            let slab = sx * sy;
            let mut slices: Vec<(&mut [f32], &mut [[f32; 3]])> = self.sig.chunks_mut(slab).zip(self.alb.chunks_mut(slab)).collect();
            let sp = &sp;
            par_for(&mut slices, |zi, (sig, alb)| {
                let z = region.lo[2] + zi;
                let wz = (z as f32 + 0.5) * G;
                for &(p, r, peak, al) in sp {
                    let dz = wz - p.z;
                    if dz.abs() >= r {
                        continue;
                    }
                    let r2 = r * r;
                    let y0 = (((p.y - r) / G).floor().max(region.lo[1] as f32) as usize).max(region.lo[1]);
                    let y1 = (((p.y + r) / G).ceil() as usize).min(region.hi[1]);
                    let x0 = (((p.x - r) / G).floor().max(region.lo[0] as f32) as usize).max(region.lo[0]);
                    let x1 = (((p.x + r) / G).ceil() as usize).min(region.hi[0]);
                    for y in y0..y1 {
                        let dy = (y as f32 + 0.5) * G - p.y;
                        let dyz = dy * dy + dz * dz;
                        if dyz >= r2 {
                            continue;
                        }
                        let row = (y - region.lo[1]) * sx;
                        for x in x0..x1 {
                            let dx = (x as f32 + 0.5) * G - p.x;
                            let q = (dx * dx + dyz) / r2;
                            if q < 1.0 {
                                let w = (1.0 - q) * (1.0 - q) * peak;
                                let i = row + x - region.lo[0];
                                sig[i] += w;
                                alb[i][0] += w * al[0];
                                alb[i][1] += w * al[1];
                                alb[i][2] += w * al[2];
                            }
                        }
                    }
                }
            });
        }
        self.sp = sp;
        // sun transmittance through the smoke, then encode
        self.out.clear();
        self.out.resize(n, [0; 4]);
        self.out_tint.clear();
        self.out_tint.resize(n, [0; 4]);
        {
            let (sig, alb) = (&self.sig, &self.alb);
            let at = |x: f32, y: f32, z: f32| -> f32 {
                let (cx, cy, cz) = ((x / G) as isize - region.lo[0] as isize, (y / G) as isize - region.lo[1] as isize, (z / G) as isize - region.lo[2] as isize);
                if cx < 0 || cy < 0 || cz < 0 || cx >= sx as isize || cy >= sy as isize || cz >= sz as isize {
                    return -1.0;
                }
                sig[(cz as usize * sy + cy as usize) * sx + cx as usize]
            };
            let mut pairs: Vec<(&mut [u8; 4], &mut [u8; 4])> = self.out.iter_mut().zip(self.out_tint.iter_mut()).collect();
            par_for(&mut pairs, |i, (o, ot)| {
                let s = sig[i];
                if s <= 1e-4 {
                    return;
                }
                let x = i % sx;
                let y = (i / sx) % sy;
                let z = i / (sx * sy);
                let (px, py, pz) = (((x + region.lo[0]) as f32 + 0.5) * G, ((y + region.lo[1]) as f32 + 0.5) * G, ((z + region.lo[2]) as f32 + 0.5) * G);
                let mut od = s * G * 0.5;
                for k in 1..40 {
                    let t = k as f32 * G;
                    let v = at(px + sun_dir.x * t, py + sun_dir.y * t, pz + sun_dir.z * t);
                    if v < 0.0 {
                        break;
                    }
                    od += v * G;
                    if od > 6.0 {
                        break;
                    }
                }
                let enc = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                let al = alb[i];
                **o = [enc((s / SIGMA_MAX).sqrt()), enc((al[0] + al[1] + al[2]) / (3.0 * s)), enc((-od).exp()), 255];
                **ot = [enc(al[0] / s), enc(al[1] / s), enc(al[2] / s), 255];
            });
        }
        for (tex, data) in [(&self.tex, &self.out), (&self.tint, &self.out_tint)] {
            queue.write_texture(
                wgpu::ImageCopyTexture {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: region.lo[0] as u32, y: region.lo[1] as u32, z: region.lo[2] as u32 },
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(data),
                wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(sx as u32 * 4), rows_per_image: Some(sy as u32) },
                wgpu::Extent3d { width: sx as u32, height: sy as u32, depth_or_array_layers: sz as u32 },
            );
        }
        let c = cur?;
        Some((v3(c.lo[0] as f32 * G, c.lo[1] as f32 * G, c.lo[2] as f32 * G), v3(c.hi[0] as f32 * G, c.hi[1] as f32 * G, c.hi[2] as f32 * G)))
    }
}
