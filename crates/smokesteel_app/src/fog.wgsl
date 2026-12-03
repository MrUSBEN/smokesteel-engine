// Fog volumes on screen (appended after fluid.wgsl): march each fog box the view ray crosses, up to the opaque
// scene's depth, through the in-scatter volume from fog_cs.wgsl. Sun light scatters forward (Henyey-Greenstein), the
// rest evenly; lasers are added analytically as thin lit cylinders. Output is premultiplied (light, 1 - transmittance).

@group(2) @binding(0) var t_fog: texture_3d<f32>;
@group(2) @binding(1) var s_fog: sampler;
struct FogParams {
    lo: array<vec4<f32>, 4>,
    hi: array<vec4<f32>, 4>,
    col: array<vec4<f32>, 4>,
    la: array<vec4<f32>, 8>,
    lb: array<vec4<f32>, 8>,
    lc: array<vec4<f32>, 8>,
    misc: vec4<f32>,
};
@group(2) @binding(2) var<uniform> fq: FogParams;

const FOG_SLABS: f32 = 4.0;
const SUN_G: f32 = 0.45;
/// Extinction of clean air for laser beams (dust in the room): enough to see the beam as a thin line.
const AIR_SIG: f32 = 0.08;

fn fhash(p: vec3<f32>) -> f32 {
    var q = fract(p * 0.1031);
    q += dot(q, q.zyx + 31.32);
    return fract((q.x + q.y) * q.z);
}

/// Phase relative to even scattering (1 = isotropic).
fn hg(c: f32, k: f32) -> f32 {
    let d = 1.0 + k * k - 2.0 * k * c;
    return (1.0 - k * k) / (d * sqrt(d));
}

/// Light a laser scatters toward the eye from the view ray (`ro`, `dir`, up to `tmax`) in fog box `b`.
fn laser_glow(ro: vec3<f32>, dir: vec3<f32>, tmax: f32, k: i32, pix: f32) -> vec3<f32> {
    let a = fq.la[k].xyz;
    let bb = fq.lb[k].xyz;
    let u = bb - a;
    let ul = length(u);
    if (ul < 1e-3) {
        return vec3<f32>(0.0);
    }
    let ud = u / ul;
    // closest points between the view ray and the beam's line
    let w0 = ro - a;
    let bdot = dot(dir, ud);
    let den = 1.0 - bdot * bdot;
    if (den < 1e-5) {
        return vec3<f32>(0.0);
    }
    let dd = dot(dir, w0);
    let e = dot(ud, w0);
    let t = (bdot * e - dd) / den;
    let s = (e - bdot * dd) / den;
    if (t < 0.0 || t > tmax || s < 0.0 || s > ul) {
        return vec3<f32>(0.0);
    }
    let p = ro + dir * t;
    let q = a + ud * s;
    // clean air scatters a little (a thin line); fog scatters a lot (a bright shaft)
    var sig = AIR_SIG;
    var col = vec3<f32>(1.0);
    var tin = 0.0;
    for (var b = 0; b < i32(fq.misc.x); b++) {
        let lo = fq.lo[b].xyz;
        let hi = fq.hi[b].xyz;
        if (all(q >= lo) && all(q <= hi)) {
            sig = fq.lo[b].w;
            col = fq.col[b].rgb;
            let inv = 1.0 / dir;
            let ta = (lo - ro) * inv;
            let tb = (hi - ro) * inv;
            tin = max(max(min(ta.x, tb.x), min(ta.y, tb.y)), max(min(ta.z, tb.z), 0.0));
        }
    }
    let d = length(p - q);
    let w = fq.la[k].w;
    // never thinner than a pixel and a half on screen: a far beam stays a line, only dimmer
    let r = max(w, t * pix * 1.5);
    let sin_t = sqrt(den);
    let k_glow = exp(-(d * d) / (r * r)) * (w / r) / max(sin_t, 0.12);
    return fq.lc[k].rgb * col * (fq.lb[k].w * sig * k_glow * 0.06) * exp(-sig * max(t - tin, 0.0));
}

@fragment
fn fs_fog(i: FOut) -> @location(0) vec4<f32> {
    let pc = i.clip.xy;
    let dim = vec2<f32>(textureDimensions(t_b));
    let ndc = vec2<f32>(pc.x / dim.x * 2.0 - 1.0, 1.0 - pc.y / dim.y * 2.0);
    let fwd = g.cam_fwd.xyz;
    let dir = normalize(fwd + g.cam_right.xyz * (ndc.x / g.proj.x) + g.cam_up.xyz * (ndc.y / g.proj.y));
    let ro = g.cam_pos.xyz;
    let zs = textureLoad(t_b, vec2<i32>(pc), 0).r;
    let scene = zs / max(dot(dir, fwd), 1e-3);
    let sun_ph = hg(dot(dir, g.sun_dir.xyz), SUN_G);
    let jit = fhash(vec3<f32>(floor(pc.x), floor(pc.y), fq.misc.z * 0.618));
    var tr = 1.0;
    var acc = vec3<f32>(0.0);
    for (var b = 0; b < i32(fq.misc.x); b++) {
        let lo = fq.lo[b].xyz;
        let hi = fq.hi[b].xyz;
        let inv = 1.0 / dir;
        let ta = (lo - ro) * inv;
        let tb = (hi - ro) * inv;
        let t0 = max(max(min(ta.x, tb.x), min(ta.y, tb.y)), max(min(ta.z, tb.z), 0.0));
        let t1 = min(min(min(max(ta.x, tb.x), max(ta.y, tb.y)), max(ta.z, tb.z)), scene);
        if (t1 <= t0) {
            continue;
        }
        let sig = fq.lo[b].w;
        let steps = clamp(ceil((t1 - t0) / max(g.fog_far.z, 0.03)), 6.0, 72.0);
        let dt = (t1 - t0) / steps;
        let ts = exp(-sig * dt);
        let size = hi - lo;
        var t = t0 + dt * jit;
        for (var k = 0; k < 72; k++) {
            if (f32(k) >= steps) {
                break;
            }
            let wp = ro + dir * t;
            var uvw = clamp((wp - lo) / size, vec3<f32>(0.5 / 64.0), vec3<f32>(1.0 - 0.5 / 64.0));
            uvw.z = (uvw.z + f32(b)) / FOG_SLABS;
            let v = textureSampleLevel(t_fog, s_fog, uvw, 0.0);
            let light = v.rgb + SUN_COL * g.misc.w * v.a * sun_ph * 0.5;
            acc += tr * (1.0 - ts) * fq.col[b].rgb * light;
            tr *= ts;
            t += dt;
        }
    }
    // lasers
    let pix = 2.0 / (g.proj.y * dim.y);
    for (var k = 0; k < i32(fq.misc.y); k++) {
        acc += laser_glow(ro, dir, scene, k, pix);
    }
    if (tr > 0.999 && max(acc.r, max(acc.g, acc.b)) < 0.002) {
        discard;
    }
    return vec4<f32>(acc, 1.0 - tr);
}
