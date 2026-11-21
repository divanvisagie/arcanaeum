//! The Fit tool's work, off the window's thread (ADR-0031).
//!
//! Measuring what an item would move to (the colliders' grid, the rigid fit, the refit's gap field) and putting the sliders' amounts on
//! it (smoothing, stretch limit, push-out, the numbers) take long enough to freeze the window when they run in it. The window
//! sends a snapshot of the item and of the colliders (`Job::Measure`) and then the settings (`Job::Update`) to a thread of its
//! own, which keeps what it measured and answers each update with the positions to show (`Reply`). The per-point searches inside
//! run on several cores (rayon, on a pool that leaves two cores to the window). Updates that pile up while it works are skipped: only the
//! newest counts.

use std::sync::mpsc::{channel, Receiver, Sender};

use crate::clearance::Body;
use crate::shrink;

/// How the Fit tool finds where the points go (ADR-0030).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitMethod {
    /// Move and scale the whole piece, then refit what is left keeping its relief (default).
    Fit,
    /// Each point along the line out from the body's axis, to just beyond the skin (ADR-0028).
    Around,
    /// Each point to the nearest surface (ADR-0028).
    Nearest,
}

/// The Fit tool's settings (ADR-0028, ADR-0030).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WrapSettings {
    /// How far above the colliders' surface the points end up, in game units.
    pub offset: f32,
    pub method: FitMethod,
    /// Fit: how far the rigid fit (the whole piece moved and scaled) is taken, 0 to 1.
    pub rigid: f32,
    /// Fit: how far the refit (the standoff taken away, the relief kept) is taken, 0 to 1.
    pub refit: f32,
    /// Fit: what the rigid fit may change.
    pub translate: bool,
    pub scale: bool,
    /// Fit: one scale for width and depth, so the item keeps its proportions.
    pub uniform: bool,
    /// Fit: axes (x, y, z) the item may not move along, in the move and in the refit and push-out after it.
    pub lock: [bool; 3],
    /// Fit: the stretch edges may take, as a fraction.
    pub max_strain: f32,
    /// Around and Nearest: how far towards the wrapped position the points are taken, 0 to 1.
    pub amount: f32,
    /// How far, in game units, the item's shape is kept: the gap to the body and the movement of the points are smoothed over this
    /// distance, so a dent in the body narrower than it (the small of the back) is not followed, and the item stays rounder.
    /// 0: every point follows the body exactly.
    pub smooth: f32,
    /// How much of that smoothing is taken, 0 to 1: 0 none, 1 all of it.
    pub smooth_strength: f32,
    /// Fit: how stiff the item is, as a length in game units: how far a pull on one point is felt by the others (0: every point goes to
    /// its own spot, like a cloth; larger: points stay where they were in relation to each other, like leather; very large: one piece).
    pub stiffness: f32,
    /// The skin counts as a collider.
    pub body: bool,
}

impl Default for WrapSettings {
    fn default() -> Self {
        WrapSettings { offset: 0.15, method: FitMethod::Fit, rigid: 0.0, refit: 0.0, translate: true, scale: true, uniform: true, lock: [false; 3], max_strain: 0.3, amount: 0.0, smooth: 4.0, smooth_strength: 1.0, stiffness: 8.0, body: true }
    }
}

impl WrapSettings {
    /// What an update depends on: when this is the same, the picture is already right.
    pub fn amounts(&self) -> [u32; 8] {
        [self.amount.to_bits(), self.rigid.to_bits(), self.refit.to_bits(), self.smooth.to_bits(), self.max_strain.to_bits(), self.method as u32, self.smooth_strength.to_bits(), self.stiffness.to_bits()]
    }
}

/// What the measuring depends on besides the amounts: when it changes, the colliders are measured again.
#[derive(Debug, Clone, PartialEq)]
pub struct WrapKey {
    pub groups: Vec<usize>,
    pub offset: u32,
    pub method: FitMethod,
    pub translate: bool,
    pub scale: bool,
    pub uniform: bool,
    pub lock: [bool; 3],
    pub body: bool,
    pub off: Vec<String>,
    /// The items the fit goes over: treated as the body is (ADR-0046).
    pub over: Vec<String>,
    pub scene: usize,
    pub hidden: Vec<usize>,
    /// Changes whenever the kept edits do (a move, a scale, an undo): the item is measured again from where it now is.
    pub revision: u64,
}

/// One collider mesh: what the lookup grid is made from.
pub struct MeshData {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}

/// One mesh of the item being fitted.
pub struct PartData {
    pub part: usize,
    pub positions: Vec<[f32; 3]>,
    pub neighbours: Vec<Vec<u32>>,
}

/// A snapshot of the item and of what it collides with.
pub struct Measure {
    pub skin: Vec<MeshData>,
    pub cloth: Vec<MeshData>,
    pub parts: Vec<PartData>,
}

pub enum Job {
    /// Measure afresh (replaces what the thread kept). `id` names this measuring.
    Measure { id: u64, set: WrapSettings, data: Box<Measure> },
    /// Put these settings on what was measured as `id`; `gen` numbers the updates.
    Update { id: u64, gen: u64, set: WrapSettings },
}

/// Where the item's meshes should be shown, for an update.
pub struct Reply {
    pub id: u64,
    pub gen: u64,
    pub targets: Vec<(usize, Vec<[f32; 3]>)>,
    pub report: Option<shrink::Report>,
    pub rigid: Option<shrink::Rigid>,
}

/// What the window keeps about the thread's work for the item being fitted.
pub struct WrapView {
    pub key: WrapKey,
    pub id: u64,
    pub gen: u64,
    /// The amounts the scene shows now, and the ones asked for that have not come back.
    pub shown: Option<[u32; 8]>,
    pub pending: Option<[u32; 8]>,
    pub report: Option<shrink::Report>,
    pub rigid: Option<shrink::Rigid>,
}

/// How far from the skin (game units, after the rigid fit) a point's pull is half as strong: the inner surface of an item pulls, the rest follows.
const INNER_REACH: f32 = 1.0;

struct Part {
    part: usize,
    positions: Vec<[f32; 3]>,
    neighbours: Vec<Vec<u32>>,
    moves: Vec<[f32; 3]>,
    floors: Vec<Option<shrink::Floor>>,
    sides: Vec<f32>,
    /// The mesh with its seams closed: the fit works on this (see [`shrink::Welded`]).
    weld: shrink::Welded,
    /// Fit: the gap to the skin at each point after the whole rigid fit, and the mean edge length (to turn a smoothing distance into passes).
    field: Option<shrink::GapField>,
    edge: f32,
}

struct Cache {
    id: u64,
    parts: Vec<Part>,
    skin: Body,
    cloth: Body,
    options: shrink::Options,
    rigid: Option<shrink::Rigid>,
    inside_before: usize,
}

/// Start the thread. The channels are the window's end.
pub fn start(ctx: &egui::Context) -> (Sender<Job>, Receiver<Reply>) {
    let (jobs, inbox) = channel::<Job>();
    let (outbox, replies) = channel::<Reply>();
    let ctx = ctx.clone();
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().saturating_sub(2).max(2));
    let spawned = std::thread::Builder::new().name("arcanaeum-fit".into()).spawn(move || {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).thread_name(|i| format!("arcanaeum-fit-{i}")).build();
        let mut cache: Option<Cache> = None;
        while let Ok(first) = inbox.recv() {
            let mut batch = vec![first];
            while let Ok(job) = inbox.try_recv() {
                batch.push(job);
            }
            // The last measuring, and the last update after it, are all that counts.
            let (mut measure_job, mut update_job) = (None, None);
            for job in batch {
                match job {
                    Job::Measure { .. } => {
                        measure_job = Some(job);
                        update_job = None;
                    }
                    Job::Update { .. } => update_job = Some(job),
                }
            }
            let work = std::panic::AssertUnwindSafe(|| {
                if let Some(Job::Measure { id, set, data }) = measure_job {
                    cache = Some(match &pool {
                        Ok(pool) => pool.install(|| measure(id, &set, *data)),
                        Err(_) => measure(id, &set, *data),
                    });
                }
                if let (Some(Job::Update { id, gen, set }), Some(c)) = (update_job, cache.as_ref()) {
                    if c.id == id {
                        let reply = match &pool {
                            Ok(pool) => pool.install(|| update(c, gen, &set)),
                            Err(_) => update(c, gen, &set),
                        };
                        let _ = outbox.send(reply);
                    }
                }
            });
            if std::panic::catch_unwind(work).is_err() {
                cache = None;
            }
            ctx.request_repaint();
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("could not start the fit thread: {e}");
    }
    (jobs, replies)
}

/// Build the colliders and, for the fit, the rigid move and the refit's field; everything that does not depend on the amounts.
fn measure(id: u64, set: &WrapSettings, data: Measure) -> Cache {
    let (mut skin, mut cloth) = (Body::new(), Body::new());
    let mut skin_points: Vec<[f32; 3]> = Vec::new();
    for m in &data.skin {
        skin.add(&m.positions, &m.normals, &m.indices);
        skin_points.extend(m.positions.iter().copied());
    }
    for m in &data.cloth {
        cloth.add(&m.positions, &m.normals, &m.indices);
    }
    let options = shrink::Options { offset: set.offset, ..shrink::Options::default() };
    let axis = shrink::Axis::new(&skin_points);
    let mut parts: Vec<Part> = data
        .parts
        .into_iter()
        .map(|d| {
            let (moves, floors) = match set.method {
                FitMethod::Fit => (Vec::new(), Vec::new()),
                FitMethod::Around | FitMethod::Nearest => {
                    let mode = if set.method == FitMethod::Around { shrink::Mode::Around } else { shrink::Mode::Nearest };
                    let plan = shrink::plan(mode, &d.positions, &skin, &cloth, &axis, &options);
                    (plan.moves, plan.floors)
                }
            };
            let edge = shrink::mean_edge(&d.positions, &d.neighbours);
            let weld = shrink::Welded::new(&d.positions, &d.neighbours);
            Part { part: d.part, positions: d.positions, neighbours: d.neighbours, moves, floors, sides: Vec::new(), weld, field: None, edge }
        })
        .collect();
    let mut rigid = None;
    if set.method == FitMethod::Fit {
        // One move and scale for the whole item, all its meshes together, so a buckle goes with its belt.
        let all: Vec<[f32; 3]> = parts.iter().flat_map(|w| w.positions.iter().copied()).collect();
        let fit = shrink::fit_rigid(&all, &skin, &cloth, &axis, &options, &shrink::RigidOptions { translate: set.translate, scale: set.scale, uniform: set.uniform, lock: set.lock });
        for w in &mut parts {
            w.sides = shrink::sides_of(&w.positions, &cloth, options.reach);
            let fitted: Vec<[f32; 3]> = w.positions.iter().map(|&p| fit.apply(p, 1.0)).collect();
            w.field = Some(shrink::gap_field(&fitted, &skin, &options));
        }
        rigid = Some(fit);
    }
    let all: Vec<[f32; 3]> = parts.iter().flat_map(|w| w.positions.iter().copied()).collect();
    let inside_before = shrink::count_inside(&all, &skin, &options);
    Cache { id, parts, skin, cloth, options, rigid, inside_before }
}

/// Put the settings' amounts on what was measured: the positions to show, and the numbers.
fn update(cache: &Cache, gen: u64, set: &WrapSettings) -> Reply {
    let mut targets: Vec<(usize, Vec<[f32; 3]>)> = Vec::new();
    let (mut before_all, mut after_all, mut ref_all, mut edges_all): (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<Vec<u32>>) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let untouched = matches!(set.method, FitMethod::Fit) && set.rigid <= 0.0 && set.refit <= 0.0;
    for w in &cache.parts {
        let end = match (set.method, cache.rigid) {
            _ if untouched => w.positions.clone(),
            (FitMethod::Fit, Some(rigid)) => {
                let base: Vec<[f32; 3]> = w.positions.iter().map(|&p| rigid.apply(p, set.rigid)).collect();
                // Where each point would go on its own (the offset from the skin, at the refit slider's share), and how much that matters.
                let (targets, weights): (Vec<[f32; 3]>, Vec<f32>) = match &w.field {
                    Some(field) => {
                        let raw = shrink::refit_from_field(field, &w.neighbours, &cache.options, 0, 0.0);
                        (
                            base.iter().zip(&raw).map(|(b, m)| [b[0] + m[0] * set.refit, b[1] + m[1] * set.refit, b[2] + m[2] * set.refit]).collect(),
                            // The points at the skin pull; the outer layers of a thick item (which cannot also be at the skin) follow.
                            field.has.iter().zip(&field.gap).map(|(&h, &g)| if h { 1.0 / (1.0 + (g.max(0.0) / INNER_REACH).powi(4)) } else { 0.02 }).collect(),
                        )
                    }
                    None => (base.clone(), vec![1.0; base.len()]),
                };
                // The rest is done on the mesh with its seams closed, so the two sides of a seam cannot be pulled apart (the targets of
                // the vertices a seam has are averaged), and every vertex gets the result of the one it was merged into.
                let weld = &w.weld;
                let (base, targets, weights, sides) = (weld.first(&base), weld.mean(&targets), weld.mean_f(&weights), weld.first(&w.sides));
                // The stiffness decides how far the points move in relation to each other to get there.
                let solved = shrink::deform_stiff(&base, &targets, &weights, &weld.neighbours, set.stiffness);
                let mut moves: Vec<[f32; 3]> = solved.iter().zip(&base).map(|(s, b)| [s[0] - b[0], s[1] - b[1], s[2] - b[2]]).collect();
                if set.max_strain > 0.0 {
                    shrink::limit_strain(&base, &mut moves, 1.0, &weld.neighbours, set.max_strain);
                }
                // A locked axis does not move in the refit or the push-out either: the item works within it.
                for m in moves.iter_mut() {
                    for k in 0..3 {
                        if set.lock[k] {
                            m[k] = 0.0;
                        }
                    }
                }
                let mut end = shrink::moved(&base, &moves, 1.0);
                let before_push = end.clone();
                shrink::push_out(&mut end, &weld.neighbours, &cache.skin, &cache.cloth, &sides, &cache.options, 4);
                for (e, b) in end.iter_mut().zip(&before_push) {
                    for k in 0..3 {
                        if set.lock[k] {
                            e[k] = b[k];
                        }
                    }
                }
                weld.expand(&end)
            }
            (FitMethod::Fit, None) => w.positions.clone(),
            _ => {
                let mut moves = w.moves.clone();
                shrink::smooth_by(&mut moves, &w.neighbours, shrink::iterations_for(set.smooth, w.edge), set.smooth_strength);
                let mut end = shrink::moved(&w.positions, &moves, set.amount);
                // Whatever the amount, nothing ends up inside the body (around mode): the amount only chooses how far it shrinks.
                shrink::clear(&mut end, &w.floors);
                end
            }
        };
        let offset = before_all.len() as u32;
        // What the bend is measured from: the item moved and scaled as a whole (the fit), else where it started.
        match (set.method, cache.rigid) {
            (FitMethod::Fit, Some(rigid)) => ref_all.extend(w.positions.iter().map(|&p| rigid.apply(p, set.rigid))),
            _ => ref_all.extend(w.positions.iter().copied()),
        }
        before_all.extend(w.positions.iter().copied());
        after_all.extend(end.iter().copied());
        edges_all.extend(w.neighbours.iter().map(|nb| nb.iter().map(|&j| j + offset).collect::<Vec<u32>>()));
        targets.push((w.part, end));
    }
    let report = Some(shrink::report(cache.inside_before, &before_all, &ref_all, &after_all, &edges_all, &cache.skin, &cache.options));
    Reply { id: cache.id, gen, targets, report, rigid: cache.rigid }
}

/// Build a collider mesh from a scene's mesh, for a [`Measure`].
pub fn mesh_data(scene: &crate::gpu::Scene, part: usize) -> MeshData {
    MeshData { positions: scene.positions(part), normals: scene.normals(part), indices: scene.indices(part).to_vec() }
}

/// Whether the work for `view` is still out (the window shows a spinner).
pub fn busy(view: &Option<WrapView>) -> bool {
    view.as_ref().is_some_and(|v| v.pending.is_some() || v.shown.is_none())
}
