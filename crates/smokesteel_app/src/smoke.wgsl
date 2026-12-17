// Volumetric smoke raymarch (appended after fluid.wgsl). The density grid (smoke_vol.rs) holds per voxel:
// r = sqrt(extinction / SIGMA_MAX), g = albedo, b = sun transmittance through the smoke. Rays stop at the opaque
// scene; light = sky ambient (dimmer deep inside) + sun through smoke and world shadow + the dynamic point lights.
// Animated value-noise erodes the 10 cm grid into wisps. Output is premultiplied.

@group(2) @binding(0) var t_smoke: texture_3d<f32>;
@group(2) @binding(1) var s_smoke: sampler;
// albedo colour (rgb) per voxel: tinted gases keep their tint
@group(2) @binding(2) var t_tint: texture_3d<f32>;

// Big clouds (`Game::clouds`): analytic shapes eroded by world-pinned noise, marched after the near smoke.
struct CloudU {
    p: vec4<f32>,   // position, kind (0 show, 1 plume)
    a: vec4<f32>,   // show: cap height, cap radius, stem radius, fireball radius; plume: height, radius, strength
    b: vec4<f32>,   // show: heat, ground ring radius, ring strength, fade; plume: wind x, wind z, fade
    c0: vec4<f32>,  // smoke colour, time since it started
    c1: vec4<f32>,  // fire colour
    c2: vec4<f32>,  // dust colour
};
struct CloudsU {
    n: vec4<u32>,
    c: array<CloudU, 16>,
};
@group(2) @binding(3) var<uniform> clouds: CloudsU;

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

/// A cloud's bounding sphere (centre, radius).
fn cloud_bound(c: CloudU) -> vec4<f32> {
    if (c.p.w < 0.5) {
        let h = c.a.x + c.a.y * 0.6;
        let w = max(max(c.a.y * 1.25, c.b.y + c.a.z * 1.5), c.a.w * 1.2);
        return vec4<f32>(c.p.xyz + vec3<f32>(0.0, h * 0.5, 0.0), length(vec2<f32>(h * 0.5, w)));
    }
    let h = c.a.x;
    let lean = vec3<f32>(c.b.x, 0.0, c.b.y) * h * 0.15;
    return vec4<f32>(c.p.xyz + vec3<f32>(0.0, h * 0.5, 0.0) + lean * 0.5, h * 0.5 + c.a.y * 2.0 + length(lean) * 0.5);
}

fn sdf_soft(d: f32, w: f32) -> f32 {
    return clamp(0.5 - d / max(w, 1e-3), 0.0, 1.0);
}

/// Shape density (0..1, no noise) of cloud `c` at local point `p`: x smoke, y dust, z glowing core.
fn cloud_shape(c: CloudU, p: vec3<f32>) -> vec3<f32> {
    if (c.p.w < 0.5) {
        let cap_y = c.a.x;
        let cap_r = c.a.y;
        let stem_r = c.a.z;
        let ball_r = c.a.w;
        let rxz = length(p.xz);
        // cap: a fat torus rolling over the top, with a dome closing its middle
        let minor = cap_r * 0.48;
        let tq = vec2<f32>(rxz - cap_r * 0.55, p.y - cap_y);
        let d_t = length(tq * vec2<f32>(1.0, 1.25)) - minor;
        let e = vec3<f32>(rxz / (cap_r * 0.8), (p.y - cap_y - minor * 0.25) / (minor * 1.1), 0.0);
        let d_d = (length(e.xy) - 1.0) * minor;
        let cap = sdf_soft(min(d_t, d_d), minor * 0.6);
        // stem: narrow under the cap, flaring at the foot
        let ys = clamp(p.y / max(cap_y, 1.0), 0.0, 1.0);
        let sr = stem_r * (0.8 + 0.5 * (1.0 - ys) * (1.0 - ys) * (1.0 - ys) + 0.3 * ys * ys);
        let d_s = max(rxz - sr, max(-p.y, p.y - cap_y));
        let stem = sdf_soft(d_s, sr * 0.7);
        // dust: the ground ring racing out and the base surge
        let rq = vec2<f32>(rxz - c.b.y, (p.y - stem_r * 0.4) * 1.8);
        let ring = sdf_soft(length(rq) - stem_r * 1.1, stem_r * 0.9) * c.b.z;
        // the base surge spreads out and thins as it ages (same smoke over a wider skirt)
        let spread = 1.0 + 0.7 * (1.0 - exp(-c.c0.w / 45.0));
        let bq = vec2<f32>(rxz / (cap_r * 0.75 * spread), p.y / (stem_r * 1.6 * (0.7 + 0.3 * spread)));
        let base = sdf_soft((length(bq) - 1.0) * stem_r, stem_r * 0.8 * spread) * 0.8 / (spread * spread);
        // fireball: glowing core in the cap (and on the ground early)
        let core = sdf_soft(length(vec3<f32>(p.x, (p.y - cap_y) * 1.2, p.z)) - ball_r, ball_r * 0.8);
        return vec3<f32>(max(cap, stem), max(ring, base), core) * c.b.w;
    }
    // plume: a column widening as it rises, leaning downwind
    let h = c.a.x;
    let r = c.a.y;
    let y = p.y / max(h, 1.0);
    let off = vec2<f32>(c.b.x, c.b.y) * p.y * 0.15;
    let rr = r * (0.5 + 1.5 * y);
    let d = length(p.xz - off) - rr;
    let k = sdf_soft(d, rr * 0.8) * smoothstep(1.0, 0.55, y) * step(0.0, p.y);
    return vec3<f32>(k * c.b.z * (0.5 + 0.5 * c.a.z), 0.0, smoothstep(0.12, 0.0, y) * k * c.b.z * c.a.z);
}

/// Noise (0..1) eroding a cloud: three octaves pinned to the world, rising and rolling with time.
fn cloud_noise(c: CloudU, p: vec3<f32>, wp: vec3<f32>, time: f32) -> f32 {
    var q = wp;
    if (c.p.w < 0.5) {
        // the cap rolls: up the middle, out over the top, down the outside (rotate around the torus tube)
        let cap_r = c.a.y;
        let rxz = max(length(p.xz), 1e-3);
        let ctr = cap_r * 0.55;
        let tq = vec2<f32>(rxz - ctr, p.y - c.a.x);
        // the billows run fast while the blast drives them and settle as it ages (motion time saturates at ~25 s:
        // a cloud drifting at rest, not a column with wind blowing through it)
        let mt = 25.0 * (1.0 - exp(-c.c0.w / 25.0));
        let ang = mt * 0.05;
        let cs = cos(ang);
        let sn = sin(ang);
        let rq = vec2<f32>(tq.x * cs - tq.y * sn, tq.x * sn + tq.y * cs);
        let inc = smoothstep(c.a.x * 0.6, c.a.x * 0.8, p.y);
        let rolled = vec3<f32>(p.x / rxz * (ctr + rq.x), c.a.x + rq.y, p.z / rxz * (ctr + rq.x));
        q = c.p.xyz + mix(p - vec3<f32>(0.0, mt * c.a.z * 0.15, 0.0), rolled, inc);
    } else {
        q = wp - vec3<f32>(c.b.x, 2.5, c.b.y) * time;
    }
    // billows a cap-tube across, then cauliflower lumps, then detail (bigger clouds, bigger billows)
    let s = select(1.0 / max(c.a.z * 0.6, 2.5), 1.0 / max(c.a.y * 0.22, 3.0), c.p.w < 0.5);
    let f = q * s;
    let b = vnoise(f);
    let l = 1.0 - abs(vnoise(f * 2.3 + 5.1) * 2.0 - 1.0);
    return b * 0.55 + l * 0.35 + vnoise(f * 5.3 + 1.7) * 0.1;
}

/// March the big clouds along pixel `pc` up to the scene's linear depth `zs`; premultiplied.
fn cloud_march(pc: vec2<f32>, zs: f32) -> vec4<f32> {
    let n = min(clouds.n.x, 16u);
    if (n == 0u) {
        return vec4<f32>(0.0);
    }
    let dim = vec2<f32>(textureDimensions(t_b));
    let ndc = vec2<f32>(pc.x / dim.x * 2.0 - 1.0, 1.0 - pc.y / dim.y * 2.0);
    let fwd = g.cam_fwd.xyz;
    let dir = normalize(fwd + g.cam_right.xyz * (ndc.x / g.proj.x) + g.cam_up.xyz * (ndc.y / g.proj.y));
    let ro = g.cam_pos.xyz;
    let scene = zs / max(dot(dir, fwd), 1e-3);
    var t0 = 1e9;
    var t1 = 0.0;
    var hit = 0u;
    for (var i = 0u; i < n; i++) {
        let b = cloud_bound(clouds.c[i]);
        let oc = ro - b.xyz;
        let bb = dot(oc, dir);
        let cc = dot(oc, oc) - b.w * b.w;
        let h = bb * bb - cc;
        if (h > 0.0) {
            let sq = sqrt(h);
            let a0 = max(-bb - sq, 0.0);
            let a1 = min(-bb + sq, scene);
            if (a1 > a0) {
                t0 = min(t0, a0);
                t1 = max(t1, a1);
                hit |= 1u << i;
            }
        }
    }
    if (hit == 0u) {
        return vec4<f32>(0.0);
    }
    // big steps through air, a third of that inside the cloud (crisper edges up close for the same cost); with many
    // clouds on one ray, fewer light samples each (the cost is steps x clouds x samples)
    let big = (t1 - t0) / 72.0;
    let nlight = select(3, 2, countOneBits(hit) > 2u);
    let time = g.smoke_max.w;
    var t = t0 + big * hash13(vec3<f32>(floor(pc.x), floor(pc.y), fract(time) * 61.0));
    var tr = 1.0;
    var acc = vec3<f32>(0.0);
    let sd = normalize(g.sun_dir.xyz);
    let sun = sun_c() * 1.1;
    for (var k = 0; k < 110; k++) {
        if (t >= t1 || tr < 0.02) {
            break;
        }
        let wp = ro + dir * t;
        // steps: a third of the air step inside a cloud, but never finer than 1.5 % of the distance (far detail is
        // sub-pixel; standing inside a 100 m cloud used to take 200 fine steps a pixel)
        var stp = big;
        var any = false;
        var sig = 0.0;
        var alb = vec3<f32>(0.0);
        var emit = vec3<f32>(0.0);
        var tsun = 0.0;
        var low = 0.0;
        for (var i = 0u; i < n; i++) {
            if ((hit & (1u << i)) == 0u) {
                continue;
            }
            let c = clouds.c[i];
            let p = wp - c.p.xyz;
            let sh = cloud_shape(c, p);
            let tot = sh.x + sh.y;
            if (tot < 0.01) {
                continue;
            }
            any = true;
            let nz = cloud_noise(c, p, wp, time);
            let dens = clamp((tot * 2.0 - (1.0 - nz) * 1.9) * 2.5, 0.0, 1.0);
            if (dens <= 0.0) {
                continue;
            }
            let s = dens * select(0.05, 0.035, c.p.w < 0.5);
            sig += s;
            alb += s * mix(c.c0.rgb, c.c2.rgb, sh.y / tot);
            // light toward the sun: the shape (no noise) at three distances
            let len = select(c.a.y * 0.5, c.a.x * 0.3, c.p.w < 0.5);
            var od = 0.0;
            for (var j = 1; j <= nlight; j++) {
                let q = p + sd * (len * f32(j) * f32(j) * 0.25);
                let s2 = cloud_shape(c, q);
                od += (s2.x + s2.y) * len * f32(2 * j - 1) * 0.25;
            }
            // single scattering plus a softer multiple-scattering term (light bouncing through the cloud)
            tsun += s * (exp(-od * 0.035 * 1.2) + 0.35 * exp(-od * 0.035 * 0.25));
            // the fireball glows (white-hot core, orange edge), the stem's foot glows over the ground fires
            let hot = select(0.6 * c.b.z * smoothstep(0.15, 0.0, p.y / max(c.a.x, 1.0)), c.b.x * c.b.x, c.p.w < 0.5);
            if (c.p.w < 0.5) {
                emit += s * c.c1.rgb * (sh.z * hot * mix(6.0, 30.0, sh.z * hot) + hot * 0.4 * sh.x / tot);
            } else {
                // a fire column's foot: flame tongues where the (already sampled) billow noise peaks, more of them
                // low down, yellow-white at the base going deep orange-red as they rise; the smoke above is only
                // lit from below. (Was one even orange glow over the whole foot: a flat blob.)
                let yy = clamp(p.y / max(c.a.x * 0.15, 1.0), 0.0, 1.0);
                let rr = length(p.xz) / max(c.a.y, 1.0);
                // flame tongues: their own narrow, tall noise rising at ~3 m/s and leaning downwind with height,
                // cut off higher up so they thin out as they rise. (Play-test 8: contour lines of the billow noise,
                // which scrolls with the wind, swept sideways across walls like fast orange wind.) Two noise
                // lookups, only inside the foot.
                let core = smoothstep(0.7, 0.1, rr + yy * 0.45);
                var tongue = 0.0;
                if (core > 0.0 && yy < 1.0) {
                    let lean = vec3<f32>(c.b.x, 0.0, c.b.y) * (0.2 * max(p.y, 0.0));
                    let fq = (wp - lean) * vec3<f32>(1.6, 0.55, 1.6) - vec3<f32>(0.0, time * 1.6, 0.0);
                    let fl = vnoise(fq) * 0.7 + vnoise(fq * 2.7 + vec3<f32>(3.1, 1.7, 5.3)) * 0.3;
                    let cut = 0.55 + 0.3 * yy;
                    // up close the flame cards on the burning faces (`fs_flame`) carry the flames: the column's
                    // coarse tongues fade in past ~15 m so the two never double up
                    let near = smoothstep(12.0, 30.0, length(wp - g.cam_pos.xyz));
                    tongue = smoothstep(cut, cut + 0.06, fl) * core * 1.6 * near;
                }
                let col = mix(vec3<f32>(1.0, 0.62, 0.22), c.c1.rgb * vec3<f32>(0.85, 0.32, 0.12), yy);
                emit += s * (col * sh.z * hot * tongue * 16.0 + c.c1.rgb * hot * 0.02 * core * (1.0 - yy) * (1.0 - yy) * sh.x / tot);
            }
            low += s * clamp(1.0 - p.y / max(c.a.x, 1.0), 0.0, 1.0);
        }
        if (any) {
            stp = max(big / 3.0, min(t * 0.015, big));
        }
        if (sig > 0.0) {
            let a = alb / sig;
            let ts_ = tsun / sig;
            let under = low / sig;
            // sky from above, ground bounce from below, sun through the cloud; the dark underside of a big cloud
            let amb = mix(ground_amb(), sky_amb() * 1.3, 0.55 + 0.35 * (1.0 - under)) * (0.6 + 0.4 * min(ts_, 1.0));
            // forward scattering: brighter looking toward the sun through thin edges
            let mu = dot(dir, sd);
            let phase = 0.8 + 0.9 * pow(max(mu, 0.0), 6.0);
            var light = (amb + sun * ts_ * phase) * a * 1.4 + emit / sig;
            light *= g.misc.w;
            let ext = exp(-sig * stp);
            acc += tr * (1.0 - ext) * light;
            tr *= ext;
        }
        t += stp;
    }
    return vec4<f32>(acc, 1.0 - tr);
}

/// Near smoke over the big clouds behind it.
fn smoke_all(pc: vec2<f32>, zs: f32) -> vec4<f32> {
    let c = smoke_march(pc, zs);
    if (c.a > 0.99) {
        return c;
    }
    let cl = cloud_march(pc, zs);
    return c + (1.0 - c.a) * cl;
}

// Full resolution (reference path, `smokeres full`).
@fragment
fn fs_smoke_vol(i: FOut) -> @location(0) vec4<f32> {
    let c = smoke_all(i.clip.xy, textureLoad(t_b, vec2<i32>(i.clip.xy), 0).r);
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
    o.col = smoke_all(vec2<f32>(b) + 1.0, z);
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
