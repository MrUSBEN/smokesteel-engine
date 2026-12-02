// Screen-space fluid rendering for the water particles (appended to voxel.wgsl, shares its globals):
//   zres:    MSAA scene depth (sample 0) -> linear eye depth (R32F)
//   wdepth:  particles as sphere impostors -> nearest water surface depth (R32F, own depth test)
//   wthick:  particles additively -> water thickness along the view ray (r) and foam (g)
//   blur:    separable bilateral blur of the surface depth (keeps edges) and plain blur of thickness/foam
//   wcomp:   normals from the smoothed depth; refraction of the opaque scene, Beer-Lambert absorption, Fresnel
//            reflection of the room/sky, sun specular with shadow, foam on fast water; writes the water's depth.

@group(1) @binding(0) var t_a: texture_2d<f32>;
@group(1) @binding(1) var t_b: texture_2d<f32>;
@group(1) @binding(2) var t_c: texture_2d<f32>;
@group(1) @binding(3) var t_msd: texture_depth_multisampled_2d;
@group(1) @binding(4) var s_lin: sampler;

const NEAR: f32 = 0.02;
const FAR: f32 = 60.0;
fn lin_depth(z: f32) -> f32 {
    return NEAR * FAR / (FAR - z * (FAR - NEAR));
}
fn ndc_depth(l: f32) -> f32 {
    return FAR * (l - NEAR) / (l * (FAR - NEAR));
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
    o.c = vec4<f32>(lin, 0.0, 0.0, 0.0);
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
fn blur_px(d0: f32) -> f32 {
    // pixels covering ~4 cm of water surface at this depth
    let h = f32(textureDimensions(t_b).y);
    return clamp(0.04 * g.proj.y * h * 0.5 / d0, 1.0, 16.0);
}

@fragment
fn fs_blur_h(i: FOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(i.clip.xy);
    let d0 = textureLoad(t_b, p, 0).r;
    let dim = vec2<i32>(textureDimensions(t_b));
    let rad = blur_px(max(d0, 0.05));
    let n = i32(ceil(rad));
    let s2 = 2.0 * (rad * 0.5) * (rad * 0.5);
    var dz = 0.0;
    var wz = 0.0;
    var th = vec2<f32>(0.0);
    var wt = 0.0;
    for (var k = -n; k <= n; k++) {
        let q = clamp(p + vec2<i32>(k, 0), vec2<i32>(0), dim - 1);
        let ws = exp(-f32(k * k) / s2);
        th += textureLoad(t_a, q, 0).rg * ws;
        wt += ws;
        if (d0 > 0.0) {
            let dq = textureLoad(t_b, q, 0).r;
            if (dq > 0.0) {
                let e = (dq - d0) / 0.05;
                let w = ws * exp(-e * e);
                dz += dq * w;
                wz += w;
            }
        }
    }
    let z = select(0.0, dz / max(wz, 1e-6), d0 > 0.0);
    return vec4<f32>(z, th / wt, 1.0);
}

@fragment
fn fs_blur_v(i: FOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(i.clip.xy);
    let c0 = textureLoad(t_c, p, 0);
    let d0 = c0.r;
    let dim = vec2<i32>(textureDimensions(t_c));
    let rad = blur_px(max(d0, 0.05));
    let n = i32(ceil(rad));
    let s2 = 2.0 * (rad * 0.5) * (rad * 0.5);
    var dz = 0.0;
    var wz = 0.0;
    var th = vec2<f32>(0.0);
    var wt = 0.0;
    for (var k = -n; k <= n; k++) {
        let q = clamp(p + vec2<i32>(0, k), vec2<i32>(0), dim - 1);
        let cq = textureLoad(t_c, q, 0);
        let ws = exp(-f32(k * k) / s2);
        th += cq.gb * ws;
        wt += ws;
        if (d0 > 0.0 && cq.r > 0.0) {
            let e = (cq.r - d0) / 0.05;
            let w = ws * exp(-e * e);
            dz += cq.r * w;
            wz += w;
        }
    }
    let z = select(0.0, dz / max(wz, 1e-6), d0 > 0.0);
    return vec4<f32>(z, th / wt, 1.0);
}

// ---------------- composite ----------------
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
    let foam = clamp(f.b, 0.0, 1.0);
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
    let n = normalize(g.cam_right.xyz * nv.x + g.cam_up.xyz * nv.y + back * nv.z);
    let wpos = g.cam_pos.xyz + g.cam_fwd.xyz * d + g.cam_right.xyz * vp.x + g.cam_up.xyz * vp.y;
    let v = normalize(g.cam_pos.xyz - wpos);
    let ndv = max(dot(n, v), 0.0);
    let fres = 0.02 + 0.98 * pow(1.0 - ndv, 5.0);

    // refraction: bend the background by the surface normal, more for thicker water; never pull in things in front
    let uv0 = (pf + 0.5) / dim;
    var ruv = uv0 + vec2<f32>(nv.x, -nv.y) * (0.035 * clamp(thick * 4.0, 0.15, 1.0)) * g.proj.y / max(d, 0.3);
    ruv = clamp(ruv, vec2<f32>(0.0), vec2<f32>(1.0));
    let rz = textureLoad(t_b, vec2<i32>(ruv * dim), 0).r;
    if (rz < d) {
        ruv = uv0;
    }
    let bg = textureSampleLevel(t_a, s_lin, ruv, 0.0).rgb;

    // light at the surface
    let ndl = max(dot(n, g.sun_dir.xyz), 0.0);
    var sh = 1.0;
    if (g.sun_dir.w > 0.5) {
        sh = shadow(wpos, n);
    }
    let amb = mix(vec3<f32>(0.353, 0.298, 0.243), vec3<f32>(0.910, 0.941, 1.0), n.y * 0.5 + 0.5) * 0.62;
    var light = amb + ndl * sh * vec3<f32>(1.0, 0.941, 0.847) * 0.85;
    for (var k = 0; k < 3; k++) {
        let lc = g.light_col[k].rgb;
        if (dot(lc, lc) > 0.0) {
            let lv = g.light_pos[k].xyz - wpos;
            let ld = length(lv);
            let a = clamp(1.0 - ld / g.light_pos[k].w, 0.0, 1.0);
            light += lc * (a * a);
        }
    }

    // Beer-Lambert absorption (red goes first) plus in-scattered blue-green
    let absorb = exp(-thick * vec3<f32>(3.2, 1.25, 0.75));
    let scatter = vec3<f32>(0.06, 0.22, 0.30) * light * (1.0 - absorb.g);
    var col = bg * absorb + scatter;
    // reflection of the room: dark walls low, sky above (open ceiling)
    let r = reflect(-v, n);
    let env = mix(vec3<f32>(0.3, 0.31, 0.33), g.fog.rgb * 1.05, smoothstep(-0.05, 0.6, r.y));
    col = mix(col, env, fres);
    let hv = normalize(g.sun_dir.xyz + v);
    col += vec3<f32>(1.0, 0.97, 0.9) * pow(max(dot(n, hv), 0.0), 220.0) * sh * 1.6 * smoothstep(0.0, 0.03, thick);
    col = mix(col, vec3<f32>(0.9, 0.94, 0.97) * min(light, vec3<f32>(1.1)), foam * 0.85);

    var o: COut;
    let edge = smoothstep(0.0, 0.012, thick);
    o.c = vec4<f32>(fog_mix(min(col, vec3<f32>(1.0)), wpos), edge);
    o.depth = ndc_depth(d);
    return o;
}
