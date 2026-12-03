//! Fog volumes (the sandbox's `FogBox`es): a full-resolution voxel occupancy texture for light visibility, an
//! in-scatter volume per box filled by `cs_fog` every frame (fog_cs.wgsl), and the parameters `fs_fog` (fog.wgsl)
//! marches on screen. Nothing runs while there is no fog.

use smokesteel_core::game::Game;
use smokesteel_core::material::material;
use smokesteel_core::sandbox::{LKind, LIGHT_KINDS};
use smokesteel_core::world::{World, CS, CX, CY, NX, NY, NZ};

/// In-scatter cells per box and boxes (stacked along z in one texture).
pub const FD: [u32; 3] = [64, 48, 64];
pub const MAX_BOXES: usize = 4;
pub const MAX_LASERS: usize = 8;
/// Dynamic lights (nearest the camera) that light the fog.
const FOG_LIGHTS: f32 = 16.0;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    lo: [[f32; 4]; 4],
    hi: [[f32; 4]; 4],
    col: [[f32; 4]; 4],
    la: [[f32; 4]; 8],
    lb: [[f32; 4]; 8],
    lc: [[f32; 4]; 8],
    misc: [f32; 4],
}

pub struct Fog {
    pub occ: wgpu::Texture,
    pub bgl_cs: wgpu::BindGroupLayout,
    pub bgl_fs: wgpu::BindGroupLayout,
    bind_cs: wgpu::BindGroup,
    pub bind_fs: wgpu::BindGroup,
    ubo: wgpu::Buffer,
    pipe: Option<wgpu::ComputePipeline>,
    /// Boxes this frame (0 = no fog: skip everything).
    pub boxes: u32,
    frame: u32,
}

fn occ_of(m: u8) -> u8 {
    if m == 0 {
        0
    } else if material(m).glass {
        1
    } else {
        2
    }
}

impl Fog {
    pub fn new(device: &wgpu::Device) -> Self {
        use wgpu::{BindingType as B, ShaderStages as S};
        let occ = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fog occupancy"),
            // texel (x, z, y): the world's own memory order, so whole slabs upload without reshuffling
            size: wgpu::Extent3d { width: NX as u32, height: NZ as u32, depth_or_array_layers: NY as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::R8Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let vol = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fog in-scatter"),
            size: wgpu::Extent3d { width: FD[0], height: FD[1], depth_or_array_layers: FD[2] * MAX_BOXES as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fog params"),
            size: std::mem::size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ubo_entry = |binding, vis| wgpu::BindGroupLayoutEntry { binding, visibility: vis, ty: B::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, count: None };
        let bgl_cs = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fog cs"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: S::COMPUTE,
                    ty: B::Texture { sample_type: wgpu::TextureSampleType::Uint, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: S::COMPUTE,
                    ty: B::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format: wgpu::TextureFormat::Rgba16Float, view_dimension: wgpu::TextureViewDimension::D3 },
                    count: None,
                },
                ubo_entry(2, S::COMPUTE),
            ],
        });
        let bgl_fs = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fog fs"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: S::FRAGMENT,
                    ty: B::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: S::FRAGMENT, ty: B::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                ubo_entry(2, S::FRAGMENT),
            ],
        });
        let occ_view = occ.create_view(&Default::default());
        let vol_view = vol.create_view(&Default::default());
        let smp = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let bind_cs = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fog cs"),
            layout: &bgl_cs,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&occ_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&vol_view) },
                wgpu::BindGroupEntry { binding: 2, resource: ubo.as_entire_binding() },
            ],
        });
        let bind_fs = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fog fs"),
            layout: &bgl_fs,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&vol_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&smp) },
                wgpu::BindGroupEntry { binding: 2, resource: ubo.as_entire_binding() },
            ],
        });
        Fog { occ, bgl_cs, bgl_fs, bind_cs, bind_fs, ubo, pipe: None, boxes: 0, frame: 0 }
    }

    pub fn set_pipeline(&mut self, p: wgpu::ComputePipeline) {
        self.pipe = Some(p);
    }

    /// Upload the whole occupancy grid (start-up).
    pub fn load(&mut self, queue: &wgpu::Queue, w: &World) {
        let data: Vec<u8> = w.mat.iter().map(|&m| occ_of(m)).collect();
        queue.write_texture(
            wgpu::ImageCopyTexture { texture: &self.occ, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &data,
            wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(NX as u32), rows_per_image: Some(NZ as u32) },
            wgpu::Extent3d { width: NX as u32, height: NZ as u32, depth_or_array_layers: NY as u32 },
        );
    }

    /// Re-upload changed chunks.
    pub fn chunks_changed(&mut self, queue: &wgpu::Queue, w: &World, list: &[usize]) {
        let n = CS as usize;
        let mut buf = vec![0u8; n * n * n];
        for &ci in list {
            let (cx, cz, cy) = (ci % CX as usize, (ci / CX as usize) % (NZ / CS) as usize, ci / ((CX * (NZ / CS)) as usize));
            if cy >= CY as usize {
                continue;
            }
            let (x0, y0, z0) = (cx * n, cy * n, cz * n);
            for y in 0..n {
                for z in 0..n {
                    let row = x0 + NX as usize * ((z0 + z) + NZ as usize * (y0 + y));
                    for x in 0..n {
                        buf[x + n * (z + n * y)] = occ_of(w.mat[row + x]);
                    }
                }
            }
            queue.write_texture(
                wgpu::ImageCopyTexture { texture: &self.occ, mip_level: 0, origin: wgpu::Origin3d { x: x0 as u32, y: z0 as u32, z: y0 as u32 }, aspect: wgpu::TextureAspect::All },
                &buf,
                wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(n as u32), rows_per_image: Some(n as u32) },
                wgpu::Extent3d { width: n as u32, height: n as u32, depth_or_array_layers: n as u32 },
            );
        }
    }

    /// Write this frame's boxes and lasers; returns whether the fog pass has anything to draw.
    pub fn update(&mut self, queue: &wgpu::Queue, game: &Game, nlights: usize) -> bool {
        let mut p: Params = bytemuck::Zeroable::zeroed();
        let nb = game.fogs.len().min(MAX_BOXES);
        for (k, f) in game.fogs.iter().take(MAX_BOXES).enumerate() {
            p.lo[k] = [f.lo.x, f.lo.y, f.lo.z, f.density];
            p.hi[k] = [f.hi.x, f.hi.y, f.hi.z, 0.0];
            p.col[k] = [f.color[0], f.color[1], f.color[2], 0.0];
        }
        let mut nl = 0;
        for l in &game.lamps {
            let def = &LIGHT_KINDS[l.def];
            if def.kind != LKind::Laser || nl >= MAX_LASERS {
                continue;
            }
            p.la[nl] = [l.pos.x, l.pos.y, l.pos.z, def.size];
            p.lb[nl] = [l.end.x, l.end.y, l.end.z, def.intensity];
            p.lc[nl] = [l.color[0], l.color[1], l.color[2], 0.0];
            nl += 1;
        }
        self.frame = self.frame.wrapping_add(1);
        p.misc = [nb as f32, nl as f32, (self.frame % 1024) as f32, FOG_LIGHTS.min(nlights as f32)];
        self.boxes = nb as u32;
        // lasers draw even without fog (a faint line in clean air), so the screen pass runs for them too
        let any = nb > 0 || nl > 0;
        if any {
            queue.write_buffer(&self.ubo, 0, bytemuck::bytes_of(&p));
        }
        any
    }

    /// Fill the in-scatter volume (after the shadow pass and GI).
    pub fn encode(&self, enc: &mut wgpu::CommandEncoder, main: &wgpu::BindGroup) {
        let Some(pipe) = &self.pipe else { return };
        if self.boxes == 0 {
            return;
        }
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("fog"), timestamp_writes: None });
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, main, &[]);
        pass.set_bind_group(1, &self.bind_cs, &[]);
        pass.dispatch_workgroups(FD[0] / 4, FD[1] / 4, FD[2] * self.boxes / 4);
    }
}
