// Final image (post.rs): the scene is rendered into a float target (values above 1 survive: sunlit patches seen
// from a dark room, fire, lamps in fog), then
//   meter:  one workgroup averages log brightness over a grid of the frame (centre-weighted) for view metering
//   bloom:  13-tap downsample chain with a soft threshold (only what is brighter than white glows), tent upsample
//   tone:   view exposure, bloom, then a soft shoulder instead of a hard clip (hue kept, the brightest go to white)

struct PostParams {
    // x = view exposure, y = bloom strength, z = shoulder start, w = 1 on the first downsample (threshold)
    a: vec4<f32>,
    // x = texel size of the source (u), y = (v), z = vignette, w = unused
    b: vec4<f32>,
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
fn threshold(c: vec3<f32>) -> vec3<f32> {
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

@fragment
fn fs_tone(i: FOut) -> @location(0) vec4<f32> {
    var c = textureSampleLevel(src, smp, i.uv, 0.0).rgb * pp.a.x;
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
    if (pp.b.z > 0.0) {
        let d = i.uv - 0.5;
        o *= 1.0 - pp.b.z * dot(d, d) * 1.6;
    }
    return vec4<f32>(o, 1.0);
}

