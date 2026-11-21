//! Shrink wrap (ADR-0028): move the points of one garment to a set distance from the body and the other garments that are
//! switched on (the colliders), instead of painting them there by hand.
//!
//! Its first job is that nothing ends up inside the character, from any starting place, even a garment that sits too far back
//! (inside the body at the front, away from it at the back). Two ways to find where a point goes:
//!
//! * **Around the body** (the default): from the body's axis at the point's height, a line through the point is followed outwards
//!   to the body's skin (the first thing it crosses), and the point goes to `offset` beyond it. Any garment that is outside the
//!   other garments' surfaces on that line stays outside them. It does not depend on where the point started, so a misplaced
//!   belt is wrapped as well as a well placed one. It suits belts, skirts, coats and torso pieces.
//! * **Nearest surface**: each point goes to `offset` from the nearest surface of any collider, as 3D tools do. It suits pieces
//!   on a limb, where there is no single axis, and pieces that are already near.
//!
//! The movement of every point is then spread across its neighbours (`smooth`), so the garment keeps its own shape (its folds,
//! its layers) instead of every point landing independently; with a lot of smoothing it moves nearly as one piece. After that,
//! in the around mode, a point that would still be inside is put outside again ([`clear`]), whatever the amount: the garment never
//! collides with the body, and the amount only chooses how far it shrinks.

use std::collections::HashMap;

use rayon::prelude::*;

use crate::clearance::Body;

type V3 = [f32; 3];

/// How a point finds where it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Along the line out from the body's axis, to just beyond the skin.
    Around,
    /// To the nearest surface of the colliders.
    Nearest,
}

/// The body's axis: the middle of its cross-section at each height, from the points of the skin.
pub struct Axis {
    bins: HashMap<i32, (f64, f64, u32)>,
}

const BIN: f32 = 0.5;

impl Axis {
    pub fn new(points: &[V3]) -> Axis {
        let mut bins: HashMap<i32, (f64, f64, u32)> = HashMap::new();
        for p in points {
            let e = bins.entry((p[2] / BIN).floor() as i32).or_default();
            e.0 += p[0] as f64;
            e.1 += p[1] as f64;
            e.2 += 1;
        }
        Axis { bins }
    }

    /// The middle of the body at height `z` (x, y): the mean of the skin's points near that height, widening the band until it has enough.
    pub fn centre(&self, z: f32) -> Option<[f32; 2]> {
        let at = (z / BIN).floor() as i32;
        for reach in [2, 4, 8, 16] {
            let (mut x, mut y, mut n) = (0.0f64, 0.0f64, 0u32);
            for b in at - reach..=at + reach {
                if let Some(e) = self.bins.get(&b) {
                    x += e.0;
                    y += e.1;
                    n += e.2;
                }
            }
            if n >= 12 {
                return Some([(x / n as f64) as f32, (y / n as f64) as f32]);
            }
        }
        None
    }
}

/// The nearest a point may be to the body's axis, so that it is outside the skin (and outside the garments it should stay outside).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Floor {
    pub centre: [f32; 2],
    pub radius: f32,
}

/// Where each point goes: its movement to the wrapped position, and (around mode) the floor that keeps it outside.
pub struct Plan {
    pub moves: Vec<V3>,
    pub floors: Vec<Option<Floor>>,
}

/// What the wrap should do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// How far above the colliders' surface the points end up, in game units (0.15 is the install's rule for loose cloth).
    pub offset: f32,
    /// How far to look for a collider, in game units: a point with none that near does not move.
    pub reach: f32,
}

impl Default for Options {
    fn default() -> Options {
        Options { offset: 0.15, reach: 60.0 }
    }
}

/// For each point: the movement that takes it to `offset` above the nearest collider surface, zero where there is none within reach.
///
/// `body` is the skin, whose normals point out: a point is taken to `offset` outside it, from either side. `others` are the other
/// garments, which have no reliable outside: a point stays on the side of their surface it is already on, `offset` from it.
/// Whichever surface is nearer decides.
pub fn displacements(positions: &[V3], body: &Body, others: &Body, o: &Options) -> Vec<V3> {
    positions
        .par_iter()
        .map(|&p| {
            let skin = body.search(p, o.reach).map(|(signed, q, n)| (signed.abs(), signed, q, n, false));
            let cloth = others.search(p, o.reach).map(|(signed, q, n)| (signed.abs(), signed, q, n, true));
            let nearest = match (skin, cloth) {
                (Some(a), Some(b)) => Some(if b.0 < a.0 { b } else { a }),
                (a, b) => a.or(b),
            };
            let Some((away, signed, q, n, keep_side)) = nearest else { return [0.0; 3] };
            let _ = away;
            let side = if keep_side && signed < 0.0 { -1.0 } else { 1.0 };
            [q[0] + n[0] * side * o.offset - p[0], q[1] + n[1] * side * o.offset - p[1], q[2] + n[2] * side * o.offset - p[2]]
        })
        .collect()
}

/// The movements for `mode`. `skin` and `cloth` are the colliders as for [`displacements`]; `axis` is the body's (around mode).
pub fn plan(mode: Mode, positions: &[V3], skin: &Body, cloth: &Body, axis: &Axis, o: &Options) -> Plan {
    match mode {
        Mode::Nearest => Plan { moves: displacements(positions, skin, cloth, o), floors: vec![None; positions.len()] },
        Mode::Around => {
            let both: Vec<(V3, Option<Floor>)> = positions
                .par_iter()
                .map(|&p| {
                    (|| {
                        let c = axis.centre(p[2])?;
                        let (dx, dy) = (p[0] - c[0], p[1] - c[1]);
                        let r = dx.hypot(dy);
                        if r < 1e-3 {
                            return None;
                        }
                        let dir = [dx / r, dy / r, 0.0];
                        let origin = [c[0], c[1], p[2]];
                        // The skin is the first thing crossed on the way out from the axis.
                        let r_skin = skin.ray_hits(origin, dir, o.reach).into_iter().fold(f32::INFINITY, f32::min);
                        if !r_skin.is_finite() {
                            return None;
                        }
                        // Another garment the point is outside of stays outside it: the outermost one at or below the point's own radius.
                        let mut r_min = r_skin;
                        for h in cloth.ray_hits(origin, dir, o.reach) {
                            if h > r_min && h <= r + 1e-3 {
                                r_min = h;
                            }
                        }
                        let radius = r_min + o.offset;
                        Some(([dir[0] * (radius - r), dir[1] * (radius - r), 0.0], Some(Floor { centre: c, radius })))
                    })()
                    .unwrap_or(([0.0; 3], None))
                })
                .collect();
            let (moves, floors) = both.into_iter().unzip();
            Plan { moves, floors }
        }
    }
}

/// Put every point that is nearer the body's axis than its floor back out to it (along its own line out from the axis), so the garment
/// is never inside the body or the garments it stays outside, whatever the amount.
pub fn clear(positions: &mut [V3], floors: &[Option<Floor>]) {
    for (p, f) in positions.iter_mut().zip(floors) {
        let Some(f) = f else { continue };
        let (dx, dy) = (p[0] - f.centre[0], p[1] - f.centre[1]);
        let r = dx.hypot(dy);
        if r < f.radius && r > 1e-4 {
            p[0] = f.centre[0] + dx / r * f.radius;
            p[1] = f.centre[1] + dy / r * f.radius;
        }
    }
}

/// A mesh with the vertices that sit at the same spot made one. A texture seam or a hard edge is stored as duplicate vertices, and the
/// triangles of the two sides then share none of them; a fit that moves each vertex on its own pulls the sides apart and tears the mesh
/// (a dagger handle came apart that way). The fit works on the welded mesh, where a seam is no seam, and gives every duplicate the place
/// of the vertex it was merged into.
#[derive(Debug, Clone, Default)]
pub struct Welded {
    /// For each vertex, the number of its merged vertex.
    rep_of: Vec<u32>,
    /// For each merged vertex, the vertices it stands for.
    groups: Vec<Vec<u32>>,
    /// The edges between merged vertices (what the triangles joined, with the seams closed).
    pub neighbours: Vec<Vec<u32>>,
}

impl Welded {
    /// Merge the vertices at the same spot (to a thousandth of a unit); `neighbours` are the mesh's edges by vertex number.
    pub fn new(positions: &[V3], neighbours: &[Vec<u32>]) -> Welded {
        let mut at: std::collections::HashMap<(i64, i64, i64), u32> = std::collections::HashMap::new();
        let mut rep_of = Vec::with_capacity(positions.len());
        let mut groups: Vec<Vec<u32>> = Vec::new();
        for (v, p) in positions.iter().enumerate() {
            let key = ((p[0] * 1000.0).round() as i64, (p[1] * 1000.0).round() as i64, (p[2] * 1000.0).round() as i64);
            let id = *at.entry(key).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() as u32 - 1
            });
            groups[id as usize].push(v as u32);
            rep_of.push(id);
        }
        let mut nb: Vec<Vec<u32>> = vec![Vec::new(); groups.len()];
        for (v, list) in neighbours.iter().enumerate().take(positions.len()) {
            let a = rep_of[v];
            for &u in list {
                if let Some(&b) = rep_of.get(u as usize) {
                    if a != b && !nb[a as usize].contains(&b) {
                        nb[a as usize].push(b);
                    }
                }
            }
        }
        Welded { rep_of, groups, neighbours: nb }
    }

    /// How many vertices there are once merged.
    pub fn len(&self) -> usize {
        self.groups.len()
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    /// A value per vertex as the merged vertex has it: the first of its vertices'.
    pub fn first<T: Copy>(&self, values: &[T]) -> Vec<T> {
        self.groups.iter().map(|g| values[g[0] as usize]).collect()
    }

    /// A point per vertex as the merged vertex has it: the mean of its vertices'.
    pub fn mean(&self, values: &[V3]) -> Vec<V3> {
        self.groups
            .iter()
            .map(|g| {
                let mut s = [0.0f32; 3];
                for &v in g {
                    for k in 0..3 {
                        s[k] += values[v as usize][k];
                    }
                }
                s.map(|c| c / g.len() as f32)
            })
            .collect()
    }

    /// A number per vertex as the merged vertex has it: the mean of its vertices'.
    pub fn mean_f(&self, values: &[f32]) -> Vec<f32> {
        self.groups.iter().map(|g| g.iter().map(|&v| values[v as usize]).sum::<f32>() / g.len() as f32).collect()
    }

    /// Every vertex gets the value of the merged vertex it was merged into.
    pub fn expand<T: Copy>(&self, merged: &[T]) -> Vec<T> {
        self.rep_of.iter().map(|&r| merged[r as usize]).collect()
    }
}

/// The mean length of the mesh's edges, in game units (what a number of smoothing passes is measured against).
pub fn mean_edge(positions: &[V3], neighbours: &[Vec<u32>]) -> f32 {
    let (mut sum, mut n) = (0.0f64, 0u64);
    for (i, nb) in neighbours.iter().enumerate().take(positions.len()) {
        for &j in nb {
            let j = j as usize;
            if j > i && j < positions.len() {
                let (a, b) = (positions[i], positions[j]);
                let l = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
                if l >= MIN_EDGE {
                    sum += l as f64; // not the links between a seam's duplicate vertices, which have no length
                    n += 1;
                }
            }
        }
    }
    if n == 0 { 0.0 } else { (sum / n as f64) as f32 }
}

/// How many smoothing passes spread something over about `sigma` game units on a mesh whose edges are `edge` long (each pass takes half
/// a point's own value and half its neighbours' average, which spreads by about edge / 2 per axis in one pass, in the square: 4 sigma^2 / edge^2).
pub fn iterations_for(sigma: f32, edge: f32) -> usize {
    if sigma <= 0.0 || edge <= 1e-6 {
        return 0;
    }
    ((4.0 * sigma * sigma / (edge * edge)).ceil() as usize).min(3000)
}

/// Spread the movements over the mesh: `iterations` times, each point takes half its own movement and half the average of its
/// neighbours'. `neighbours[i]` are the points joined to point `i` by an edge.
pub fn smooth(moves: &mut [V3], neighbours: &[Vec<u32>], iterations: usize) {
    let n = moves.len();
    let mut other = moves.to_vec();
    for _ in 0..iterations {
        for i in 0..n {
            let nb = &neighbours[i];
            if nb.is_empty() {
                other[i] = moves[i];
                continue;
            }
            let mut avg = [0.0f32; 3];
            for &j in nb {
                for k in 0..3 {
                    avg[k] += moves[j as usize][k];
                }
            }
            let c = nb.len() as f32;
            for k in 0..3 {
                other[i][k] = 0.5 * moves[i][k] + 0.5 * avg[k] / c;
            }
        }
        moves.copy_from_slice(&other);
    }
}

/// [`smooth`] taken only `strength` of the way (0 leaves the movements as they are, 1 is all of it): the movements spread by
/// the distance, but only that share of the way from what each was to what the smoothing makes of it.
pub fn smooth_by(moves: &mut [V3], neighbours: &[Vec<u32>], iterations: usize, strength: f32) {
    let raw = moves.to_vec();
    smooth(moves, neighbours, iterations);
    let k = strength.clamp(0.0, 1.0);
    for (m, r) in moves.iter_mut().zip(&raw) {
        for c in 0..3 {
            m[c] = r[c] + (m[c] - r[c]) * k;
        }
    }
}

/// The same smoothing for one number per point.
fn smooth_scalar(values: &mut [f32], neighbours: &[Vec<u32>], iterations: usize) {
    let n = values.len();
    let mut other = values.to_vec();
    for _ in 0..iterations {
        for i in 0..n {
            let nb = &neighbours[i];
            other[i] = if nb.is_empty() { values[i] } else { 0.5 * values[i] + 0.5 * nb.iter().map(|&j| values[j as usize]).sum::<f32>() / nb.len() as f32 };
        }
        values.copy_from_slice(&other);
    }
}

/// Where the points end up when the (smoothed) movements are applied `amount` of the way (0 leaves them, 1 is all the way).
pub fn moved(positions: &[V3], moves: &[V3], amount: f32) -> Vec<V3> {
    positions.iter().zip(moves).map(|(p, d)| [p[0] + d[0] * amount, p[1] + d[1] * amount, p[2] + d[2] * amount]).collect()
}

// ------------------------------------------------------------------------------------------------ fit (ADR-0030)
//
// The wrap above sends every point on its own to a distance from the skin, which flattens a piece's thickness and bends a stiff piece
// like cloth. The fit works like Outfit Studio's `fit_to_body`, in steps that keep the piece's own form:
//
// 1. a rigid fit: move and scale the whole piece (about the body's axis) until nothing is inside and the gap is as small as it can
//    be for a piece of that shape ([`fit_rigid`]), so a belt that is too far back is brought round as one piece;
// 2. a refit: the standoff that is left (the smooth part of the gap) is taken away and the piece's relief (ridges, layers, rims) is
//    kept ([`refit_moves`]), limited so edges do not stretch more than asked ([`limit_strain`]);
// 3. a last push-out of whatever still clips ([`push_out`]).

/// A move and a scale of a whole piece: `p -> centre + scale * (p - centre) + move`, the scale in x and y about the body's axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rigid {
    pub centre: [f32; 2],
    pub t: [f32; 3],
    pub s: [f32; 2],
}

impl Rigid {
    pub fn identity(centre: [f32; 2]) -> Rigid {
        Rigid { centre, t: [0.0; 3], s: [1.0, 1.0] }
    }

    /// `p` moved by this, `amount` of the way from standing still (0) to all of it (1).
    pub fn apply(&self, p: V3, amount: f32) -> V3 {
        let (sx, sy) = (1.0 + (self.s[0] - 1.0) * amount, 1.0 + (self.s[1] - 1.0) * amount);
        [
            self.centre[0] + sx * (p[0] - self.centre[0]) + self.t[0] * amount,
            self.centre[1] + sy * (p[1] - self.centre[1]) + self.t[1] * amount,
            p[2] + self.t[2] * amount,
        ]
    }
}

/// What the rigid fit may change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RigidOptions {
    pub translate: bool,
    pub scale: bool,
    /// One scale for width and depth, so the piece keeps its proportions (a buckle is not made thinner front to back than across).
    pub uniform: bool,
    /// Axes (x, y, z) the move may not use: a locked axis stays where it is (a belt that must not slide up the body).
    pub lock: [bool; 3],
}

impl Default for RigidOptions {
    fn default() -> Self {
        RigidOptions { translate: true, scale: true, uniform: true, lock: [false; 3] }
    }
}

/// Weights of the fit: going inside the body counts more than standing off it.
const W_PEN: f64 = 4.0;
const W_GAP: f64 = 1.0;
/// Beyond this gap a point pulls less and less (a robust weighting: a hem hanging far away must not drag the whole piece, yet a piece
/// that is all far away must still be brought in).
const GAP_CAP: f32 = 6.0;

fn solve5(mut a: [[f64; 5]; 5], mut b: [f64; 5]) -> Option<[f64; 5]> {
    for col in 0..5 {
        let pivot = (col..5).max_by(|&x, &y| a[x][col].abs().total_cmp(&a[y][col].abs()))?;
        if a[pivot][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        for row in col + 1..5 {
            let f = a[row][col] / a[col][col];
            for k in col..5 {
                a[row][k] -= f * a[col][k];
            }
            b[row] -= f * b[col];
        }
    }
    let mut x = [0.0; 5];
    for row in (0..5).rev() {
        let mut v = b[row];
        for k in row + 1..5 {
            v -= a[row][k] * x[k];
        }
        x[row] = v / a[row][row];
    }
    Some(x)
}

/// How far (game units) past another garment's surface a point may be before it counts as taken across on purpose. A point that starts
/// on one side of an item is kept there, but only against a small penetration: one further through than this is left where it is. The
/// side comes from "the nearest triangle", which is noise wherever that triangle belongs to some other item (a cape hanging behind the
/// back, a strap across the thigh); without this cap the push-out threw points several units through items they never touched.
pub const CONTACT: f32 = 2.0;

/// The side of each point relative to the other garments' nearest surface (+1 or -1), so a fit keeps it on that side.
pub fn sides_of(positions: &[V3], cloth: &Body, reach: f32) -> Vec<f32> {
    positions.par_iter().map(|&p| cloth.search(p, reach).map_or(1.0, |(sd, ..)| if sd < 0.0 { -1.0 } else { 1.0 })).collect()
}

/// A point's gap to another garment, on the side it keeps, and that side; `None` if it is more than [`CONTACT`] on the wrong side.
fn side_gap(sd: f32, side: f32) -> Option<(f32, f32)> {
    let gap = sd * side;
    (gap >= -CONTACT).then_some((gap, side))
}

/// The move and scale of the whole piece that leaves nothing inside the colliders and brings it as near as its shape allows
/// (a damped least-squares fit on a sample of its points, using the colliders' distance and normal). A ring of points around the body
/// starts centred on the body's axis, so one that is far off to a side is brought round, not pushed through.
pub fn fit_rigid(positions: &[V3], skin: &Body, cloth: &Body, axis: &Axis, o: &Options, ro: &RigidOptions) -> Rigid {
    let n = positions.len();
    if n == 0 {
        return Rigid::identity([0.0; 2]);
    }
    let zmean = positions.iter().map(|p| p[2]).sum::<f32>() / n as f32;
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for p in positions {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let middle = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
    let centre = axis.centre(zmean).unwrap_or(middle);
    let encloses = (lo[0]..=hi[0]).contains(&centre[0]) && (lo[1]..=hi[1]).contains(&centre[1]);
    // A piece that goes round the axis starts centred on it; any other starts where it is.
    let mut start = if ro.translate && encloses { [centre[0] - middle[0], centre[1] - middle[1]] } else { [0.0, 0.0] };
    for k in 0..2 {
        if ro.lock[k] {
            start[k] = 0.0; // a locked axis is not moved along, not even to start on the body's axis
        }
    }

    let step = (n / 400).max(1);
    let samples: Vec<V3> = positions.iter().step_by(step).copied().collect();
    let sides = sides_of(&samples, cloth, o.reach);
    let uniform = ro.uniform;
    // With a uniform scale, sx and sy are one number (kept equal), so only the first of the two is a free parameter.
    let active = [ro.translate && !ro.lock[0], ro.translate && !ro.lock[1], ro.translate && !ro.lock[2], ro.scale, ro.scale && !uniform];
    let theta0 = [start[0] as f64, start[1] as f64, 0.0, 1.0, 1.0];
    let prior = [0.05, 0.05, 0.05, 0.75, 0.75];

    // Residuals and their derivatives with respect to (tx, ty, tz, sx, sy). The samples are searched in parallel.
    let build = |theta: &[f64; 5]| -> (Vec<f64>, Vec<[f64; 5]>) {
        let rows: Vec<Vec<(f64, [f64; 5])>> = samples
            .par_iter()
            .enumerate()
            .map(|(i, &p)| {
                let mut out = Vec::with_capacity(2);
                let sy_scale = if uniform { theta[3] } else { theta[4] };
                let q = [
                    centre[0] as f64 + theta[3] * (p[0] - centre[0]) as f64 + theta[0],
                    centre[1] as f64 + sy_scale * (p[1] - centre[1]) as f64 + theta[1],
                    p[2] as f64 + theta[2],
                ];
                let q32 = [q[0] as f32, q[1] as f32, q[2] as f32];
                let (dx, dy) = ((p[0] - centre[0]) as f64, (p[1] - centre[1]) as f64);
                let row = |n: V3, w: f64| {
                let (sx, sy) = (w * n[0] as f64 * dx, w * n[1] as f64 * dy);
                if uniform { [w * n[0] as f64, w * n[1] as f64, w * n[2] as f64, sx + sy, 0.0] } else { [w * n[0] as f64, w * n[1] as f64, w * n[2] as f64, sx, sy] }
            };
                if let Some((sd, _, nrm)) = skin.search(q32, o.reach) {
                    let gap = sd - o.offset;
                    if gap < 0.0 {
                        out.push((W_PEN * gap as f64, row(nrm, W_PEN)));
                    } else {
                        let w = W_GAP * if gap > GAP_CAP { (GAP_CAP / gap).sqrt() as f64 } else { 1.0 };
                        out.push((w * gap as f64, row(nrm, w)));
                    }
                }
                if let Some((sd, _, nrm)) = cloth.search(q32, o.reach) {
                    if let Some((gap, side)) = side_gap(sd, sides[i]) {
                        let gap = gap - o.offset;
                        if gap < 0.0 {
                            out.push((W_PEN * gap as f64, row([nrm[0] * side, nrm[1] * side, nrm[2] * side], W_PEN)));
                        }
                    }
                }
                out
            })
            .collect();
        let mut res = Vec::new();
        let mut jac = Vec::new();
        for (r, j) in rows.into_iter().flatten() {
            res.push(r);
            jac.push(j);
        }
        for k in 0..5 {
            if active[k] {
                res.push(prior[k] * (theta[k] - theta0[k]));
                let mut r = [0.0; 5];
                r[k] = prior[k];
                jac.push(r);
            }
        }
        (res, jac)
    };

    let mut theta = theta0;
    let (mut res, mut jac) = build(&theta);
    let mut cost: f64 = res.iter().map(|r| r * r).sum();
    let mut lambda = 1e-2;
    for _ in 0..40 {
        let mut a = [[0.0f64; 5]; 5];
        let mut g = [0.0f64; 5];
        for (r, j) in res.iter().zip(&jac) {
            for p in 0..5 {
                g[p] += j[p] * r;
                for q in 0..5 {
                    a[p][q] += j[p] * j[q];
                }
            }
        }
        for p in 0..5 {
            if active[p] {
                a[p][p] += lambda * a[p][p].max(1e-6);
            } else {
                a[p] = [0.0; 5];
                for row in &mut a {
                    row[p] = 0.0;
                }
                a[p][p] = 1.0;
                g[p] = 0.0;
            }
        }
        let Some(delta) = solve5(a, [-g[0], -g[1], -g[2], -g[3], -g[4]]) else { break };
        let mut cand = theta;
        for k in 0..5 {
            if active[k] {
                cand[k] += delta[k];
            }
        }
        if uniform {
            cand[4] = cand[3];
        }
        let (r2, j2) = build(&cand);
        let c2: f64 = r2.iter().map(|r| r * r).sum();
        if c2 < cost {
            theta = cand;
            res = r2;
            jac = j2;
            cost = c2;
            lambda = (lambda * 0.5).max(1e-7);
            if delta.iter().fold(0.0f64, |m, d| m.max(d.abs())) < 1e-5 {
                break;
            }
        } else {
            lambda *= 4.0;
            if lambda > 1e7 {
                break;
            }
        }
    }
    let sy = if uniform { theta[3] } else { theta[4] };
    Rigid { centre, t: [theta[0] as f32, theta[1] as f32, theta[2] as f32], s: [theta[3] as f32, sy as f32] }
}

/// How far each point is from the skin and which way the skin faces there (the searches; they do not depend on the settings that follow).
pub struct GapField {
    pub gap: Vec<f32>,
    pub normal: Vec<V3>,
    pub has: Vec<bool>,
}

/// Measure the gap of each of `positions` to the skin.
pub fn gap_field(positions: &[V3], skin: &Body, o: &Options) -> GapField {
    let found: Vec<Option<(f32, V3)>> = positions.par_iter().map(|&p| skin.search(p, o.reach).map(|(sd, _, nrm)| (sd, nrm))).collect();
    GapField {
        gap: found.iter().map(|f| f.map_or(o.offset, |(sd, _)| sd)).collect(),
        normal: found.iter().map(|f| f.map_or([0.0; 3], |(_, n)| n)).collect(),
        has: found.iter().map(Option::is_some).collect(),
    }
}

/// The refit: how each point would move along the skin's normal to bring the piece's standoff to `offset` while keeping its relief.
/// The standoff is the gap smoothed over the mesh (`iterations` passes, see [`iterations_for`]: more smoothing finds broader relief,
/// so a dent in the body that is narrower than that is not followed); what is left of the gap (ridges, layers, rims, and the item's
/// own roundness) is the relief, and is kept. With 0 passes every point goes to the offset and the piece is pressed flat.
pub fn refit_from_field(field: &GapField, neighbours: &[Vec<u32>], o: &Options, iterations: usize, strength: f32) -> Vec<V3> {
    let mut base = field.gap.clone();
    smooth_scalar(&mut base, neighbours, iterations);
    // `strength` is how much of the smoothing is taken: 0 leaves the gap as it is, 1 all of it.
    for (b, g) in base.iter_mut().zip(&field.gap) {
        *b = g + (*b - g) * strength.clamp(0.0, 1.0);
    }
    (0..base.len())
        .map(|i| {
            if !field.has[i] {
                return [0.0; 3];
            }
            let k = base[i] - o.offset;
            [-field.normal[i][0] * k, -field.normal[i][1] * k, -field.normal[i][2] * k]
        })
        .collect()
}

/// [`gap_field`] and [`refit_from_field`] in one.
pub fn refit_moves(positions: &[V3], neighbours: &[Vec<u32>], skin: &Body, o: &Options, relief: usize) -> Vec<V3> {
    refit_from_field(&gap_field(positions, skin, o), neighbours, o, relief, 1.0)
}

// ---- stiffness (ADR-0035)
//
// Pulling every point to its own target on its own bends the item out of shape (it presses it onto every dent of the body). What the
// user asks for is control over how points move in relation to each other: how stiff the item is, as a cloth or a piece of leather
// is. That is Laplacian ("as rigid as possible") deformation: find the positions p that minimise
//
//     sum_i w_i |p_i - t_i|^2  +  lambda * sum_i |L_i(p) - L_i(base)|^2
//
// the first term brings the points to their targets t (where w says it matters), the second keeps each point where it was relative
// to the average of its neighbours (L_i(p) = p_i - mean of the neighbours), that is, keeps the item's own local shape. It is the
// still picture of a cloth simulation with a bending stiffness: a sparse linear system, solved by conjugate gradients.
//
// The setting is a **length**, in game units: how far a pull on one point is felt. In a beam on an elastic bed (what this is, along the
// item) a local pull dies away roughly exponentially with distance, over a decay length l = (bending stiffness / bed stiffness)^(1/4);
// on a mesh of edge length e the operator L^T L is about e^4/4 times the fourth derivative, so lambda = 4 (l / e)^4 gives that l.
// 0 is a cloth that follows every target; a few units is a thin fabric; around ten, leather; large, nearly one rigid piece. Because
// the length goes with the fourth root of the bending stiffness, a material a hundred times stiffer only spreads a pull about three
// times as far.

/// The Laplacian weight for a decay length (game units) on a mesh whose edges are `edge` long.
pub fn lambda_for_length(length: f32, edge: f32) -> f32 {
    if length <= 0.0 || edge <= 1e-6 { 0.0 } else { 4.0 * (length / edge).powi(4) }
}

/// L x: each value minus the average of its neighbours'.
fn lap(x: &[f64], nb: &[Vec<u32>]) -> Vec<f64> {
    (0..x.len())
        .map(|i| if nb[i].is_empty() { 0.0 } else { x[i] - nb[i].iter().map(|&j| x[j as usize]).sum::<f64>() / nb[i].len() as f64 })
        .collect()
}

/// L^T y.
fn lap_t(y: &[f64], nb: &[Vec<u32>]) -> Vec<f64> {
    let mut out: Vec<f64> = (0..y.len()).map(|i| if nb[i].is_empty() { 0.0 } else { y[i] }).collect();
    for j in 0..y.len() {
        if nb[j].is_empty() {
            continue;
        }
        let share = y[j] / nb[j].len() as f64;
        for &i in &nb[j] {
            out[i as usize] -= share;
        }
    }
    out
}

/// The diagonal of L^T L: 1 + the sum over the points that list this one as a neighbour of 1 / (their neighbour count)^2.
fn ltl_diagonal(nb: &[Vec<u32>]) -> Vec<f64> {
    let mut d: Vec<f64> = (0..nb.len()).map(|i| if nb[i].is_empty() { 0.0 } else { 1.0 }).collect();
    for j in 0..nb.len() {
        if nb[j].is_empty() {
            continue;
        }
        let w = 1.0 / (nb[j].len() * nb[j].len()) as f64;
        for &i in &nb[j] {
            d[i as usize] += w;
        }
    }
    d
}

/// One axis of the system (W + lambda L^T L) x = W t + lambda L^T L base, by preconditioned conjugate gradients (the diagonal as the
/// preconditioner), starting from the targets.
fn solve_axis(base: &[f64], target: &[f64], weight: &[f64], nb: &[Vec<u32>], lambda: f64, diag: &[f64], max_iter: usize) -> Vec<f64> {
    let n = base.len();
    let a_mul = |x: &[f64]| -> Vec<f64> {
        let ltl = lap_t(&lap(x, nb), nb);
        (0..n).map(|i| weight[i] * x[i] + lambda * ltl[i]).collect()
    };
    let precond: Vec<f64> = (0..n).map(|i| 1.0 / (weight[i] + lambda * diag[i]).max(1e-12)).collect();
    let ltl_base = lap_t(&lap(base, nb), nb);
    let b: Vec<f64> = (0..n).map(|i| weight[i] * target[i] + lambda * ltl_base[i]).collect();
    let mut x = target.to_vec();
    let ax = a_mul(&x);
    let mut r: Vec<f64> = (0..n).map(|i| b[i] - ax[i]).collect();
    let mut z: Vec<f64> = (0..n).map(|i| precond[i] * r[i]).collect();
    let mut p = z.clone();
    let mut rz: f64 = r.iter().zip(&z).map(|(a, b)| a * b).sum();
    let b_norm = b.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-12);
    let mut used = 0;
    for it in 0..max_iter {
        used = it;
        if r.iter().map(|v| v * v).sum::<f64>().sqrt() < 1e-6 * b_norm {
            break;
        }
        let ap = a_mul(&p);
        let pap: f64 = p.iter().zip(&ap).map(|(a, b)| a * b).sum();
        if pap.abs() < 1e-30 {
            break;
        }
        let alpha = rz / pap;
        for i in 0..n {
            x[i] += alpha * p[i];
            r[i] -= alpha * ap[i];
        }
        for i in 0..n {
            z[i] = precond[i] * r[i];
        }
        let rz_new: f64 = r.iter().zip(&z).map(|(a, b)| a * b).sum();
        let beta = rz_new / rz;
        for i in 0..n {
            p[i] = z[i] + beta * p[i];
        }
        rz = rz_new;
    }
    let residual = r.iter().map(|v| v * v).sum::<f64>().sqrt() / b_norm;
    if residual > 1e-3 {
        tracing::warn!("stiff solve did not converge: {used} of {max_iter} iterations, relative residual {residual:.2e} (lambda {lambda:.3e})");
    }
    x
}

/// The positions that meet `targets` (weighted by `weight`: 1 where a target matters, small where the point just follows the rest) while
/// keeping the local shape of `base`; `length` (game units) is how far a pull spreads (0: every point on its target; see above).
/// `neighbours` are the mesh's edges.
pub fn deform_stiff(base: &[V3], targets: &[V3], weight: &[f32], neighbours: &[Vec<u32>], length: f32) -> Vec<V3> {
    let n = base.len();
    let lambda = lambda_for_length(length, mean_edge(base, neighbours)) as f64;
    if n == 0 || lambda <= 0.0 {
        return targets.to_vec();
    }
    let w: Vec<f64> = weight.iter().map(|&v| v as f64).collect();
    let diag = ltl_diagonal(neighbours);
    let iterations = if n > 20_000 { 1500 } else { 6000 };
    let axes: Vec<Vec<f64>> = (0..3)
        .into_par_iter()
        .map(|k| {
            let b: Vec<f64> = base.iter().map(|p| p[k] as f64).collect();
            let t: Vec<f64> = targets.iter().map(|p| p[k] as f64).collect();
            solve_axis(&b, &t, &w, neighbours, lambda, &diag, iterations)
        })
        .collect();
    (0..n).map(|i| [axes[0][i] as f32, axes[1][i] as f32, axes[2][i] as f32]).collect()
}

/// Hold back the moves where they would stretch or squash an edge by more than `max` (0.3 is 30%): the points at both ends give way
/// (their moves shrink), a few times over, so the piece keeps its own form there. `moves` are scaled by `amount` when applied.
/// Returns how many points gave way.
pub fn limit_strain(positions: &[V3], moves: &mut [V3], amount: f32, neighbours: &[Vec<u32>], max: f32) -> usize {
    let n = positions.len();
    let mut scale = vec![1.0f32; n];
    let len = |a: V3, b: V3| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
    for _ in 0..10 {
        let end: Vec<V3> = (0..n)
            .map(|i| [positions[i][0] + moves[i][0] * amount * scale[i], positions[i][1] + moves[i][1] * amount * scale[i], positions[i][2] + moves[i][2] * amount * scale[i]])
            .collect();
        let mut hit = false;
        for (i, nb) in neighbours.iter().enumerate().take(n) {
            for &j in nb {
                let j = j as usize;
                if j <= i {
                    continue;
                }
                let before = len(positions[i], positions[j]);
                if before < MIN_EDGE {
                    continue;
                }
                if ((len(end[i], end[j]) - before) / before).abs() > max {
                    scale[i] *= 0.6;
                    scale[j] *= 0.6;
                    hit = true;
                }
            }
        }
        if !hit {
            break;
        }
    }
    let mut gave = 0;
    for (m, s) in moves.iter_mut().zip(&scale) {
        if *s < 1.0 {
            gave += 1;
        }
        *m = [m[0] * s, m[1] * s, m[2] * s];
    }
    gave
}

/// Put out whatever still clips (a point nearer the skin than `offset`, or nearer another garment than that on its own side),
/// a few passes: the first passes spread each push a little over the neighbours so it does not leave a dent, and the last is exact,
/// so no point is left inside. Returns how many points were moved in the last pass.
pub fn push_out(positions: &mut [V3], neighbours: &[Vec<u32>], skin: &Body, cloth: &Body, sides: &[f32], o: &Options, passes: usize) -> usize {
    let n = positions.len();
    let mut moved_last = 0;
    for pass in 0..passes {
        let last = pass + 1 == passes;
        let current: &[V3] = positions;
        let mut pushes: Vec<V3> = (0..n)
            .into_par_iter()
            .map(|i| {
                let p = current[i];
                let mut push = [0.0f32; 3];
                if let Some((sd, _, nrm)) = skin.search(p, o.reach) {
                    if sd < o.offset {
                        let k = o.offset - sd;
                        push = [nrm[0] * k, nrm[1] * k, nrm[2] * k];
                    }
                }
                if let Some((sd, _, nrm)) = cloth.search(p, o.reach) {
                    if let Some((gap, side)) = side_gap(sd, sides.get(i).copied().unwrap_or(1.0)) {
                        if gap < o.offset {
                            let k = (o.offset - gap) * side;
                            for c in 0..3 {
                                push[c] += nrm[c] * k;
                            }
                        }
                    }
                }
                push
            })
            .collect();
        if !pushes.iter().any(|d| d.iter().any(|v| *v != 0.0)) {
            return 0;
        }
        if !last {
            smooth(&mut pushes, neighbours, 2);
        }
        moved_last = 0;
        for (p, d) in positions.iter_mut().zip(&pushes) {
            if d.iter().any(|v| v.abs() > 1e-7) {
                moved_last += 1;
            }
            for c in 0..3 {
                p[c] += d[c];
            }
        }
    }
    moved_last
}

/// Edges shorter than this (game units) are ignored when measuring or limiting stretch: they are seams and doubled points, where a
/// tiny difference in movement is an enormous percentage of almost nothing and means nothing to the eye.
pub const MIN_EDGE: f32 = 0.05;

/// What a fit did, in numbers the user can read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Report {
    /// Points inside the skin before and after.
    pub inside_before: usize,
    pub inside_after: usize,
    /// The least gap to the skin after, over the points that have a skin near (negative: inside).
    pub min_gap: f32,
    /// The overall size change: the typical (median) edge's length after, over before (0.86: the item is 14% smaller). Not a fault.
    pub size: f32,
    /// How far the points were bent out of shape, in game units: how far each ended up from where moving and scaling the whole item
    /// put it (for the other methods, from where it started). The mean, the 95th percentile and the largest.
    pub bend_mean: f32,
    pub bend_p95: f32,
    pub bend_max: f32,
    /// How far apart the vertices that were at the same spot before ended up (texture seams are stored as duplicate vertices): 0 if every
    /// seam held, a tear otherwise. The largest.
    pub seam_max: f32,
}

/// How many of `positions` are inside the skin.
pub fn count_inside(positions: &[V3], skin: &Body, o: &Options) -> usize {
    positions.par_iter().filter(|&&p| skin.search(p, o.reach).is_some_and(|(sd, ..)| sd < 0.0)).count()
}

/// Measure a fit: `before` and `after` are the same points, `reference` where moving and scaling the whole item alone would put them
/// (what the bend is measured from), `neighbours` their edges, `inside_before` how many of `before` were inside (measure that once,
/// with [`count_inside`]: it is the expensive part, for points far from the body).
pub fn report(inside_before: usize, before: &[V3], reference: &[V3], after: &[V3], neighbours: &[Vec<u32>], skin: &Body, o: &Options) -> Report {
    let gaps: Vec<Option<f32>> = after.par_iter().map(|&p| skin.search(p, o.reach).map(|(sd, ..)| sd)).collect();
    let inside_after = gaps.iter().flatten().filter(|&&sd| sd < 0.0).count();
    let min_gap = gaps.iter().flatten().cloned().fold(f32::INFINITY, f32::min);
    let len = |a: V3, b: V3| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
    let mut ratios: Vec<f32> = Vec::new();
    for (i, nb) in neighbours.iter().enumerate().take(before.len()) {
        for &j in nb {
            let j = j as usize;
            if j > i {
                let l0 = len(before[i], before[j]);
                if l0 >= MIN_EDGE {
                    ratios.push(len(after[i], after[j]) / l0);
                }
            }
        }
    }
    let size = if ratios.is_empty() {
        1.0
    } else {
        ratios.sort_by(f32::total_cmp);
        ratios[ratios.len() / 2]
    };
    let mut bends: Vec<f32> = after.iter().zip(reference).map(|(&a, &r)| len(a, r)).collect();
    bends.sort_by(f32::total_cmp);
    let (bend_mean, bend_p95, bend_max) = if bends.is_empty() {
        (0.0, 0.0, 0.0)
    } else {
        (bends.iter().sum::<f32>() / bends.len() as f32, bends[((bends.len() as f32 * 0.95) as usize).min(bends.len() - 1)], bends[bends.len() - 1])
    };
    // Seams: vertices at the same spot before (to a thousandth of a unit) must still be together.
    let mut first: std::collections::HashMap<(i64, i64, i64), usize> = std::collections::HashMap::new();
    let mut seam_max = 0.0f32;
    for (i, p) in before.iter().enumerate() {
        let key = ((p[0] * 1000.0).round() as i64, (p[1] * 1000.0).round() as i64, (p[2] * 1000.0).round() as i64);
        match first.get(&key) {
            Some(&j) if i < after.len() && j < after.len() => seam_max = seam_max.max(len(after[i], after[j])),
            Some(_) => {}
            None => {
                first.insert(key, i);
            }
        }
    }
    Report { inside_before, inside_after, min_gap: if min_gap.is_finite() { min_gap } else { 0.0 }, size, bend_mean, bend_p95, bend_max, seam_max }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body plate at z = 0, normals up, 40 units square.
    fn plate() -> Body {
        let pos = [[0.0, 0.0, 0.0], [40.0, 0.0, 0.0], [40.0, 40.0, 0.0], [0.0, 40.0, 0.0]];
        let mut b = Body::new();
        b.add(&pos, &[[0.0, 0.0, 1.0]; 4], &[0, 1, 2, 0, 2, 3]);
        b
    }

    #[test]
    fn points_far_above_the_collider_come_down_to_the_offset() {
        let pos = [[10.0, 10.0, 12.0], [20.0, 20.0, 5.0]];
        let d = displacements(&pos, &plate(), &Body::new(), &Options { offset: 0.5, ..Options::default() });
        let end = moved(&pos, &d, 1.0);
        assert!((end[0][2] - 0.5).abs() < 1e-4 && (end[1][2] - 0.5).abs() < 1e-4, "{end:?}");
        assert!((end[0][0] - 10.0).abs() < 1e-4, "straight along the surface normal");
        let half = moved(&pos, &d, 0.5);
        assert!((half[0][2] - 6.25).abs() < 1e-4, "an amount of 0.5 goes halfway");
        assert_eq!(moved(&pos, &d, 0.0), pos.to_vec(), "an amount of 0 leaves them");
    }

    #[test]
    fn nearest_mode_pushes_points_inside_the_body_out_and_brings_far_ones_in() {
        let pos = [[10.0, 10.0, 8.0], [20.0, 20.0, 0.1], [30.0, 30.0, -1.0]];
        let all = moved(&pos, &displacements(&pos, &plate(), &Body::new(), &Options { offset: 0.5, ..Options::default() }), 1.0);
        assert!(all.iter().all(|p| (p[2] - 0.5).abs() < 1e-4), "far ones come in, near and inside ones go out to the offset: {all:?}");
    }

    #[test]
    fn another_garment_stops_a_point_on_the_side_it_is_already_on() {
        let o = Options { offset: 0.5, ..Options::default() };
        let pos = [[10.0, 10.0, 8.0], [20.0, 20.0, -8.0]];
        let end = moved(&pos, &displacements(&pos, &Body::new(), &plate(), &o), 1.0);
        assert!((end[0][2] - 0.5).abs() < 1e-4, "from above it stops above: {end:?}");
        assert!((end[1][2] + 0.5).abs() < 1e-4, "from below it stops below, not on the other side of the garment");
        // The nearer of the two surfaces decides: a body far below and a garment just above the point.
        let mut body = Body::new();
        body.add(&[[0.0, 0.0, -20.0], [40.0, 0.0, -20.0], [40.0, 40.0, -20.0], [0.0, 40.0, -20.0]], &[[0.0, 0.0, 1.0]; 4], &[0, 1, 2, 0, 2, 3]);
        let pos = [[10.0, 10.0, 3.0]];
        let end = moved(&pos, &displacements(&pos, &body, &plate(), &o), 1.0);
        assert!((end[0][2] - 0.5).abs() < 1e-4, "{end:?}");
    }

    #[test]
    fn a_point_with_no_collider_within_reach_does_not_move() {
        let pos = [[10.0, 10.0, 200.0]];
        let d = displacements(&pos, &plate(), &Body::new(), &Options::default());
        assert_eq!(d, vec![[0.0; 3]]);
        let d = displacements(&pos, &Body::new(), &Body::new(), &Options::default());
        assert_eq!(d, vec![[0.0; 3]], "no colliders at all");
    }

    #[test]
    fn smoothing_spreads_a_lone_movement_over_its_neighbours() {
        // A line of five points joined in a row; only the middle one moves.
        let nb: Vec<Vec<u32>> = vec![vec![1], vec![0, 2], vec![1, 3], vec![2, 4], vec![3]];
        let mut m = vec![[0.0; 3], [0.0; 3], [-8.0, 0.0, 0.0], [0.0; 3], [0.0; 3]];
        smooth(&mut m, &nb, 1);
        assert!((m[2][0] + 4.0).abs() < 1e-5 && (m[1][0] + 2.0).abs() < 1e-5 && (m[3][0] + 2.0).abs() < 1e-5, "{m:?}");
        smooth(&mut m, &nb, 20);
        let spread = m.iter().map(|v| v[0]).fold(f32::MIN, f32::max) - m.iter().map(|v| v[0]).fold(f32::MAX, f32::min);
        assert!(spread < 1.0, "a lot of smoothing makes it move almost as one piece: {m:?}");
    }

    /// A tube of body, radius 10 about the z axis from z = 0 to 20, normals out.
    fn tube() -> (Body, Vec<[f32; 3]>) {
        let n = 24usize;
        let rows = [0.0f32, 10.0, 20.0];
        let (mut pos, mut nrm, mut idx) = (Vec::new(), Vec::new(), Vec::new());
        for &z in &rows {
            for i in 0..n {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                pos.push([10.0 * a.cos(), 10.0 * a.sin(), z]);
                nrm.push([a.cos(), a.sin(), 0.0]);
            }
        }
        for r in 0..rows.len() - 1 {
            for i in 0..n {
                let (a, b) = ((r * n + i) as u32, (r * n + (i + 1) % n) as u32);
                let (c, d) = (a + n as u32, b + n as u32);
                idx.extend([a, b, c, b, d, c]);
            }
        }
        let mut body = Body::new();
        body.add(&pos, &nrm, &idx);
        (body, pos)
    }

    /// A ring of 16 points, radius 15, at height 10, its middle moved to (0, 8): too far back.
    fn misplaced_belt() -> Vec<[f32; 3]> {
        (0..16).map(|i| {
            let a = i as f32 / 16.0 * std::f32::consts::TAU;
            [15.0 * a.cos(), 8.0 + 15.0 * a.sin(), 10.0]
        }).collect()
    }

    fn radius(p: [f32; 3]) -> f32 {
        p[0].hypot(p[1])
    }

    #[test]
    fn around_the_body_wraps_a_belt_that_sits_too_far_back() {
        let (skin, points) = tube();
        let axis = Axis::new(&points);
        let c = axis.centre(10.0).expect("an axis");
        assert!(c[0].abs() < 1e-3 && c[1].abs() < 1e-3, "the middle of the tube: {c:?}");
        let belt = misplaced_belt();
        assert!(belt.iter().any(|&p| radius(p) < 10.0), "the front of the belt starts inside the body");
        assert!(belt.iter().any(|&p| radius(p) > 20.0), "and the back far from it");
        let plan = plan(Mode::Around, &belt, &skin, &Body::new(), &axis, &Options { offset: 0.5, ..Options::default() });
        let end = moved(&belt, &plan.moves, 1.0);
        for p in &end {
            // The tube is 24-sided: between its corners the skin is 10 * cos(7.5 degrees) = 9.91 out, so 0.5 outside it is 10.41 to 10.5.
            assert!((10.40..=10.51).contains(&radius(*p)), "every point is 0.5 outside the skin, wherever it started: {}", radius(*p));
            assert!((p[2] - 10.0).abs() < 1e-5, "height unchanged");
        }
    }

    #[test]
    fn at_any_amount_nothing_is_left_inside_the_body() {
        let (skin, points) = tube();
        let axis = Axis::new(&points);
        let belt = misplaced_belt();
        let plan = plan(Mode::Around, &belt, &skin, &Body::new(), &axis, &Options { offset: 0.5, ..Options::default() });
        for amount in [0.0, 0.25, 0.5, 1.0] {
            let mut p = moved(&belt, &plan.moves, amount);
            clear(&mut p, &plan.floors);
            // 0.5 outside a 24-sided tube of radius 10: at least 9.91 + 0.5 from the axis.
            assert!(p.iter().all(|&q| radius(q) >= 10.40), "amount {amount}: nearest {:?}", p.iter().map(|&q| radius(q)).fold(f32::MAX, f32::min));
        }
        // The far side still shrinks with the amount: at 0 it has not moved.
        let mut none = moved(&belt, &plan.moves, 0.0);
        clear(&mut none, &plan.floors);
        let back = belt.iter().position(|&p| radius(p) > 20.0).unwrap();
        assert_eq!(none[back], belt[back]);
    }

    #[test]
    fn around_the_body_stays_outside_another_garment_that_is_below_it() {
        let (skin, points) = tube();
        let axis = Axis::new(&points);
        // Pants: a tube of cloth, radius 11, around the body.
        let mut cloth = Body::new();
        let n = 24usize;
        let (mut pos, mut nrm, mut idx) = (Vec::new(), Vec::new(), Vec::new());
        for &z in &[0.0f32, 10.0, 20.0] {
            for i in 0..n {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                pos.push([11.0 * a.cos(), 11.0 * a.sin(), z]);
                nrm.push([a.cos(), a.sin(), 0.0]);
            }
        }
        for r in 0..2 {
            for i in 0..n {
                let (a, b) = ((r * n + i) as u32, (r * n + (i + 1) % n) as u32);
                idx.extend([a, b, a + n as u32, b, b + n as u32, a + n as u32]);
            }
        }
        cloth.add(&pos, &nrm, &idx);
        let belt = misplaced_belt();
        let out = plan(Mode::Around, &belt, &skin, &cloth, &axis, &Options { offset: 0.5, ..Options::default() });
        let end = moved(&belt, &out.moves, 1.0);
        // The back of the belt is outside the pants, so it lands on them (11 + 0.5); the front started inside the pants, so it
        // goes to the skin (10 + 0.5), under them: the belt stays outside only what it was outside of.
        let back = belt.iter().position(|&p| radius(p) > 20.0).unwrap();
        assert!((11.40..=11.51).contains(&radius(end[back])), "{}", radius(end[back]));
        let front = belt.iter().position(|&p| radius(p) < 10.0).unwrap();
        assert!((10.40..=10.51).contains(&radius(end[front])), "{}", radius(end[front]));
    }

    /// A ring of `n` points, radius 15, at height 10, its middle moved to (0, 8): too far back.
    fn ring(n: usize) -> Vec<[f32; 3]> {
        (0..n).map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            [15.0 * a.cos(), 8.0 + 15.0 * a.sin(), 10.0]
        }).collect()
    }

    /// The edges of a closed ring of `n` points, as neighbour lists.
    fn ring_edges(n: usize) -> Vec<Vec<u32>> {
        (0..n).map(|i| vec![((i + n - 1) % n) as u32, ((i + 1) % n) as u32]).collect()
    }

    fn gap(skin: &Body, p: [f32; 3]) -> f32 {
        skin.search(p, 60.0).map_or(f32::INFINITY, |(sd, ..)| sd)
    }

    #[test]
    fn the_rigid_fit_brings_a_misplaced_belt_round_as_one_piece() {
        let (skin, points) = tube();
        let axis = Axis::new(&points);
        let belt = ring(64);
        let o = Options { offset: 0.5, ..Options::default() };
        let rigid = fit_rigid(&belt, &skin, &Body::new(), &axis, &o, &RigidOptions::default());
        let end: Vec<[f32; 3]> = belt.iter().map(|&p| rigid.apply(p, 1.0)).collect();
        let worst = end.iter().map(|&p| gap(&skin, p)).fold(f32::INFINITY, f32::min);
        assert!(worst >= 0.5 - 0.1, "nothing is left inside: the least gap is {worst} ({rigid:?})");
        let mean = end.iter().map(|&p| gap(&skin, p)).sum::<f32>() / end.len() as f32;
        assert!(mean < 1.5, "and it is close, not floating: the mean gap is {mean}");
        let cx = end.iter().map(|p| p[0]).sum::<f32>() / end.len() as f32;
        let cy = end.iter().map(|p| p[1]).sum::<f32>() / end.len() as f32;
        assert!(cx.abs() < 0.5 && cy.abs() < 0.5, "centred on the body's axis: ({cx}, {cy})");
        // One piece: every edge is scaled by the same factor (the ring stays a ring, evenly).
        let edge = |pts: &[[f32; 3]], i: usize| {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
        };
        let ratios: Vec<f32> = (0..belt.len()).map(|i| edge(&end, i) / edge(&belt, i)).collect();
        let (lo, hi) = (ratios.iter().cloned().fold(f32::MAX, f32::min), ratios.iter().cloned().fold(f32::MIN, f32::max));
        assert!(hi - lo < 0.03, "its shape is kept: edge ratios {lo}..{hi}");
        assert!(rigid.s[0] < 0.9 && rigid.s[1] < 0.9, "it was brought in from radius 15 towards 10: {:?}", rigid.s);
    }

    #[test]
    fn the_rigid_fit_can_be_limited_to_moving_or_to_scaling() {
        let (skin, points) = tube();
        let axis = Axis::new(&points);
        let belt = ring(64);
        let o = Options { offset: 0.5, ..Options::default() };
        let moved_only = fit_rigid(&belt, &skin, &Body::new(), &axis, &o, &RigidOptions { translate: true, scale: false, uniform: true, ..RigidOptions::default() });
        assert_eq!(moved_only.s, [1.0, 1.0], "no scaling asked for");
        assert!(moved_only.t[1].abs() > 1.0, "but it moved: {moved_only:?}");
        // Scaling alone cannot rescue a ring that is off to one side (its front is inside and its back far away); a centred ring
        // that is too big it can.
        let centred: Vec<[f32; 3]> = belt.iter().map(|p| [p[0], p[1] - 8.0, p[2]]).collect();
        let scaled_only = fit_rigid(&centred, &skin, &Body::new(), &axis, &o, &RigidOptions { translate: false, scale: true, uniform: true, ..RigidOptions::default() });
        assert_eq!(scaled_only.t, [0.0; 3], "no moving asked for");
        assert!(scaled_only.s[0] < 0.8 && scaled_only.s[1] < 0.8, "but it scaled in towards the body: {scaled_only:?}");
        let end: Vec<[f32; 3]> = centred.iter().map(|&p| scaled_only.apply(p, 1.0)).collect();
        assert!(end.iter().all(|&p| gap(&skin, p) >= 0.4), "and nothing is inside");
        // A locked axis is not moved along, the rest still fits.
        let locked = fit_rigid(&belt, &skin, &Body::new(), &axis, &o, &RigidOptions { lock: [false, false, true], ..RigidOptions::default() });
        assert_eq!(locked.t[2], 0.0, "z is locked: {locked:?}");
        assert!(locked.t[1].abs() > 1.0, "y still moves: {locked:?}");
        let locked_xy = fit_rigid(&belt, &skin, &Body::new(), &axis, &o, &RigidOptions { lock: [true, true, false], ..RigidOptions::default() });
        assert!(locked_xy.t[0] == 0.0 && locked_xy.t[1] == 0.0, "{locked_xy:?}");
        // Half way is half of each.
        let both = fit_rigid(&belt, &skin, &Body::new(), &axis, &o, &RigidOptions::default());
        let half = both.apply([15.0, 0.0, 10.0], 0.5);
        let full = both.apply([15.0, 0.0, 10.0], 1.0);
        let none = both.apply([15.0, 0.0, 10.0], 0.0);
        assert_eq!(none, [15.0, 0.0, 10.0]);
        assert!(((half[0] - none[0]) - (full[0] - none[0]) / 2.0).abs() < 0.05 || (half[0] > full[0].min(none[0]) && half[0] < full[0].max(none[0])), "{none:?} {half:?} {full:?}");
    }

    #[test]
    fn a_uniform_scale_keeps_the_proportions_where_two_scales_would_squash_the_piece() {
        let (skin, points) = tube();
        let axis = Axis::new(&points);
        // An oval belt, 20 wide and 12 deep, round a tube that is round: two scales would make it round, one cannot.
        let n = 64;
        let belt: Vec<[f32; 3]> = (0..n).map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            [14.0 * a.cos(), 9.0 * a.sin(), 10.0]
        }).collect();
        let o = Options { offset: 0.5, ..Options::default() };
        let two = fit_rigid(&belt, &skin, &Body::new(), &axis, &o, &RigidOptions { translate: true, scale: true, uniform: false, ..RigidOptions::default() });
        let one = fit_rigid(&belt, &skin, &Body::new(), &axis, &o, &RigidOptions::default());
        assert_eq!(one.s[0], one.s[1], "one scale for width and depth: {one:?}");
        assert!(two.s[0] != two.s[1], "two scales differ: {two:?}");
        // Whatever it does, the uniform fit never squashes an edge more than the scale itself.
        let end: Vec<[f32; 3]> = belt.iter().map(|&p| one.apply(p, 1.0)).collect();
        let edge = |pts: &[[f32; 3]], i: usize| {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
        };
        for i in 0..n {
            let ratio = edge(&end, i) / edge(&belt, i);
            assert!((ratio - one.s[0]).abs() < 0.01, "every edge is scaled by the same factor {}: {ratio}", one.s[0]);
        }
    }

    /// Neighbour lists of a grid of `n` x `n` quads (11 points a row for n = 10).
    fn grid_edges(n: usize) -> Vec<Vec<u32>> {
        let w = n + 1;
        let mut nb = vec![Vec::new(); w * w];
        for y in 0..w {
            for x in 0..w {
                let i = y * w + x;
                if x + 1 < w { nb[i].push((i + 1) as u32); nb[i + 1].push(i as u32); }
                if y + 1 < w { nb[i].push((i + w) as u32); nb[i + w].push(i as u32); }
            }
        }
        nb
    }

    #[test]
    fn the_refit_takes_the_standoff_away_and_keeps_the_relief() {
        // A grid 4 above the body plate, with a ridge along the row y = 5 (0.6 higher).
        let n = 10;
        let w = n + 1;
        let mut pts = Vec::new();
        for y in 0..w {
            for x in 0..w {
                pts.push([10.0 + x as f32, 10.0 + y as f32, if y == 5 { 4.6 } else { 4.0 }]);
            }
        }
        let nb = grid_edges(n);
        let o = Options { offset: 0.5, ..Options::default() };
        let height = |ps: &[[f32; 3]]| {
            let row = |y: usize| (0..w).map(|x| ps[y * w + x][2]).sum::<f32>() / w as f32;
            (row(5), row(2))
        };
        let with = refit_moves(&pts, &nb, &plate(), &o, 10);
        let kept = moved(&pts, &with, 1.0);
        let (ridge, flat) = height(&kept);
        assert!(flat < 1.0, "the standoff is gone: the flat part is at {flat}");
        assert!(ridge - flat > 0.3, "the ridge is still above the rest: {ridge} against {flat}");
        let without = refit_moves(&pts, &nb, &plate(), &o, 0);
        let flattened = moved(&pts, &without, 1.0);
        let (ridge, flat) = height(&flattened);
        assert!((ridge - flat).abs() < 1e-3 && (flat - 0.5).abs() < 1e-3, "with no relief passes it is pressed flat at the offset: {ridge} {flat}");
    }

    /// A tube of body whose radius is 10 except for a dent at the back (angle 180 degrees): 2 units deep, about 5 units wide.
    fn dented_tube() -> Body {
        let (segs, rows) = (120usize, 6usize);
        let radius = |a: f32| {
            let d = (a - std::f32::consts::PI).abs();
            10.0 - 2.0 * (-(d * d) / (2.0 * 0.25 * 0.25)).exp()
        };
        let (mut pos, mut nrm, mut idx) = (Vec::new(), Vec::new(), Vec::new());
        for r in 0..=rows {
            for i in 0..segs {
                let a = i as f32 / segs as f32 * std::f32::consts::TAU;
                let rad = radius(a);
                pos.push([rad * a.cos(), rad * a.sin(), r as f32 * 4.0]);
                // The normal of a curve r(a): out, tilted by the slope.
                let h = 1e-3;
                let slope = (radius(a + h) - radius(a - h)) / (2.0 * h);
                let (n0, n1) = ([a.cos(), a.sin()], [-a.sin(), a.cos()]);
                let len = (1.0 + (slope / rad).powi(2)).sqrt();
                nrm.push([(n0[0] - slope / rad * n1[0]) / len, (n0[1] - slope / rad * n1[1]) / len, 0.0]);
            }
        }
        for r in 0..rows {
            for i in 0..segs {
                let (a, b) = ((r * segs + i) as u32, (r * segs + (i + 1) % segs) as u32);
                let (c, d) = (a + segs as u32, b + segs as u32);
                idx.extend([a, b, c, b, d, c]);
            }
        }
        let mut body = Body::new();
        body.add(&pos, &nrm, &idx);
        body
    }

    #[test]
    fn a_larger_smooth_follows_a_dent_in_the_body_less() {
        let skin = dented_tube();
        // A round belt, radius 11, round the middle of the tube, 96 points.
        let n = 96;
        let belt: Vec<[f32; 3]> = (0..n).map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            [11.0 * a.cos(), 11.0 * a.sin(), 12.0]
        }).collect();
        let nb = ring_edges(n);
        let o = Options { offset: 0.3, ..Options::default() };
        let field = gap_field(&belt, &skin, &o);
        let edge = mean_edge(&belt, &nb);
        let back = n / 2;
        let radius_at_back = |sigma: f32| {
            let iters = iterations_for(sigma, edge);
            let mut moves = refit_from_field(&field, &nb, &o, iters, 1.0);
            smooth(&mut moves, &nb, iters);
            let end = moved(&belt, &moves, 1.0);
            end[back][0].hypot(end[back][1])
        };
        let radii: Vec<f32> = [0.0, 2.0, 4.0, 8.0, 16.0].iter().map(|&s| radius_at_back(s)).collect();
        println!("radius of the belt at the dent (body floor 8.0, round belt 11.0) for smooth 0, 2, 4, 8, 16 units: {radii:.2?}");
        // With no smoothing the belt follows the dent to its floor (8 + the offset); the more it is smoothed the rounder it stays.
        assert!(radii[0] < 9.0, "no smoothing: it follows the dent: {radii:?}");
        for w in radii.windows(2) {
            assert!(w[1] > w[0] - 1e-3, "the larger the smooth, the less it dents (never more): {radii:?}");
        }
        assert!(radii[3] - radii[0] > 1.0, "a smooth of 8 units leaves it far rounder than none: {radii:?}");
        assert!(radii[4] > 10.2, "a broad smooth leaves the back nearly as round as the rest of the belt: {radii:?}");
    }

    #[test]
    fn stiffness_zero_puts_every_point_on_its_target_and_a_stiffer_item_takes_its_neighbours_with_it() {
        // A ring of 48 points; a group of six is pulled 4 units inward, and the rest are free (they only follow).
        let n = 48;
        let base: Vec<[f32; 3]> = (0..n).map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            [10.0 * a.cos(), 10.0 * a.sin(), 0.0]
        }).collect();
        let nb = ring_edges(n);
        let mut target = base.clone();
        let mut weight = vec![0.01f32; n];
        for i in 0..6 {
            target[i] = [base[i][0] - 4.0 * base[i][0] / 10.0, base[i][1] - 4.0 * base[i][1] / 10.0, 0.0];
            weight[i] = 1.0;
        }
        let free = deform_stiff(&base, &target, &weight, &nb, 0.0);
        assert_eq!(free, target, "no stiffness: every point on its target, and the free ones stay where they were");
        let radius = |p: [f32; 3]| p[0].hypot(p[1]);
        // How far in a point 6 along from the group (free, near it) is taken: more and more as the item is stiffer.
        let mut moved_in = Vec::new();
        for length in [0.0, 1.0, 3.0, 8.0, 25.0] {
            let out = deform_stiff(&base, &target, &weight, &nb, length);
            moved_in.push(10.0 - radius(out[11]));
        }
        println!("how far in a free point 6 along moves for a spread of 0, 1, 3, 8, 25 units: {moved_in:.2?}");
        assert!(moved_in[0].abs() < 1e-4, "without stiffness the free points stay: {moved_in:?}");
        assert!(moved_in[3] > moved_in[1] + 0.1, "a stiffer item takes the points near the pull with it: {moved_in:?}");
        assert!(moved_in[4] > 0.5, "a very stiff ring is taken in round the pulled group: {moved_in:?}");
    }

    #[test]
    fn a_stiffer_item_follows_a_dent_in_the_body_less() {
        let skin = dented_tube();
        let n = 96;
        let belt: Vec<[f32; 3]> = (0..n).map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            [11.0 * a.cos(), 11.0 * a.sin(), 12.0]
        }).collect();
        let nb = ring_edges(n);
        let o = Options { offset: 0.3, ..Options::default() };
        let field = gap_field(&belt, &skin, &o);
        let raw = refit_from_field(&field, &nb, &o, 0, 0.0); // each point to its own spot, no smoothing at all
        let target = moved(&belt, &raw, 1.0);
        let weight = vec![1.0f32; n];
        let back = n / 2;
        let radii: Vec<f32> = [0.0, 1.5, 4.0, 8.0, 16.0]
            .iter()
            .map(|&length| {
                let end = deform_stiff(&belt, &target, &weight, &nb, length);
                end[back][0].hypot(end[back][1])
            })
            .collect();
        println!("radius of the belt at the dent (floor 8.0, round belt 11.0) for a spread of 0, 1.5, 4, 8, 16 units: {radii:.2?}");
        assert!(radii[0] < 8.6, "no stiffness: it follows the dent to the floor: {radii:?}");
        for w in radii.windows(2) {
            assert!(w[1] > w[0] - 1e-3, "the stiffer, the less it dents: {radii:?}");
        }
        assert!(radii[4] > 9.3, "a stiff belt stays much rounder over the dent: {radii:?}");
    }

    #[test]
    fn the_smooth_strength_is_how_much_of_the_smoothing_is_taken() {
        let nb: Vec<Vec<u32>> = vec![vec![1], vec![0, 2], vec![1, 3], vec![2, 4], vec![3]];
        let raw = vec![[0.0; 3], [0.0; 3], [-8.0, 0.0, 0.0], [0.0; 3], [0.0; 3]];
        let mut none = raw.clone();
        smooth_by(&mut none, &nb, 3, 0.0);
        assert_eq!(none, raw, "0%: untouched");
        let mut full = raw.clone();
        smooth_by(&mut full, &nb, 3, 1.0);
        let mut plain = raw.clone();
        smooth(&mut plain, &nb, 3);
        assert_eq!(full, plain, "100%: all of it");
        let mut half = raw.clone();
        smooth_by(&mut half, &nb, 3, 0.5);
        assert!((half[2][0] - (raw[2][0] + plain[2][0]) / 2.0).abs() < 1e-5, "50%: half way: {half:?}");
        // And the closest neighbours take the most: the share falls off with distance from the spike.
        assert!(plain[1][0].abs() > plain[0][0].abs(), "the immediate neighbour is moved more than the next: {plain:?}");
    }

    #[test]
    fn the_strain_limit_holds_a_move_back_where_it_would_stretch_an_edge() {
        let pts = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
        let nb = vec![vec![1u32], vec![0, 2], vec![1]];
        let mut moves = vec![[0.0; 3], [0.0; 3], [3.0, 0.0, 0.0]];
        let gave = limit_strain(&pts, &mut moves, 1.0, &nb, 0.3);
        assert!(gave > 0);
        let end = moved(&pts, &moves, 1.0);
        let strain = ((end[2][0] - end[1][0]) - 1.0).abs();
        assert!(strain <= 0.3 + 1e-4, "the edge stretches {strain}");
        // A move that stays within the limit is left whole.
        let mut small = vec![[0.0; 3], [0.0; 3], [0.2, 0.0, 0.0]];
        assert_eq!(limit_strain(&pts, &mut small, 1.0, &nb, 0.3), 0);
        assert_eq!(small[2], [0.2, 0.0, 0.0]);
    }

    /// A strip of two quads whose middle edge is a seam: vertices 2, 3 and 4, 5 are duplicates at the same two spots.
    ///   0 --- 2 | 4 --- 6      (x = 0, 1 | 1, 2 at y = 0 and y = 1)
    ///   1 --- 3 | 5 --- 7
    fn seamed_strip() -> (Vec<V3>, Vec<Vec<u32>>) {
        let pos = vec![[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0], [2.0, 1.0, 0.0]];
        // Triangles (0,1,2), (1,3,2), (4,5,6), (5,7,6): the two quads share no vertex.
        let mut nb: Vec<Vec<u32>> = vec![Vec::new(); 8];
        for t in [[0u32, 1, 2], [1, 3, 2], [4, 5, 6], [5, 7, 6]] {
            for k in 0..3 {
                let (a, b) = (t[k] as usize, t[(k + 1) % 3]);
                if !nb[a].contains(&b) {
                    nb[a].push(b);
                }
                if !nb[b as usize].contains(&(a as u32)) {
                    nb[b as usize].push(a as u32);
                }
            }
        }
        (pos, nb)
    }

    #[test]
    fn welding_merges_the_vertices_at_one_spot_and_closes_the_seam() {
        let (pos, nb) = seamed_strip();
        let w = Welded::new(&pos, &nb);
        assert_eq!(w.len(), 6, "8 vertices, two pairs at the same spot");
        // The two quads were not connected; welded, they are one piece (0's side reaches 6's side).
        let mut seen = vec![false; w.len()];
        let mut stack = vec![0usize];
        while let Some(v) = stack.pop() {
            if !std::mem::replace(&mut seen[v], true) {
                stack.extend(w.neighbours[v].iter().map(|&u| u as usize));
            }
        }
        assert!(seen.iter().all(|&s| s), "one connected piece once welded");
        // Per-vertex values come out of and go back into the merged mesh: the first, the mean, and every duplicate the same.
        let values: Vec<f32> = (0..8).map(|i| i as f32).collect();
        let merged = w.first(&values);
        assert_eq!(merged.len(), 6);
        assert_eq!(w.mean_f(&values)[2], 3.0, "vertices 2 and 4 are one: the mean of 2 and 4");
        let back = w.expand(&merged);
        assert_eq!(back[2], back[4], "duplicates are expanded to the same value");
        assert_eq!(w.expand(&w.mean(&pos)), pos, "positions come back as they were when nothing moved");
    }

    #[test]
    fn a_fit_on_the_welded_mesh_keeps_a_seam_closed_where_one_on_the_raw_mesh_tears_it() {
        let (pos, nb) = seamed_strip();
        // The sides of the seam want different places: the left quad's seam vertices go up, the right quad's stay.
        let mut target = pos.clone();
        for v in [2usize, 3] {
            target[v][2] = 3.0;
        }
        let weight = vec![1.0f32; 8];
        let raw = deform_stiff(&pos, &target, &weight, &nb, 2.0);
        let torn = (0..2).map(|k| ((raw[2 + k][2] - raw[4 + k][2]).powi(2)).sqrt()).fold(0.0f32, f32::max);
        assert!(torn > 0.2, "on the raw mesh the sides of the seam end apart: {torn}");
        let w = Welded::new(&pos, &nb);
        let merged = deform_stiff(&w.first(&pos), &w.mean(&target), &w.mean_f(&weight), &w.neighbours, 2.0);
        let after = w.expand(&merged);
        for k in 0..2 {
            assert_eq!(after[2 + k], after[4 + k], "the seam holds");
        }
        // The report measures it: the raw result tears, the welded one does not.
        let skin = Body::new();
        let o = Options::default();
        let tear = |end: &[V3]| report(0, &pos, &pos, end, &nb, &skin, &o).seam_max;
        assert!(tear(&raw) > 0.2 && tear(&after) == 0.0, "{} {}", tear(&raw), tear(&after));
    }

    #[test]
    fn a_point_far_on_the_wrong_side_of_another_garment_is_left_alone() {
        // Two points that started above the plate (side +1): one has gone 1 unit through it, one 8 units through (taken across on
        // purpose, or a side that was noise). The first is put back out; the second is not thrown through the plate to the far side.
        let o = Options { offset: 0.5, ..Options::default() };
        let mut pts = vec![[10.0, 10.0, -1.0], [20.0, 20.0, -8.0]];
        let nb = vec![vec![], vec![]];
        push_out(&mut pts, &nb, &Body::new(), &plate(), &[1.0, 1.0], &o, 2);
        assert!((pts[0][2] - 0.5).abs() < 1e-4, "{:?}", pts[0]);
        assert_eq!(pts[1], [20.0, 20.0, -8.0]);
    }

    #[test]
    fn push_out_leaves_nothing_inside_and_keeps_a_garment_on_its_side() {
        let n = 10;
        let nb = grid_edges(n);
        let w = n + 1;
        let o = Options { offset: 0.5, ..Options::default() };
        // Points over the plate, some inside it.
        let mut pts: Vec<[f32; 3]> = (0..w * w).map(|i| [10.0 + (i % w) as f32, 10.0 + (i / w) as f32, 3.0]).collect();
        pts[60][2] = -1.0;
        pts[61][2] = 0.1;
        pts[62][2] = 0.3;
        let sides = vec![1.0; pts.len()];
        push_out(&mut pts, &nb, &plate(), &Body::new(), &sides, &o, 4);
        assert!(pts.iter().all(|p| gap(&plate(), p.to_owned()) >= 0.5 - 1e-3), "{:?}", pts.iter().map(|&p| gap(&plate(), p)).fold(f32::INFINITY, f32::min));
        assert!((pts[0][2] - 3.0).abs() < 1e-6, "a point far from anything is not moved");
        // Another garment: a point under it stays under it, a point over it stays over it.
        let mut two = vec![[15.0, 15.0, -0.1], [20.0, 20.0, 0.1]];
        let nb2 = vec![vec![], vec![]];
        push_out(&mut two, &nb2, &Body::new(), &plate(), &[-1.0, 1.0], &o, 3);
        assert!((two[0][2] + 0.5).abs() < 1e-3, "under it, it goes further under: {}", two[0][2]);
        assert!((two[1][2] - 0.5).abs() < 1e-3, "over it, it goes further over: {}", two[1][2]);
    }

    #[test]
    fn the_report_counts_what_was_inside_and_how_far_edges_stretched() {
        let nb = ring_edges(4);
        let before = [[10.0, 10.0, -1.0], [20.0, 10.0, -1.0], [20.0, 20.0, 3.0], [10.0, 20.0, 3.0]];
        let after = [[10.0, 10.0, 0.5], [20.0, 10.0, 0.5], [20.0, 20.0, 3.0], [10.0, 20.0, 3.0]];
        let o = Options { offset: 0.5, ..Options::default() };
        // The two points that were inside were lifted, the others stayed: measured from "nothing moved" they were bent by 1.5.
        let r = report(count_inside(&before, &plate(), &o), &before, &before, &after, &nb, &plate(), &o);
        assert_eq!((r.inside_before, r.inside_after), (2, 0));
        assert!((r.min_gap - 0.5).abs() < 1e-4, "{r:?}");
        assert!((r.bend_max - 1.5).abs() < 1e-4 && r.bend_mean > 0.0 && r.bend_p95 <= r.bend_max, "{r:?}");
        // An even shrink is a size change, not a bend: every edge halved, and measured from the shrunk reference, nothing is bent.
        let halved: Vec<[f32; 3]> = before.iter().map(|p| [p[0] * 0.5, p[1] * 0.5, p[2] * 0.5]).collect();
        let r = report(0, &before, &halved, &halved, &nb, &plate(), &o);
        assert!((r.size - 0.5).abs() < 1e-4 && r.bend_max < 1e-5, "{r:?}");
    }

    /// A body of about 64,000 triangles (a tube of radius 10 and height 80) and an item of about 3,000 points round it, as in a real
    /// outfit. Run with: cargo test bench_fit --release -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_fit() {
        use std::time::Instant;
        let (segs, rows) = (200usize, 160usize);
        let (mut pos, mut nrm, mut idx) = (Vec::new(), Vec::new(), Vec::new());
        for r in 0..=rows {
            for i in 0..segs {
                let a = i as f32 / segs as f32 * std::f32::consts::TAU;
                pos.push([10.0 * a.cos(), 10.0 * a.sin(), r as f32 * 0.5]);
                nrm.push([a.cos(), a.sin(), 0.0]);
            }
        }
        for r in 0..rows {
            for i in 0..segs {
                let (a, b) = ((r * segs + i) as u32, (r * segs + (i + 1) % segs) as u32);
                let (c, d) = (a + segs as u32, b + segs as u32);
                idx.extend([a, b, c, b, d, c]);
            }
        }
        let t = Instant::now();
        let mut skin = Body::new();
        skin.add(&pos, &nrm, &idx);
        println!("skin grid ({} triangles): {:?}", idx.len() / 3, t.elapsed());
        let t = Instant::now();
        let axis = Axis::new(&pos);
        println!("axis: {:?}", t.elapsed());
        // The item: 100 segments x 30 rows of a belt, radius 15, centred 8 units off.
        let (isegs, irows) = (100usize, 30usize);
        let mut item = Vec::new();
        for r in 0..irows {
            for i in 0..isegs {
                let a = i as f32 / isegs as f32 * std::f32::consts::TAU;
                item.push([15.0 * a.cos(), 8.0 + 15.0 * a.sin(), 20.0 + r as f32 * 0.3]);
            }
        }
        let mut nb: Vec<Vec<u32>> = vec![Vec::new(); item.len()];
        for r in 0..irows {
            for i in 0..isegs {
                let v = r * isegs + i;
                nb[v].push((r * isegs + (i + 1) % isegs) as u32);
                nb[v].push((r * isegs + (i + isegs - 1) % isegs) as u32);
                if r + 1 < irows { nb[v].push(((r + 1) * isegs + i) as u32); }
                if r > 0 { nb[v].push(((r - 1) * isegs + i) as u32); }
            }
        }
        let o = Options { offset: 0.5, ..Options::default() };
        let cloth = Body::new();
        let t = Instant::now();
        let rigid = fit_rigid(&item, &skin, &cloth, &axis, &o, &RigidOptions::default());
        println!("fit_rigid ({} points): {:?}", item.len(), t.elapsed());
        let fitted: Vec<[f32; 3]> = item.iter().map(|&p| rigid.apply(p, 1.0)).collect();
        let t = Instant::now();
        let refit = refit_moves(&fitted, &nb, &skin, &o, 10);
        println!("refit_moves: {:?}", t.elapsed());
        let t = Instant::now();
        let mut moves = refit.clone();
        smooth(&mut moves, &nb, 6);
        limit_strain(&fitted, &mut moves, 1.0, &nb, 0.3);
        println!("smooth + limit_strain: {:?}", t.elapsed());
        let mut end = moved(&fitted, &moves, 1.0);
        let sides = sides_of(&item, &cloth, o.reach);
        let t = Instant::now();
        push_out(&mut end, &nb, &skin, &cloth, &sides, &o, 4);
        println!("push_out: {:?}", t.elapsed());
        let t = Instant::now();
        let inside_before = count_inside(&item, &skin, &o);
        println!("count_inside: {:?}", t.elapsed());
        let t = Instant::now();
        let r = report(inside_before, &item, &item, &end, &nb, &skin, &o);
        println!("report: {:?} {r:?}", t.elapsed());
        let t = Instant::now();
        let plan_ = plan(Mode::Around, &item, &skin, &cloth, &axis, &o);
        println!("plan around: {:?} ({} moves)", t.elapsed(), plan_.moves.len());
    }
}
