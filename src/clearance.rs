//! How far each vertex of a garment stands from the body under it, for the clearance overlay (ADR-0022).
//!
//! The same measure as `tools/esp/verify_clearance.py` in the install: the signed distance from a point to the
//! nearest triangle of the body, positive on the side the body's normals point to (outside), negative inside.
//! The body is whatever the game draws under the clothes: the skin shapes bundled in a garment, and the default
//! body, hands and feet where nothing worn covers their slot.
//!
//! A uniform grid of the body's triangles keeps it fast on a whole outfit: a point only looks at the cells around it.

use std::collections::HashMap;

/// Distances are clamped to this many game units: past it a garment is "far from the body" and the exact number doesn't matter.
pub const FAR: f32 = 3.0;
/// The grid's cell side, in game units.
const CELL: f32 = 2.0;

type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The point of triangle `abc` nearest to `p`, with its barycentric weights of a, b and c (Ericson, Real-Time Collision Detection).
fn closest(p: V3, a: V3, b: V3, c: V3) -> (V3, [f32; 3]) {
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return (a, [1.0, 0.0, 0.0]);
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return (b, [0.0, 1.0, 0.0]);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return (add(a, mul(ab, v)), [1.0 - v, v, 0.0]);
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return (c, [0.0, 0.0, 1.0]);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return (add(a, mul(ac, w)), [1.0 - w, 0.0, w]);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return (add(b, mul(sub(c, b), w)), [0.0, 1.0 - w, w]);
    }
    let den = 1.0 / (va + vb + vc);
    let (v, w) = (vb * den, vc * den);
    (add(a, add(mul(ab, v), mul(ac, w))), [1.0 - v - w, v, w])
}

/// Möller–Trumbore: the distance along the ray `o + t d` to triangle `abc`, if it crosses it (either side).
fn ray_triangle(o: V3, d: V3, a: V3, b: V3, c: V3) -> Option<f32> {
    let cross = |p: V3, q: V3| [p[1] * q[2] - p[2] * q[1], p[2] * q[0] - p[0] * q[2], p[0] * q[1] - p[1] * q[0]];
    let (e1, e2) = (sub(b, a), sub(c, a));
    let h = cross(d, e2);
    let det = dot(e1, h);
    if det.abs() < 1e-9 {
        return None;
    }
    let inv = 1.0 / det;
    let sv = sub(o, a);
    let u = dot(sv, h) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(sv, e1);
    let v = dot(d, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    Some(dot(e2, q) * inv)
}

struct Tri {
    p: [V3; 3],
    n: [V3; 3],
    lo: V3,
    hi: V3,
}

/// The triangles of a body, indexed for nearest-point queries.
pub struct Body {
    tris: Vec<Tri>,
    grid: HashMap<(i32, i32, i32), Vec<u32>>,
}

fn cell(p: V3) -> (i32, i32, i32) {
    ((p[0] / CELL).floor() as i32, (p[1] / CELL).floor() as i32, (p[2] / CELL).floor() as i32)
}

impl Body {
    pub fn new() -> Body {
        Body { tris: Vec::new(), grid: HashMap::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    /// Add a body mesh: vertex positions, their (outward) normals and triangle indices.
    pub fn add(&mut self, pos: &[V3], nrm: &[V3], indices: &[u32]) {
        for t in indices.chunks_exact(3) {
            let ix = [t[0] as usize, t[1] as usize, t[2] as usize];
            if ix.iter().any(|&i| i >= pos.len() || i >= nrm.len()) {
                continue;
            }
            let p = [pos[ix[0]], pos[ix[1]], pos[ix[2]]];
            let n = [nrm[ix[0]], nrm[ix[1]], nrm[ix[2]]];
            let mut lo = p[0];
            let mut hi = p[0];
            for q in &p[1..] {
                for k in 0..3 {
                    lo[k] = lo[k].min(q[k]);
                    hi[k] = hi[k].max(q[k]);
                }
            }
            let id = self.tris.len() as u32;
            let (c0, c1) = (cell(lo), cell(hi));
            for x in c0.0..=c1.0 {
                for y in c0.1..=c1.1 {
                    for z in c0.2..=c1.2 {
                        self.grid.entry((x, y, z)).or_default().push(id);
                    }
                }
            }
            self.tris.push(Tri { p, n, lo, hi });
        }
    }

    /// Signed distance from `point` to the body, clamped to `-FAR..=FAR`: positive outside, negative inside.
    /// The sign is the side of the surface normal at the nearest point, as `tools/esp/nifgeom.signed_distance`.
    pub fn signed(&self, point: V3) -> f32 {
        self.nearest(point).0
    }

    /// Every distance along the ray from `origin` (a unit `dir`) at which it crosses a triangle of the body, up to `max`, in no order.
    /// Either side of a triangle counts. For the shrink wrap's "around" mode (ADR-0028): the first crossing from the body's axis is its skin.
    pub fn ray_hits(&self, origin: V3, dir: V3, max: f32) -> Vec<f32> {
        let mut hits = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let step = CELL / 8.0;
        let mut t = 0.0f32;
        let mut last = None;
        while t <= max + step {
            let c = cell(add(origin, mul(dir, t)));
            if last != Some(c) {
                last = Some(c);
                if let Some(list) = self.grid.get(&c) {
                    for &id in list {
                        if seen.insert(id) {
                            let tri = &self.tris[id as usize];
                            if let Some(d) = ray_triangle(origin, dir, tri.p[0], tri.p[1], tri.p[2]) {
                                if d >= 0.0 && d <= max {
                                    hits.push(d);
                                }
                            }
                        }
                    }
                }
            }
            t += step;
        }
        hits
    }

    /// The nearest point of the body within `max` game units of `point`, whatever its distance (unlike [`Self::nearest`], which
    /// stops at [`FAR`]): the signed distance (positive outside), that surface point and its outward normal. `None` when nothing is
    /// that near. For the shrink wrap (ADR-0028).
    pub fn search(&self, point: V3, max: f32) -> Option<(f32, V3, V3)> {
        if self.tris.is_empty() {
            return None;
        }
        let mut reach = 1i32;
        let mut scanned = -1i32; // cells within this many of the point's cell were looked at already
        let mut best: Option<(f32, V3, V3, V3)> = None; // squared distance, surface point, normal, vector to the point
        loop {
            let radius = reach as f32 * CELL;
            let c = cell(point);
            for x in c.0 - reach..=c.0 + reach {
                for y in c.1 - reach..=c.1 + reach {
                    for z in c.2 - reach..=c.2 + reach {
                        if (x - c.0).abs().max((y - c.1).abs()).max((z - c.2).abs()) <= scanned {
                            continue;
                        }
                        let Some(list) = self.grid.get(&(x, y, z)) else { continue };
                        for &id in list {
                            let t = &self.tris[id as usize];
                            let mut gap2 = 0.0;
                            for k in 0..3 {
                                let d = (t.lo[k] - point[k]).max(point[k] - t.hi[k]).max(0.0);
                                gap2 += d * d;
                            }
                            if best.is_some_and(|(b, ..)| gap2 >= b) {
                                continue;
                            }
                            let (q, w) = closest(point, t.p[0], t.p[1], t.p[2]);
                            let d = sub(point, q);
                            let d2 = dot(d, d);
                            if best.is_none_or(|(b, ..)| d2 < b) {
                                let n = add(add(mul(t.n[0], w[0]), mul(t.n[1], w[1])), mul(t.n[2], w[2]));
                                let len = dot(n, n).sqrt().max(1e-9);
                                best = Some((d2, q, mul(n, 1.0 / len), d));
                            }
                        }
                    }
                }
            }
            scanned = reach;
            // The nearest triangle is certain once it is nearer than the search reaches.
            if let Some((d2, q, n, d)) = best {
                if d2.sqrt() <= radius {
                    let dist = d2.sqrt();
                    return (dist <= max).then(|| (if dot(d, n) < 0.0 { -dist } else { dist }, q, n));
                }
            }
            if radius >= max {
                return None;
            }
            reach *= 2;
        }
    }

    /// As [`Self::signed`], and the body's surface normal at the nearest point (outward; the world's up where none was found).
    pub fn nearest(&self, point: V3) -> (f32, V3) {
        let mut reach = 1;
        loop {
            let radius = reach as f32 * CELL;
            let c = cell(point);
            let mut best: Option<(f32, f32, V3)> = None; // squared distance, signed distance, normal
            for x in c.0 - reach..=c.0 + reach {
                for y in c.1 - reach..=c.1 + reach {
                    for z in c.2 - reach..=c.2 + reach {
                        let Some(list) = self.grid.get(&(x, y, z)) else { continue };
                        for &id in list {
                            let t = &self.tris[id as usize];
                            let mut gap2 = 0.0;
                            for k in 0..3 {
                                let d = (t.lo[k] - point[k]).max(point[k] - t.hi[k]).max(0.0);
                                gap2 += d * d;
                            }
                            if best.is_some_and(|(b, _, _)| gap2 >= b) {
                                continue;
                            }
                            let (q, w) = closest(point, t.p[0], t.p[1], t.p[2]);
                            let d = sub(point, q);
                            let d2 = dot(d, d);
                            if best.is_none_or(|(b, _, _)| d2 < b) {
                                let n = add(add(mul(t.n[0], w[0]), mul(t.n[1], w[1])), mul(t.n[2], w[2]));
                                let len = dot(n, n).sqrt().max(1e-9);
                                best = Some((d2, if dot(d, n) < 0.0 { -d2.sqrt() } else { d2.sqrt() }, mul(n, 1.0 / len)));
                            }
                        }
                    }
                }
            }
            // The nearest triangle is certain once it is nearer than the search reaches.
            if let Some((d2, s, n)) = best {
                if d2.sqrt() <= radius || reach >= 4 {
                    return (s.clamp(-FAR, FAR), n);
                }
            }
            if reach >= 4 {
                return (FAR, [0.0, 0.0, 1.0]);
            }
            reach *= 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat square of body at z = 0 with normals up, from (0,0) to (10,10).
    fn plate() -> Body {
        let pos = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0], [0.0, 10.0, 0.0]];
        let nrm = [[0.0, 0.0, 1.0]; 4];
        let mut b = Body::new();
        b.add(&pos, &nrm, &[0, 1, 2, 0, 2, 3]);
        b
    }

    #[test]
    fn a_point_above_the_body_is_positive_and_below_it_negative() {
        let b = plate();
        assert!((b.signed([5.0, 5.0, 0.3]) - 0.3).abs() < 1e-5);
        assert!((b.signed([5.0, 5.0, -0.2]) + 0.2).abs() < 1e-5);
    }

    #[test]
    fn search_finds_the_nearest_point_however_far_and_gives_up_past_the_limit() {
        let b = plate();
        let (d, q, n) = b.search([5.0, 5.0, 25.0], 100.0).expect("found");
        assert!((d - 25.0).abs() < 1e-4 && (q[2]).abs() < 1e-5 && n[2] > 0.99, "{d} {q:?} {n:?}");
        let (d, ..) = b.search([5.0, 5.0, -3.0], 100.0).expect("found");
        assert!((d + 3.0).abs() < 1e-4, "below the plate is negative");
        assert!(b.search([5.0, 5.0, 25.0], 10.0).is_none(), "past the limit");
        assert!(Body::new().search([0.0; 3], 100.0).is_none(), "an empty body has no nearest point");
    }

    #[test]
    fn a_ray_reports_where_it_crosses_the_body() {
        let b = plate();
        // Off the plate's diagonal, which two triangles share (a ray along it would be counted twice).
        let mut hits = b.ray_hits([7.0, 3.0, 8.0], [0.0, 0.0, -1.0], 20.0);
        hits.sort_by(f32::total_cmp);
        assert_eq!(hits.len(), 1);
        assert!((hits[0] - 8.0).abs() < 1e-4, "{hits:?}");
        assert!(b.ray_hits([7.0, 3.0, 8.0], [0.0, 0.0, 1.0], 20.0).is_empty(), "pointing away it crosses nothing");
        assert!(b.ray_hits([50.0, 5.0, 8.0], [0.0, 0.0, -1.0], 20.0).is_empty(), "beside the plate");
        assert!(b.ray_hits([7.0, 3.0, 30.0], [0.0, 0.0, -1.0], 20.0).is_empty(), "past the limit");
    }

    #[test]
    fn a_point_beside_the_body_measures_to_its_edge() {
        let b = plate();
        // 1 unit past the edge and 1 above: sqrt(2) away, on the outer side.
        assert!((b.signed([11.0, 5.0, 1.0]) - 2f32.sqrt()).abs() < 1e-5);
    }

    #[test]
    fn a_point_far_from_the_body_is_clamped_to_far() {
        let b = plate();
        assert_eq!(b.signed([5.0, 5.0, 40.0]), FAR);
    }

    #[test]
    fn a_point_deep_inside_is_still_found_and_clamped() {
        let b = plate();
        assert_eq!(b.signed([5.0, 5.0, -6.5]), -FAR);
    }
}
