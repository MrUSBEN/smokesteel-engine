// Final image (post.rs): the scene is rendered into a float target (values above 1 survive: sunlit patches seen
// from a dark room, fire, lamps in fog), then
//   meter:  one workgroup averages log brightness over a grid of the frame (centre-weighted) for view metering
//   bloom:  13-tap downsample chain with a soft threshold (only what is brighter than white glows), tent upsample
//   tone:   view exposure, bloom, then a soft shoulder instead of a hard clip (hue kept, the brightest go to white)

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

@fragment
fn fs_tone(i: FOut) -> @location(0) vec4<f32> {
    let f = fumes(i.uv);
    var c = textureSampleLevel(src, smp, i.uv + f.yz, 0.0).rgb * pp.a.x;
    // a sickly yellow-green cast where the fumes hang
    c *= mix(vec3<f32>(1.0), vec3<f32>(0.95, 1.03, 0.88), f.x * 0.15);
    if (pp.a.y > 0.0) {
        c += textureSampleLevel(bloom, smp, i.uv, 0.0).rgb * pp.a.y;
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
        let d = i.uv - 0.5;
        o *= 1.0 - pp.b.z * dot(d, d) * 1.6;
    }
    return vec4<f32>(o, 1.0);
}

