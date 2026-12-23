// Screen-space fluid rendering for every fluid's particles (appended to voxel.wgsl, shares its globals). Nothing
// here is per-fluid code: each pixel takes the look row (`fu.looks[k]`, uploaded from FLUIDS[k].look) of the nearest
// particle and is shaded by its numbers.
//   zres:    MSAA scene depth (sample 0) -> linear eye depth (R32F)
//   wdepth:  particles as sphere impostors -> nearest surface depth + look code (RG32F, own depth test)
//   wthick:  particles additively -> water thickness along the view ray (r) and foam (g)
//   blur:    separable bilateral blur of the surface depth (keeps edges; radius from the look), the texture mix
//            (only among pixels of the same fluid) and plain blur of thickness/foam
//   wcomp:   normals from the smoothed depth; refraction of the opaque scene, Beer-Lambert absorption, body colour
//            lit with wrapped diffuse, Fresnel reflection of the room/sky, sun specular with shadow, foam; writes depth.

@group(1) @binding(0) var t_a: texture_2d<f32>;
@group(1) @binding(1) var t_b: texture_2d<f32>;
@group(1) @binding(2) var t_c: texture_2d<f32>;
@group(1) @binding(3) var t_msd: texture_depth_multisampled_2d;
@group(1) @binding(4) var s_lin: sampler;

// One row per fluid kind (see FluidLook): a = colour A + refraction, b = colour B + smoothing radius (m),
// k = absorption per metre + f0, p = highlight sharpness, highlight strength, wrap, mirror,
// e = glow colour x strength (w = 1: the look code's mix carries the glow instead of a texture mix).
struct Look {
    a: vec4<f32>,
    b: vec4<f32>,
    k: vec4<f32>,
    p: vec4<f32>,
    e: vec4<f32>,
};
// The looks, then impact rings on liquid surfaces: (x, z, start time, radius of the hit); radius 0 = none.
struct FluidU {
    looks: array<Look, 16>,
    ripples: array<vec4<f32>, 16>,
    /// Craters with their own water (`cascade.rs` `rows`): middle, radius, floor; rise of the bowl, level; lip distances.
    pool_a: array<vec4<f32>, 24>,
    pool_b: array<vec4<f32>, 24>,
    lips: array<vec4<f32>, 768>,
};
@group(1) @binding(5) var<uniform> fu: FluidU;
// Look code = kind + 0.99 * texture mix.
fn code_kind(c: f32) -> u32 {
    return min(u32(max(c, 0.0) + 0.001), 15u);
}
fn code_mix(c: f32) -> f32 {
    return clamp(fract(c + 0.0005) / 0.99, 0.0, 1.0);
}

const NEAR: f32 = 0.02;
// reversed depth (`Renderer::view_proj`): NEAR / distance; the sky (0) reads as the far distance from the globals
fn lin_depth(z: f32) -> f32 {
    return min(NEAR / max(z, 1e-9), g.fog_far.w);
}
fn ndc_depth(l: f32) -> f32 {
    return NEAR / max(l, NEAR);
}

struct FOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> FOut {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    var o: FOut;
    o.clip = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}

@fragment
fn fs_zres(i: FOut) -> @location(0) vec4<f32> {
    let z = textureLoad(t_msd, vec2<i32>(i.clip.xy), 0);
    return vec4<f32>(lin_depth(z), 0.0, 0.0, 0.0);
}

// ---------------- particles ----------------
struct WOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) lin: f32,
    @location(2) r: f32,
    @location(3) foam: f32,
    @location(4) code: f32,
};

@vertex
fn vs_wsphere(v: SIn) -> WOut {
    var o: WOut;
    let r = v.center.w * 0.5;
    // pull the quad towards the camera by r so the sphere's front is never clipped by its own quad
    let c = v.center.xyz - g.cam_fwd.xyz * r;
    let wp = c + g.cam_right.xyz * (v.corner.x * r) + g.cam_up.xyz * (v.corner.y * r);
    o.clip = g.view_proj * vec4<f32>(wp, 1.0);
    o.uv = v.corner.xy;
    o.lin = dot(v.center.xyz - g.cam_pos.xyz, g.cam_fwd.xyz);
    o.r = r;
    // speed (m/s) -> foam: only really fast or splashing water whitens
    o.foam = clamp((v.col.r * 16.0 - 4.5) / 8.0, 0.0, 1.0) * 0.7 + v.col.g * 0.15;
    o.code = v.col.a;
    return o;
}

struct DOut {
    @location(0) c: vec4<f32>,
    @builtin(frag_depth) depth: f32,
};

@fragment
fn fs_wdepth(i: WOut) -> DOut {
    let d = dot(i.uv, i.uv);
    if (d > 1.0) {
        discard;
    }
    let lin = i.lin - sqrt(1.0 - d) * i.r;
    let scene = textureLoad(t_b, vec2<i32>(i.clip.xy), 0).r;
    if (lin > scene || lin < NEAR) {
        discard;
    }
    var o: DOut;
    o.c = vec4<f32>(lin, i.code, 0.0, 0.0);
    o.depth = ndc_depth(lin);
    return o;
}

@fragment
fn fs_wthick(i: WOut) -> @location(0) vec4<f32> {
    let d = dot(i.uv, i.uv);
    if (d > 1.0) {
        discard;
    }
    let nz = sqrt(1.0 - d);
    let scene = textureLoad(t_b, vec2<i32>(i.clip.xy), 0).r;
    let front = i.lin - nz * i.r;
    if (front > scene) {
        discard;
    }
    // chord through the sphere, clipped by the scene behind it; spheres overlap ~2x at rest spacing
    let back = min(i.lin + nz * i.r, scene);
    let t = max(back - front, 0.0) * 0.47;
    return vec4<f32>(t, i.foam * t * 6.0, 0.0, 0.0);
}

// ---------------- blur ----------------
fn blur_px(d0: f32, smooth_m: f32) -> f32 {
    // pixels covering `smooth_m` metres of surface at this depth
    let h = f32(textureDimensions(t_b).y);
    return clamp(smooth_m * g.proj.y * h * 0.5 / d0, 1.0, 32.0);
}

// One bilateral blur step along `dir`: depth (edge-preserving), texture mix (same fluid only), thickness/foam.
// `src` channels: r = depth, a = look code, gb = thickness/foam (the first pass reads them from two textures).
fn blur_dir(p: vec2<i32>, dir: vec2<i32>, first: bool) -> vec4<f32> {
    var d0: f32;
    var c0: f32;
    var dim: vec2<i32>;
    if (first) {
        let w = textureLoad(t_b, p, 0);
        d0 = w.r;
        c0 = w.g;
        dim = vec2<i32>(textureDimensions(t_b));
    } else {
        let w = textureLoad(t_c, p, 0);
        d0 = w.r;
        c0 = w.a;
        dim = vec2<i32>(textureDimensions(t_c));
    }
    let kind = code_kind(c0);
    let smooth_m = select(0.04, fu.looks[kind].b.w, d0 > 0.0);
    let rad = blur_px(max(d0, 0.05), smooth_m);
    let n = i32(ceil(rad));
    let s2 = 2.0 * (rad * 0.5) * (rad * 0.5);
    var dz = 0.0;
    var wz = 0.0;
    var mz = 0.0;
    var wm = 0.0;
    var th = vec2<f32>(0.0);
    var wt = 0.0;
    for (var k = -n; k <= n; k++) {
        let q = clamp(p + dir * k, vec2<i32>(0), dim - 1);
        var dq: f32;
        var cq: f32;
        var tq: vec2<f32>;
        if (first) {
            let w = textureLoad(t_b, q, 0);
            dq = w.r;
            cq = w.g;
            tq = textureLoad(t_a, q, 0).rg;
        } else {
            let w = textureLoad(t_c, q, 0);
            dq = w.r;
            cq = w.a;
            tq = w.gb;
        }
        let ws = exp(-f32(k * k) / s2);
        th += tq * ws;
        wt += ws;
        if (d0 > 0.0 && dq > 0.0) {
            let e = (dq - d0) / 0.05;
            let w = ws * exp(-e * e);
            dz += dq * w;
            wz += w;
            if (code_kind(cq) == kind) {
                mz += code_mix(cq) * w;
                wm += w;
            }
        }
    }
    let z = select(0.0, dz / max(wz, 1e-6), d0 > 0.0);
    let m = select(code_mix(c0), mz / max(wm, 1e-6), wm > 0.0);
    return vec4<f32>(z, th / wt, f32(kind) + 0.99 * m);
}

@fragment
fn fs_blur_h(i: FOut) -> @location(0) vec4<f32> {
    return blur_dir(vec2<i32>(i.clip.xy), vec2<i32>(1, 0), true);
}

@fragment
fn fs_blur_v(i: FOut) -> @location(0) vec4<f32> {
    return blur_dir(vec2<i32>(i.clip.xy), vec2<i32>(0, 1), false);
}

// ---------------- composite ----------------
// ---------------- liquid surfaces (columns, open water) ----------------
// A mesh of the surface in global metres (`crate::cols`): nrm carries foam, look code and depth to the bed. Waves
// move the depth written (so the composite's normals show them) and never the mesh; thickness is the distance
// through the liquid to the opaque scene behind it.
struct CIn {
    @location(0) pos: vec3<f32>,
    @location(1) dat: vec3<f32>,
    @location(2) col: vec4<f32>,
    @location(9) surf: f32,
};
struct CsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) wp: vec3<f32>,
    @location(1) foam: f32,
    @location(2) code: f32,
    @location(3) depth: f32,
    // flow velocity (m/s, x and z), shared per mesh corner (see `cols.rs`)
    @location(4) flow: vec2<f32>,
    /// Whose water: 0 a column sheet, -1 the lake, k + 1 crater k.
    @location(5) @interpolate(flat) own: f32,
};

/// The crater whose water stands at `p` (inside its lip; the lowest bowl where they cut into each other), or -1.
fn pool_over(p: vec2<f32>) -> i32 {
    var best = -1;
    var low = 1e9;
    for (var k = 0; k < 24; k++) {
        let a = fu.pool_a[k];
        if (a.z <= 0.0) {
            break;
        }
        let q = p - a.xy;
        let d = length(q);
        if (d > a.z * 1.12) {
            continue;
        }
        if (d > a.z * 0.5) {
            let u = fract(atan2(q.y, q.x) / 6.2831853) * 128.0;
            let i = u32(u) % 128u;
            let j = (i + 1u) % 128u;
            let base = u32(k) * 32u;
            let l = mix(fu.lips[base + i / 4u][i % 4u], fu.lips[base + j / 4u][j % 4u], fract(u));
            if (d > l) {
                continue;
            }
        }
        let bowl = a.w + fu.pool_b[k].x * d * d / (a.z * a.z);
        if (bowl < low) {
            low = bowl;
            best = k;
        }
    }
    return best;
}

/// Is this piece of a sheet not there? The lake ends at the craters' lips, a crater's water where another's begins, and a
/// column sheet where nothing holds it up: it is drawn a little past its edges and cut by what is really under it.
fn sheet_cut(i: CsOut, lin: f32, scene: f32) -> bool {
    if (i.own != 0.0) {
        return pool_over(i.wp.xz) != i32(round(i.own)) - 1 - select(0, -1, i.own < 0.0);
    }
    let rd = i.wp - g.cam_pos.xyz;
    let under = i.wp.y - (g.cam_pos.y + rd.y * scene / max(lin, 0.01));
    return under > i.depth * 1.5 + 0.45 + lin * 0.004;
}

// ---------------- falling water (`cols::falls_mesh`) ----------------
struct FallOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) wp: vec3<f32>,
    /// The lip it left (x, z) with the seconds since between them, how much of it is there.
    @location(1) lip: vec3<f32>,
    @location(2) cover: f32,
    /// The way out (x, z), glow, whiteness.
    @location(3) dat: vec4<f32>,
};

@vertex
fn vs_fall(v: CIn) -> FallOut {
    var o: FallOut;
    o.clip = g.view_proj * vec4<f32>(v.pos, 1.0);
    // (a hair nearer than the water it runs over, which has waves; depth is reversed)
    o.clip.z *= 1.004;
    o.wp = v.pos;
    o.lip = v.dat;
    o.cover = v.surf;
    o.dat = v.col;
    return o;
}

// One layer of the pattern in (place on the lip, moment it left it): it falls with the water and draws out as that speeds
// up. `fa`, `ft` = lumps a metre along the lip and a second; it fades to its mean where they are under a pixel.
fn fall_n(p: vec2<f32>, left: f32, fa: f32, ft: f32, fw: vec2<f32>) -> f32 {
    let n = vnoise3(vec3<f32>(p.x * fa, left * ft, p.y * fa));
    return mix(n, 0.5, smoothstep(0.35, 1.1, max(fw.x * fa, fw.y * ft)));
}

// Green water at the lip, tearing into white: lumps of foam first, strands and drops where little comes down.
@fragment
fn fs_fall(i: FallOut) -> @location(0) vec4<f32> {
    let left = i.lip.y - g.wx.w;
    let p = i.lip.xz;
    let fw = vec2<f32>(length(fwidth(p)), fwidth(i.lip.y));
    let px = length(fwidth(i.wp));
    // big billows wander across the fall, so no strand runs straight from top to bottom
    let sway = (vnoise3(vec3<f32>(p.x * 0.35, left * 0.9, p.y * 0.35)) - 0.5) * 1.6 * clamp(i.lip.y, 0.0, 1.5);
    let q = p + vec2<f32>(-i.dat.y, i.dat.x) * sway;
    let n0 = fall_n(q, left, 0.45, 1.1, fw);
    let n1 = fall_n(q + 3.7, left, 1.5, 2.6, fw);
    let n2 = fall_n(q + 7.1, left, 4.6, 5.5, fw);
    let n3 = fall_n(q + 1.3, left, 13.0, 10.0, fw);
    let n = n0 * 0.3 + n1 * 0.32 + n2 * 0.23 + n3 * 0.15;
    let cover = max(i.cover, 0.0);
    let body = smoothstep(0.55, 0.95, cover);
    let th = mix(0.7, 0.24, clamp(cover, 0.0, 1.0));
    let soft = mix(0.08, 0.17, i.dat.w) + min(px, 0.15);
    let torn = smoothstep(th - soft * 0.4, th + soft, n);
    var a = mix(torn, 1.0, body * (1.0 - 0.35 * i.dat.w * (1.0 - torn))) * smoothstep(0.0, 0.25, cover);
    // (drawing down toward the lip it only comes in over the lake)
    a = mix(a, smoothstep(0.1, 0.8, cover), smoothstep(0.05, -0.05, i.lip.y));
    if (a < 0.01) {
        discard;
    }
    // the sheet's own face, roughened by the pattern
    var face = normalize(cross(dpdx(i.wp), dpdy(i.wp)));
    let v = normalize(g.cam_pos.xyz - i.wp);
    face = select(face, -face, dot(face, v) < 0.0);
    let rough = vec3<f32>(n1 - 0.5, (n2 - 0.5) * 0.6, n3 - 0.5);
    let out = normalize(face + rough * 0.9);
    // light comes through a thin sheet from behind too
    let ndl = dot(out, g.sun_dir.xyz);
    var sh = 1.0;
    if (g.sun_dir.w > 0.5) {
        sh = mix(shadow(i.wp, face), 1.0, 0.25);
    }
    let sun = (0.35 + 0.65 * max(ndl, 0.0) + 0.2 * max(-ndl, 0.0)) * sh;
    let sky = mix(ground_amb(), sky_amb(), 0.5 + 0.4 * out.y);
    let light = sky * 0.95 + sun_c() * 0.75 * sun;
    // foam gathers in the lumps and thins between them
    let lump = smoothstep(0.62 - 0.5 * i.dat.w, 0.95 - 0.55 * i.dat.w, n * 0.75 + n1 * 0.25);
    let white = clamp(lump * (0.25 + 0.9 * i.dat.w), 0.0, 1.0);
    let fr = pow(1.0 - clamp(dot(out, v), 0.0, 1.0), 4.0);
    let clear = vec3<f32>(0.02, 0.29, 0.34) * light + sky_amb() * (0.06 + 0.6 * fr);
    let foam = vec3<f32>(0.8, 0.86, 0.89) * light * (0.72 + 0.4 * n);
    var c = mix(clear, foam, white);
    c = mix(c, vec3<f32>(5.0, 1.1, 0.12) * (0.5 + n), clamp(i.dat.z, 0.0, 1.0));
    return vec4<f32>(fog_mix(c, i.wp), a * mix(0.88, 0.96, max(white, i.dat.z)));
}

@vertex
fn vs_wsurf(v: CIn) -> CsOut {
    var o: CsOut;
    o.clip = g.view_proj * vec4<f32>(v.pos, 1.0);
    o.wp = v.pos;
    o.foam = v.dat.x;
    o.code = v.dat.y;
    o.depth = v.dat.z;
    o.flow = v.col.xy;
    o.own = v.surf;
    return o;
}

// Two-phase flow advection (Vlachos' flow maps): a pattern at `p` carried along `flow` (m/s) by two copies half a
// cycle apart, each faded out as it resets, so it drifts downstream for ever without stretching. Returns (phase
// offsets for copy 0 and 1 in metres, weight of copy 0).
fn flow_phase(flow: vec2<f32>) -> vec4<f32> {
    let t = g.wx.w * 0.6;
    let f0 = fract(t);
    let f1 = fract(t + 0.5);
    let w0 = 1.0 - abs(2.0 * f0 - 1.0);
    let span = 1.0 / 0.6;
    return vec4<f32>(f0 * span, f1 * span, w0, 0.0);
}

// Ripples carried by the flow: value-noise chop moving downstream (0 on still water), in metres before scaling.
fn flow_ripples(p: vec2<f32>, flow: vec2<f32>) -> f32 {
    let sp = length(flow);
    if (sp < 0.05) {
        return 0.0;
    }
    let ph = flow_phase(flow);
    let a = p - flow * ph.x;
    let b = p - flow * ph.y + vec2<f32>(3.7, 1.9);
    let na = vnoise3(vec3<f32>(a.x * 2.6, 0.0, a.y * 2.6)) + 0.5 * vnoise3(vec3<f32>(a.x * 6.1, 1.3, a.y * 6.1));
    let nb = vnoise3(vec3<f32>(b.x * 2.6, 0.0, b.y * 2.6)) + 0.5 * vnoise3(vec3<f32>(b.x * 6.1, 1.3, b.y * 6.1));
    return (mix(nb, na, ph.z) - 0.75) * min(sp, 3.0);
}

/// Thin bright lines where value noise crosses its middle: the lace foam breaks into (0..1).
fn lace(q: vec2<f32>, y: f32) -> f32 {
    let a = 1.0 - abs(vnoise3(vec3<f32>(q.x, y, q.y)) * 2.0 - 1.0);
    let b = 1.0 - abs(vnoise3(vec3<f32>(q.x * 2.3 + 4.7, y + 3.1, q.y * 2.3)) * 2.0 - 1.0);
    return a * 0.62 + b * 0.38;
}

// Foam carried by the flow (0..1): a net of soft white lines that closes into sheets with more foam. `px` is the size
// of a pixel on the water (m): past the net's own size only its mean cover is left (it was white speckle far off).
fn foam_pattern(p: vec2<f32>, flow: vec2<f32>, foam: f32, px: f32) -> f32 {
    let ph = flow_phase(flow);
    // stretched along the flow
    let dir = select(vec2<f32>(1.0, 0.0), normalize(flow), length(flow) > 0.05);
    let side = vec2<f32>(-dir.y, dir.x);
    let a = p - flow * ph.x;
    let b = p - flow * ph.y + vec2<f32>(5.1, 2.3);
    let y = g.wx.w * 0.12;
    let n = mix(lace(vec2<f32>(dot(b, dir) * 0.8, dot(b, side) * 1.5), y), lace(vec2<f32>(dot(a, dir) * 0.8, dot(a, side) * 1.5), y), ph.z);
    let f = clamp(foam, 0.0, 1.0);
    let th = mix(0.88, 0.42, f);
    let cover = f * f * 0.75;
    return mix(smoothstep(th, th + 0.28, n), cover, smoothstep(0.08, 0.45, px));
}

/// Size of a pixel (m) on a level surface `d` m off seen along `v` (toward the eye).
fn water_px(d: f32, vy: f32, h: f32) -> f32 {
    return d * 2.0 / (h * g.proj.y) / sqrt(max(abs(vy), 0.03));
}

/// Value noise and its slope at `p`: (value, d/dx, d/dz).
fn wnoise(p: vec2<f32>) -> vec3<f32> {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let du = 30.0 * f * f * (f * (f - 2.0) + 1.0);
    let a = vh3(vec3<f32>(i.x, 7.0, i.y));
    let b = vh3(vec3<f32>(i.x + 1.0, 7.0, i.y));
    let c = vh3(vec3<f32>(i.x, 7.0, i.y + 1.0));
    let e = vh3(vec3<f32>(i.x + 1.0, 7.0, i.y + 1.0));
    let k = a - b - c + e;
    return vec3<f32>(a + (b - a) * u.x + (c - a) * u.y + k * u.x * u.y, du.x * ((b - a) + k * u.y), du.y * ((c - a) + k * u.x));
}

/// Small waves on level water at `p`: (slope x, slope z, what a pixel of `px` m can no longer show of them, as slope²).
/// Five sizes, 5 m down to 14 cm, each running its own way.
fn wavelets(p: vec2<f32>, px: f32) -> vec3<f32> {
    let t = g.wx.w;
    var s = vec2<f32>(0.0);
    var lost = 0.0;
    var len = 5.0;
    var dir = vec2<f32>(0.8, 0.6);
    // gusts: calmer and rougher patches tens of metres wide
    let gust = 0.45 + 1.1 * vnoise3(vec3<f32>(p.x * 0.021 + t * 0.03, t * 0.02, p.y * 0.021));
    for (var k = 0; k < 5; k++) {
        let side = vec2<f32>(-dir.y, dir.x);
        // crests longer than they are wide
        let q = vec2<f32>(dot(p, dir) + t * sqrt(len) * 0.7, dot(p, side) * 0.55) / len;
        let n = wnoise(q + f32(k) * 11.3);
        let w = 1.0 - smoothstep(0.2, 0.7, px / len);
        let amp = 0.075 * gust;
        s += (dir * n.y + side * n.z * 0.55) * amp * w;
        lost += amp * amp * 0.5 * (1.0 - w * w);
        len *= 0.41;
        dir = vec2<f32>(dir.x * -0.37 - dir.y * 0.93, dir.x * 0.93 - dir.y * 0.37);
    }
    return vec3<f32>(s, lost);
}

/// What a ray from `o` along `r` (global metres) hits on screen: its colour and how sure (0 = nothing found).
fn water_ssr(o: vec3<f32>, r: vec3<f32>, dim: vec2<f32>) -> vec4<f32> {
    var t0 = 0.0;
    var t = 0.35;
    for (var k = 0; k < 28; k++) {
        let q = o + r * t - g.cam_pos.xyz;
        let z = dot(q, g.cam_fwd.xyz);
        if (z < 0.1) {
            break;
        }
        var uv = vec2<f32>(dot(q, g.cam_right.xyz) * g.proj.x, dot(q, g.cam_up.xyz) * g.proj.y) / z;
        uv = vec2<f32>(uv.x * 0.5 + 0.5, 0.5 - uv.y * 0.5);
        if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) {
            break;
        }
        let s = textureLoad(t_b, vec2<i32>(uv * dim), 0).r;
        if (s < z && s > z - (t - t0) * 1.6 - 0.3) {
            // between the last two points: halve the way five times
            var a = t0;
            var b = t;
            for (var m = 0; m < 5; m++) {
                let c = (a + b) * 0.5;
                let qc = o + r * c - g.cam_pos.xyz;
                let zc = dot(qc, g.cam_fwd.xyz);
                var uc = vec2<f32>(dot(qc, g.cam_right.xyz) * g.proj.x, dot(qc, g.cam_up.xyz) * g.proj.y) / zc;
                uc = vec2<f32>(uc.x * 0.5 + 0.5, 0.5 - uc.y * 0.5);
                if (textureLoad(t_b, vec2<i32>(uc * dim), 0).r < zc) {
                    b = c;
                    uv = uc;
                } else {
                    a = c;
                }
            }
            let e = min(uv, 1.0 - uv);
            return vec4<f32>(textureSampleLevel(t_a, s_lin, uv, 0.0).rgb, smoothstep(0.0, 0.08, min(e.x, e.y)));
        }
        t0 = t;
        t *= 1.36;
    }
    return vec4<f32>(0.0);
}

/// Light gathered by the waves on the bed at `b`: a drifting net of bright lines, 1 on average.
fn caustics(b: vec2<f32>) -> f32 {
    let t = g.wx.w * 0.35;
    let a = 1.0 - abs(vnoise3(vec3<f32>(b.x * 1.7 + t, t, b.y * 1.7)) * 2.0 - 1.0);
    let c = 1.0 - abs(vnoise3(vec3<f32>(b.x * 2.6 - t, t + 5.0, b.y * 2.6 + t)) * 2.0 - 1.0);
    let n = a * c;
    return 0.84 + 1.05 * n * n * n;
}

// Surface height offset (m) at global x, z: a few travelling swells, scaled by how deep and how fast
// the liquid is (a puddle barely moves, a lake rolls, a torrent is choppy); thick fluids (look smoothing > 6 cm) calm.
fn surf_wave(wp: vec3<f32>, depth: f32, foam: f32, calm: f32, flow: vec2<f32>) -> f32 {
    let t = g.wx.w;
    let p = wp.xz;
    // (their phases wander, so no crest runs straight and none lines up with the next; the small ones are `wavelets`)
    let wa = vnoise3(vec3<f32>(p.x * 0.11, t * 0.05, p.y * 0.11)) * 9.0;
    let wb = vnoise3(vec3<f32>(p.x * 0.17 + 7.0, t * 0.06, p.y * 0.17)) * 9.0;
    var h = 0.55 * sin(dot(p, vec2<f32>(0.62, 0.35)) * 1.1 + wa + t * 1.2);
    h += 0.4 * sin(dot(p, vec2<f32>(-0.31, 0.83)) * 1.7 + wb + t * 1.6);
    // ripples running with the current show which way it flows
    h += 0.9 * flow_ripples(p, flow);
    // every input here is per mesh corner and interpolated, so the amplitude never steps at a column edge
    let amp = clamp(depth * 0.06, 0.0, 0.035) * (1.0 + foam * 2.0) * calm * smoothstep(0.0, 0.05, depth);
    return h * amp + ripple_h(p) * calm * smoothstep(0.0, 0.08, depth);
}

// Rings spreading from impacts (meteors, shells, splashes): a short wave train running out at ~5 m/s, lower and
// wider as it goes, fading over `RIPPLE_S`.
fn ripple_h(p: vec2<f32>) -> f32 {
    var h = 0.0;
    for (var k = 0; k < 16; k++) {
        let r = fu.ripples[k];
        if (r.w <= 0.0) {
            continue;
        }
        let age = g.wx.w - r.z;
        if (age < 0.0 || age > 7.0) {
            continue;
        }
        let d = length(p - r.xy);
        let front = age * 5.0 + r.w * 0.5;
        let x = d - front;
        let width = 0.8 + age * 0.6 + r.w * 0.3;
        if (abs(x) > width * 3.0) {
            continue;
        }
        let env = exp(-x * x / (width * width)) * (1.0 - age / 7.0) / (1.0 + d * 0.08);
        h += sin(x * 6.2832 / (1.2 + r.w * 0.4)) * env * clamp(0.08 * r.w, 0.06, 0.4);
    }
    return h;
}

fn surf_lin(i: CsOut) -> f32 {
    let lk = fu.looks[code_kind(i.code)];
    let calm = clamp(1.0 - (lk.b.w - 0.03) * 25.0, 0.0, 1.0);
    let rd = normalize(i.wp - g.cam_pos.xyz);
    let lin = dot(i.wp - g.cam_pos.xyz, g.cam_fwd.xyz);
    let h = surf_wave(i.wp, i.depth, i.foam, calm, i.flow);
    let ry = select(min(rd.y, -0.12), max(rd.y, 0.12), rd.y > 0.0);
    return lin + h / ry * dot(rd, g.cam_fwd.xyz);
}

/// Runny and clear, not glowing: drawn with the look of water (thick, hot and grainy fluids keep their own skins).
fn is_runny(code: f32) -> bool {
    let lk = fu.looks[code_kind(code)];
    return lk.e.w < 0.5 && lk.b.w < 0.06 && lk.k.r < 50.0;
}

@fragment
fn fs_wsdepth(i: CsOut) -> DOut {
    // a level sheet says so (half in the look code, which only glowing fluids use): its slope then comes from the wave
    // functions, not from the depth of neighbouring pixels, which breaks into shards with the eye close to the water
    let gn = normalize(cross(dpdx(i.wp), dpdy(i.wp)));
    let level = abs(gn.y) > 0.985 && is_runny(i.code);
    let lin = surf_lin(i);
    let scene = textureLoad(t_b, vec2<i32>(i.clip.xy), 0).r;
    if (lin > scene || lin < NEAR || sheet_cut(i, lin, scene)) {
        discard;
    }
    var o: DOut;
    o.c = vec4<f32>(lin, select(i.code, floor(i.code) + 0.5, level), 0.0, 0.0);
    o.depth = ndc_depth(lin);
    return o;
}

@fragment
fn fs_wsthick(i: CsOut) -> @location(0) vec4<f32> {
    let lin = surf_lin(i);
    let scene = textureLoad(t_b, vec2<i32>(i.clip.xy), 0).r;
    if (lin > scene || lin < NEAR || sheet_cut(i, lin, scene)) {
        discard;
    }
    let rd = normalize(i.wp - g.cam_pos.xyz);
    let t = (scene - lin) / max(dot(rd, g.cam_fwd.xyz), 0.2);
    // foam as a flow-carried texture of white patches, not a tint (thin water at the very edge carries none)
    let px = water_px(lin, rd.y, f32(textureDimensions(t_b).y));
    let fm = foam_pattern(i.wp.xz, i.flow, i.foam, px) * smoothstep(0.05, 0.4, i.foam) * smoothstep(0.0, 0.06, t);
    // a flood's front thins to nothing where its sheet ends (it ended in white teeth hanging over the ground)
    let rim = smoothstep(0.0, 0.03, i.depth);
    return vec4<f32>(t * rim, fm * rim, 0.0, 0.0);
}

fn view_pos(p: vec2<f32>, d: f32, dim: vec2<f32>) -> vec3<f32> {
    let ndc = vec2<f32>((p.x + 0.5) / dim.x * 2.0 - 1.0, 1.0 - (p.y + 0.5) / dim.y * 2.0);
    return vec3<f32>(ndc.x * d / g.proj.x, ndc.y * d / g.proj.y, -d);
}

struct COut {
    @location(0) c: vec4<f32>,
    @builtin(frag_depth) depth: f32,
};

@fragment
fn fs_wcomp(i: FOut) -> COut {
    let p = vec2<i32>(i.clip.xy);
    let dimi = vec2<i32>(textureDimensions(t_c));
    let dim = vec2<f32>(dimi);
    let f = textureLoad(t_c, p, 0);
    let d = f.r;
    if (d <= 0.0) {
        discard;
    }
    let thick = f.g;
    var foam = clamp(f.b, 0.0, 1.0);
    let lk = fu.looks[code_kind(f.a)];
    let alb = mix(lk.a.rgb, lk.b.rgb, code_mix(f.a));
    // glowing fluids: hot lava and metal by temperature, radioactive goo always
    let glow = select(0.0, code_mix(f.a), lk.e.w > 0.5);
    let pf = vec2<f32>(p);
    let vp = view_pos(pf, d, dim);
    // normal from the smoothed depth, using the side with the smaller step (keeps silhouettes clean)
    let xr = textureLoad(t_c, min(p + vec2<i32>(1, 0), dimi - 1), 0).r;
    let xl = textureLoad(t_c, max(p - vec2<i32>(1, 0), vec2<i32>(0)), 0).r;
    let yd = textureLoad(t_c, min(p + vec2<i32>(0, 1), dimi - 1), 0).r;
    let yu = textureLoad(t_c, max(p - vec2<i32>(0, 1), vec2<i32>(0)), 0).r;
    var ddx = view_pos(pf + vec2<f32>(1.0, 0.0), xr, dim) - vp;
    let ddx2 = vp - view_pos(pf - vec2<f32>(1.0, 0.0), xl, dim);
    if (xr <= 0.0 || (xl > 0.0 && abs(ddx2.z) < abs(ddx.z))) {
        ddx = ddx2;
    }
    var ddy = view_pos(pf + vec2<f32>(0.0, 1.0), yd, dim) - vp;
    let ddy2 = vp - view_pos(pf - vec2<f32>(0.0, 1.0), yu, dim);
    if (yd <= 0.0 || (yu > 0.0 && abs(ddy2.z) < abs(ddy.z))) {
        ddy = ddy2;
    }
    var nv = normalize(cross(ddy, ddx));
    if (nv.z < 0.0) {
        nv = -nv;
    }
    let back = -g.cam_fwd.xyz;
    var n = normalize(g.cam_right.xyz * nv.x + g.cam_up.xyz * nv.y + back * nv.z);
    let wpos = g.cam_pos.xyz + g.cam_fwd.xyz * d + g.cam_right.xyz * vp.x + g.cam_up.xyz * vp.y;
    let v = normalize(g.cam_pos.xyz - wpos);
    let runny = is_runny(f.a);
    if (runny && code_mix(f.a) > 0.4) {
        // level water: up, tilted by the rings running over it
        let e = 0.12;
        let h0 = ripple_h(wpos.xz);
        n = normalize(vec3<f32>(h0 - ripple_h(wpos.xz + vec2<f32>(e, 0.0)), e, h0 - ripple_h(wpos.xz + vec2<f32>(0.0, e))));
        if (v.y < 0.0) {
            n = -n;
        }
    }
    var lost = 0.0;
    if (runny && g.under.x > 0.5) {
        // seen from below: the sky squeezed into a round window overhead, past it the water's own colour mirrored
        let w = wavelets(wpos.xz, water_px(d, v.y, dim.y));
        let dn = normalize(vec3<f32>(w.x, -1.0, w.y));
        let c = dot(v, dn);
        let k2 = 1.0 - 1.33 * 1.33 * (1.0 - c * c);
        let out = normalize(-v * 1.33 + dn * (1.33 * c - sqrt(max(k2, 0.0))));
        let deep = UNDER_COL * max(g.wsun.w, 0.15) * 0.6;
        let up = normalize(vec3<f32>(out.x, max(out.y, 0.03), out.z));
        let sky = sky_clouds(sky_haze(up), up, wpos) + sun_c() * 1.5 * pow(max(dot(up, g.sun_dir.xyz), 0.0), 90.0);
        var u: COut;
        u.c = vec4<f32>(fog_mix(mix(deep, sky, smoothstep(0.0, 0.25, k2)), wpos), 1.0);
        u.depth = ndc_depth(d);
        return u;
    }
    if (runny && n.y > 0.5 && g.origin.w >= 1.0) {
        let w = wavelets(wpos.xz, water_px(d, v.y, dim.y));
        let k = smoothstep(0.02, 0.3, thick) * smoothstep(0.5, 0.9, n.y);
        n = normalize(n + vec3<f32>(-w.x, 0.0, -w.y) * k);
        lost = w.z * k;
        nv = vec3<f32>(dot(n, g.cam_right.xyz), dot(n, g.cam_up.xyz), dot(n, back));
    }
    // shore foam: a thin broken line where the water runs out against the ground
    if (runny) {
        let br = vnoise3(vec3<f32>(wpos.x * 1.6, g.wx.w * 0.3, wpos.z * 1.6));
        let fe = 0.006 + d * 0.0015;
        foam = max(foam, (1.0 - smoothstep(0.01 + fe, 0.05 + fe + 0.05 * br, thick)) * smoothstep(0.45, 0.8, br) * 0.45 * smoothstep(fe, fe * 2.5 + 0.01, thick) * (1.0 - smoothstep(25.0, 60.0, d)));
    }
    // waves too small to see still tilt the surface: far water never turns into a full mirror
    let ndv = clamp(max(dot(n, v), 0.0) + sqrt(lost) * 0.55, 0.0, 1.0);
    let fres = lk.k.w + (1.0 - lk.k.w) * pow(1.0 - ndv, 5.0);

    // refraction: bend the background by the surface normal, more for thicker water; never pull in things in front
    let uv0 = (pf + 0.5) / dim;
    // (against the level surface's own normal, so calm water does not shift what is under it)
    let up_v = vec2<f32>(g.cam_right.y, g.cam_up.y);
    let bend = select(nv.xy, nv.xy - up_v, runny && n.y > 0.5);
    var ruv = uv0 + vec2<f32>(bend.x, -bend.y) * (lk.a.w * clamp(thick * 4.0, 0.15, 1.0)) * g.proj.y / max(d, 0.3) * select(1.0, 4.0, runny);
    ruv = clamp(ruv, vec2<f32>(0.0), vec2<f32>(1.0));
    var rz = textureLoad(t_b, vec2<i32>(ruv * dim), 0).r;
    if (rz < d) {
        ruv = uv0;
        rz = textureLoad(t_b, p, 0).r;
    }
    var bg = textureSampleLevel(t_a, s_lin, ruv, 0.0).rgb;

    // light at the surface
    let wrap = lk.p.z;
    let ndl = max((dot(n, g.sun_dir.xyz) + wrap) / (1.0 + wrap), 0.0);
    var sh = 1.0;
    if (g.sun_dir.w > 0.5) {
        sh = shadow(wpos, n);
    }
    var light = gi_irr(wpos, n) + ndl * sh * sun_c() * g.misc.w;
    light += dyn_lights(n, v, wpos, 8.0)[0];
    if (runny && d < 45.0 && thick > 0.03) {
        let q = vec2<f32>(ruv.x * 2.0 - 1.0, 1.0 - ruv.y * 2.0);
        let bed = g.cam_pos.xyz + (g.cam_fwd.xyz + g.cam_right.xyz * (q.x / g.proj.x) + g.cam_up.xyz * (q.y / g.proj.y)) * rz;
        let deep = max(wpos.y - bed.y, 0.0);
        let k = smoothstep(0.1, 0.7, deep) * exp(-deep * 0.35) * (1.0 - smoothstep(20.0, 45.0, d)) * sh * clamp(g.wsun.w, 0.0, 1.0);
        bg *= mix(1.0, caustics(bed.xz + g.sun_dir.xz * deep), k);
    }

    // Beer-Lambert: the background seen through the fluid, plus light scattered back out by its body
    let absorb = exp(-thick * lk.k.rgb);
    let scatter = alb * light * select(vec3<f32>(1.0 - absorb.g), 1.0 - absorb, runny);
    var col = bg * absorb + scatter;
    // reflection of the room: dark walls low, sky above (open ceiling)
    var r = reflect(-v, n);
    var env = mix(vec3<f32>(0.3, 0.31, 0.33), g.fog.rgb * 1.05, smoothstep(-0.05, 0.6, r.y));
    if (g.origin.w >= 1.0) {
        // big world: the sky with its clouds, and over it whatever on screen the ray meets
        r = normalize(vec3<f32>(r.x, max(r.y, 0.015), r.z));
        env = sky_haze(r);
        if (runny && fres > 0.03) {
            env = sky_clouds(env, r, wpos);
            let hit = water_ssr(wpos, r, dim);
            env = mix(env, hit.rgb, hit.a);
        }
    }
    col = mix(col, env, fres * lk.p.w);
    let hv = normalize(g.sun_dir.xyz + v);
    // (a wider, weaker glint where the waves carrying it are too small to see)
    let sp = 1.0 / (1.0 / lk.p.x + lost * 1.5);
    col += sun_c() * 0.45 * pow(max(dot(n, hv), 0.0), sp) * sh * lk.p.y * (sp / lk.p.x) * smoothstep(0.0, 0.03, thick);
    // foam is white water lit by the sky and sun (bright even in shade: it scatters light in every direction)
    let flum = dot(light, vec3<f32>(0.3, 0.5, 0.2));
    col = mix(col, vec3<f32>(0.8, 0.85, 0.87) * clamp(0.25 + 0.5 * flum, 0.08 + 0.3 * g.wsun.w, 0.95), foam * 0.85);
    // incandescence: a hot crust cracks open to a bright core (glow^2 keeps cooling fluid dark at the edges); the
    // crust is a world-pinned crack pattern: freshly hot all of it glows, cooling it closes to glowing seams
    let seam = 1.0 - smoothstep(0.0, 0.07, abs(vnoise3(wpos * 1.3 + vec3<f32>(0.0, g.wx.w * 0.03, 0.0)) - 0.5));
    let crust = mix(0.15 + 0.85 * seam, 1.0, smoothstep(0.75, 1.0, glow));
    let gl = glow * crust;
    col = col * (1.0 - 0.6 * glow) + lk.e.rgb * (gl * (0.35 + 0.65 * gl));

    var o: COut;
    // water nearly flush with the ground fades out by a thickness that grows with distance (depth precision and the
    // 5 cm ground steps): a thin sheet or a shore no longer flickers against the ground (play-test 8)
    let eps = 0.006 + d * 0.0015;
    let edge = smoothstep(eps, eps * 2.5 + 0.01, thick);
    o.c = vec4<f32>(fog_mix(col, wpos), edge);
    o.depth = ndc_depth(d);
    return o;
}


// ---------------- glass ----------------
// Panes are drawn after the opaque scene is resolved, so what is behind them can be bent and blurred by the
// material row: `rough` frosts (blurs what shows through), `haze` scatters light inside (milky opal glass glows with
// what lights either face and shows nothing through), `wave` lets the surface wander (rolled glass bends the view).
// Clear glass still blends over the frame as it stands (water behind a window shows); the rest replaces it by the
// share it bends or scatters. Premultiplied output: rgb added, alpha = how much of the frame behind is covered.

/// Height of a rolled-glass surface at `q` (two octaves of value noise).
fn wave_h(q: vec3<f32>) -> f32 {
    return vnoise3(q) + 0.45 * vnoise3(q * 2.3 + vec3<f32>(5.1, 1.7, 3.3));
}

// Glass seen through glass (two layers, as Eevee and Unreal do it: a refracting surface samples what was drawn before
// it). `fs_glass_z` writes the nearest glass in front of the opaque scene (linear depth, into `t_c` for the passes
// after); `fs_glass_back` draws every pane behind that layer over the opaque copy, which is then resolved again; the
// front layer (`fs_glass`) samples that copy, so it bends and blurs the panes behind it too.
fn glass_lin(i: VOut) -> f32 {
    return dot(i.wpos - g.cam_pos.xyz, g.cam_fwd.xyz);
}
fn glass_front(i: VOut) -> f32 {
    return textureLoad(t_c, vec2<i32>(i.clip.xy), 0).r;
}
const GLASS_LAYER_M: f32 = 0.02;

@fragment
fn fs_glass_z(i: VOut) -> @location(0) vec4<f32> {
    let z = glass_lin(i);
    if (z > textureLoad(t_b, vec2<i32>(i.clip.xy), 0).r + GLASS_LAYER_M) {
        discard;
    }
    return vec4<f32>(z, 0.0, 0.0, 0.0);
}

@fragment
fn fs_glass_back(i: VOut) -> @location(0) vec4<f32> {
    if (glass_lin(i) <= glass_front(i) + GLASS_LAYER_M) {
        discard;
    }
    return glass_shade(i);
}

@fragment
fn fs_glass(i: VOut) -> @location(0) vec4<f32> {
    if (glass_lin(i) > glass_front(i) + GLASS_LAYER_M) {
        discard;
    }
    return glass_shade(i);
}

/// Panes before rooms that are not there (emis.y, `near.rs` `panes`): the shaded room and sky of the far windows,
/// from a few metres off or where what shows behind lies past the rooms that are made (1), or everywhere (2).
const ROOM_NEAR: vec2<f32> = vec2<f32>(4.5, 7.0);
const ROOM_END: vec2<f32> = vec2<f32>(8.0, 9.8);
fn glass_shade(i: VOut) -> vec4<f32> {
    if (i.emis.y < 0.5 || !big_world() || abs(i.emis.w - WORLD_FLAG) >= 0.009) {
        return glass_clear(i);
    }
    let d = distance(g.cam_pos.xyz, i.wpos);
    let hit = textureLoad(t_b, vec2<i32>(i.clip.xy), 0).r * d / max(glass_lin(i), 0.05);
    let k = select(max(smoothstep(ROOM_NEAR.x, ROOM_NEAR.y, d), smoothstep(ROOM_END.x, ROOM_END.y, hit)), 1.0, i.emis.y > 1.5);
    if (k <= 0.0) {
        return glass_clear(i);
    }
    let room = vec4<f32>(fog_mix(far_window(normalize(i.nrm), i.col.rgb, i.col.a, i.wpos), i.wpos), 1.0);
    if (k >= 1.0) {
        return room;
    }
    return mix(glass_clear(i), room, k);
}

fn glass_clear(i: VOut) -> vec4<f32> {
    let s = mats[i.surf];
    var rough = s.a.x;
    // wear (`Surface::scuff`, as opaque surfaces read it): world-pinned frosted patches, scratches and a slightly
    // uneven face, so a clear block or pane reads as a solid thing instead of a hole (play-test 8: ice and glass
    // chunks looked almost invisible)
    let scuff = s.d.w;
    var frost = 0.0;
    var sc = 0.0;
    var dn0 = vec3<f32>(0.0);
    if (scuff > 0.0) {
        let p = i.wpos * 7.0;
        let pch = vnoise3(p * 0.6) * 0.65 + vnoise3(p * 1.7) * 0.35;
        frost = smoothstep(0.5, 0.85, pch) * scuff;
        let w = vnoise3(p * 0.9) * 3.0;
        let l1 = abs(fract(dot(i.wpos, vec3<f32>(41.0, 13.0, 29.0)) + w) - 0.5);
        let l2 = abs(fract(dot(i.wpos, vec3<f32>(-17.0, 37.0, 23.0)) + w * 1.3) - 0.5);
        sc = (1.0 - smoothstep(0.0, 0.03, min(l1, l2))) * smoothstep(0.5, 0.8, vnoise3(p * 1.3 + 5.0)) * scuff;
        rough = clamp(rough + frost * 0.35 + sc * 0.25, 0.0, 1.0);
        dn0 = (vec3<f32>(vnoise3(p * 2.0), vnoise3(p * 2.0 + 17.0), vnoise3(p * 2.0 + 31.0)) - 0.5) * scuff * 0.25;
    }
    let haze = s.d.x;
    let wave = s.d.y;
    let n0 = normalize(i.nrm);
    var n = normalize(n0 + (dn0 - n0 * dot(dn0, n0)));
    if (wave > 0.0) {
        let q = i.wpos * s.d.z;
        let e = 0.2;
        let h = wave_h(q);
        var gr = vec3<f32>(wave_h(q + vec3<f32>(e, 0.0, 0.0)) - h, wave_h(q + vec3<f32>(0.0, e, 0.0)) - h, wave_h(q + vec3<f32>(0.0, 0.0, e)) - h) / e;
        gr -= n0 * dot(gr, n0);
        n = normalize(n0 - gr * wave);
    }
    let v = normalize(g.cam_pos.xyz - i.wpos);
    let ndv = max(abs(dot(n, v)), 0.0);
    // a building's own pane (world instance): coated, and it mirrors what the far windows mirror
    let pane = big_world() && abs(i.emis.w - WORLD_FLAG) < 0.009;
    let f0 = select(0.04, PANE_F0, pane);
    let fres = f0 + (1.0 - f0) * pow(clamp(1.0 - ndv, 0.0, 1.0), 5.0);
    let r = reflect(-v, n);
    var env = gi_irr(i.wpos, normalize(mix(r, n, rough * rough)));
    if (pane) {
        env = outdoor_env(r);
    } else if (g.fog_far.y > 0.5 && rough < 0.3) {
        env = mix(reflect_trace(i.wpos + n0 * 0.03, r, select(16, 40, g.fog_far.y > 1.5)).rgb, env, rough / 0.3);
    }
    let h = normalize(g.sun_dir.xyz + v);
    var glint = vec3<f32>(0.0);
    if (dot(n, g.sun_dir.xyz) > 0.0) {
        let shin = exp2(1.0 + 11.0 * (1.0 - rough));
        glint = sun_c() * g.misc.w * pow(max(dot(n, h), 0.0), shin * 8.0) * 6.0 * (1.0 - rough) * shadow(i.wpos, n0);
    }
    let col = i.col.rgb;
    // what comes through: the frame bent by the wandering surface and blurred by frosting and haze
    let px = i.clip.xy / g.proj.zw;
    let dn = n - n0;
    var bend = vec2<f32>(dot(dn, g.cam_right.xyz), -dot(dn, g.cam_up.xyz)) * 0.035;
    // only what is behind the pane can be bent into view (not the hand, not the frame's edge)
    let dims = vec2<f32>(textureDimensions(t_b));
    let my_z = dot(i.wpos - g.cam_pos.xyz, g.cam_fwd.xyz);
    let bz = textureLoad(t_b, vec2<i32>(clamp((px + bend) * dims, vec2<f32>(0.0), dims - 1.0)), 0).r;
    if (bz < my_z) {
        bend = vec2<f32>(0.0);
    }
    let blur = rough * 0.035 + haze * 0.05;
    var through = textureSampleLevel(t_a, s_lin, px + bend, 0.0).rgb;
    if (blur > 0.002) {
        // a golden-angle disc, scaled to the screen's shape
        var acc = through;
        let asp = g.proj.w / g.proj.z;
        for (var k = 1; k < 12; k++) {
            let rr = sqrt(f32(k) / 11.0) * blur;
            let an = f32(k) * 2.39996;
            acc += textureSampleLevel(t_a, s_lin, px + bend + vec2<f32>(cos(an) * asp, sin(an)) * rr, 0.0).rgb;
        }
        through = acc / 12.0;
    }
    // how much of the transmitted light this pane bends or scatters (the rest passes the frame through as it is)
    let own = clamp(max(wave * 6.0, max((rough - 0.08) * 3.0, haze)), 0.0, 1.0);
    let t = 1.0 - fres;
    let tint = mix(vec3<f32>(1.0), col, 0.35 + 0.4 * haze);
    // light scattered inside milky glass: what lights the facing side and, dimmer, the far side
    let scatter = (lambert(n0, col, i.wpos, true) + lambert(-n0, col, i.wpos, true) * 0.8) * 0.6;
    var rgb = env * fres + glint;
    rgb += t * own * ((1.0 - haze) * through * tint * 0.9 + haze * scatter);
    // clear glass keeps a faint tint of its own lighting, as before
    rgb += t * (1.0 - own) * lambert(n0, col, i.wpos, true) * 0.06;
    // frost and scratches scatter light back white (lit like a matte face) and hide what is behind a little
    let wear = clamp(frost * 0.55 + sc * 0.8, 0.0, 0.9);
    rgb = mix(rgb, lambert(n0, mix(col, vec3<f32>(0.95), 0.6), i.wpos, true) * 0.9 + env * 0.1, wear);
    let a = mix(1.0 - t * (1.0 - own) * 0.85, 1.0, wear);
    return vec4<f32>(fog_mix(rgb, i.wpos), a);
}
