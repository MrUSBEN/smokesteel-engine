// Smokesteel shaders, matched to the three.js r128 prototype (no output encoding): every colour is an sRGB-space
// number, lighting is Lambert on those numbers and the framebuffer is a plain UNORM target, so what is computed is
// what is shown (and additive blending adds the same numbers three.js adds).
//   lit:      hemisphere + sun (PCF shadow map) + 3 point lights, AO in vertex alpha, linear fog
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
    fog_far: vec4<f32>,     // x = fog end
    light_pos: array<vec4<f32>, 3>,  // xyz, w = range
    light_col: array<vec4<f32>, 3>,  // rgb * intensity
    cam_fwd: vec4<f32>,
    proj: vec4<f32>,        // P00, P11, width, height
    smoke_min: vec4<f32>,   // box holding smoke, w = any smoke
    smoke_max: vec4<f32>,   // w = time
};
@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_smp: sampler_comparison;

struct VIn {
    @location(0) pos: vec3<f32>,
    @location(1) nrm: vec3<f32>,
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
};

@vertex
fn vs_main(v: VIn) -> VOut {
    var o: VOut;
    let wp = v.m0 * v.pos.x + v.m1 * v.pos.y + v.m2 * v.pos.z + v.m3;
    // normals under rotation + per-axis scale (inverse transpose of an orthogonal-times-diagonal matrix)
    let s0 = max(dot(v.m0.xyz, v.m0.xyz), 1e-12);
    let s1 = max(dot(v.m1.xyz, v.m1.xyz), 1e-12);
    let s2 = max(dot(v.m2.xyz, v.m2.xyz), 1e-12);
    o.nrm = v.m0.xyz * (v.nrm.x / s0) + v.m1.xyz * (v.nrm.y / s1) + v.m2.xyz * (v.nrm.z / s2);
    o.col = vec4<f32>(v.col.rgb * v.icol.rgb, v.col.a * v.icol.a);
    o.wpos = wp.xyz;
    o.emis = v.emis;
    var c = g.view_proj * vec4<f32>(wp.xyz, 1.0);
    if (v.emis.w > 0.5) {
        c.z = c.z * 0.01;
    }
    o.clip = c;
    return o;
}

fn shadow(wpos: vec3<f32>, n: vec3<f32>) -> f32 {
    let sp = g.sun_vp * vec4<f32>(wpos + n * 0.012, 1.0);
    let p = sp.xyz / sp.w;
    let uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || p.z > 1.0) {
        return 1.0;
    }
    let texel = 1.0 / 3072.0;
    var s = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            s += textureSampleCompareLevel(shadow_map, shadow_smp, uv + vec2<f32>(f32(x), f32(y)) * texel, p.z - 0.0004);
        }
    }
    return s / 9.0;
}

fn fog_mix(c: vec3<f32>, wpos: vec3<f32>) -> vec3<f32> {
    let d = distance(wpos, g.cam_pos.xyz);
    let f = clamp((d - g.fog.w) / (g.fog_far.x - g.fog.w), 0.0, 1.0);
    return mix(c, g.fog.rgb, f);
}

fn lambert(n: vec3<f32>, albedo: vec3<f32>, wpos: vec3<f32>, shadows: bool) -> vec3<f32> {
    let sky = vec3<f32>(0.910, 0.941, 1.0);     // 0xe8f0ff
    let ground = vec3<f32>(0.353, 0.298, 0.243); // 0x5a4c3e
    var light = mix(ground, sky, n.y * 0.5 + 0.5) * 0.62;
    let ndl = max(dot(n, g.sun_dir.xyz), 0.0);
    var sh = 1.0;
    if (ndl > 0.0 && shadows && g.sun_dir.w > 0.5) {
        sh = shadow(wpos, n);
    }
    light += ndl * sh * vec3<f32>(1.0, 0.941, 0.847) * 0.85; // 0xfff0d8
    for (var i = 0; i < 3; i++) {
        let lc = g.light_col[i].rgb;
        if (dot(lc, lc) > 0.0) {
            let lv = g.light_pos[i].xyz - wpos;
            let d = length(lv);
            let a = clamp(1.0 - d / g.light_pos[i].w, 0.0, 1.0);
            light += lc * (a * a) * max(dot(n, lv / max(d, 1e-4)), 0.0);
        }
    }
    return albedo * light;
}

@fragment
fn fs_main(i: VOut) -> @location(0) vec4<f32> {
    let n = normalize(i.nrm);
    let albedo = i.col.rgb * i.col.a;
    let c = min(lambert(n, albedo, i.wpos, i.emis.w < 0.1) + i.emis.rgb, vec3<f32>(1.0));
    return vec4<f32>(fog_mix(c, i.wpos), 1.0);
}

@fragment
fn fs_glass(i: VOut) -> @location(0) vec4<f32> {
    let n = normalize(i.nrm);
    let c = min(lambert(n, i.col.rgb, i.wpos, true), vec3<f32>(1.0));
    return vec4<f32>(fog_mix(c, i.wpos), 0.36);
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

// ---------------- shadow ----------------
@vertex
fn vs_shadow(v: VIn) -> @builtin(position) vec4<f32> {
    let wp = v.m0 * v.pos.x + v.m1 * v.pos.y + v.m2 * v.pos.z + v.m3;
    return g.sun_vp * vec4<f32>(wp.xyz, 1.0);
}
