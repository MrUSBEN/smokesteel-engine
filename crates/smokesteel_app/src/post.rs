//! Final image: the scene is rendered into a float (HDR) target so brightness past white survives, then this
//! module meters it, blooms what is brighter than white and tone maps it onto the screen (`post.wgsl`).
//!
//! View metering complements the probe-based eye adaptation (gi.rs, which sets how bright the scene's own light
//! is where the camera stands): the frame's centre-weighted log-average brightness is read back a few frames late
//! and, when the view is far brighter than a normal exposure (looking out of a dark room into the sun, staring
//! into lamp-lit fog), the whole image is brought down toward it. The tone curve is the identity up to a shoulder
//! and rolls off smoothly to white, so nothing clips hard.

use wgpu::util::DeviceExt;

pub const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const MIPS: usize = 5;
const RB_FREE: u8 = 0;
const RB_MAPPING: u8 = 1;
const RB_READY: u8 = 2;
/// Metered brightness above this is brought down (the frame's log-average; a lit room or the yard is 0.15-0.35).
const VIEW_KEY: f32 = 0.34;
/// Share of the view blown past white that is fine (a window, a lamp); past it the view exposure drops.
const HOT_OK: f32 = 0.06;
/// How far the view exposure may drop, and its time constant (s).
const VIEW_MIN: f32 = 0.35;
const VIEW_TAU: f32 = 0.5;

/// User-facing image settings (pause menu).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PostSettings {
    /// 0 off, else bloom strength.
    pub bloom: f32,
    pub view_metering: bool,
    /// Where the tone curve starts to roll off (lower = softer highlights).
    pub shoulder: f32,
    pub vignette: f32,
    /// Overall brightness multiplier.
    pub brightness: f32,
}

impl Default for PostSettings {
    fn default() -> Self {
        PostSettings { bloom: 0.05, view_metering: true, shoulder: 0.72, vignette: 0.12, brightness: 1.0 }
    }
}

struct Targets {
    hdr: wgpu::Texture,
    hdr_view: wgpu::TextureView,
    mips: Vec<(wgpu::TextureView, u32, u32)>,
    /// tone: hdr + mips[0]; down[k]: source k (hdr, mip0..); up[k]: source mips[k+1]
    bg_tone: wgpu::BindGroup,
    bg_down: Vec<wgpu::BindGroup>,
    bg_up: Vec<wgpu::BindGroup>,
    bg_meter: wgpu::BindGroup,
}

pub struct PostFx {
    bgl: wgpu::BindGroupLayout,
    bgl_meter: wgpu::BindGroupLayout,
    smp: wgpu::Sampler,
    p_down: wgpu::RenderPipeline,
    p_up: wgpu::RenderPipeline,
    p_tone: wgpu::RenderPipeline,
    /// The tone pass for a scene smaller than the window.
    p_tone_up: wgpu::RenderPipeline,
    upscale: bool,
    p_meter: wgpu::ComputePipeline,
    /// Uniform slots: tone, then one per down/up pass.
    params: wgpu::Buffer,
    meter_buf: wgpu::Buffer,
    reads: Vec<(wgpu::Buffer, std::sync::Arc<std::sync::atomic::AtomicU8>)>,
    read_slot: usize,
    pending: Option<usize>,
    t: Targets,
    pub settings: PostSettings,
    /// Current view exposure and the metered brightness it follows.
    pub view_k: f32,
    pub metered: f32,
    /// Share of the view brighter than white (centre-weighted).
    pub hot: f32,
    /// Fume shimmer this frame (acid): screen rectangles in uv (left, top, right, bottom = the liquid's surface),
    /// at most `HAZE_N`, nearest first; the tone pass wobbles the image inside them, strongest at the bottom edge.
    pub haze: Vec<[f32; 4]>,
    /// Seconds, to animate the shimmer.
    pub time: f32,
    last: std::time::Instant,
}

/// Fume rectangles the tone pass takes (its uniform slot holds two header rows and these).
pub const HAZE_N: usize = 14;

const SLOT: u64 = 256;

impl PostFx {
    pub fn new(device: &wgpu::Device, out_fmt: wgpu::TextureFormat, w: u32, h: u32) -> Self {
        use wgpu::{BindingType as B, ShaderStages as S};
        let tex = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: S::FRAGMENT,
            ty: B::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post fx"),
            entries: &[
                tex(0),
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: S::FRAGMENT, ty: B::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: S::FRAGMENT,
                    ty: B::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: wgpu::BufferSize::new(SLOT) },
                    count: None,
                },
                tex(3),
            ],
        });
        let bgl_meter = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("meter"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: S::COMPUTE,
                    ty: B::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: S::COMPUTE,
                    ty: B::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: false }, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
            ],
        });
        let smp = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("post fx"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("post"), source: wgpu::ShaderSource::Wgsl(include_str!("post.wgsl").into()) });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("post fx"), bind_group_layouts: &[&bgl], push_constant_ranges: &[] });
        let add = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
        };
        let make = |fs: &str, fmt: wgpu::TextureFormat, blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&layout),
                vertex: wgpu::VertexState { module: &shader, entry_point: "vs_post", compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: fs,
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: fmt, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview: None,
                cache: None,
            })
        };
        let p_down = make("fs_down", HDR, None);
        let p_up = make("fs_up", HDR, Some(add));
        let p_tone = make("fs_tone", out_fmt, None);
        let p_tone_up = make("fs_tone_up", out_fmt, None);
        let mshader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("meter"), source: wgpu::ShaderSource::Wgsl(include_str!("meter.wgsl").into()) });
        let mlayout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("meter"), bind_group_layouts: &[&bgl_meter], push_constant_ranges: &[] });
        let p_meter = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("meter"),
            layout: Some(&mlayout),
            module: &mshader,
            entry_point: "cs_meter",
            compilation_options: Default::default(),
            cache: None,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post params"),
            size: SLOT * (1 + 2 * MIPS as u64),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let meter_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("meter"),
            contents: bytemuck::cast_slice(&[0.3f32, 0.0, 0.0, 0.0]),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        });
        let reads = (0..3)
            .map(|_| {
                let b = device.create_buffer(&wgpu::BufferDescriptor { label: Some("meter read"), size: 16, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
                (b, std::sync::Arc::new(std::sync::atomic::AtomicU8::new(RB_FREE)))
            })
            .collect();
        let t = Self::targets(device, &bgl, &bgl_meter, &smp, &params, &meter_buf, w, h);
        PostFx {
            bgl,
            bgl_meter,
            smp,
            p_down,
            p_up,
            p_tone,
            p_tone_up,
            upscale: false,
            p_meter,
            params,
            meter_buf,
            reads,
            read_slot: 0,
            pending: None,
            t,
            settings: PostSettings::default(),
            view_k: 1.0,
            metered: 0.3,
            hot: 0.0,
            haze: Vec::new(),
            time: 0.0,
            last: std::time::Instant::now(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn targets(device: &wgpu::Device, bgl: &wgpu::BindGroupLayout, bgl_meter: &wgpu::BindGroupLayout, smp: &wgpu::Sampler, params: &wgpu::Buffer, meter_buf: &wgpu::Buffer, w: u32, h: u32) -> Targets {
        use wgpu::TextureUsages as U;
        let mk = |w: u32, h: u32| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("hdr"),
                size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: HDR,
                usage: U::RENDER_ATTACHMENT | U::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let hdr = mk(w, h);
        let hdr_view = hdr.create_view(&Default::default());
        let mut mips = Vec::new();
        let (mut mw, mut mh) = (w, h);
        for _ in 0..MIPS {
            mw = mw.div_ceil(2).max(1);
            mh = mh.div_ceil(2).max(1);
            mips.push((mk(mw, mh).create_view(&Default::default()), mw, mh));
        }
        let bg = |a: &wgpu::TextureView, b: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("post fx"),
                layout: bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(a) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(smp) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: params, offset: 0, size: wgpu::BufferSize::new(SLOT) }) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(b) },
                ],
            })
        };
        // the bloom passes render into the mips, so they bind a dummy in the bloom slot
        let dummy = mk(1, 1).create_view(&Default::default());
        let bg_tone = bg(&hdr_view, &mips[0].0);
        let mut bg_down = vec![bg(&hdr_view, &dummy)];
        for k in 0..MIPS - 1 {
            bg_down.push(bg(&mips[k].0, &dummy));
        }
        let bg_up = (0..MIPS - 1).map(|k| bg(&mips[k + 1].0, &dummy)).collect();
        let bg_meter = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("meter"),
            layout: bgl_meter,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&hdr_view) },
                wgpu::BindGroupEntry { binding: 1, resource: meter_buf.as_entire_binding() },
            ],
        });
        Targets { hdr, hdr_view, mips, bg_tone, bg_down, bg_up, bg_meter }
    }

    /// New targets for a scene of `w` x `h`; `upscale`: the window is bigger than that.
    pub fn resize(&mut self, device: &wgpu::Device, w: u32, h: u32, upscale: bool) {
        self.upscale = upscale;
        self.t = Self::targets(device, &self.bgl, &self.bgl_meter, &self.smp, &self.params, &self.meter_buf, w, h);
    }

    /// The float target the scene resolves into.
    pub fn hdr(&self) -> &wgpu::TextureView {
        &self.t.hdr_view
    }

    /// What the targets hold on the GPU.
    pub fn bytes(&self) -> u64 {
        let (w, h) = self.hdr_size();
        (w as u64 * h as u64 + self.t.mips.iter().map(|m| m.1 as u64 * m.2 as u64).sum::<u64>()) * 8
    }

    pub fn hdr_size(&self) -> (u32, u32) {
        (self.t.hdr.width(), self.t.hdr.height())
    }

    /// Pick up finished meter readbacks and move the view exposure toward its target.
    pub fn update(&mut self) {
        use std::sync::atomic::Ordering;
        for (buf, flag) in &self.reads {
            if flag.load(Ordering::Acquire) != RB_READY {
                continue;
            }
            {
                let d = buf.slice(..).get_mapped_range();
                let v: &[f32] = bytemuck::cast_slice(&d);
                if v[1] > 0.5 && v[0].is_finite() {
                    self.metered = v[0];
                    self.hot = v[2];
                }
            }
            buf.unmap();
            flag.store(RB_FREE, Ordering::Release);
        }
        let dt = self.last.elapsed().as_secs_f32().min(0.25);
        self.last = std::time::Instant::now();
        let t = self.target();
        self.view_k += (t - self.view_k) * (1.0 - (-dt / VIEW_TAU).exp());
    }

    /// The view exposure the current metering asks for (metering reads the scene before the tone pass applies
    /// the view exposure, so the target is absolute).
    fn target(&self) -> f32 {
        if !self.settings.view_metering {
            return 1.0;
        }
        // too bright on average, or too much of it blown out: either brings the view down
        let avg = (VIEW_KEY / self.metered.max(1e-3)).powf(0.8);
        let hot = 1.0 - 1.4 * (self.hot - HOT_OK).max(0.0);
        avg.min(hot).clamp(VIEW_MIN, 1.0)
    }

    /// Settle at once (headless shots render a single frame): call after a frame was rendered with `encode`.
    pub fn settle(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let buf = device.create_buffer(&wgpu::BufferDescriptor { label: Some("meter now"), size: 16, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(&self.meter_buf, 0, &buf, 0, 16);
        queue.submit(Some(enc.finish()));
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::Maintain::Wait);
        {
            let d = buf.slice(..).get_mapped_range();
            let v: &[f32] = bytemuck::cast_slice(&d);
            if v[1] > 0.5 && v[0].is_finite() {
                self.metered = v[0];
                self.hot = v[2];
            }
        }
        self.view_k = self.target();
    }

    /// Record metering, bloom and the tone pass onto `out`.
    pub fn encode(&mut self, queue: &wgpu::Queue, enc: &mut wgpu::CommandEncoder, out: &wgpu::TextureView) {
        let s = self.settings;
        let bloom_on = s.bloom > 0.0;
        // params: slot 0 tone, 1.. down passes, then up passes
        let (w0, h0) = self.hdr_size();
        let n = self.haze.len().min(HAZE_N);
        let mut tone = [0f32; 64];
        tone[..8].copy_from_slice(&[self.view_k * s.brightness, if bloom_on { s.bloom } else { 0.0 }, s.shoulder, self.time, 1.0 / w0 as f32, 1.0 / h0 as f32, s.vignette, n as f32]);
        for (k, r) in self.haze.iter().take(n).enumerate() {
            tone[8 + k * 4..12 + k * 4].copy_from_slice(r);
        }
        crate::render::wbuf(queue, &self.params, 0, bytemuck::cast_slice(&tone));
        let mut slots: Vec<[f32; 8]> = Vec::new();
        for k in 0..MIPS {
            let (sw, sh) = if k == 0 { (w0, h0) } else { (self.t.mips[k - 1].1, self.t.mips[k - 1].2) };
            slots.push([1.0, 0.0, 0.0, if k == 0 { 1.0 } else { 0.0 }, 1.0 / sw as f32, 1.0 / sh as f32, 0.0, 0.0]);
        }
        for k in 0..MIPS - 1 {
            let (sw, sh) = (self.t.mips[k + 1].1, self.t.mips[k + 1].2);
            slots.push([1.0, 0.0, 0.0, 0.0, 1.0 / sw as f32, 1.0 / sh as f32, 0.0, 0.0]);
        }
        for (k, row) in slots.iter().enumerate() {
            crate::render::wbuf(queue, &self.params, (k + 1) as u64 * SLOT, bytemuck::cast_slice(row));
        }
        // meter
        if s.view_metering {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("meter"), timestamp_writes: None });
            pass.set_pipeline(&self.p_meter);
            pass.set_bind_group(0, &self.t.bg_meter, &[]);
            pass.dispatch_workgroups(1, 1, 1);
            drop(pass);
            use std::sync::atomic::Ordering;
            let k = self.read_slot;
            if self.reads[k].1.load(Ordering::Acquire) == RB_FREE {
                enc.copy_buffer_to_buffer(&self.meter_buf, 0, &self.reads[k].0, 0, 16);
                self.pending = Some(k);
                self.read_slot = (k + 1) % self.reads.len();
            }
        }
        let pass = |enc: &mut wgpu::CommandEncoder, label: &str, target: &wgpu::TextureView, pipe: &wgpu::RenderPipeline, bg: &wgpu::BindGroup, slot: usize, clear: bool| {
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations { load: if clear { wgpu::LoadOp::Clear(wgpu::Color::BLACK) } else { wgpu::LoadOp::Load }, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            p.set_pipeline(pipe);
            p.set_bind_group(0, bg, &[(slot as u64 * SLOT) as u32]);
            p.draw(0..3, 0..1);
        };
        if bloom_on {
            for k in 0..MIPS {
                pass(enc, "bloom down", &self.t.mips[k].0, &self.p_down, &self.t.bg_down[k], 1 + k, true);
            }
            for k in (0..MIPS - 1).rev() {
                pass(enc, "bloom up", &self.t.mips[k].0, &self.p_up, &self.t.bg_up[k], 1 + MIPS + k, false);
            }
        }
        pass(enc, "tone", out, if self.upscale { &self.p_tone_up } else { &self.p_tone }, &self.t.bg_tone, 0, true);
    }

    /// Map the readback queued this frame (after submit).
    pub fn after_submit(&mut self) {
        use std::sync::atomic::Ordering;
        if let Some(k) = self.pending.take() {
            let flag = self.reads[k].1.clone();
            flag.store(RB_MAPPING, Ordering::Release);
            self.reads[k].0.slice(..).map_async(wgpu::MapMode::Read, move |r| flag.store(if r.is_ok() { RB_READY } else { RB_FREE }, Ordering::Release));
        }
    }
}
