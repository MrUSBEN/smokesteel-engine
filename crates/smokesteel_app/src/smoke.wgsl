// Volumetric smoke raymarch (appended after fluid.wgsl). The density grid (smoke_vol.rs) holds per voxel:
// r = sqrt(extinction / SIGMA_MAX), g = albedo, b = sun transmittance through the smoke. Rays stop at the opaque
// scene; light = sky ambient (dimmer deep inside) + sun through smoke and world shadow + the dynamic point lights.
// Animated value-noise erodes the 10 cm grid into wisps. Output is premultiplied.

@group(2) @binding(0) var t_smoke: texture_3d<f32>;
@group(2) @binding(1) var s_smoke: sampler;
// albedo colour (rgb) per voxel: tinted gases keep their tint
@group(2) @binding(2) var t_tint: texture_3d<f32>;

const SIGMA_MAX: f32 = 60.0;
const ROOM: vec3<f32> = vec3<f32>(24.0, 16.0, 25.6);

/// Light level in smoke above which more light adds less.
const SMOKE_KNEE: f32 = 1.2;

fn hash13(p: vec3<f32>) -> f32 {
    var q = fract(p * 0.1031);
    q += dot(q, q.zyx + 31.32);
    return fract((q.x + q.y) * q.z);
}
fn vnoise(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = mix(mix(hash13(i), hash13(i + vec3<f32>(1.0, 0.0, 0.0)), u.x), mix(hash13(i + vec3<f32>(0.0, 1.0, 0.0)), hash13(i + vec3<f32>(1.0, 1.0, 0.0)), u.x), u.y);
    let b = mix(mix(hash13(i + vec3<f32>(0.0, 0.0, 1.0)), hash13(i + vec3<f32>(1.0, 0.0, 1.0)), u.x), mix(hash13(i + vec3<f32>(0.0, 1.0, 1.0)), hash13(i + vec3<f32>(1.0, 1.0, 1.0)), u.x), u.y);
    return mix(a, b, u.z);
}

fn shadow1(p: vec3<f32>) -> f32 {
    let sp = g.sun_vp * vec4<f32>(p, 1.0);
    let q = sp.xyz / sp.w;
    let uv = vec2<f32>(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || q.z > 1.0) {
        return 1.0;
    }
    return textureSampleCompareLevel(shadow_map, shadow_smp, uv, q.z - 0.002);
}

/// March one ray through pixel centre `pc` (full-res pixels) up to the scene's linear depth `zs`; premultiplied.
fn smoke_march(pc: vec2<f32>, zs: f32) -> vec4<f32> {
    let dim = vec2<f32>(textureDimensions(t_b));
    let ndc = vec2<f32>(pc.x / dim.x * 2.0 - 1.0, 1.0 - pc.y / dim.y * 2.0);
    let fwd = g.cam_fwd.xyz;
    let dir = normalize(fwd + g.cam_right.xyz * (ndc.x / g.proj.x) + g.cam_up.xyz * (ndc.y / g.proj.y));
    let ro = g.cam_pos.xyz;
    // clip the ray to the smoke's box and the scene
    let inv = 1.0 / dir;
    let ta = (g.smoke_min.xyz - ro) * inv;
    let tb = (g.smoke_max.xyz - ro) * inv;
    let t0 = max(max(min(ta.x, tb.x), min(ta.y, tb.y)), max(min(ta.z, tb.z), 0.0));
    var t1 = min(min(max(ta.x, tb.x), max(ta.y, tb.y)), max(ta.z, tb.z));
    let scene = zs / max(dot(dir, fwd), 1e-3);
    t1 = min(t1, scene);
    if (t1 <= t0) {
        return vec4<f32>(0.0);
    }
    let steps = clamp(ceil((t1 - t0) / 0.035), 8.0, 110.0);
    let dt = (t1 - t0) / steps;
    let time = g.smoke_max.w;
    var t = t0 + dt * hash13(vec3<f32>(floor(pc.x), floor(pc.y), fract(time) * 97.0));
    var tr = 1.0;
    var acc = vec3<f32>(0.0);
    let sun_col = vec3<f32>(1.0, 0.941, 0.847) * 0.85;
    let amb = mix(vec3<f32>(0.353, 0.298, 0.243), vec3<f32>(0.910, 0.941, 1.0), 0.65) * 0.62;
    for (var k = 0; k < 110; k++) {
        if (t >= t1 || tr < 0.01) {
            break;
        }
        let wp = ro + dir * t;
        let s = textureSampleLevel(t_smoke, s_smoke, (wp - g.origin.xyz) / ROOM, 0.0);
        if (s.r > 0.004) {
            var sig = s.r * s.r * SIGMA_MAX;
            // wisps: two octaves of rising, drifting noise eat into the blob
            let q = wp * 5.0 + vec3<f32>(time * 0.15, -time * 0.55, time * 0.1);
            // big billows, then detail
            let nz = vnoise(q * 0.3 + 3.7) * 0.5 + vnoise(q) * 0.32 + vnoise(q * 2.3 + 7.1) * 0.18;
            sig *= 0.25 + 1.35 * nz;
            if (sig > 0.0) {
                // ambient from the GI volume (sky through openings, bounce, glow), so smoke indoors is dark too
                var gamb = amb;
                if (g.misc.y > 0.5) {
                    let gu = gi_slab(wp, 2.0);
                    gamb = gu.rgb / max(gu.a, 0.02) * g.misc.z;
                }
                var light = gamb * (0.55 + 0.45 * s.b) + sun_col * s.b * shadow1(wp) * 1.1;
                let nl = min(u32(g.misc.x), 8u);
                for (var l = 0u; l < nl; l++) {
                    let gl = lights[l];
                    let lv = gl.p.xyz - wp;
                    let d = length(lv);
                    var a = clamp(1.0 - d / gl.p.w, 0.0, 1.0);
                    a = a * a;
                    if (gl.c.w > 0.0) {
                        a *= smoothstep(gl.c.w, mix(gl.c.w, 1.0, 0.35), dot(-lv / max(d, 1e-4), gl.d.xyz));
                    }
                    if (gl.d.w > 0.0) {
                        a *= max(dot(-lv / max(d, 1e-4), gl.d.xyz), 0.0) * 1.6;
                    }
                    if (a > 0.002) {
                        light += gl.c.rgb * a * 0.8 * light_vis(l, wp, vec3<f32>(0.0));
                    }
                }
                light *= g.misc.w;
                // smoke scatters what reaches it, but stacked sources (lava glow + lamps + sun) roll off past a knee,
                // as fog does, so a lit cloud stays a shaded cloud instead of a white blot
                let lm = max(light.r, max(light.g, light.b));
                light *= 1.0 / (1.0 + max(lm - SMOKE_KNEE, 0.0) / SMOKE_KNEE);
                let ts = exp(-sig * dt);
                let tint = textureSampleLevel(t_tint, s_smoke, (wp - g.origin.xyz) / ROOM, 0.0).rgb;
                acc += tr * (1.0 - ts) * tint * light;
                tr *= ts;
            }
        }
        t += dt;
    }
    return vec4<f32>(acc, 1.0 - tr);
}

// Full resolution (reference path, `smokeres full`).
@fragment
fn fs_smoke_vol(i: FOut) -> @location(0) vec4<f32> {
    let c = smoke_march(i.clip.xy, textureLoad(t_b, vec2<i32>(i.clip.xy), 0).r);
    if (c.a < 0.002) {
        discard;
    }
    return c;
}

// Half resolution: one ray per 2x2 block, marched to the block's farthest depth; the depth used is written beside
// the colour so the upsample can reject texels from the other side of a silhouette.
struct HalfOut {
    @location(0) col: vec4<f32>,
    @location(1) z: vec4<f32>,
};
@fragment
fn fs_smoke_half(i: FOut) -> HalfOut {
    let dim = vec2<i32>(textureDimensions(t_b)) - 1;
    let b = vec2<i32>(i.clip.xy) * 2;
    let z00 = textureLoad(t_b, min(b, dim), 0).r;
    let z10 = textureLoad(t_b, min(b + vec2<i32>(1, 0), dim), 0).r;
    let z01 = textureLoad(t_b, min(b + vec2<i32>(0, 1), dim), 0).r;
    let z11 = textureLoad(t_b, min(b + vec2<i32>(1, 1), dim), 0).r;
    let z = max(max(z00, z10), max(z01, z11));
    var o: HalfOut;
    o.col = smoke_march(vec2<f32>(b) + 1.0, z);
    o.z = vec4<f32>(z, 0.0, 0.0, 0.0);
    return o;
}

// Depth-aware bilinear upsample of the half-res smoke (t_a colour, t_c depth) against the full-res depth (t_b).
@fragment
fn fs_smoke_up(i: FOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(i.clip.xy);
    let z = textureLoad(t_b, p, 0).r;
    let hd = vec2<i32>(textureDimensions(t_a)) - 1;
    let h = i.clip.xy * 0.5 - 0.5;
    let h0 = vec2<i32>(floor(h));
    let f = fract(h);
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var k = 0; k < 4; k++) {
        let o = vec2<i32>(k & 1, k >> 1);
        let q = clamp(h0 + o, vec2<i32>(0), hd);
        let bw = select(1.0 - f.x, f.x, o.x == 1) * select(1.0 - f.y, f.y, o.y == 1);
        let zh = textureLoad(t_c, q, 0).r;
        let w = (bw + 1e-3) / (0.01 + abs(z - zh) / max(z, 0.05));
        acc += textureLoad(t_a, q, 0) * w;
        wsum += w;
    }
    let c = acc / wsum;
    if (c.a < 0.002) {
        discard;
    }
    return c;
}
