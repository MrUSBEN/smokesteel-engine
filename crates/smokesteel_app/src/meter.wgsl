// View metering (post.rs): one workgroup averages log brightness over a 64 x 36 grid of the frame.
fn lum(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

@group(0) @binding(0) var m_src: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> m_out: array<f32, 4>;
var<workgroup> part: array<vec3<f32>, 256>;

@compute @workgroup_size(16, 16, 1)
fn cs_meter(@builtin(local_invocation_index) li: u32, @builtin(local_invocation_id) lid: vec3<u32>) {
    let dim = vec2<f32>(textureDimensions(m_src));
    // 64 x 36 samples, each thread takes a 4 x 2 patch of them (some threads share the last rows)
    var s = 0.0;
    var w = 0.0;
    var hot = 0.0;
    for (var py = 0u; py < 3u; py++) {
        for (var px = 0u; px < 4u; px++) {
            let gx = lid.x * 4u + px;
            let gy = lid.y * 3u + py;
            if (gy >= 36u) {
                continue;
            }
            let uv = (vec2<f32>(f32(gx), f32(gy)) + 0.5) / vec2<f32>(64.0, 36.0);
            let c = textureLoad(m_src, vec2<i32>(uv * dim), 0).rgb;
            let d = uv - 0.5;
            // centre-weighted: what you look at counts most
            let k = 1.0 - 1.2 * dot(d, d);
            s += log2(max(lum(c), 1e-3)) * k;
            w += k;
            // share of the view blown past white
            hot += select(0.0, k, max(c.r, max(c.g, c.b)) > 1.3);
        }
    }
    part[li] = vec3<f32>(s, w, hot);
    workgroupBarrier();
    var stride = 128u;
    while (stride > 0u) {
        if (li < stride) {
            part[li] = part[li] + part[li + stride];
        }
        workgroupBarrier();
        stride = stride / 2u;
    }
    if (li == 0u) {
        let r = part[0];
        m_out[0] = exp2(r.x / max(r.y, 1e-3));
        m_out[1] = 1.0;
        m_out[2] = r.z / max(r.y, 1e-3);
    }
}
