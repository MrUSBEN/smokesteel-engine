// Fog in-scatter volume (appended to voxel.wgsl for its globals, shadow map, lights and GI). Each fog box gets a
// 64x48x64 grid; every cell stores the light arriving there: rgb = GI ambient + every dynamic light in reach (falloff,
// spot cone, area facing) times its visibility, a = sun visibility from the shadow map. Light visibility is a DDA
// through the full-resolution voxel occupancy (5 cm), so slats, bars and doorways cut sharp shafts into the beams.

@group(1) @binding(0) var occ_tex: texture_3d<u32>;
@group(1) @binding(1) var vol_out: texture_storage_3d<rgba16float, write>;
struct FogParams {
    lo: array<vec4<f32>, 4>,     // xyz box min, w = extinction (1/m)
    hi: array<vec4<f32>, 4>,     // xyz box max
    col: array<vec4<f32>, 4>,    // scattering colour
    la: array<vec4<f32>, 8>,     // lasers: start, w = beam radius
    lb: array<vec4<f32>, 8>,     // end, w = intensity
    lc: array<vec4<f32>, 8>,     // colour
    misc: vec4<f32>,             // x = boxes, y = lasers, z = frame, w = lights to use
};
@group(1) @binding(2) var<uniform> fp: FogParams;

const FDIM: vec3<i32> = vec3<i32>(64, 48, 64);
const VDIM: vec3<i32> = vec3<i32>(480, 80, 512);
const FOG_SCATTER: f32 = 0.5;
/// Light level in a fog cell above which more light adds less (see the end of cs_fog).
const FOG_KNEE: f32 = 2.0;

/// 0 = empty, 1 = glass, 2 = solid at voxel (x, y, z).
fn occ_at(c: vec3<i32>) -> u32 {
    if (any(c < vec3<i32>(0)) || any(c >= VDIM)) {
        return 0u;
    }
    return textureLoad(occ_tex, vec3<i32>(c.x, c.z, c.y), 0).r;
}

/// Fraction of light that gets from `a` to `b` through the voxels (glass lets most through).
fn vis_between(a: vec3<f32>, b: vec3<f32>) -> f32 {
    let o = (a - g.origin.xyz) / VS_M;
    let e = (b - g.origin.xyz) / VS_M;
    let dv = e - o;
    let len = length(dv);
    if (len < 1.0) {
        return 1.0;
    }
    let d = dv / len;
    var cell = vec3<i32>(floor(o));
    let end = vec3<i32>(floor(e));
    let stp = vec3<i32>(sign(d));
    let inv = 1.0 / max(abs(d), vec3<f32>(1e-6));
    var tmax = (select(vec3<f32>(cell) - o, vec3<f32>(cell) + 1.0 - o, d > vec3<f32>(0.0))) * sign(d) * inv;
    tmax = select(vec3<f32>(1e30), max(tmax, vec3<f32>(0.0)), d != vec3<f32>(0.0));
    var t = 1.0;
    // a grid walk crosses one cell face per step: |dx| + |dy| + |dz| steps, not the straight length
    let span = abs(end - cell);
    let n = min(span.x + span.y + span.z + 2, 480);
    for (var k = 0; k < n; k++) {
        if (tmax.x < tmax.y && tmax.x < tmax.z) {
            cell.x += stp.x;
            tmax.x += inv.x;
        } else if (tmax.y < tmax.z) {
            cell.y += stp.y;
            tmax.y += inv.y;
        } else {
            cell.z += stp.z;
            tmax.z += inv.z;
        }
        if (all(cell == end)) {
            return t;
        }
        let m = occ_at(cell);
        if (m == 2u) {
            return 0.0;
        }
        if (m == 1u) {
            t *= 0.7;
        }
    }
    return t;
}

fn sun_vis_map(p: vec3<f32>) -> f32 {
    let sp = g.sun_vp * vec4<f32>(p, 1.0);
    let q = sp.xyz / sp.w;
    let uv = vec2<f32>(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || q.z > 1.0) {
        return 1.0;
    }
    let texel = 1.0 / f32(textureDimensions(shadow_map).x);
    var s = 0.0;
    for (var k = 0; k < 4; k++) {
        let o = vec2<f32>(f32(k & 1) - 0.5, f32(k >> 1) - 0.5) * texel;
        s += textureSampleCompareLevel(shadow_map, shadow_smp, uv + o, q.z - 0.001);
    }
    return s * 0.25;
}

@compute @workgroup_size(4, 4, 4)
fn cs_fog(@builtin(global_invocation_id) id: vec3<u32>) {
    let b = i32(id.z) / FDIM.z;
    if (b >= i32(fp.misc.x) || i32(id.x) >= FDIM.x || i32(id.y) >= FDIM.y) {
        return;
    }
    let lc = vec3<f32>(f32(id.x), f32(id.y), f32(i32(id.z) - b * FDIM.z)) + 0.5;
    let lo = fp.lo[b].xyz;
    let hi = fp.hi[b].xyz;
    let p = lo + lc / vec3<f32>(FDIM) * (hi - lo);
    // ambient: what the GI probes see up and down, averaged (fog scatters every way)
    var light = (gi_irr(p, vec3<f32>(0.0, 1.0, 0.0)) + gi_irr(p, vec3<f32>(0.0, -1.0, 0.0))) * 0.5;
    let nl = min(u32(g.misc.x), u32(fp.misc.w));
    for (var i = 0u; i < nl; i++) {
        let l = lights[i];
        let lv = l.p.xyz - p;
        let d = length(lv);
        if (d >= l.p.w) {
            continue;
        }
        let ld = lv / max(d, 1e-4);
        var a = clamp(1.0 - d / l.p.w, 0.0, 1.0);
        a = a * a;
        if (l.c.w > 0.0) {
            a *= smoothstep(l.c.w, mix(l.c.w, 1.0, 0.35), dot(-ld, l.d.xyz));
        }
        if (l.d.w > 0.0) {
            a *= max(dot(-ld, l.d.xyz), 0.0) * 1.6;
        }
        if (a < 0.002) {
            continue;
        }
        light += l.c.rgb * a * vis_between(p, l.p.xyz);
    }
    // lights that overlap in fog add up, but the in-scatter rolls off past FOG_KNEE (as the eye and film do) so
    // two spots crossing in a dense cloud stay a bright core instead of a white wall
    let lm = max(light.r, max(light.g, light.b));
    light *= 1.0 / (1.0 + max(lm - FOG_KNEE, 0.0) / FOG_KNEE);
    // a medium scatters what reaches it over the whole sphere, a matte wall over a hemisphere: half as bright
    textureStore(vol_out, vec3<i32>(id), vec4<f32>(light * FOG_SCATTER, sun_vis_map(p)));
}
