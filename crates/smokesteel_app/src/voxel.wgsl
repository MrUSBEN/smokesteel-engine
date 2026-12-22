// Smokesteel shaders, matched to the three.js r128 prototype (no output encoding): every colour is an sRGB-space
// number, lighting is Lambert on those numbers and the framebuffer is a plain UNORM target, so what is computed is
// what is shown (and additive blending adds the same numbers three.js adds).
//   lit:      GI irradiance volume (sky + bounce + emissive, see gi.wgsl) + sun (PCF shadow map) + dynamic point and
//             spot lights; per-pixel surface from the material table (roughness, metalness, glow, grain, veins);
//             AO in vertex alpha, linear fog
//   add:      unlit additive (sparks, fire, hot voxels, beams, tracers)
//   sprite:   camera-facing quad vertex shader; water is drawn by fluid.wgsl, smoke by smoke.wgsl
//   shadow:   depth-only from the sun
// Instance emis.w = 1 marks view-model parts: no shadows, depth squashed in front of the world.

struct Globals {
    view_proj: mat4x4<f32>,
    sun_vp: mat4x4<f32>,
    cam_pos: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    sun_dir: vec4<f32>,     // xyz towards the sun, w = shadows on
    fog: vec4<f32>,         // rgb fog colour, w = fog start
    fog_far: vec4<f32>,     // x = fog end, y = reflection quality (0 probes only, 1 short trace, 2 full), w = view far plane
    misc: vec4<f32>,        // x = dynamic light count, y = GI on, z = GI strength, w = exposure (eye adaptation)
    cam_fwd: vec4<f32>,
    proj: vec4<f32>,        // P00, P11, width, height
    smoke_min: vec4<f32>,   // box holding smoke, w = any smoke
    smoke_max: vec4<f32>,   // w = time
    sun_vp2: mat4x4<f32>,   // big world: far shadow cascade (far terrain + LOD casters)
    origin: vec4<f32>,      // the view volume's corner in global metres (GI, occupancy, ready bits); w: 1 big world, 2 ground ready
    wsun: vec4<f32>,        // weather: sun colour multiplier (rgb), sky light multiplier (w); 1 in rooms
    wx: vec4<f32>,          // weather: ground wetness, snow cover, cloud cover, time (s)
    fogp: vec4<f32>,        // ground fog density (/km), ground fog top (global m), height fog density (/km), its base (global m)
    fogq: vec4<f32>,        // fog banks (0..1), haze multiplier, wind x, wind z (m/s)
    under: vec4<f32>,       // x = camera under open water (1), y = that water's surface (window m)
};
@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_smp: sampler_comparison;

// Material surfaces, one row per `MATERIALS` entry: a = rough, metal, emit, grain; b = vein rgb, vein strength;
// c = vein frequency (1/m), grain texels per voxel, brush (streaks), unused; d = haze, wave, wave ripples per metre,
// scuff (wear); e = the material's mean colour, share of its voxel-to-voxel tone taken out close up.
struct Surf {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
    d: vec4<f32>,
    e: vec4<f32>,
};
@group(0) @binding(3) var<storage, read> mats: array<Surf>;
// Dynamic lights: p = xyz + range, c = rgb * intensity + spot cone cosine (0 = point), d = spot direction + area
// light size (0 = not an area light: an area light is a glowing square facing d, lighting the half space in front).
struct GLight {
    p: vec4<f32>,
    c: vec4<f32>,
    d: vec4<f32>,
};
@group(0) @binding(4) var<storage, read> lights: array<GLight>;
// Light shadow grids (lshadow.rs): per light the grid's corner + slot (−1 = none) and its extent; the atlas stacks
// the 64³ grids along z.
struct LShInfo {
    lo: vec4<f32>,
    size: vec4<f32>,
};
@group(0) @binding(10) var<storage, read> lsh: array<LShInfo>;
@group(0) @binding(11) var lsh_tex: texture_3d<f32>;
// big world: one bit per render chunk of the window, set once the chunk is meshed (the far terrain hides there)
@group(0) @binding(12) var<storage, read> ready: array<u32>;
@group(0) @binding(13) var shadow_far: texture_depth_2d;
// instance flag (emis.w) of the far terrain mesh
const FAR_FLAG: f32 = 0.05;
const FAR_LAND: f32 = 0.09;
// plants
const SWAY_FLAG: f32 = 0.12;

// Is this point of the far terrain inside the voxel window, in a chunk that is already drawn by voxels? Within a few
// mm of a drawn chunk's edge it still shows, so the far mesh and the voxels overlap there (no hairline gap).
fn far_hidden(p: vec3<f32>) -> bool {
    return far_hidden_at(p + vec3<f32>(0.006)) && far_hidden_at(p - vec3<f32>(0.006));
}
fn far_hidden_at(p: vec3<f32>) -> bool {
    let c = vec3<i32>(floor((p - g.origin.xyz) / 0.05));
    if (c.x < 0 || c.y < 0 || c.z < 0 || c.x >= 480 || c.y >= 80 || c.z >= 512) {
        return false;
    }
    let ch = c / 16;
    let ci = u32(ch.x + 30 * (ch.z + 32 * ch.y));
    return ((ready[ci >> 5u] >> (ci & 31u)) & 1u) != 0u;
}
// GI irradiance volume: 20 cm probes, six directional bins (+x -x +y -y +z -z) stacked along y, premultiplied by
// probe validity in alpha; a seventh slab holds each cell's sun visibility (GI tracing only).
@group(0) @binding(5) var gi_tex: texture_3d<f32>;
@group(0) @binding(6) var gi_smp: sampler;

// Reflection tracing: the full-resolution occupancy (5 cm; texel (x, z, y); 0 empty, 1 glass, 2 solid) for sharp
// detail near the surface, then the GI's coarse 20 cm summary (rgb average colour, a packed coverage per axis) and
// its glow/glass grid for the far field.
@group(0) @binding(7) var r_fine: texture_3d<u32>;
@group(0) @binding(8) var r_occ: texture_3d<f32>;
@group(0) @binding(9) var r_emi: texture_3d<f32>;

const GI_DIM: vec3<f32> = vec3<f32>(120.0, 20.0, 128.0);
const GI_CELL: f32 = 0.2;
const VS_M: f32 = 0.05;
const LSH_SLOTS: u32 = 24u;
const SKY_AMB0: vec3<f32> = vec3<f32>(0.564, 0.583, 0.62);     // 0xe8f0ff * 0.62: the open-sky ambient
const GROUND_AMB0: vec3<f32> = vec3<f32>(0.219, 0.185, 0.151);  // 0x5a4c3e * 0.62
const SUN_COL0: vec3<f32> = vec3<f32>(0.85, 0.8, 0.72);         // 0xfff0d8 * 0.85
// weather scales the sun (time of day, cloud) and the sky light (night, overcast); both are 1 in rooms
// Outdoors (big worlds) the sun is much stronger than the sky: warm light, cool shade.
const SUN_COL1: vec3<f32> = vec3<f32>(1.30, 1.13, 0.90);
const SKY_AMB1: vec3<f32> = vec3<f32>(0.40, 0.47, 0.60);
const GROUND_AMB1: vec3<f32> = vec3<f32>(0.25, 0.22, 0.18);
fn big_world() -> bool { return g.fog_far.w > 100.0; }
fn sun_c() -> vec3<f32> { return select(SUN_COL0, SUN_COL1, big_world()) * g.wsun.rgb; }
fn sky_amb() -> vec3<f32> { return select(SKY_AMB0, SKY_AMB1, big_world()) * g.wsun.w; }
fn ground_amb() -> vec3<f32> { return select(GROUND_AMB0, GROUND_AMB1, big_world()) * mix(g.wsun.w, 1.0, 0.25); }

fn gi_slab(p: vec3<f32>, slab: f32) -> vec4<f32> {
    let c = clamp((p - g.origin.xyz) / GI_CELL - 0.5, vec3<f32>(0.0), GI_DIM - 1.0);
    let uvw = vec3<f32>((c.x + 0.5) / GI_DIM.x, (c.y + 0.5 + slab * GI_DIM.y) / (GI_DIM.y * 7.0), (c.z + 0.5) / GI_DIM.z);
    return textureSampleLevel(gi_tex, gi_smp, uvw, 0.0);
}
/// Set by `fs_main` for far terrain / far LOD fragments: they take open-sky light, never the window's probes (inside
/// the window those probes may still be empty right after a move: black flashes).
var<private> far_frag: bool = false;
/// A stand-in's plain shell (instance emis.y = 1): floors and mullions are drawn on its glass.
var<private> shell_frag: bool = false;
/// Set for world meshes whose ambient is baked (big world: window chunks and far LOD carry sky visibility in their
/// AO): they take open-sky light times that, never the window's probes, so light does not depend on the window.
var<private> baked_frag: bool = false;
// instance flag of the window's chunks in a big world
const WORLD_FLAG: f32 = 0.02;

/// Light arriving at `p` from around normal `n` (sky, bounce and glow), from the irradiance volume.
fn gi_irr(p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    if (g.misc.y < 0.5) {
        return mix(ground_amb(), sky_amb(), n.y * 0.5 + 0.5) * g.misc.w;
    }
    let hemi = mix(ground_amb(), sky_amb(), n.y * 0.5 + 0.5) * g.misc.w;
    // toward and past the side of the window's GI volume (big-world far terrain): open-sky ambient, blended over
    // the last metre inside (edge probes see past the window and read dark)
    let pl = p - g.origin.xyz;
    let e3 = max(-pl, pl - GI_DIM * GI_CELL);
    // and over the top 40 cm, where the far ground overlaps the voxels (one light for both: no band)
    let k_out = select(0.0, max(clamp(max(e3.x, e3.z) + 1.0, 0.0, 1.0), clamp(e3.y / 0.4 + 1.0, 0.0, 1.0)), g.fog_far.w > 100.0);
    if (k_out >= 1.0 || far_frag || baked_frag) {
        return hemi;
    }
    let q = p + n * 0.1;
    let n2 = n * n;
    var s = n2.x * gi_slab(q, select(1.0, 0.0, n.x > 0.0));
    s += n2.y * gi_slab(q, select(3.0, 2.0, n.y > 0.0));
    s += n2.z * gi_slab(q, select(5.0, 4.0, n.z > 0.0));
    // probes not traced yet (fresh cells after a window move) carry no weight: open-sky light until they are
    let fresh = 1.0 - clamp(s.a * 6.0, 0.0, 1.0);
    return mix(s.rgb / max(s.a, 0.02) * (g.misc.z * g.misc.w), hemi, max(k_out, fresh));
}

/// Integer cell hash in 0..1 (exact at any distance from the origin, unlike the sin hash).
fn hash3i(c: vec3<i32>) -> f32 {
    var h = u32(c.x) * 73856093u ^ u32(c.y) * 19349663u ^ u32(c.z) * 83492791u;
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return f32(h & 0xffffffu) / 16777215.0;
}

/// Natural ground albedo: one world-space texture for every way the ground is drawn (voxel window, 5 cm ring,
/// coarse LOD, far heightfield), so a change of detail level changes the shape a little and the look not at all.
/// Fine 5 cm cell tone and grain fade out as a pixel grows past a cell (no moire), a 50 cm mottling takes over,
/// and large patches (fields, dry grass, shade) tint everything.
fn ground_albedo(base: vec3<f32>, wpos: vec3<f32>, n: vec3<f32>, grain: f32, grain_res: f32) -> vec3<f32> {
    let gp = wpos - n * 0.02;
    let d = distance(g.cam_pos.xyz, wpos);
    let px = d * 2.0 / max(g.proj.y * g.proj.w, 1.0);
    let k_fine = 1.0 - smoothstep(VS_M * 0.35, VS_M * 1.2, px);
    let cell = vec3<i32>(floor(gp / VS_M));
    // per-cell tone (the voxel shade's 0.8..1.12 spread) and the material's own sub-cell grain
    var fine = (hash3i(cell) - 0.5) * 0.32;
    if (grain > 0.0) {
        fine += grain * (hash3i(vec3<i32>(floor(gp / VS_M * grain_res)) + vec3<i32>(7, 3, 11)) - 0.5) * 2.0;
    }
    let k_mid = 1.0 - smoothstep(0.12, 0.45, px);
    var mid = 0.0;
    if (k_mid > 0.0) {
        mid = (vnoise3(gp * 2.0) - 0.5) * 0.22 + (vnoise3(gp * 0.45 + 5.3) - 0.5) * 0.14;
    }
    var a = base * (1.0 + fine * k_fine + mid * k_mid);
    if (g.origin.w > 0.5) {
        let q = vec3<f32>(gp.x, 0.0, gp.z);
        let pt = vnoise3(q / 170.0) * 0.6 + vnoise3(q / 41.0 + vec3<f32>(9.1, 0.0, 0.0)) * 0.4;
        let warm = (pt - 0.5) * 0.06;
        a = a * (0.86 + 0.26 * pt) + vec3<f32>(warm, 0.0, -warm);
    }
    return max(a, vec3<f32>(0.0));
}

fn vh3(p: vec3<f32>) -> f32 {
    return fract(sin(dot(p, vec3<f32>(127.1, 311.7, 74.7))) * 43758.5453);
}
fn vnoise3(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = mix(mix(vh3(i), vh3(i + vec3<f32>(1.0, 0.0, 0.0)), u.x), mix(vh3(i + vec3<f32>(0.0, 1.0, 0.0)), vh3(i + vec3<f32>(1.0, 1.0, 0.0)), u.x), u.y);
    let b = mix(mix(vh3(i + vec3<f32>(0.0, 0.0, 1.0)), vh3(i + vec3<f32>(1.0, 0.0, 1.0)), u.x), mix(vh3(i + vec3<f32>(0.0, 1.0, 1.0)), vh3(i + vec3<f32>(1.0, 1.0, 1.0)), u.x), u.y);
    return mix(a, b, u.z);
}

// packed vertex (`mesh::GpuVertex`): nrm.w = surface row / 256, col.rgb = sqrt of the linear colour
struct VIn {
    @location(0) pos: vec3<f32>,
    @location(1) nrm: vec4<f32>,
    @location(2) col: vec4<f32>,
    @location(3) m0: vec4<f32>,
    @location(4) m1: vec4<f32>,
    @location(5) m2: vec4<f32>,
    @location(6) m3: vec4<f32>,
    @location(7) icol: vec4<f32>,
    @location(8) emis: vec4<f32>,
};
struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) nrm: vec3<f32>,
    @location(1) col: vec4<f32>,
    @location(2) wpos: vec3<f32>,
    @location(3) emis: vec4<f32>,
    @location(4) @interpolate(flat) surf: u32,
};

@vertex
fn vs_main(v: VIn) -> VOut {
    var o: VOut;
    var wp = v.m0 * v.pos.x + v.m1 * v.pos.y + v.m2 * v.pos.z + v.m3;
    if (abs(v.emis.w - SWAY_FLAG) < 0.01) {
        // a plant in the wind: the whole of it bends, its leaves flutter (by height: the foot stays put)
        let t = g.wx.w;
        let k = v.pos.y * v.pos.y * length(v.m1.xyz);
        let ph = v.m3.x * 0.31 + v.m3.z * 0.23;
        let leaf = sin(t * 3.7 + dot(wp.xyz, vec3<f32>(2.1, 1.7, 1.9)));
        wp.x += k * (0.010 * sin(t * 1.1 + ph) + 0.004 * leaf);
        wp.z += k * (0.007 * sin(t * 0.9 + ph * 1.7) + 0.004 * leaf);
    }
    // normals under rotation + per-axis scale (inverse transpose of an orthogonal-times-diagonal matrix)
    let s0 = max(dot(v.m0.xyz, v.m0.xyz), 1e-12);
    let s1 = max(dot(v.m1.xyz, v.m1.xyz), 1e-12);
    let s2 = max(dot(v.m2.xyz, v.m2.xyz), 1e-12);
    o.nrm = v.m0.xyz * (v.nrm.x / s0) + v.m1.xyz * (v.nrm.y / s1) + v.m2.xyz * (v.nrm.z / s2);
    o.col = vec4<f32>(v.col.rgb * v.col.rgb * v.icol.rgb, v.col.a * v.icol.a);
    o.wpos = wp.xyz;
    o.emis = v.emis;
    o.surf = u32(v.nrm.w * 256.0 + 0.5);
    var c = g.view_proj * vec4<f32>(wp.xyz, 1.0);
    if (v.emis.w > 0.5) {
        c.z = 0.5 * (c.w + c.z);
    }
    o.clip = c;
    return o;
}

// Far cascade (big world only): the land and distant buildings shadow each other and the window. The lookup is moved
// toward the sun so the coarse far surface (up to ~0.5 m off the voxel ground) never shadows what lies just under it.
fn shadow_far_at(wpos: vec3<f32>, n: vec3<f32>) -> f32 {
    if (g.fog_far.w <= 100.0) {
        return 1.0;
    }
    // inside the window the far ground lies hidden just under the voxels (and is in this map), so the lookup starts
    // well up the sun ray there: only real hills and buildings outside shade the window
    let inside = all(wpos > vec3<f32>(0.0)) && all(wpos < vec3<f32>(24.0, 4.0, 25.6));
    let lift = select(vec2<f32>(0.9, 2.2), vec2<f32>(0.6, 3.5), inside);
    let sp = g.sun_vp2 * vec4<f32>(wpos + n * lift.x + g.sun_dir.xyz * lift.y, 1.0);
    let p = sp.xyz / sp.w;
    let uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || p.z > 1.0 || p.z < 0.0) {
        return 1.0;
    }
    let texel = 1.0 / f32(textureDimensions(shadow_far).x);
    var s = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            s += textureSampleCompareLevel(shadow_far, shadow_smp, uv + vec2<f32>(f32(x), f32(y)) * texel * 1.5, p.z - 0.00008);
        }
    }
    // fade out toward the cascade's edge
    let e = max(abs(p.x), abs(p.y));
    return mix(s / 9.0, 1.0, smoothstep(0.85, 1.0, e));
}

fn shadow(wpos: vec3<f32>, n: vec3<f32>) -> f32 {
    return min(shadow_near(wpos, n), shadow_far_at(wpos, n));
}

fn shadow_near(wpos: vec3<f32>, n: vec3<f32>) -> f32 {
    let sp = g.sun_vp * vec4<f32>(wpos + n * 0.012, 1.0);
    let p = sp.xyz / sp.w;
    let uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || p.z > 1.0) {
        return 1.0;
    }
    let texel = 1.0 / f32(textureDimensions(shadow_map).x);
    var s = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            s += textureSampleCompareLevel(shadow_map, shadow_smp, uv + vec2<f32>(f32(x), f32(y)) * texel, p.z - 0.0004);
        }
    }
    return s / 9.0;
}

// ---------------- big-world sky and aerial perspective (fog_far.w > 100 marks a big world) ----------------
const SKY_ZENITH: vec3<f32> = vec3<f32>(0.19, 0.36, 0.66);
const SKY_HORIZON: vec3<f32> = vec3<f32>(0.66, 0.76, 0.88);
const SUN_GLOW: vec3<f32> = vec3<f32>(1.0, 0.82, 0.58);
const SUNSET: vec3<f32> = vec3<f32>(1.0, 0.52, 0.26);

/// 0 by day and at night, 1 while the sun sits low (golden and blue hour): sunset colours in sky, haze and clouds.
fn sun_low() -> f32 {
    let sy = g.sun_dir.y;
    return (1.0 - smoothstep(0.02, 0.32, sy)) * smoothstep(-0.18, 0.0, sy);
}

/// Sky colour seen along `d` without the sun disc or clouds: deep blue overhead, pale haze at the horizon, a warm
/// glow around the sun. Distant ground fades to this, so the land meets the sky without a seam.
fn sky_haze(d: vec3<f32>) -> vec3<f32> {
    let up = clamp(d.y, 0.0, 1.0);
    var c = mix(SKY_HORIZON, SKY_ZENITH, pow(up, 0.5));
    let mu = max(dot(d, g.sun_dir.xyz), 0.0);
    // low sun: the horizon band warms (most toward the sun, a pink-violet tint opposite), the zenith deepens
    let low = sun_low();
    if (low > 0.0) {
        let hd = vec2<f32>(d.x, d.z) / max(length(vec2<f32>(d.x, d.z)), 1e-4);
        let hs = vec2<f32>(g.sun_dir.x, g.sun_dir.z) / max(length(vec2<f32>(g.sun_dir.x, g.sun_dir.z)), 1e-4);
        let toward = dot(hd, hs) * 0.5 + 0.5;
        let band = pow(1.0 - up, 2.5);
        let tint = mix(vec3<f32>(0.62, 0.5, 0.66), SUNSET, toward * toward);
        c = mix(c, tint * mix(0.75, 1.15, toward), low * band * 0.85);
        c *= mix(1.0, 0.62, low * pow(up, 0.6));
    }
    c += SUN_GLOW * g.wsun.rgb * (pow(mu, 5.0) * 0.16 + pow(mu, 48.0) * 0.32);
    // overcast greys the sky; night darkens it (a little blue stays)
    let oc = clamp((g.wx.z - 0.25) / 0.75, 0.0, 1.0);
    c = mix(c, vec3<f32>(0.62, 0.65, 0.68), oc * 0.8);
    return c * mix(vec3<f32>(0.05, 0.07, 0.12), vec3<f32>(1.0), g.wsun.w);
}

fn h2(q: vec2<f32>) -> f32 {
    // integer hash of the lattice point (a sine hash loses precision far from the origin: blocky clouds)
    let i = vec2<i32>(q);
    var h = u32(i.x) * 374761393u + u32(i.y) * 668265263u;
    h = (h ^ (h >> 13u)) * 1274126177u;
    return f32(h ^ (h >> 16u)) / 4294967296.0;
}
fn n2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = h2(i);
    let b = h2(i + vec2<f32>(1.0, 0.0));
    let c = h2(i + vec2<f32>(0.0, 1.0));
    let d = h2(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}
fn fbm2(p0: vec2<f32>) -> f32 {
    var p = p0;
    var a = 0.5;
    var s = 0.0;
    for (var k = 0; k < 5; k++) {
        s += a * n2(p);
        p = p * 2.03 + vec2<f32>(17.3, 9.1);
        a *= 0.5;
    }
    return s;
}

/// Optical depth along the view ray through air thinning exponentially with height (scale height `1/k`).
fn air_depth(d: f32, dir_y: f32, k: f32) -> f32 {
    let a = exp(-k * max(g.cam_pos.y, 0.0));
    let b = k * dir_y;
    if (abs(b * d) > 1e-4) {
        return a * (1.0 - exp(-b * d)) / b;
    }
    return a * d;
}

/// Aerial perspective, not fog: air scatters blue far more than red (Rayleigh), so distance tints the land toward a
/// bright blue haze channel by channel, and ridges stay readable as layered silhouettes instead of greying out. A
/// thin Mie term adds a warm glare toward the sun. The far terrain's edge still fades fully into the sky.
fn big_fog(c: vec3<f32>, wpos: vec3<f32>) -> vec3<f32> {
    let v = wpos - g.cam_pos.xyz;
    let d = max(length(v), 1e-3);
    let dir = v / d;
    let od_r = air_depth(d, dir.y, 1.0 / 700.0);
    let od_m = air_depth(d, dir.y, 1.0 / 260.0);
    // per-metre scattering at ground level: blue ~3.5x red
    let beta_r = vec3<f32>(0.17, 0.30, 0.60) * 1e-3 * g.fogq.y;
    let beta_m = 0.07e-3 * g.fogq.y * g.fogq.y;
    let tr = exp(-(beta_r * od_r + vec3<f32>(beta_m * od_m)));
    let mu = max(dot(dir, g.sun_dir.xyz), 0.0);
    let ray_col = vec3<f32>(0.60, 0.72, 0.92);
    let mie_col = mix(vec3<f32>(0.80, 0.82, 0.84), SUN_GLOW * 1.3, pow(mu, 6.0));
    let wr = beta_r * od_r;
    let wm = vec3<f32>(beta_m * od_m);
    var ins = (ray_col * wr + mie_col * wm) / max(wr + wm, vec3<f32>(1e-6));
    // the air only glows with the light it gets: dim at dusk and night (else distant hills shine over a dark sky),
    // warm toward a low sun
    ins = mix(ins, ins * mix(vec3<f32>(0.85, 0.8, 0.95), SUNSET * 1.2, pow(mu, 3.0)), sun_low());
    // overcast greys the air as it greys the sky
    ins = mix(ins, vec3<f32>(0.6, 0.63, 0.66), clamp((g.wx.z - 0.25) / 0.75, 0.0, 1.0) * 0.75);
    ins *= mix(vec3<f32>(0.05, 0.07, 0.12), vec3<f32>(1.0), g.wsun.w);
    var col = c * tr + ins * (1.0 - tr);
    let edge = smoothstep(g.fog_far.x * 0.85, g.fog_far.x, d);
    if (edge <= 0.0) {
        return col;
    }
    let hz = normalize(vec3<f32>(dir.x, max(dir.y, 0.0) * 0.35, dir.z));
    return mix(col, sky_haze(hz), edge);
}

/// Weather fog (big worlds): valley ground fog below a height, broken into drifting banks, and exponential height
/// fog; light scattered toward the eye by the sky and the sun.
fn weather_fog(c: vec3<f32>, wpos: vec3<f32>) -> vec3<f32> {
    let gf = g.fogp.x * 1e-3;
    let hf = g.fogp.z * 1e-3;
    if (gf <= 0.0 && hf <= 0.0) {
        return c;
    }
    let v = wpos - g.cam_pos.xyz;
    let d = max(length(v), 1e-3);
    let dir = v / d;
    let y0 = g.cam_pos.y;
    let y1 = wpos.y;
    var od = 0.0;
    // ground fog: the part of the ray below the top
    if (gf > 0.0) {
        let top = g.fogp.y;
        var s0 = 0.0;
        var s1 = 1.0;
        if (abs(y1 - y0) < 1e-3) {
            s1 = select(0.0, 1.0, y0 < top);
        } else {
            let sx = clamp((top - y0) / (y1 - y0), 0.0, 1.0);
            if (y0 < top && y1 >= top) { s1 = sx; }
            if (y0 >= top && y1 < top) { s0 = sx; }
            if (y0 >= top && y1 >= top) { s1 = 0.0; }
        }
        let len = max(s1 - s0, 0.0) * d;
        if (len > 0.0) {
            // banks: noise along the stretch inside, drifting with the wind
            var b = 0.0;
            let drift = g.fogq.zw * g.wx.w;
            if (g.fogq.x > 0.0) {
                for (var k = 0; k < 3; k++) {
                    let s = mix(s0, s1, (f32(k) + 0.5) / 3.0);
                    let p = (g.cam_pos.xz + v.xz * s - drift) / 140.0;
                    b += smoothstep(0.3, 0.7, n2(p * 3.0) * 0.65 + n2(p * 6.1 + vec2<f32>(17.0, 9.0)) * 0.35);
                }
            }
            let bank = mix(1.0, b * (2.0 / 3.0), g.fogq.x);
            od += gf * len * bank;
        }
    }
    // height fog: density hf at the base height, falling off over 45 m above it
    if (hf > 0.0) {
        let k = 1.0 / 45.0;
        let a = exp(clamp(-k * (y0 - g.fogp.w), -30.0, 4.0));
        let b = k * dir.y;
        var dd = a * d;
        if (abs(b * d) > 1e-4) {
            dd = a * (1.0 - exp(clamp(-b * d, -60.0, 60.0))) / b;
        }
        od += hf * max(dd, 0.0);
    }
    let tr = exp(-min(od, 60.0));
    let mu = max(dot(dir, g.sun_dir.xyz), 0.0);
    let fc = vec3<f32>(0.74, 0.77, 0.80) * g.wsun.w + sun_c() * (pow(mu, 8.0) * 0.35 + 0.12);
    return c * tr + fc * (1.0 - tr);
}

/// Seen from under open water: murky green-blue, thick within a few metres.
// Clear water seen from inside: a light blue that is brighter near the surface (sunlight coming down) and darker
// deep; red goes first with distance, so things a few metres off turn blue-green and fade out by ~40 m.
const UNDER_COL: vec3<f32> = vec3<f32>(0.16, 0.42, 0.55);
fn under_water(c: vec3<f32>, d: f32) -> vec3<f32> {
    let depth = max(g.under.y - g.cam_pos.y, 0.0);
    let lit = max(g.wsun.w, 0.15) * mix(1.0, 0.45, clamp(depth / 25.0, 0.0, 1.0));
    let tint = exp(-d * vec3<f32>(0.22, 0.06, 0.04));
    return mix(c * tint, UNDER_COL * lit, 1.0 - exp(-d * 0.055));
}

fn fog_mix(c: vec3<f32>, wpos: vec3<f32>) -> vec3<f32> {
    if (g.under.x > 0.5) {
        return under_water(c, distance(wpos, g.cam_pos.xyz));
    }
    if (g.fog_far.w > 100.0) {
        return weather_fog(big_fog(c, wpos), wpos);
    }
    let d = distance(wpos, g.cam_pos.xyz);
    let f = clamp((d - g.fog.w) / (g.fog_far.x - g.fog.w), 0.0, 1.0);
    return mix(c, g.fog.rgb, f);
}

struct SkyOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) i: u32) -> SkyOut {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    var o: SkyOut;
    let p = vec2<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0);
    o.clip = vec4<f32>(p, 0.0, 1.0);
    o.ndc = p;
    return o;
}

/// The cloud layer (1.8 km up, drifting; cover from the weather) over sky colour `c0` seen along `d` from `from_p`.
fn sky_clouds(c0: vec3<f32>, d: vec3<f32>, from_p: vec3<f32>) -> vec3<f32> {
    if (d.y <= 0.0) {
        return c0;
    }
    let mu = dot(d, g.sun_dir.xyz);
    let lo = 0.48 - (g.wx.z - 0.25) * 0.62;
    let t = (1800.0 - from_p.y) / max(d.y, 0.02);
    let p = (from_p.xz + d.xz * t) / 2600.0 + vec2<f32>(g.smoke_max.w * 0.0025, g.smoke_max.w * 0.0011);
    let n = fbm2(p * 3.0);
    let cov = smoothstep(lo, lo + 0.24, n);
    // light from the sun side: denser cloud toward the sun reads as shade
    let n_sun = fbm2(p * 3.0 + g.sun_dir.xz * 0.06);
    let lit = clamp(1.0 - (n_sun - n) * 4.0, 0.55, 1.15);
    var base = mix(vec3<f32>(0.56, 0.6, 0.66), vec3<f32>(0.98, 0.97, 0.95), lit - 0.4);
    // a low sun lights the clouds from below: warm toward it, pink-grey away
    let hs = vec2<f32>(g.sun_dir.x, g.sun_dir.z) / max(length(vec2<f32>(g.sun_dir.x, g.sun_dir.z)), 1e-4);
    let toward = dot(d.xz / max(length(d.xz), 1e-4), hs) * 0.5 + 0.5;
    base = mix(base, base * mix(vec3<f32>(0.85, 0.72, 0.8), SUNSET * 1.35, toward), sun_low() * 0.85);
    let storm = clamp((g.wx.z - 0.6) / 0.4, 0.0, 1.0);
    let ccol = (base * (1.0 - 0.45 * storm) + SUN_GLOW * g.wsun.rgb * pow(max(mu, 0.0), 12.0) * 0.25) * mix(0.06, 1.0, g.wsun.w);
    // far clouds sink into the horizon haze
    let fade = smoothstep(0.02, 0.2, d.y) * exp(-t / 60000.0);
    return mix(c0, ccol, cov * fade * 0.92);
}

@fragment
fn fs_sky(i: SkyOut) -> @location(0) vec4<f32> {
    let d = normalize(g.cam_fwd.xyz + g.cam_right.xyz * (i.ndc.x / g.proj.x) + g.cam_up.xyz * (i.ndc.y / g.proj.y));
    var c = sky_haze(d);
    let mu = dot(d, g.sun_dir.xyz);
    // sun disc (HDR: bloom gives it a glow)
    c += vec3<f32>(14.0, 12.0, 9.0) * g.wsun.rgb * smoothstep(0.99955, 0.99975, mu);
    c = sky_clouds(c, d, g.cam_pos.xyz);
    if (g.fog_far.w > 100.0) {
        c = weather_fog(c, g.cam_pos.xyz + d * 4000.0);
    }
    if (g.under.x > 0.5) {
        c = under_water(c, 1e4);
    }
    return vec4<f32>(c, 1.0);
}

/// Light leaving a surface hit by a reflected ray: what lights a diffuse surface there (GI, the real shadow-mapped
/// sun, glow), on the coarse cell's average colour.
fn rfl_hit(hl: vec3<f32>, n: vec3<f32>, cc: vec3<i32>) -> vec3<f32> {
    // `hl` and `cc` are in the view volume's frame; the light is looked up in the world's
    let hp = hl + g.origin.xyz;
    let k = clamp(cc, vec3<i32>(0), vec3<i32>(GI_DIM) - 1);
    let alb = textureLoad(r_occ, k, 0).rgb;
    let em = textureLoad(r_emi, k, 0).rgb;
    var light = gi_irr(hp, n);
    let ndl = max(dot(n, g.sun_dir.xyz), 0.0);
    if (ndl > 0.0) {
        var sh = 1.0;
        if (g.sun_dir.w > 0.5) {
            sh = shadow(hp, n);
        }
        light += sun_c() * g.misc.w * ndl * sh;
    }
    return alb * light + em;
}

/// The 5 cm occupancy at view-volume cell `c` (cells from `g.origin`).
fn r_fine_at(c: vec3<i32>) -> u32 {
    if (any(c < vec3<i32>(0)) || c.x >= 480 || c.y >= 80 || c.z >= 512) {
        return 0u;
    }
    return textureLoad(r_fine, vec3<i32>(c.x, c.z, c.y), 0).r;
}

/// What a mirror at `p` sees along `d`: a 5 cm march for the first `nf` cells (contact detail: a bar on a polished
/// floor), then the coarse grid composited by coverage, then the sky. Quality 0 skips it (returns w = 0).
fn reflect_trace(p: vec3<f32>, d: vec3<f32>, nf: i32) -> vec4<f32> {
    // fine march, in the view volume's cells
    let o = (p - g.origin.xyz) / VS_M;
    var cell = vec3<i32>(floor(o));
    let stp = vec3<i32>(sign(d));
    let inv = 1.0 / max(abs(d), vec3<f32>(1e-6));
    var tmax = (select(vec3<f32>(cell) - o, vec3<f32>(cell) + 1.0 - o, d > vec3<f32>(0.0))) * sign(d) * inv;
    tmax = select(vec3<f32>(1e30), max(tmax, vec3<f32>(0.0)), d != vec3<f32>(0.0));
    var thru = 1.0;
    var t = 0.0;
    for (var k = 0; k < nf; k++) {
        var axis = 0;
        if (tmax.x < tmax.y && tmax.x < tmax.z) {
            t = tmax.x;
            cell.x += stp.x;
            tmax.x += inv.x;
        } else if (tmax.y < tmax.z) {
            t = tmax.y;
            cell.y += stp.y;
            tmax.y += inv.y;
            axis = 1;
        } else {
            t = tmax.z;
            cell.z += stp.z;
            tmax.z += inv.z;
            axis = 2;
        }
        let m = r_fine_at(cell);
        if (m == 2u) {
            var n = vec3<f32>(0.0);
            n[axis] = -f32(stp[axis]);
            let hp = (o + d * t) * VS_M;
            return vec4<f32>(thru * rfl_hit(hp + n * 0.01, n, cell / 4), 1.0);
        }
        if (m == 1u) {
            thru *= 0.85;
        }
    }
    // coarse march from where the fine one stopped
    let oc = (o + d * t) / 4.0;
    var cc = vec3<i32>(floor(oc));
    var tm = (select(vec3<f32>(cc) - oc, vec3<f32>(cc) + 1.0 - oc, d > vec3<f32>(0.0))) * sign(d) * inv;
    tm = select(vec3<f32>(1e30), max(tm, vec3<f32>(0.0)), d != vec3<f32>(0.0));
    var acc = vec3<f32>(0.0);
    var tc = 0.0;
    for (var k = 0; k < 64; k++) {
        var axis = 0;
        if (tm.x < tm.y && tm.x < tm.z) {
            tc = tm.x;
            cc.x += stp.x;
            tm.x += inv.x;
        } else if (tm.y < tm.z) {
            tc = tm.y;
            cc.y += stp.y;
            tm.y += inv.y;
            axis = 1;
        } else {
            tc = tm.z;
            cc.z += stp.z;
            tm.z += inv.z;
            axis = 2;
        }
        if (any(cc < vec3<i32>(0)) || any(cc >= vec3<i32>(GI_DIM))) {
            break;
        }
        let ocv = textureLoad(r_occ, cc, 0);
        let em = textureLoad(r_emi, cc, 0);
        thru *= 1.0 - 0.22 * em.a;
        let p32 = u32(ocv.a);
        let cv = f32((p32 >> (5u * u32(axis))) & 31u) / 16.0;
        if (cv > 0.0) {
            var n = vec3<f32>(0.0);
            n[axis] = -f32(stp[axis]);
            let hp = (oc + d * tc) * GI_CELL;
            acc += thru * cv * rfl_hit(hp + n * 0.02, n, cc);
            thru *= 1.0 - cv;
            if (thru < 0.03) {
                return vec4<f32>(acc, 1.0);
            }
        }
    }
    if (big_world()) {
        return vec4<f32>(acc + thru * outdoor_env(d), 1.0);
    }
    return vec4<f32>(acc + thru * g.fog.rgb, 1.0);
}

/// How much of light `i` reaches `p` (a surface with normal `n`, or a point in a volume with n = 0): its shadow grid,
/// read one grid cell off the surface so the filter never reaches behind it (no light through walls).
fn light_vis(i: u32, p: vec3<f32>, n: vec3<f32>) -> f32 {
    let s = lsh[i];
    if (s.lo.w < 0.0) {
        return 1.0;
    }
    let cell = s.size.xyz / 64.0;
    let q = p + n * cell * 1.05;
    var uvw = (q - s.lo.xyz) / s.size.xyz;
    if (any(uvw < vec3<f32>(0.0)) || any(uvw > vec3<f32>(1.0))) {
        return 0.0;
    }
    uvw = clamp(uvw, vec3<f32>(0.5 / 64.0), vec3<f32>(1.0 - 0.5 / 64.0));
    uvw.z = (uvw.z + s.lo.w) / f32(LSH_SLOTS);
    return textureSampleLevel(lsh_tex, gi_smp, uvw, 0.0).r;
}

/// Diffuse and specular from the dynamic lights at a point.
fn dyn_lights(n: vec3<f32>, v: vec3<f32>, wpos: vec3<f32>, shin: f32) -> array<vec3<f32>, 2> {
    var dif = vec3<f32>(0.0);
    var spec = vec3<f32>(0.0);
    let count = u32(g.misc.x);
    for (var i = 0u; i < count; i++) {
        // (out of reach is told from the position alone: copying every lamp's row for every pixel cost 2 ms)
        let lp = lights[i].p;
        let lv = lp.xyz - wpos;
        let d2 = dot(lv, lv);
        if (d2 >= lp.w * lp.w) {
            continue;
        }
        let l = lights[i];
        let d = sqrt(d2);
        let ld = lv / max(d, 1e-4);
        var a = clamp(1.0 - d / l.p.w, 0.0, 1.0);
        a = a * a;
        if (l.c.w > 0.0) {
            a *= smoothstep(l.c.w, mix(l.c.w, 1.0, 0.35), dot(-ld, l.d.xyz));
        }
        if (a < 0.001) {
            continue;
        }
        a *= light_vis(i, wpos, n);
        var ndl = max(dot(n, ld), 0.0);
        if (l.d.w > 0.0) {
            // area light: Lambert emitter, and a panel this wide does not pinpoint its light up close
            a *= max(dot(-ld, l.d.xyz), 0.0) * 1.6;
            ndl = mix(ndl, max(dot(n, ld) * 0.5 + 0.5, 0.0), clamp(l.d.w / max(d, 0.05) * 0.5, 0.0, 0.7));
        }
        dif += l.c.rgb * a * ndl;
        let h = normalize(ld + v);
        spec += l.c.rgb * a * ndl * pow(max(dot(n, h), 0.0), shin);
    }
    return array<vec3<f32>, 2>(dif, spec);
}

/// Plain diffuse lighting (decals, glass, effects): GI ambient + shadowed sun + dynamic lights.
fn lambert(n: vec3<f32>, albedo: vec3<f32>, wpos: vec3<f32>, shadows: bool) -> vec3<f32> {
    var light = gi_irr(wpos, n);
    let ndl = max(dot(n, g.sun_dir.xyz), 0.0);
    var sh = 1.0;
    if (ndl > 0.0 && shadows && g.sun_dir.w > 0.5) {
        sh = shadow(wpos, n);
    }
    light += ndl * sh * sun_c() * g.misc.w;
    let v = normalize(g.cam_pos.xyz - wpos);
    light += dyn_lights(n, v, wpos, 8.0)[0];
    return albedo * light;
}

// ---------------- windows of buildings (far meshes draw glass opaque; near panes share the reflection) ----------------
const WINROOM: vec3<f32> = vec3<f32>(4.0, 3.2, 5.5);   // a room behind the glass: width, storey, depth (m)
const PANE_F0: f32 = 0.26;                          // coated window glass

/// What a window outdoors mirrors along `r`: the sky, a hazy skyline standing in for the town, the ground.
fn outdoor_env(r: vec3<f32>) -> vec3<f32> {
    let flat_r = normalize(vec3<f32>(r.x, max(r.y, 0.02), r.z));
    let sky = sky_haze(flat_r);
    let az = atan2(r.z, r.x + select(0.0, 1e-4, abs(r.x) < 1e-4)) * 9.0;
    let k = i32(floor(az));
    let top = 0.04 + 0.30 * hash3i(vec3<i32>(k, 3, 7)) * hash3i(vec3<i32>(k, 11, 2));
    let town = sky * 0.45 + sky_amb() * 0.08;
    let c = mix(town, sky, smoothstep(top - 0.015, top + 0.015, r.y));
    return mix((ground_amb() + sun_c() * max(g.sun_dir.y, 0.0) * 0.6) * 0.42, c, smoothstep(-0.12, 0.0, r.y));
}

/// The room seen through a window at `p` along `d` (a box worked out per pixel, no geometry): walls, floor, ceiling
/// with a lamp, a blind at some height; lit from the window by day, some by their lamps after dark.
fn room_view(p: vec3<f32>, d: vec3<f32>, n: vec3<f32>, px: f32) -> vec3<f32> {
    let side = abs(n.x) > abs(n.z);
    let q = vec2<f32>(select(p.x, p.z, side), p.y);
    let dir = vec3<f32>(select(d.x, d.z, side), d.y, max(-dot(d, n), 0.02));
    let cell = floor(q / WINROOM.xy);
    let f = q - cell * WINROOM.xy;
    let face = i32(floor(select(p.z, p.x, side) / 3.0));
    let id = vec3<i32>(i32(cell.x), i32(cell.y), face);
    let h1 = hash3i(id);
    let h2_ = hash3i(id + vec3<i32>(17, 5, 29));
    // offices keep some lamps on by day; at night about half the rooms are lit
    let night = 1.0 - clamp(g.wsun.w, 0.0, 1.0);
    let on = select(0.0, 1.0, h2_ < mix(0.30, 0.36, night));
    let warm = mix(vec3<f32>(1.0, 0.80, 0.55), vec3<f32>(0.85, 0.94, 1.0), step(0.55, h1));
    // too small to make out: the average room
    let mean = vec3<f32>(0.42, 0.40, 0.38) * (sky_amb() * 0.32 + warm * on * mix(0.10, 1.9, night));
    if (px >= 0.6) {
        return mean;
    }
    let far = select(vec2<f32>(0.0), WINROOM.xy, dir.xy > vec2<f32>(0.0));
    let t3 = vec3<f32>((far - f) / select(dir.xy, vec2<f32>(1e-4), abs(dir.xy) < vec2<f32>(1e-4)), WINROOM.z / dir.z);
    let t = min(t3.x, min(t3.y, t3.z));
    let wall = mix(vec3<f32>(0.62, 0.58, 0.52), vec3<f32>(0.44, 0.50, 0.56), h1);
    var alb = wall;
    var lamp = 0.0;
    if (t == t3.y) {
        alb = select(vec3<f32>(0.26, 0.22, 0.19), vec3<f32>(0.72), dir.y > 0.0);
        let hx = f.x + dir.x * t;
        let hz = dir.z * t;
        lamp = select(0.0, 1.0, dir.y > 0.0 && abs(hx - WINROOM.x * 0.5) < 0.8 && fract(hz * 0.5) < 0.35);
    } else if (t == t3.z) {
        // furniture against the back wall
        let hy = f.y + dir.y * t;
        let hx = f.x + dir.x * t;
        alb = select(wall, wall * 0.35, hy < 0.6 + 1.5 * hash3i(id + vec3<i32>(i32(floor(hx * 1.3)), 2, 2)));
    }
    let z = dir.z * t;
    let day = (sky_amb() * 0.75 + sun_c() * 0.12) * exp(-z * 0.42);
    var c = alb * (day + warm * on * mix(0.16, 1.7, night)) + warm * lamp * on * mix(1.2, 2.4, night);
    // blinds
    let drop = WINROOM.y * (1.0 - 0.75 * max(h1 * 1.6 - 0.75, 0.0));
    if (f.y > drop) {
        c = vec3<f32>(0.62, 0.61, 0.58) * (sky_amb() * 0.8 + warm * on * night * 1.1) * (0.85 + 0.15 * step(0.5, fract(f.y * 9.0)));
    }
    return mix(c, mean, smoothstep(0.12, 0.6, px));
}

/// Glass drawn opaque (far meshes and stand-ins): the sky and town mirrored over the room behind.
fn far_window(n: vec3<f32>, base: vec3<f32>, ao: f32, p: vec3<f32>) -> vec3<f32> {
    let dv = p - g.cam_pos.xyz;
    let dist = max(length(dv), 1e-3);
    let d = dv / dist;
    let px = dist * 2.0 / max(g.proj.y * g.proj.w, 1.0);
    // panes sit a touch out of true, so each mirrors its own bit of sky
    let pane = vec3<i32>(floor(p / vec3<f32>(2.0, 3.2, 2.0) - n * 0.01));
    let w = (vec3<f32>(hash3i(pane), hash3i(pane + vec3<i32>(5, 9, 1)), hash3i(pane + vec3<i32>(3, 1, 8))) - 0.5) * 0.035;
    let nn = normalize(n + w * (1.0 - smoothstep(0.3, 1.2, px)));
    let ndv = max(dot(nn, -d), 0.0);
    let fres = PANE_F0 + (1.0 - PANE_F0) * pow(clamp(1.0 - ndv, 0.0, 1.0), 5.0);
    let r = reflect(d, nn);
    var c = mix(vec3<f32>(1.0), base, 0.55) * 0.8 * (1.0 - fres);
    if (abs(n.y) < 0.5) {
        c *= room_view(p, d, n, px);
    } else {
        c *= sky_amb() * 0.25;
    }
    c += outdoor_env(r) * fres * mix(ao, 1.0, 0.4);
    let ndl = dot(nn, g.sun_dir.xyz);
    if (ndl > 0.0) {
        let s = pow(max(dot(r, g.sun_dir.xyz), 0.0), 900.0);
        if (s > 0.003) {
            c += sun_c() * s * 7.0 * shadow(p, n);
        }
    }
    if (shell_frag && abs(n.y) < 0.5) {
        // a stand-in is one flat sheet: its floors and mullions
        let u = select(p.x, p.z, abs(n.x) > abs(n.z));
        let ew = max(px, 0.02);
        let fy = abs(fract(p.y / WINROOM.y) - 0.5) * WINROOM.y;
        let fu = abs(fract(u / 2.0) - 0.5) * 2.0;
        let k = max(smoothstep(1.35 - ew, 1.35 + ew, fy), smoothstep(0.92 - ew, 0.92 + ew, fu));
        let frame = vec3<f32>(0.13, 0.14, 0.16) * (gi_irr(p, n) * ao + sun_c() * max(dot(n, g.sun_dir.xyz), 0.0));
        c = mix(c, frame, mix(k, 0.22, smoothstep(1.0, 3.0, px)));
    }
    return c;
}

/// Size of a pixel (m) on what is seen at `p`.
fn view_px(p: vec3<f32>) -> f32 {
    return distance(g.cam_pos.xyz, p) * 2.0 / max(g.proj.y * g.proj.w, 1.0);
}

/// Paving: slabs in running bond, each its own tone, dark joints between; filtered by the pixel's size.
fn slabs(p: vec3<f32>, n: vec3<f32>, px: f32) -> f32 {
    let k = (1.0 - smoothstep(0.08, 0.5, px)) * smoothstep(0.5, 0.8, n.y);
    if (k <= 0.0) {
        return 1.0;
    }
    let row = floor(p.z / 0.6);
    let u = p.x / 0.9 + fract(row * 0.5);
    let e = min(abs(fract(p.z / 0.6 + 0.5) - 0.5) * 0.6, abs(fract(u + 0.5) - 0.5) * 0.9);
    let w = max(px, 0.006);
    // (the joint is 12 mm: a wider pixel sees that much less of it)
    let joint = (1.0 - smoothstep(0.006, 0.006 + w, e)) * min(0.012 / w, 1.0);
    let tone = (hash3i(vec3<i32>(i32(floor(u)), i32(row), 5)) - 0.5) * 0.16;
    return 1.0 + k * (tone - 0.45 * joint);
}

/// Full surface shading from material row `id`: grain and veins on the albedo, metal/dielectric split, GI ambient
/// and reflections, sun and dynamic lights with Blinn-Phong highlights, glow. `ao` scales the ambient terms.
fn surface(n0: vec3<f32>, base: vec3<f32>, ao: f32, wpos: vec3<f32>, id: u32, shadows: bool) -> vec3<f32> {
    let s = mats[id];
    if (s.c.w < -0.5 && far_frag) {
        return far_window(n0, base, ao, wpos);
    }
    var rough = s.a.x;
    let metal = s.a.y;
    var alb = base;
    var n = n0;
    // metal finish: wear (patches of different roughness, scratches, pits, a slightly wavy surface that breaks up
    // reflections) and rolling / grinding streaks along the face
    // (each kind of detail fades out before a pixel outgrows it and is not worked out past that: far off it only
    // cost time and shimmered)
    let px = view_px(wpos);
    let scuff = s.d.w * (1.0 - smoothstep(0.03, 0.12, px));
    let brush = s.c.z * (1.0 - smoothstep(0.008, 0.035, px));
    if (scuff > 0.0 || brush > 0.0) {
        let p = wpos * 7.0;
        if (scuff > 0.0) {
            let pch = vnoise3(p * 0.6) * 0.65 + vnoise3(p * 1.7) * 0.35;
            rough = rough + scuff * (pch - 0.45) * 0.5;
            alb *= 1.0 - scuff * (pch - 0.45) * 0.35;
            // scratches: thin lines in two wandering directions, only where the patch noise lets them
            let w = vnoise3(p * 0.9) * 3.0;
            let l1 = abs(fract(dot(wpos, vec3<f32>(41.0, 13.0, 29.0)) + w) - 0.5);
            let l2 = abs(fract(dot(wpos, vec3<f32>(-17.0, 37.0, 23.0)) + w * 1.3) - 0.5);
            let mask = smoothstep(0.55, 0.8, vnoise3(p * 1.3 + 5.0));
            let sc = (1.0 - smoothstep(0.0, 0.035, min(l1, l2))) * mask * scuff;
            rough = mix(rough, rough + 0.25, sc);
            alb *= 1.0 + sc * 0.25;
            // pits
            let pit = step(0.93, vh3(floor(wpos / VS_M * 8.0 + n * 0.01)));
            alb *= 1.0 - pit * scuff * 0.35;
            let dn = vec3<f32>(vnoise3(p * 2.0), vnoise3(p * 2.0 + 17.0), vnoise3(p * 2.0 + 31.0)) - 0.5;
            n = normalize(n + (dn - n * dot(dn, n)) * scuff * 0.12);
        }
        if (brush > 0.0) {
            // streaks run along a horizontal direction in the face (rolling direction)
            var t = normalize(cross(n0, vec3<f32>(0.0, 1.0, 0.0)));
            if (abs(n0.y) > 0.7) {
                t = vec3<f32>(1.0, 0.0, 0.0);
            }
            let b = cross(n0, t);
            let u = dot(wpos, b);
            let along = dot(wpos, t);
            let st = vnoise3(vec3<f32>(u * 90.0, along * 1.2, 0.0)) * 0.6 + vnoise3(vec3<f32>(u * 23.0, along * 0.4, 3.0)) * 0.4;
            alb *= 1.0 + brush * (st - 0.5) * 0.3;
            rough = rough + brush * (st - 0.5) * 0.25;
        }
        rough = clamp(rough, 0.04, 0.95);
    }
    // sub-voxel grain (texels locked to the voxel grid) and veins wandering through the volume
    if (s.c.w > 0.5) {
        alb = ground_albedo(alb, wpos, n0, s.a.w, s.c.y);
        // gentle ground is a stair of 5 cm steps: light it by its lie, not by each step (dark furrows on every meadow)
        n = normalize(n + vec3<f32>(0.0, 3.0, 0.0) * smoothstep(0.55, 0.9, n0.y));
        if (s.c.w > 1.5) {
            alb *= slabs(wpos, n0, px);
        }
    } else {
        // voxel tones, joints and speckle melt into the material's mean colour as a pixel grows past them: kept, they
        // shimmer in every street. (Soot and deep cracks are far off the mean: they stay.)
        if (s.e.r + s.e.g + s.e.b > 0.0) {
            let lum = vec3<f32>(0.3, 0.6, 0.1);
            let q = dot(alb, lum) / max(dot(s.e.rgb, lum), 0.02);
            let own = smoothstep(0.42, 0.6, q) * (1.0 - smoothstep(1.7, 2.1, q));
            alb = mix(alb, s.e.rgb, max(s.e.w, smoothstep(VS_M * 0.5, VS_M * 2.5, px)) * own);
        }
        if (s.a.w > 0.0) {
            let k = 1.0 - smoothstep(0.35, 1.2, px / VS_M * s.c.y);
            if (k > 0.0) {
                let gp = vec3<i32>(floor(wpos / VS_M * s.c.y + n0 * 0.01));
                alb *= 1.0 + s.a.w * k * (hash3i(gp) - 0.5) * 1.4;
            }
        }
        if (metal < 0.5 && rough > 0.6 && s.e.r + s.e.g + s.e.b > 0.0) {
            // hand-sized stains, and a surface that is not quite flat: light catches it close up
            let ks = 1.0 - smoothstep(0.06, 0.25, px);
            if (ks > 0.0) {
                alb *= 1.0 + (vnoise3(wpos * 1.9) * 0.6 + vnoise3(wpos * 5.3 + 3.7) * 0.4 - 0.5) * 0.2 * ks;
            }
            let kr = (1.0 - smoothstep(0.004, 0.02, px)) * (rough - 0.6) * 0.45;
            if (kr > 0.0) {
                let q = wpos * 23.7;
                let q2 = wpos * 9.0;
                let dn = vec3<f32>(vnoise3(q), vnoise3(q + 17.0), vnoise3(q + 31.0)) + vec3<f32>(vnoise3(q2), vnoise3(q2 + 11.0), vnoise3(q2 + 23.0)) - 1.0;
                n = normalize(n + (dn - n * dot(dn, n)) * kr);
            }
        }
    }
    if (s.b.w > 0.0) {
        let q = wpos * s.c.x;
        let w = vnoise3(q * 0.7) * 2.0 + vnoise3(q * 1.9) * 0.6;
        let band = abs(sin(dot(q, vec3<f32>(0.6, 0.35, 0.8)) + w * 3.0));
        let k = (1.0 - smoothstep(0.0, 0.12, band)) * (0.55 + 0.45 * vnoise3(q * 3.1));
        alb = mix(alb, s.b.rgb, k * s.b.w);
    }
    // walls outdoors weather: broad blotches, and rain streaks down upright faces
    if (big_world() && s.c.w < 0.5 && metal < 0.5 && (far_frag || baked_frag)) {
        let up = abs(n0.y);
        let kb = 1.0 - smoothstep(0.5, 1.5, px);
        var k = 0.0;
        if (kb > 0.0) {
            k = (vnoise3(wpos * vec3<f32>(0.33, 0.21, 0.33)) - 0.5) * 0.24 * kb;
        }
        let dd = distance(g.cam_pos.xyz, wpos);
        if (up < 0.5 && dd < 160.0) {
            k += (vnoise3(wpos * vec3<f32>(2.6, 0.16, 2.6)) - 0.5) * 0.22 * (1.0 - smoothstep(90.0, 160.0, dd));
        }
        alb *= 1.0 + k;
    }
    // weather on open ground (terrain voxels, far terrain and far buildings): wet darkens and glosses it, snow
    // settles on what faces up
    // (the traced mirror image goes by the material's own roughness: wet ground glosses with the blurred sky and
    // probes only; tracing every wet field fragment, far terrain included, flickered and showed the voxel grid's
    // edges as dark blocks)
    let rough_trace = rough;
    if (g.fog_far.w > 100.0 && (s.c.w > 0.5 || far_frag) && (g.wx.x > 0.0 || g.wx.y > 0.0)) {
        let k_up = smoothstep(0.5, 0.85, n0.y);
        let wn = vnoise3(wpos * 0.6);
        let snow = clamp(g.wx.y * 1.6 - wn * 0.6, 0.0, 1.0) * k_up;
        let wet = g.wx.x * mix(0.6, 1.0, k_up);
        alb = mix(alb * (1.0 - 0.45 * wet), vec3<f32>(0.86, 0.88, 0.92), snow);
        rough = mix(mix(rough, 0.12, wet * 0.85), 0.75, snow);
        n = normalize(mix(n, vec3<f32>(0.0, 1.0, 0.0), snow * 0.8));
    }
    let v = normalize(g.cam_pos.xyz - wpos);
    let ndv = max(dot(n, v), 0.0);
    let f0 = mix(vec3<f32>(0.04), alb, metal);
    let fres = f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - ndv, 0.0, 1.0), 5.0);
    let gloss = (1.0 - rough) * (1.0 - rough);
    let shin = exp2(1.0 + 11.0 * (1.0 - rough));
    let norm_k = (shin + 8.0) / 25.0;
    let dif_alb = alb * (1.0 - metal);
    // ambient: GI, plus its reflection for glossy surfaces
    let amb = gi_irr(wpos, n) * ao;
    var c = dif_alb * amb;
    let r = reflect(-v, n);
    // environment reflection: rough surfaces see the blurred light around them (probes), smooth ones a traced
    // mirror image; the split goes by roughness, the strength by Fresnel (metals reflect in their own colour)
    let env_rough = gi_irr(wpos, normalize(mix(r, n, rough * rough)));
    var env = env_rough;
    if (baked_frag) {
        // the open-sky light, shut out as much as the baked sky visibility says
        env = env * ao;
    }
    // wet open ground mirrors the sky (blurred), not the GI probes: their cell edges showed as dark blocks at
    // grazing angles, worst on fresh probes after a window move
    let wet_k = clamp((rough_trace - rough) / 0.5, 0.0, 1.0);
    if (wet_k > 0.0) {
        env = mix(env, sky_haze(normalize(vec3<f32>(r.x, max(r.y, 0.03), r.z))) * mix(ao, 1.0, 0.5), wet_k);
    }
    let q = g.fog_far.y;
    let sharp = 1.0 - smoothstep(0.12, 0.62, max(rough, rough_trace));
    // (rough surfaces lose most of the grazing boost: their micro-facets shadow it)
    let fres_r = f0 + (max(vec3<f32>(1.0 - rough), f0) - f0) * pow(clamp(1.0 - ndv, 0.0, 1.0), 5.0) * (1.0 - rough);
    let wgt = max(fres_r.r, max(fres_r.g, fres_r.b));
    if (q > 0.5 && sharp > 0.01 && wgt > 0.03 && shadows) {
        // (the grids to march through lie round the player: outside them there is only sky and town to mirror)
        let gp = wpos - g.origin.xyz;
        if (big_world() && (any(gp < vec3<f32>(0.0)) || any(gp > GI_DIM * GI_CELL))) {
            env = mix(env_rough, outdoor_env(r) * mix(ao, 1.0, 0.4), sharp);
        } else {
            env = mix(env_rough, reflect_trace(wpos + n * 0.02, r, select(16, 48, q > 1.5)).rgb, sharp);
        }
    }
    c += env * fres_r * mix(ao, 1.0, 0.5);
    // sun
    let ndl = max(dot(n, g.sun_dir.xyz), 0.0);
    if (ndl > 0.0) {
        var sh = 1.0;
        if (shadows && g.sun_dir.w > 0.5) {
            sh = shadow(wpos, n);
        }
        let h = normalize(g.sun_dir.xyz + v);
        c += sun_c() * g.misc.w * sh * ndl * (dif_alb + fres * pow(max(dot(n, h), 0.0), shin) * norm_k * gloss);
    }
    let dl = dyn_lights(n, v, wpos, shin);
    c += dl[0] * dif_alb + dl[1] * fres * norm_k * gloss;
    return c + alb * s.a.z;
}

@fragment
fn fs_main(i: VOut) -> @location(0) vec4<f32> {
    // far heightfield: once the ground tiles cover the land, only its water (surf 0) is drawn
    if (abs(i.emis.w - FAR_LAND) < 0.015) {
        if (g.origin.w > 1.5 && i.surf > 0u) {
            discard;
        }
        if (far_hidden(i.wpos)) {
            discard;
        }
        far_frag = true;
    }
    var em = i.emis.rgb;
    if (abs(i.emis.w - WORLD_FLAG) < 0.009 && g.fog_far.w > 100.0) {
        baked_frag = true;
        // near store chunks hand over to and from the far mesh with the same dither as the far levels
        let f = em.x;
        em = vec3<f32>(0.0);
        if (f != 0.0) {
            let h = fract(52.9829189 * fract(dot(floor(i.clip.xy), vec2<f32>(0.06711056, 0.00583715))));
            if ((f > 0.0 && h >= f) || (f < 0.0 && h < -f)) {
                discard;
            }
        }
    }
    if (abs(i.emis.w - FAR_FLAG) < 0.02) {
        baked_frag = true;
        if (far_hidden(i.wpos)) {
            discard;
        }
        far_frag = true;
        // level cross-fade: emis.x = t fading in, -t fading out; both halves of one dither pattern
        let f = em.x;
        shell_frag = em.y > 0.5;
        em = vec3<f32>(0.0);
        if (f != 0.0) {
            let h = fract(52.9829189 * fract(dot(floor(i.clip.xy), vec2<f32>(0.06711056, 0.00583715))));
            if ((f > 0.0 && h >= f) || (f < 0.0 && h < -f)) {
                discard;
            }
        }
    }
    let n = normalize(i.nrm);
    let c = surface(n, i.col.rgb, i.col.a, i.wpos, i.surf, i.emis.w < 0.14) + em;
    return vec4<f32>(fog_mix(c, i.wpos), 1.0);
}

// unlit additive: instance alpha scales the colour
@fragment
fn fs_add(i: VOut) -> @location(0) vec4<f32> {
    return vec4<f32>(i.col.rgb * i.col.a, 1.0);
}

// unlit alpha-blended overlay (grab tether and dot)
@fragment
fn fs_flat(i: VOut) -> @location(0) vec4<f32> {
    return i.col;
}

// ---------------- sprites ----------------
struct SIn {
    @location(0) corner: vec3<f32>,
    @location(3) center: vec4<f32>,   // xyz, w = diameter (metres)
    @location(4) col: vec4<f32>,
};
struct SOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) col: vec4<f32>,
};

@vertex
fn vs_sprite(v: SIn) -> SOut {
    var o: SOut;
    let h = v.center.w * 0.5;
    let wp = v.center.xyz + g.cam_right.xyz * (v.corner.x * h) + g.cam_up.xyz * (v.corner.y * h);
    o.clip = g.view_proj * vec4<f32>(wp, 1.0);
    o.uv = v.corner.xy;
    o.col = v.col;
    return o;
}

// ---------------- smoke puffs (rocket trails, far blast clouds) ----------------
struct POut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) col: vec4<f32>,
    @location(2) wpos: vec3<f32>,
    @location(3) seed: f32,
};

@vertex
fn vs_puff(v: SIn) -> POut {
    var o: POut;
    let h = v.center.w * 0.5;
    let wp = v.center.xyz + g.cam_right.xyz * (v.corner.x * h) + g.cam_up.xyz * (v.corner.y * h);
    o.clip = g.view_proj * vec4<f32>(wp, 1.0);
    o.uv = v.corner.xy;
    o.col = v.col;
    o.wpos = wp;
    o.seed = dh21(floor(v.center.xz * 7.0) + vec2<f32>(v.center.y * 3.1, 0.0));
    return o;
}

// A soft, lumpy ball of smoke, lit as a sphere by sun and sky, then given the same aerial perspective as the land.
@fragment
fn fs_puff(i: POut) -> @location(0) vec4<f32> {
    let s = vec2<f32>(i.seed * 37.0, i.seed * 11.0);
    let r = length(i.uv) * (0.85 + 0.3 * dnoise(i.uv * 2.2 + s));
    if (r >= 1.0) {
        discard;
    }
    if (i.col.r > 1.5) {
        // a flare (`feedback.rs`): r = 2 + heat, g = hue; boiling fire that cools from the rim in and ends as smoke
        let heat = clamp(i.col.r - 2.0, 0.0, 1.0);
        let boil = dnoise(i.uv * 2.6 + s) * 0.55 + dnoise(i.uv * 6.5 + s.yx) * 0.3 + dnoise(i.uv * 15.0 + s) * 0.15;
        let t = clamp(heat * 1.5 * (1.15 - 0.75 * r) * (0.45 + 1.1 * boil), 0.0, 1.0);
        let fire = mix(mix(vec3<f32>(0.5, 0.05, 0.01), vec3<f32>(3.6, 1.05, 0.14), smoothstep(0.1, 0.5, t)), vec3<f32>(9.0, 6.4, 3.0), smoothstep(0.5, 1.0, t));
        let arc = mix(vec3<f32>(0.4, 0.8, 2.6), vec3<f32>(5.0, 7.0, 10.0), smoothstep(0.2, 0.8, t));
        let soot = vec3<f32>(0.11, 0.1, 0.095) * (sky_amb() + sun_c() * 0.4) * (0.7 + 0.6 * boil);
        let c = mix(mix(soot, fire, smoothstep(0.14, 0.36, t)), arc, i.col.g);
        let edge = 1.0 - smoothstep(0.45, 1.0, r + (0.5 - boil) * 0.55);
        return vec4<f32>(fog_mix(c, i.wpos), clamp(i.col.a * edge, 0.0, 1.0));
    }
    let wet = smoothstep(0.76, 0.86, i.col.b);
    var dens = (1.0 - smoothstep(0.25, 1.0, r)) * (0.75 + 0.25 * dnoise(i.uv * 5.0 + s.yx));
    // (water dust hangs in wisps with holes in it, not in balls)
    let wisp = dnoise(i.uv * 3.1 + s) * 0.6 + dnoise(i.uv * 8.0 + s.yx) * 0.4;
    dens *= mix(1.0, smoothstep(0.25, 0.75, wisp + 0.35 * (1.0 - r)), wet * 0.85);
    let z = sqrt(max(1.0 - r * r, 0.0));
    let n = normalize(g.cam_right.xyz * i.uv.x + g.cam_up.xyz * i.uv.y - g.cam_fwd.xyz * z);
    // (thrown water is white from every side: light goes through it and comes out scattered)
    let sun = mix(0.55 + 0.45 * dot(n, g.sun_dir.xyz), 1.05 + 0.2 * dot(n, g.sun_dir.xyz), wet);
    let sky = mix(ground_amb(), sky_amb(), 0.5 + 0.5 * n.y) * (1.0 + 0.35 * wet);
    let lit = i.col.rgb * (sky * 0.95 + sun_c() * 0.75 * sun);
    let c = fog_mix(lit, i.wpos);
    return vec4<f32>(c, clamp(i.col.a * dens, 0.0, 1.0));
}

// ---------------- near flames (fire.rs `flame_spots`) ----------------
// One card per burning patch near the camera, standing on the burning face and turned to the camera about the
// vertical, or, on a wall, lying along the wall just off it (a camera-turned card cut through the wall at a slant:
// hard lines up close). Instance: centre = base (xyz), height (w); col = width, wall facing angle (-1000: turn to
// the camera), strength, distance fade. The shape is all
// noise rising through the card (no sim): licking tongues, a blue-white root, yellow core, orange-red tips.
struct FlOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) col: vec4<f32>,
    @location(2) seed: vec2<f32>,
};

@vertex
fn vs_flame(v: SIn) -> FlOut {
    var o: FlOut;
    let base = v.center.xyz;
    let h = v.center.w;
    let to_cam = g.cam_pos.xyz - base;
    var right = vec3<f32>(-to_cam.z, 0.0, to_cam.x);
    let rl = length(right);
    right = select(g.cam_right.xyz, right / max(rl, 1e-4), rl > 1e-3);
    var back = normalize(vec3<f32>(to_cam.x, 0.0, to_cam.z) + vec3<f32>(1e-4, 0.0, 0.0));
    var off = 0.06 * h;
    var k = 1.0;
    if (v.col.y > -100.0) {
        // on a wall: along it, 4 cm out; seen edge-on it fades rather than showing as a line
        back = vec3<f32>(cos(v.col.y), 0.0, sin(v.col.y));
        right = vec3<f32>(-back.z, 0.0, back.x);
        off = 0.04;
        k = smoothstep(0.08, 0.4, abs(dot(back, normalize(to_cam))));
    }
    // the card starts a little below the face (the flame grows out of the surface, not off its edge); one turned to
    // the camera leans toward it so a flame on a floor seen from above still shows its height
    let y = (v.corner.y * 0.5 + 0.5);
    let wp = base + right * (v.corner.x * v.col.x) + vec3<f32>(0.0, (y * 1.1 - 0.1) * h, 0.0) + back * off;
    o.clip = g.view_proj * vec4<f32>(wp, 1.0);
    o.uv = vec2<f32>(v.corner.x, y * 1.1 - 0.1);
    o.col = vec4<f32>(v.col.xyz, v.col.w * k);
    o.seed = vec2<f32>(dh21(floor(base.xz * 13.0) + vec2<f32>(base.y * 7.0, 0.0)), dh21(floor(base.zx * 11.0) + vec2<f32>(3.0, base.y)));
    return o;
}

@fragment
fn fs_flame(i: FlOut) -> @location(0) vec4<f32> {
    let t = g.smoke_max.w;
    let y = max(i.uv.y, 0.0);
    let s = i.seed * 40.0;
    // rising noise: two octaves scrolling up at different rates, stretched tall
    let q = vec2<f32>(i.uv.x * 1.7 + s.x, y * 1.6 - t * 2.3 + s.y);
    let n1 = dnoise(q * vec2<f32>(2.0, 1.0));
    let n2 = dnoise(q * vec2<f32>(4.5, 2.2) + vec2<f32>(5.2, -t * 1.4));
    let n = n1 * 0.65 + n2 * 0.35;
    // sideways sway grows with height; the body narrows to a tip and is cut by the noise into tongues
    let sway = (dnoise(vec2<f32>(s.x + y * 0.8, t * 1.3)) - 0.5) * 0.7 * y;
    let x = abs(i.uv.x - sway);
    // (at most 0.85 of the card's half width, so no tongue is cut by the card's side)
    let body = (1.0 - y * 0.85) * (0.42 + 0.43 * n);
    let shape = smoothstep(body, body * 0.35, x) * smoothstep(0.95, 0.3, y + (1.0 - n) * 0.7);
    let root = smoothstep(-0.1, 0.06, i.uv.y);
    let a = shape * root * i.col.z * i.col.w;
    if (a <= 0.003) {
        discard;
    }
    // colour by how hot this point is: core and base hot, edges and tips cooler
    let heat = clamp(shape * (1.05 - y * 1.0), 0.0, 1.0);
    var c = mix(vec3<f32>(0.75, 0.12, 0.02), vec3<f32>(1.0, 0.42, 0.08), smoothstep(0.1, 0.5, heat));
    c = mix(c, vec3<f32>(1.0, 0.78, 0.4), smoothstep(0.55, 0.95, heat));
    // a thin blue root where the flame meets its fuel
    // (floors and tops only: on a wall the root sits on the flame below and whitens its tip)
    c = mix(c, vec3<f32>(0.35, 0.45, 1.0), smoothstep(0.12, 0.0, y) * 0.4 * (1.0 - x) * select(1.0, 0.0, i.col.y > -100.0));
    return vec4<f32>(c * a * 1.3, 0.0);
}

// ---------------- shadow ----------------
@vertex
fn vs_shadow(v: VIn) -> @builtin(position) vec4<f32> {
    let wp = v.m0 * v.pos.x + v.m1 * v.pos.y + v.m2 * v.pos.z + v.m3;
    return g.sun_vp * vec4<f32>(wp.xyz, 1.0);
}

// ---------------- blood decals ----------------
// Instance: matrix maps the unit quad onto the surface (x = stretch axis, z = normal), icol = unused,
// emis = (seed, age seconds, litres, -).
struct DecalOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) nrm: vec3<f32>,
    @location(1) wpos: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) data: vec4<f32>,
};

@vertex
fn vs_decal(v: VIn) -> DecalOut {
    var o: DecalOut;
    let wp = v.m0 * v.pos.x + v.m1 * v.pos.y + v.m2 * v.pos.z + v.m3;
    o.nrm = normalize(v.m2.xyz);
    o.wpos = wp.xyz;
    o.uv = v.pos.xy;
    o.data = v.emis;
    o.clip = g.view_proj * vec4<f32>(wp.xyz, 1.0);
    return o;
}

fn dh21(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.5453);
}
fn dnoise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = mix(dh21(i), dh21(i + vec2<f32>(1.0, 0.0)), u.x);
    let b = mix(dh21(i + vec2<f32>(0.0, 1.0)), dh21(i + vec2<f32>(1.0, 1.0)), u.x);
    return mix(a, b, u.y);
}

@fragment
fn fs_decal(i: DecalOut) -> @location(0) vec4<f32> {
    let seed = i.data.x;
    let r = length(i.uv);
    let a = atan2(i.uv.y, i.uv.x);
    let dir = vec2<f32>(cos(a), sin(a));
    let s = vec2<f32>(seed * 17.0, seed * 5.3);
    // ragged rim: the edge radius wanders with angle (broad lobes plus fine crenellation)
    let rim = 0.66 + 0.2 * dnoise(dir * 1.7 + s) + 0.1 * dnoise(dir * 6.0 + s.yx);
    var cover = smoothstep(rim + 0.03, rim - 0.03, r);
    // satellite droplets thrown past the rim
    for (var k = 0; k < 6; k++) {
        let fk = f32(k);
        let ang = dh21(vec2<f32>(seed, fk)) * 6.2832;
        let dist = 0.78 + 0.16 * dh21(vec2<f32>(fk, seed));
        let c = vec2<f32>(cos(ang), sin(ang)) * dist;
        let rr = 0.03 + 0.05 * dh21(vec2<f32>(seed + fk, 3.0));
        cover = max(cover, smoothstep(rr, rr * 0.55, length(i.uv - c)));
    }
    if (cover < 0.02) {
        discard;
    }
    // fresh blood is bright and wet, it dries to a dark brown; pooled centres are deeper
    let dry = clamp(i.data.y / 45.0, 0.0, 1.0);
    let depth = smoothstep(rim, rim * 0.3, r);
    var alb = mix(vec3<f32>(0.46, 0.025, 0.03), vec3<f32>(0.22, 0.045, 0.03), dry);
    alb = alb * (0.85 - 0.25 * depth) * (0.9 + 0.2 * dnoise(i.uv * 7.0 + s));
    let n = normalize(i.nrm);
    var c = lambert(n, alb, i.wpos, true);
    let vdir = normalize(g.cam_pos.xyz - i.wpos);
    let hv = normalize(vdir + g.sun_dir.xyz);
    c += vec3<f32>(0.4, 0.33, 0.33) * pow(max(dot(n, hv), 0.0), 70.0) * (1.0 - dry) * (0.4 + depth);
    return vec4<f32>(fog_mix(c, i.wpos), cover * 0.96);
}

