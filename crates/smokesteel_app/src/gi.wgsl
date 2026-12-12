// Voxel global illumination: an irradiance volume of 20 cm probes (appended to voxel.wgsl for its globals, shadow
// map, `gi_tex` and helpers). Each update traces rays from the probes through a coarse copy of the world (4x4x4
// voxels per cell: average colour + how much of it blocks light, glow + how much is glass) and stores what they see
// in six directional bins:
//   miss  -> sky (the room has no ceiling; through a skylight the sky still counts)
//   hit   -> the surface's glow + its colour x (sun at that point, from the shadow map + the probes' own light there)
// The second term feeds earlier results back in, so every update adds one more bounce. Updates run over boxes the
// app schedules: the whole grid at load, around world edits, and a rolling slab, blended over time.

@group(1) @binding(0) var occ: texture_3d<f32>;
@group(1) @binding(1) var emi: texture_3d<f32>;
@group(1) @binding(2) var gi_out: texture_storage_3d<rgba16float, write>;
struct GiParams {
    lo: vec4<u32>,
    size: vec4<u32>,
    // x = blend toward the new result, y = frame seed, z = rays per probe, w = 1 to follow real changes fast
    misc: vec4<f32>,
};
@group(1) @binding(3) var<uniform> gp: GiParams;

const GDIM: vec3<i32> = vec3<i32>(120, 20, 128);

/// Blocked fraction of a cell for a ray entering through a face across `axis` (occ.a packs three 0..16 counts).
fn cov_axis(packed: f32, axis: i32) -> f32 {
    let p = u32(packed);
    return f32((p >> (5u * u32(axis))) & 31u) / 16.0;
}
fn cov_max(packed: f32) -> f32 {
    return max(cov_axis(packed, 0), max(cov_axis(packed, 1), cov_axis(packed, 2)));
}

fn pcg(v: u32) -> u32 {
    let s = v * 747796405u + 2891336453u;
    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}
fn rnd(seed: ptr<function, u32>) -> f32 {
    *seed = pcg(*seed);
    return f32(*seed) / 4294967296.0;
}

/// Stored irradiance of probe cell `c` seen from normal `n` (validity-weighted, 0 if no valid probe).
fn probe_irr(c: vec3<i32>, n: vec3<f32>) -> vec3<f32> {
    let n2 = n * n;
    let k = clamp(c, vec3<i32>(0), GDIM - 1);
    let sx = select(1, 0, n.x > 0.0);
    let sy = select(3, 2, n.y > 0.0);
    let sz = select(5, 4, n.z > 0.0);
    var s = n2.x * textureLoad(gi_tex, vec3<i32>(k.x, k.y + sx * GDIM.y, k.z), 0);
    s += n2.y * textureLoad(gi_tex, vec3<i32>(k.x, k.y + sy * GDIM.y, k.z), 0);
    s += n2.z * textureLoad(gi_tex, vec3<i32>(k.x, k.y + sz * GDIM.y, k.z), 0);
    return s.rgb / max(s.a, 0.02);
}

fn sky(d: vec3<f32>) -> vec3<f32> {
    if (d.y < -0.05) {
        return ground_amb();
    }
    // brighter towards the zenith, the horizon takes the fog colour
    return mix(g.fog.rgb * 0.62, sky_amb(), smoothstep(-0.05, 0.5, d.y));
}

/// How much sun reaches coarse position `o`: 0 behind anything solid, glass lets most of it through.
fn sun_vis(o: vec3<f32>) -> f32 {
    let d = g.sun_dir.xyz;
    var cell = vec3<i32>(floor(o));
    let stp = vec3<i32>(sign(d));
    let inv = 1.0 / max(abs(d), vec3<f32>(1e-6));
    var tmax = (select(vec3<f32>(cell) - o, vec3<f32>(cell) + 1.0 - o, d > vec3<f32>(0.0))) * sign(d) * inv;
    tmax = select(vec3<f32>(1e30), max(tmax, vec3<f32>(0.0)), d != vec3<f32>(0.0));
    var t = 1.0;
    var axis = 0;
    for (var k = 0; k < 200; k++) {
        if (tmax.x < tmax.y && tmax.x < tmax.z) {
            cell.x += stp.x;
            tmax.x += inv.x;
            axis = 0;
        } else if (tmax.y < tmax.z) {
            cell.y += stp.y;
            tmax.y += inv.y;
            axis = 1;
        } else {
            cell.z += stp.z;
            tmax.z += inv.z;
            axis = 2;
        }
        if (any(cell < vec3<i32>(0)) || any(cell >= GDIM)) {
            return t;
        }
        let oc = textureLoad(occ, cell, 0);
        t *= (1.0 - cov_axis(oc.a, axis)) * (1.0 - 0.22 * textureLoad(emi, cell, 0).a);
        if (t < 0.03) {
            return 0.0;
        }
    }
    return t;
}

/// Light leaving a surface hit in `cell` through the face shared with `prev` (normal along `axis`).
fn hit_light(cell: vec3<i32>, prev: vec3<i32>, axis: i32, stp: vec3<i32>, oc: vec4<f32>, em: vec4<f32>) -> vec3<f32> {
    var n = vec3<f32>(0.0);
    n[axis] = -f32(stp[axis]);
    let hp = (vec3<f32>(cell) + vec3<f32>(prev)) * 0.5 + 0.5;
    let ndl = max(dot(n, g.sun_dir.xyz), 0.0);
    var sun = vec3<f32>(0.0);
    if (ndl > 0.0) {
        // the coarse grid answers the sun too (so the result does not depend on where the camera is): the
        // cell in front of the hit cached its visibility last update; march only if it has none yet
        let sc = textureLoad(gi_tex, vec3<i32>(prev.x, prev.y + 6 * GDIM.y, prev.z), 0);
        var vis = sc.r;
        if (sc.a < 0.5) {
            vis = sun_vis(hp + n * 0.02);
        }
        sun = sun_c() * ndl * vis;
    }
    return em.rgb + oc.rgb * (sun + probe_irr(prev, n));
}

/// Radiance arriving at coarse position `o` (cell units) from direction `d`. Partly filled cells are composited
/// by their coverage (a cell 40% full returns 40% of its surface light and passes 60% on), never by a random
/// pick: the same ray always gives the same answer, so probes do not flicker from update to update.
fn trace(o: vec3<f32>, d: vec3<f32>, seed: ptr<function, u32>) -> vec3<f32> {
    var cell = vec3<i32>(floor(o));
    let stp = vec3<i32>(sign(d));
    let inv = 1.0 / max(abs(d), vec3<f32>(1e-6));
    var tmax = (select(vec3<f32>(cell) - o, vec3<f32>(cell) + 1.0 - o, d > vec3<f32>(0.0))) * sign(d) * inv;
    tmax = select(vec3<f32>(1e30), max(tmax, vec3<f32>(0.0)), d != vec3<f32>(0.0));
    var thru = 1.0;
    var acc = vec3<f32>(0.0);
    var axis = 0;
    var prev = cell;
    // 128 cells (25 m) is past any room; a ray that gets that far sees the sky
    for (var k = 0; k < 128; k++) {
        prev = cell;
        if (tmax.x < tmax.y && tmax.x < tmax.z) {
            cell.x += stp.x;
            tmax.x += inv.x;
            axis = 0;
        } else if (tmax.y < tmax.z) {
            cell.y += stp.y;
            tmax.y += inv.y;
            axis = 1;
        } else {
            cell.z += stp.z;
            tmax.z += inv.z;
            axis = 2;
        }
        if (any(cell < vec3<i32>(0)) || any(cell >= GDIM)) {
            return acc + thru * sky(d);
        }
        let oc = textureLoad(occ, cell, 0);
        let em = textureLoad(emi, cell, 0);
        // glass dims what passes through it a little
        thru *= 1.0 - 0.22 * em.a;
        let cv = cov_axis(oc.a, axis);
        if (cv > 0.0) {
            acc += thru * cv * hit_light(cell, prev, axis, stp, oc, em);
            thru *= 1.0 - cv;
            if (thru < 0.03) {
                return acc;
            }
        }
    }
    return acc + thru * sky(d);
}

@compute @workgroup_size(8, 4, 2)
fn cs_gi(@builtin(global_invocation_id) id: vec3<u32>) {
    if (any(id >= gp.size.xyz)) {
        return;
    }
    let c = vec3<i32>(gp.lo.xyz + id);
    let blend = gp.misc.x;
    let here = textureLoad(occ, c, 0);
    if (cov_max(here.a) >= 0.5) {
        // inside a wall: no probe (shading renormalises over the valid neighbours)
        for (var s = 0; s < 6; s++) {
            textureStore(gi_out, vec3<i32>(c.x, c.y + s * GDIM.y, c.z), vec4<f32>(0.0));
        }
        textureStore(gi_out, vec3<i32>(c.x, c.y + 6 * GDIM.y, c.z), vec4<f32>(0.0, 0.0, 0.0, 1.0));
        return;
    }
    var seed = pcg(u32(c.x) + u32(c.y) * 977u + u32(c.z) * 104729u + u32(gp.misc.y) * 7919u);
    let rays = u32(gp.misc.z);
    var bins: array<vec3<f32>, 6>;
    var wsum: array<f32, 6>;
    for (var s = 0; s < 6; s++) {
        bins[s] = vec3<f32>(0.0);
        wsum[s] = 0.0;
    }
    let o = vec3<f32>(c) + 0.5;
    let ga = rnd(&seed);
    for (var r = 0u; r < rays; r++) {
        // stratified sphere directions, rotated each update
        let u = (f32(r) + rnd(&seed)) / f32(rays);
        let z = 1.0 - 2.0 * u;
        let phi = 6.2831853 * fract(f32(r) * 0.618034 + ga);
        let rr = sqrt(max(1.0 - z * z, 0.0));
        let d = vec3<f32>(rr * cos(phi), z, rr * sin(phi));
        let l = trace(o, d, &seed);
        var w = array<f32, 6>(max(d.x, 0.0), max(-d.x, 0.0), max(d.y, 0.0), max(-d.y, 0.0), max(d.z, 0.0), max(-d.z, 0.0));
        for (var s = 0; s < 6; s++) {
            bins[s] += l * w[s];
            wsum[s] += w[s];
        }
    }
    for (var s = 0; s < 6; s++) {
        let p = vec3<i32>(c.x, c.y + s * GDIM.y, c.z);
        let was = textureLoad(gi_tex, p, 0);
        let now = vec4<f32>(bins[s] / max(wsum[s], 1e-4), 1.0);
        // an invalid probe that just became valid takes the new value outright; otherwise blend slowly, faster
        // where the light really changed (a wall came down, a lamp went out) so history does not lag behind it
        // (only for jobs around an edit, gp.misc.w = 1: the rolling refresh just averages, so the ray noise of a
        // dim room lit through a slit never reads as a change and crawls about; a noise floor keeps dim probes calm)
        let diff = length(now.rgb - was.rgb) / (length(was.rgb) + 0.15);
        let fast = gp.misc.w * smoothstep(0.4, 1.2, diff);
        let k = select(clamp(blend * (1.0 + 6.0 * fast), 0.0, 1.0), 1.0, was.a < 0.5);
        textureStore(gi_out, p, mix(was, now, k));
    }
    textureStore(gi_out, vec3<i32>(c.x, c.y + 6 * GDIM.y, c.z), vec4<f32>(sun_vis(o), 0.0, 0.0, 1.0));
}
