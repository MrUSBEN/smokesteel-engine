// Final image (post.rs): the scene is rendered into a float target (values above 1 survive: sunlit patches seen
// from a dark room, fire, lamps in fog), then
//   meter:  one workgroup averages log brightness over a grid of the frame (centre-weighted) for view metering
//   bloom:  13-tap downsample chain with a soft threshold (only what is brighter than white glows), tent upsample
//   tone:   upscale where the scene is smaller than the window, view exposure, bloom, then a soft shoulder instead of a hard clip (hue kept, the brightest go to white)

struct PostParams {
    // x = view exposure, y = bloom strength, z = shoulder start, w = 1 on the first downsample (threshold); in the
    // tone pass w = time (s)
    a: vec4<f32>,
    // x = texel size of the source (u), y = (v), z = vignette, w = fume rectangles in use (tone pass)
    b: vec4<f32>,
    // fume shimmer over acid (tone pass only): uv rectangles (left, top, right, bottom = the liquid's surface)
    haze: array<vec4<f32>, 14>,
};
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var smp: sampler;
@group(0) @binding(2) var<uniform> pp: PostParams;
@group(0) @binding(3) var bloom: texture_2d<f32>;

struct FOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_post(@builtin(vertex_index) i: u32) -> FOut {
    var o: FOut;
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    o.clip = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}

fn lum(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

/// Bright part only: a soft knee around 1 (display white), so ordinary surfaces never glow.
fn threshold(c0: vec3<f32>) -> vec3<f32> {
    // (a pixel that is not a number would spread into a black block here)
    let c = clamp(c0, vec3<f32>(0.0), vec3<f32>(200.0));
    let l = max(c.r, max(c.g, c.b));
    let knee = 0.35;
    let t = 1.0;
    var s = clamp(l - t + knee, 0.0, 2.0 * knee);
    s = s * s / (4.0 * knee + 1e-4);
    let w = max(s, l - t) / max(l, 1e-4);
    return c * w;
}

fn karis(c: vec3<f32>) -> f32 {
    return 1.0 / (1.0 + lum(c));
}

@fragment
fn fs_down(i: FOut) -> @location(0) vec4<f32> {
    let t = pp.b.xy;
    let uv = i.uv;
    let a = textureSampleLevel(src, smp, uv + t * vec2<f32>(-2.0, -2.0), 0.0).rgb;
    let b = textureSampleLevel(src, smp, uv + t * vec2<f32>(0.0, -2.0), 0.0).rgb;
    let c = textureSampleLevel(src, smp, uv + t * vec2<f32>(2.0, -2.0), 0.0).rgb;
    let d = textureSampleLevel(src, smp, uv + t * vec2<f32>(-2.0, 0.0), 0.0).rgb;
    let e = textureSampleLevel(src, smp, uv, 0.0).rgb;
    let f = textureSampleLevel(src, smp, uv + t * vec2<f32>(2.0, 0.0), 0.0).rgb;
    let g = textureSampleLevel(src, smp, uv + t * vec2<f32>(-2.0, 2.0), 0.0).rgb;
    let h = textureSampleLevel(src, smp, uv + t * vec2<f32>(0.0, 2.0), 0.0).rgb;
    let k = textureSampleLevel(src, smp, uv + t * vec2<f32>(2.0, 2.0), 0.0).rgb;
    let j = textureSampleLevel(src, smp, uv + t * vec2<f32>(-1.0, -1.0), 0.0).rgb;
    let l = textureSampleLevel(src, smp, uv + t * vec2<f32>(1.0, -1.0), 0.0).rgb;
    let m = textureSampleLevel(src, smp, uv + t * vec2<f32>(-1.0, 1.0), 0.0).rgb;
    let n = textureSampleLevel(src, smp, uv + t * vec2<f32>(1.0, 1.0), 0.0).rgb;
    if (pp.a.w > 0.5) {
        // first level: threshold each group and weight it down by its brightness (no fireflies from one hot texel)
        let g0 = threshold((a + b + d + e) * 0.25);
        let g1 = threshold((b + c + e + f) * 0.25);
        let g2 = threshold((d + e + g + h) * 0.25);
        let g3 = threshold((e + f + h + k) * 0.25);
        let g4 = threshold((j + l + m + n) * 0.25);
        let w0 = karis(g0) * 0.125;
        let w1 = karis(g1) * 0.125;
        let w2 = karis(g2) * 0.125;
        let w3 = karis(g3) * 0.125;
        let w4 = karis(g4) * 0.5;
        let s = g0 * w0 + g1 * w1 + g2 * w2 + g3 * w3 + g4 * w4;
        return vec4<f32>(s / max(w0 + w1 + w2 + w3 + w4, 1e-4), 1.0);
    }
    var s = e * 0.125;
    s += (a + c + g + k) * 0.03125;
    s += (b + d + f + h) * 0.0625;
    s += (j + l + m + n) * 0.125;
    return vec4<f32>(s, 1.0);
}

@fragment
fn fs_up(i: FOut) -> @location(0) vec4<f32> {
    let t = pp.b.xy;
    let uv = i.uv;
    var s = textureSampleLevel(src, smp, uv, 0.0).rgb * 4.0;
    s += (textureSampleLevel(src, smp, uv + vec2<f32>(-t.x, 0.0), 0.0).rgb + textureSampleLevel(src, smp, uv + vec2<f32>(t.x, 0.0), 0.0).rgb
        + textureSampleLevel(src, smp, uv + vec2<f32>(0.0, -t.y), 0.0).rgb + textureSampleLevel(src, smp, uv + vec2<f32>(0.0, t.y), 0.0).rgb) * 2.0;
    s += textureSampleLevel(src, smp, uv - t, 0.0).rgb + textureSampleLevel(src, smp, uv + t, 0.0).rgb
        + textureSampleLevel(src, smp, uv + vec2<f32>(-t.x, t.y), 0.0).rgb + textureSampleLevel(src, smp, uv + vec2<f32>(t.x, -t.y), 0.0).rgb;
    return vec4<f32>(s / 16.0, 1.0);
}

/// Identity below `s`, then an exponential shoulder that reaches 1 only at infinity.
fn shoulder(x: f32, s: f32) -> f32 {
    if (x <= s) {
        return x;
    }
    let r = 1.0 - s;
    return s + r * (1.0 - exp(-(x - s) / r));
}

/// Fume shimmer: how much of the fumes this pixel looks through (0..1) and the wobble it sees the scene with.
fn fumes(uv: vec2<f32>) -> vec3<f32> {
    let n = u32(pp.b.w);
    let t = pp.a.w;
    var w = 0.0;
    for (var k = 0u; k < n; k = k + 1u) {
        let r = pp.haze[k];
        let size = max(r.zw - r.xy, vec2<f32>(1e-4));
        let l = (uv - r.xy) / size;
        if (l.x < 0.0 || l.x > 1.0 || l.y < 0.0 || l.y > 1.08) {
            continue;
        }
        // soft at the sides, thickest just over the surface, thinning as it rises
        let side = smoothstep(0.0, 0.25, l.x) * smoothstep(1.0, 0.75, l.x);
        let rise = smoothstep(0.4, 0.95, l.y) * smoothstep(1.08, 0.97, l.y);
        w = max(w, side * rise);
    }
    if (w <= 0.0) {
        return vec3<f32>(0.0);
    }
    // rising, twisting ripples (in screen space: cheap, and fumes have no hard shape anyway)
    let p = uv * vec2<f32>(260.0, 170.0);
    let dx = sin(p.y * 0.9 + t * 7.0 + sin(p.x * 0.35 + t * 2.3) * 2.0) + 0.5 * sin(p.y * 2.3 + p.x * 0.6 + t * 11.0);
    let dy = cos(p.x * 0.7 - t * 5.0 + sin(p.y * 0.4 - t * 1.7) * 2.0);
    return vec3<f32>(w, vec2<f32>(dx, dy * 0.6) * 0.0008 * w);
}

/// A scene pixel for the upscale: exposed and squeezed under 1, so a lamp does not ring through the filter.
fn squeezed(p: vec2<i32>) -> vec3<f32> {
    let c = clamp(textureLoad(src, clamp(p, vec2<i32>(0), vec2<i32>(textureDimensions(src)) - 1), 0).rgb * pp.a.x, vec3<f32>(0.0), vec3<f32>(200.0));
    return c / (1.0 + max(c.r, max(c.g, c.b)));
}

/// Which way the brightness runs round one pixel (`l r t b` its neighbours, `m` itself): direction and how much of
/// an edge it is, along x and y, times the weight `w`.
fn run_of(m: f32, l: f32, r: f32, t: f32, b: f32, w: f32) -> vec3<f32> {
    let d = vec2<f32>(r - l, b - t);
    let most = max(max(abs(vec2<f32>(r, b) - m), abs(m - vec2<f32>(l, t))), vec2<f32>(1e-5));
    let e = clamp(abs(d) / most, vec2<f32>(0.0), vec2<f32>(1.0));
    return vec3<f32>(d, dot(e, e)) * w;
}

/// The smaller scene at `uv` of the window: 12 pixels weighted by a Lanczos-like kernel turned and stretched along
/// the edge there (the method of AMD's FSR 1 EASU), kept within the four pixels round the point.
fn upscaled(uv: vec2<f32>) -> vec3<f32> {
    let q = uv * vec2<f32>(textureDimensions(src)) - 0.5;
    let o = vec2<i32>(floor(q));
    let f = q - floor(q);
    var at = array<vec2<i32>, 12>(vec2<i32>(0, 0), vec2<i32>(1, 0), vec2<i32>(0, 1), vec2<i32>(1, 1), vec2<i32>(0, -1), vec2<i32>(1, -1), vec2<i32>(-1, 0), vec2<i32>(2, 0), vec2<i32>(-1, 1), vec2<i32>(2, 1), vec2<i32>(0, 2), vec2<i32>(1, 2));
    var c: array<vec3<f32>, 12>;
    var l: array<f32, 12>;
    for (var k = 0; k < 12; k++) {
        c[k] = squeezed(o + at[k]);
        l[k] = dot(c[k], vec3<f32>(0.5, 1.0, 0.5));
    }
    let g = run_of(l[0], l[6], l[1], l[4], l[2], (1.0 - f.x) * (1.0 - f.y)) + run_of(l[1], l[0], l[7], l[5], l[3], f.x * (1.0 - f.y))
        + run_of(l[2], l[8], l[3], l[0], l[10], (1.0 - f.x) * f.y) + run_of(l[3], l[2], l[9], l[1], l[11], f.x * f.y);
    let flat_ = dot(g.xy, g.xy) < 3e-5;
    let dir = select(normalize(g.xy + vec2<f32>(1e-9, 0.0)), vec2<f32>(1.0, 0.0), flat_);
    let edge = g.z * g.z * 0.25;
    let stretch = 1.0 / max(abs(dir.x), abs(dir.y));
    let len = vec2<f32>(1.0 + (stretch - 1.0) * edge, 1.0 - 0.5 * edge);
    let lobe = 0.5 - 0.29 * edge;
    var s = vec3<f32>(0.0);
    var w = 0.0;
    for (var k = 0; k < 12; k++) {
        let d = vec2<f32>(at[k]) - f;
        let v = vec2<f32>(dot(d, dir), dot(d, vec2<f32>(-dir.y, dir.x))) * len;
        let r = min(dot(v, v), 1.0 / lobe);
        let a = 0.4 * r - 1.0;
        let b = lobe * r - 1.0;
        let t = (1.5625 * a * a - 0.5625) * b * b;
        s += c[k] * t;
        w += t;
    }
    let lo = min(min(c[0], c[1]), min(c[2], c[3]));
    let hi = max(max(c[0], c[1]), max(c[2], c[3]));
    let r = clamp(s / w, lo, hi);
    return r / max(1.0 - max(r.r, max(r.g, r.b)), 1e-3);
}

@fragment
fn fs_tone(i: FOut) -> @location(0) vec4<f32> {
    let f = fumes(i.uv);
    return tone(textureSampleLevel(src, smp, i.uv + f.yz, 0.0).rgb * pp.a.x, i.uv, f);
}

@fragment
fn fs_tone_up(i: FOut) -> @location(0) vec4<f32> {
    let f = fumes(i.uv);
    return tone(upscaled(i.uv + f.yz), i.uv, f);
}

fn tone(c0: vec3<f32>, uv: vec2<f32>, f: vec3<f32>) -> vec4<f32> {
    var c = c0;
    // a sickly yellow-green cast where the fumes hang
    c *= mix(vec3<f32>(1.0), vec3<f32>(0.95, 1.03, 0.88), f.x * 0.15);
    if (pp.a.y > 0.0) {
        c += textureSampleLevel(bloom, smp, uv, 0.0).rgb * pp.a.y;
    }
    c = max(c, vec3<f32>(0.0));
    // compress by the brightest channel so hues hold, then let what is far past white wash out to white (a lamp,
    // the sun on a white wall), as film does
    let m = max(c.r, max(c.g, c.b));
    let tm = shoulder(m, pp.a.z);
    var o = c * (tm / max(m, 1e-5));
    let over = clamp((m - 1.0) / 3.0, 0.0, 1.0);
    o = mix(o, vec3<f32>(tm), over * over * 0.6);
    // film-like contrast (which deepens colours too: a little of that is taken back)
    o = mix(o, o * o * (3.0 - 2.0 * o), 0.22);
    o = max(mix(vec3<f32>(dot(o, vec3<f32>(0.3, 0.59, 0.11))), o, 0.93), vec3<f32>(0.0));
    if (pp.b.z > 0.0) {
        let d = uv - 0.5;
        o *= 1.0 - pp.b.z * dot(d, d) * 1.6;
    }
    return vec4<f32>(o, 1.0);
}

