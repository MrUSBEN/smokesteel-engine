// Light shadow grids (lshadow.rs; appended to voxel.wgsl for its globals and the 5 cm occupancy `r_fine`). Each
// job fills one light's 64³ grid: every cell centre gets the fraction of the light that reaches it through the
// voxels (solid stops it, glass passes 70 %), 0 outside the light's reach. One thread packs 4 cells along x into a
// word of the staging buffer, whose rows are padded to 256 bytes for the copy into the atlas.

struct LJob {
    p: vec4<f32>,    // light position, range
    lo: vec4<f32>,   // grid corner, slot
    size: vec4<f32>, // grid extent, spot cone cosine (0 = not a spot)
    d: vec4<f32>,    // direction, 1 = area light (lights the half space in front)
};
@group(1) @binding(0) var<uniform> ljobs: array<LJob, 4>;
@group(1) @binding(1) var<storage, read_write> lstage: array<u32>;

const LGRID: u32 = 64u;
const LROW_WORDS: u32 = 64u;

/// Fraction of light from `b` (the light) that reaches `a`, marching the 5 cm grid.
fn reach(a: vec3<f32>, b: vec3<f32>) -> f32 {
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
    // a cell that starts inside a solid sees nothing (the samplers stay outside surfaces anyway)
    if (r_fine_at(cell) == 2u) {
        return 0.0;
    }
    // a grid walk crosses one cell face per step: |dx| + |dy| + |dz| steps, not the straight length
    let span = abs(end - cell);
    let n = min(span.x + span.y + span.z + 2, 1200);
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
        let m = r_fine_at(cell);
        if (m == 2u) {
            return 0.0;
        }
        if (m == 1u) {
            t *= 0.7;
            if (t < 0.05) {
                return 0.0;
            }
        }
    }
    return t;
}

@compute @workgroup_size(4, 4, 4)
fn cs_lvis(@builtin(global_invocation_id) id: vec3<u32>) {
    let j = id.z / LGRID;
    let z = id.z % LGRID;
    let jb = ljobs[j];
    var packed = 0u;
    for (var k = 0u; k < 4u; k++) {
        let x = id.x * 4u + k;
        let c = jb.lo.xyz + (vec3<f32>(f32(x), f32(id.y), f32(z)) + 0.5) / f32(LGRID) * jb.size.xyz;
        let lv = jb.p.xyz - c;
        let dl = length(lv);
        var v = 0.0;
        // a little past the range and the cone, so the filtered edge is not cut short
        var inside = dl < jb.p.w * 1.05;
        if (inside && jb.size.w > 0.0) {
            inside = dot(-lv / max(dl, 1e-4), jb.d.xyz) > jb.size.w - 0.08;
        }
        if (inside && jb.d.w > 0.5) {
            inside = dot(-lv, jb.d.xyz) > -0.1;
        }
        if (inside) {
            v = reach(c, jb.p.xyz);
        }
        packed |= u32(clamp(v, 0.0, 1.0) * 255.0 + 0.5) << (8u * k);
    }
    lstage[j * LGRID * LGRID * LROW_WORDS + (z * LGRID + id.y) * LROW_WORDS + id.x] = packed;
}
