//! The brush: move the points of a garment by hand in the model preview, and save what was moved (ADR-0023).
//!
//! It works on a [`Scene`] the preview already drew. A dab finds the vertices of the mesh under the pointer within the brush's
//! radius and moves them with a smooth falloff: out or in along the garment's own normals, or towards the average of their
//! neighbours. With the lock on, a moved vertex that would end inside the body or nearer than the margin is pushed back out along
//! the body's surface normal, so the rule the install checks (`tools/esp/verify_clearance.py`) can't be broken by hand.
//!
//! Nothing here writes a model. [`Sculpt::edits`] gives the offsets of every moved vertex from where it was loaded; the preview
//! saves them as JSON and a script in the install (`tools/esp/apply_edits.py`) applies them to the NIF files.

use std::collections::HashMap;

use crate::gpu::{Hit, Scene};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Along the garment's normals, away from the body.
    Push,
    /// Along the garment's normals, towards the body.
    Pull,
    /// Towards the average of each vertex's neighbours: evens out bumps like a point over a nipple.
    Smooth,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub mode: Mode,
    /// Game units.
    pub radius: f32,
    /// Game units per second a vertex at the brush's centre moves in Push and Pull; in Smooth, four times this is the share per second
    /// it closes of the way to its neighbours' average.
    pub strength: f32,
    /// Keep moved vertices at least `margin` outside the body.
    pub lock: bool,
    pub margin: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { mode: Mode::Push, radius: 2.5, strength: 1.0, lock: true, margin: 0.15 }
    }
}

/// One vertex of one mesh, moved by a stroke.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Change {
    part: usize,
    vertex: usize,
    from: [f32; 3],
    to: [f32; 3],
}

/// One step of the history: points moved, or triangles cut away (ADR-0054) or brought back.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    Moves(Vec<Change>),
    /// Several at once (a reset), undone and redone together.
    Group(Vec<Step>),
    Cut { part: usize, tris: Vec<usize>, gone: bool },
}

/// What has been done to one mesh of the scene.
#[derive(Debug, Clone, PartialEq)]
pub struct PartEdit {
    pub part: usize,
    /// `(vertex, offset from where it was loaded)`, only for vertices that moved.
    pub offsets: Vec<(usize, [f32; 3])>,
    /// The triangles that were cut away, by their number in the mesh as loaded (ADR-0054).
    pub removed: Vec<usize>,
}

/// Move the vertices a saved edits file names (see [`Sculpt::to_json`]) in `scene`, for previewing them. Returns how many moved;
/// a garment that isn't in the scene, or whose vertex count differs, is reported in the error text instead of applied.
pub fn apply_saved(scene: &Scene, items: &[String], json: &serde_json::Value) -> Result<usize, String> {
    apply_saved_with(scene, items, json, &mut |_, _| {})
}

/// As [`apply_saved`], and `originals(mesh, positions)` is told where each mesh it moves was before it moved (the game's own mesh).
pub fn apply_saved_with(scene: &Scene, items: &[String], json: &serde_json::Value, originals: &mut dyn FnMut(usize, &[[f32; 3]])) -> Result<usize, String> {
    if json["format"] != "arcanaeum-edits" {
        return Err("not an arcanaeum-edits file".into());
    }
    let mut moved = 0;
    let mut problems = Vec::new();
    for g in json["garments"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let (model, shape) = (g["model"].as_str().unwrap_or(""), g["shape"].as_str().unwrap_or(""));
        let found = (0..scene.part_count()).find(|&i| {
            let (garment, group, name) = scene.part_info(i);
            garment && name == shape && items.get(group).is_some_and(|m| m == model)
        });
        let Some(part) = found else {
            problems.push(format!("{shape} of {model} isn't in the picture"));
            continue;
        };
        let pos = scene.positions(part);
        if g["vertices"].as_u64() != Some(pos.len() as u64) {
            problems.push(format!("{shape} of {model} has {} vertices, the edits were made on {}", pos.len(), g["vertices"]));
            continue;
        }

        let moves: Vec<(usize, [f32; 3])> = g["offsets"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .filter_map(|o| {
                let i = o[0].as_u64()? as usize;
                let d = [o[1].as_f64()? as f32, o[2].as_f64()? as f32, o[3].as_f64()? as f32];
                let p = pos.get(i)?;
                Some((i, [p[0] + d[0], p[1] + d[1], p[2] + d[2]]))
            })
            .collect();
        moved += moves.len();
        originals(part, &pos);
        scene.set_positions(part, &moves);
    }
    if problems.is_empty() { Ok(moved) } else { Err(problems.join("; ")) }
}

#[derive(Default)]
pub struct Sculpt {
    pub settings: Settings,
    /// Positions of each edited mesh as loaded, taken just before its first change.
    base: HashMap<usize, Vec<[f32; 3]>>,
    neighbours: HashMap<usize, Vec<Vec<u32>>>,
    /// The stroke being drawn: for each vertex touched, where it was when the stroke began.
    stroke: HashMap<(usize, usize), [f32; 3]>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// A live operation shown but not yet kept (the shrink wrap, ADR-0028): what it moved, so it can be replaced, applied or dropped.
    preview: Option<Vec<Change>>,
    /// Counts every change to the history of kept edits (a stroke, an applied wrap, an undo, a redo, a reset), so a saver knows when to save.
    revision: u64,
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let k = 1.0 - t * t;
    k * k
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

impl Sculpt {
    pub fn new() -> Sculpt {
        Sculpt::default()
    }

    pub(crate) fn neighbours_of(&mut self, scene: &Scene, part: usize) -> &Vec<Vec<u32>> {
        self.neighbours.entry(part).or_insert_with(|| {
            let n = scene.positions(part).len();
            let mut nb: Vec<Vec<u32>> = vec![Vec::new(); n];
            for t in scene.indices(part).chunks_exact(3) {
                for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                    for (x, y) in [(a, b), (b, a)] {
                        if !nb[x as usize].contains(&y) {
                            nb[x as usize].push(y);
                        }
                    }
                }
            }
            // A texture seam or a hard edge is stored as duplicate vertices at one spot, and the triangles of the two sides then share
            // none of them: left alone, a fit pulls the sides apart and tears the mesh (a dagger handle came apart that way). Vertices
            // at the same spot are linked, so they move as one.
            let pos = scene.positions(part);
            let mut first: std::collections::HashMap<(i64, i64, i64), u32> = std::collections::HashMap::new();
            for (v, p) in pos.iter().enumerate() {
                let key = ((p[0] * 1000.0).round() as i64, (p[1] * 1000.0).round() as i64, (p[2] * 1000.0).round() as i64);
                let head = *first.entry(key).or_insert(v as u32);
                if head != v as u32 {
                    nb[v].push(head);
                    nb[head as usize].push(v as u32);
                }
            }
            nb
        })
    }

    /// The vertices a dab at `hit` would move, with their weights (1 at the point, 0 at the radius): the surface the pointer is on.
    ///
    /// It spreads out along the mesh's edges from the triangle that was hit, as far as the radius measured along the surface, and only
    /// through vertices that face the viewer (`toward` points from the scene to the camera), so it stays on the visible side of the
    /// garment: not through a fold to the other layer, not round a tube to its back. Nothing for the body.
    pub fn footprint(&mut self, scene: &Scene, hit: &Hit, toward: [f32; 3]) -> Vec<(usize, f32)> {
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;
        if !hit.garment {
            return Vec::new();
        }
        let radius = self.settings.radius;
        let part = hit.part;
        let pos = scene.positions(part);
        let nrm = scene.normals(part);
        let tri = scene.indices(part).chunks_exact(3).nth(hit.tri).map(|t| [t[0] as usize, t[1] as usize, t[2] as usize]);
        let Some(tri) = tri else { return Vec::new() };
        // Which way the hit triangle faces the viewer, so the facing test works for surfaces seen from either side.
        let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        let (e1, e2) = (sub(pos[tri[1]], pos[tri[0]]), sub(pos[tri[2]], pos[tri[0]]));
        let gn = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        let side = if gn[0] * toward[0] + gn[1] * toward[1] + gn[2] * toward[2] >= 0.0 { 1.0 } else { -1.0 };
        let faces = |i: usize| side * (nrm[i][0] * toward[0] + nrm[i][1] * toward[1] + nrm[i][2] * toward[2]) > -0.2;
        let nb = self.neighbours_of(scene, part).clone();
        let mut best: HashMap<usize, f32> = HashMap::new();
        let mut heap: BinaryHeap<(Reverse<u32>, usize)> = BinaryHeap::new();
        for &v in &tri {
            let d = dist(pos[v], hit.point);
            if d <= radius {
                best.insert(v, d);
                heap.push((Reverse(d.to_bits()), v));
            }
        }
        while let Some((Reverse(bits), v)) = heap.pop() {
            let d = f32::from_bits(bits);
            if best.get(&v).is_some_and(|&b| d > b) {
                continue;
            }
            for &j in &nb[v] {
                let j = j as usize;
                let nd = d + dist(pos[v], pos[j]);
                if nd <= radius && faces(j) && best.get(&j).is_none_or(|&b| nd < b) {
                    best.insert(j, nd);
                    heap.push((Reverse(nd.to_bits()), j));
                }
            }
        }
        let mut out: Vec<(usize, f32)> = best.into_iter().map(|(v, d)| (v, smooth(d / radius))).collect();
        out.sort_by_key(|(v, _)| *v);
        out
    }

    /// Apply the brush for `dt` seconds at `hit` (see [`Self::footprint`] for `toward`). Does nothing if the hit is the body.
    pub fn dab(&mut self, scene: &Scene, hit: &Hit, toward: [f32; 3], dt: f32) {
        if !hit.garment {
            return;
        }
        let part = hit.part;
        let s = self.settings;
        let near = self.footprint(scene, hit, toward);
        if near.is_empty() {
            return;
        }
        let pos = scene.positions(part);
        let nrm = scene.normals(part);
        let mut moves: Vec<(usize, [f32; 3])> = Vec::with_capacity(near.len());
        match s.mode {
            Mode::Push | Mode::Pull => {
                let sign = if s.mode == Mode::Push { 1.0 } else { -1.0 };
                for &(i, w) in &near {
                    let k = sign * s.strength * dt * w;
                    moves.push((i, [pos[i][0] + nrm[i][0] * k, pos[i][1] + nrm[i][1] * k, pos[i][2] + nrm[i][2] * k]));
                }
            }
            Mode::Smooth => {
                let nb = self.neighbours_of(scene, part);
                let share = 1.0 - (-s.strength * 4.0 * dt).exp();
                for &(i, w) in &near {
                    if nb[i].is_empty() {
                        continue;
                    }
                    let mut avg = [0f32; 3];
                    for &j in &nb[i] {
                        for k in 0..3 {
                            avg[k] += pos[j as usize][k];
                        }
                    }
                    let c = nb[i].len() as f32;
                    let f = share * w;
                    moves.push((i, [0, 1, 2].map(|k| pos[i][k] + (avg[k] / c - pos[i][k]) * f)));
                }
            }
        }
        if s.lock {
            if let Some(body) = scene.body() {
                for (_, p) in &mut moves {
                    let (sd, n) = body.nearest(*p);
                    if sd < s.margin && sd > -crate::clearance::FAR {
                        let push = s.margin - sd;
                        *p = [p[0] + n[0] * push, p[1] + n[1] * push, p[2] + n[2] * push];
                    }
                }
            }
        }
        self.base.entry(part).or_insert_with(|| pos.clone());
        for &(i, _) in &moves {
            self.stroke.entry((part, i)).or_insert(pos[i]);
        }
        scene.set_positions(part, &moves);
    }

    /// The pointer was released: what the stroke moved becomes one step to undo.
    pub fn end_stroke(&mut self, scene: &Scene) {
        if self.stroke.is_empty() {
            return;
        }
        let mut now: HashMap<usize, Vec<[f32; 3]>> = HashMap::new();
        let mut changes = Vec::new();
        for (&(part, vertex), &from) in &self.stroke {
            let positions = now.entry(part).or_insert_with(|| scene.positions(part));
            let to = positions[vertex];
            if dist(from, to) > 1e-7 {
                changes.push(Change { part, vertex, from, to });
            }
        }
        self.stroke.clear();
        if !changes.is_empty() {
            self.undo.push(Step::Moves(changes));
            self.redo.clear();
            self.revision += 1;
        }
    }

    /// Cut triangles of mesh `part` away (ADR-0054), as one step to undo. Returns how many were cut (those already gone don't count).
    pub fn cut(&mut self, scene: &Scene, part: usize, tris: &[usize]) -> usize {
        self.cancel_preview(scene);
        self.end_stroke(scene);
        let changed = scene.set_removed(part, tris, true);
        let n = changed.len();
        if n > 0 {
            self.undo.push(Step::Cut { part, tris: changed, gone: true });
            self.redo.clear();
            self.revision += 1;
        }
        n
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn apply_step(scene: &Scene, step: &Step, backwards: bool) {
        match step {
            Step::Moves(changes) => Self::apply(scene, changes, backwards),
            Step::Group(steps) => {
                let order: Vec<&Step> = if backwards { steps.iter().rev().collect() } else { steps.iter().collect() };
                for step in order {
                    Self::apply_step(scene, step, backwards);
                }
            }
            Step::Cut { part, tris, gone } => {
                scene.set_removed(*part, tris, *gone != backwards);
            }
        }
    }

    fn apply(scene: &Scene, changes: &[Change], backwards: bool) {
        let mut by_part: HashMap<usize, Vec<(usize, [f32; 3])>> = HashMap::new();
        for c in changes {
            by_part.entry(c.part).or_default().push((c.vertex, if backwards { c.from } else { c.to }));
        }
        for (part, moves) in by_part {
            scene.set_positions(part, &moves);
        }
    }

    pub fn undo(&mut self, scene: &Scene) {
        self.cancel_preview(scene);
        if let Some(step) = self.undo.pop() {
            Self::apply_step(scene, &step, true);
            self.redo.push(step);
            self.revision += 1;
        }
    }

    pub fn redo(&mut self, scene: &Scene) {
        self.cancel_preview(scene);
        if let Some(step) = self.redo.pop() {
            Self::apply_step(scene, &step, false);
            self.undo.push(step);
            self.revision += 1;
        }
    }

    /// Changes whenever the kept edits do (see the field).
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Start from edits saved earlier (ADR-0029): move the points the file names and remember the game's own positions as the ones
    /// edits are measured from, so the marks, Reset and the next save all work from the original mesh. Not a step in the history.
    pub fn load_saved(&mut self, scene: &Scene, items: &[String], json: &serde_json::Value) -> Result<usize, String> {
        let base = &mut self.base;
        apply_saved_with(scene, items, json, &mut |part, original| {
            base.entry(part).or_insert_with(|| original.to_vec());
        })
    }

    /// What has been moved, per mesh, as offsets from the positions the models were loaded with.
    pub fn edits(&self, scene: &Scene) -> Vec<PartEdit> {
        let mut out = Vec::new();
        for part in 0..scene.part_count() {
            let offsets: Vec<(usize, [f32; 3])> = match self.base.get(&part) {
                Some(base) => {
                    let now = scene.positions(part);
                    (0..base.len())
                        .filter_map(|i| {
                            let d = [now[i][0] - base[i][0], now[i][1] - base[i][1], now[i][2] - base[i][2]];
                            (d[0].abs().max(d[1].abs()).max(d[2].abs()) > 1e-6).then_some((i, d))
                        })
                        .collect()
                }
                None => Vec::new(),
            };
            let removed = scene.removed(part);
            if !offsets.is_empty() || !removed.is_empty() {
                out.push(PartEdit { part, offsets, removed });
            }
        }
        out
    }

    /// The edits as the JSON file the install's `tools/esp/apply_edits.py` reads: for each moved mesh, the model it came from
    /// (`items[group]`, a game path or file), its name in that model, its vertex count (to check the numbering against), and `[vertex, dx, dy, dz]` for each vertex that moved.
    /// The vertex numbers are the mesh's own order in its file. `margin` and `lock` say what the brush kept to; the script
    /// enforces the margin again when it applies them.
    pub fn to_json(&self, scene: &Scene, items: &[String]) -> serde_json::Value {
        self.to_json_model(scene, items, None)
    }

    /// As [`Self::to_json`], for the meshes of one model only (`Some(path)`): what is kept in that model's file (ADR-0029).
    pub fn to_json_model(&self, scene: &Scene, items: &[String], only: Option<&str>) -> serde_json::Value {
        let garments: Vec<serde_json::Value> = self
            .edits(scene)
            .into_iter()
            .filter_map(|e| {
                let (_, group, shape) = scene.part_info(e.part);
                let model = items.get(group)?;
                if only.is_some_and(|m| m != model) {
                    return None;
                }
                let offsets: Vec<serde_json::Value> = e.offsets.iter().map(|(i, d)| serde_json::json!([i, d[0], d[1], d[2]])).collect();
                (!offsets.is_empty()).then(|| serde_json::json!({ "model": model, "shape": shape, "vertices": scene.positions(e.part).len(), "offsets": offsets }))
            })
            .collect();
        serde_json::json!({
            "format": "arcanaeum-edits",
            "version": 1,
            "margin": self.settings.margin,
            "lock": self.settings.lock,
            "garments": garments,
        })
    }

    /// The cuts, kept apart from moved points (ADR-0054): for each mesh with triangles cut away, `(model, garment)` where the garment is
    /// `{model, shape, triangles, removed}`. Where they are saved (with which group's piece) is the caller's to say.
    pub fn cut_garments(&self, scene: &Scene, items: &[String]) -> Vec<(String, serde_json::Value)> {
        self.edits(scene)
            .into_iter()
            .filter(|e| !e.removed.is_empty())
            .filter_map(|e| {
                let (_, group, shape) = scene.part_info(e.part);
                let model = items.get(group)?;
                Some((model.clone(), serde_json::json!({ "model": model, "shape": shape, "triangles": scene.triangle_count(e.part), "removed": e.removed })))
            })
            .collect()
    }

    /// Cut away what saved garments (see [`Self::cut_garments`]) name, for the meshes of `scene` they fit. Returns how many triangles went; a
    /// garment that isn't in the scene is skipped, and one made on a mesh with another number of triangles is reported in the error text.
    /// Not a step in the history.
    pub fn load_cuts(&mut self, scene: &Scene, items: &[String], garments: &[serde_json::Value]) -> Result<usize, String> {
        let (mut cut, mut problems) = (0, Vec::new());
        for g in garments {
            let (model, shape) = (g["model"].as_str().unwrap_or(""), g["shape"].as_str().unwrap_or(""));
            let found = (0..scene.part_count()).find(|&i| {
                let (garment, group, name) = scene.part_info(i);
                garment && name == shape && items.get(group).is_some_and(|m| m == model)
            });
            let Some(part) = found else { continue };
            if g["triangles"].as_u64() != Some(scene.triangle_count(part) as u64) {
                problems.push(format!("{shape} of {model} has {} triangles, the cuts were made on {}", scene.triangle_count(part), g["triangles"]));
                continue;
            }
            let removed: Vec<usize> = g["removed"].as_array().map(|a| a.iter().filter_map(|t| t.as_u64().map(|t| t as usize)).collect()).unwrap_or_default();
            cut += scene.set_removed(part, &removed, true).len();
        }
        if problems.is_empty() { Ok(cut) } else { Err(problems.join("; ")) }
    }

    /// Show where the meshes would be (`(mesh, a position for every vertex)`), replacing any earlier preview. Nothing is kept until
    /// [`Self::commit_preview`]; [`Self::cancel_preview`] puts it all back.
    pub fn set_preview(&mut self, scene: &Scene, targets: &[(usize, Vec<[f32; 3]>)]) {
        self.cancel_preview(scene);
        let mut changes = Vec::new();
        for (part, target) in targets {
            let now = scene.positions(*part);
            self.base.entry(*part).or_insert_with(|| now.clone());
            for (vertex, (&from, &to)) in now.iter().zip(target).enumerate() {
                if dist(from, to) > 1e-7 {
                    changes.push(Change { part: *part, vertex, from, to });
                }
            }
        }
        if !changes.is_empty() {
            Self::apply(scene, &changes, false);
            self.preview = Some(changes);
        }
    }

    /// Keep what the preview shows, as one step to undo.
    pub fn commit_preview(&mut self) {
        if let Some(changes) = self.preview.take() {
            self.undo.push(Step::Moves(changes));
            self.redo.clear();
            self.revision += 1;
        }
    }

    /// Drop the preview: the meshes go back to where they were before it.
    pub fn cancel_preview(&mut self, scene: &Scene) {
        if let Some(changes) = self.preview.take() {
            Self::apply(scene, &changes, true);
        }
    }

    pub fn has_preview(&self) -> bool {
        self.preview.is_some()
    }

    /// Whether anything has been moved and not undone.
    pub fn dirty(&self, scene: &Scene) -> bool {
        !self.edits(scene).is_empty()
    }

    /// How many points are moved from where they were loaded, per group (item) of the scene.
    pub fn moved_by_group(&self, scene: &Scene) -> HashMap<usize, usize> {
        let mut out: HashMap<usize, usize> = HashMap::new();
        for e in self.edits(scene) {
            *out.entry(scene.part_info(e.part).1).or_default() += e.offsets.len();
        }
        out
    }

    /// Put the meshes of `groups` (every edited mesh if `None`) back as they were loaded (ADR-0027). It is one step to undo, so a
    /// reset can itself be taken back. Returns how many points moved back.
    pub fn reset(&mut self, scene: &Scene, groups: Option<&[usize]>) -> usize {
        self.cancel_preview(scene);
        self.end_stroke(scene);
        let mut changes = Vec::new();
        let mut parts: Vec<usize> = self.base.keys().copied().collect();
        parts.sort();
        for part in parts {
            if groups.is_some_and(|g| !g.contains(&scene.part_info(part).1)) {
                continue;
            }
            let now = scene.positions(part);
            for (vertex, (&was, &is)) in self.base[&part].iter().zip(now.iter()).enumerate() {
                if dist(was, is) > 1e-7 {
                    changes.push(Change { part, vertex, from: is, to: was });
                }
            }
        }
        let mut steps = Vec::new();
        let mut n = changes.len();
        if !changes.is_empty() {
            Self::apply(scene, &changes, false);
            steps.push(Step::Moves(changes));
        }
        for part in 0..scene.part_count() {
            if groups.is_some_and(|g| !g.contains(&scene.part_info(part).1)) {
                continue;
            }
            let tris = scene.set_removed(part, &scene.removed(part), false);
            if !tris.is_empty() {
                n += tris.len();
                steps.push(Step::Cut { part, tris, gone: false });
            }
        }
        if steps.is_empty() {
            return 0;
        }
        self.undo.push(Step::Group(steps));
        self.redo.clear();
        self.revision += 1;
        n
    }

    /// How many triangles are cut away, per group (item) of the scene.
    pub fn removed_by_group(&self, scene: &Scene) -> HashMap<usize, usize> {
        let mut out: HashMap<usize, usize> = HashMap::new();
        for e in self.edits(scene) {
            *out.entry(scene.part_info(e.part).1).or_default() += e.removed.len();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skyplug_core::nif::Mesh;
    use skyplug_core::render::Model;

    /// A flat grid of `n` x `n` quads, 1 unit apart, at height `z`, with normals up.
    fn grid(n: usize, z: f32, name: &str) -> Mesh {
        let mut m = Mesh { name: name.into(), ..Mesh::default() };
        for y in 0..=n {
            for x in 0..=n {
                m.positions.push([x as f32, y as f32, z]);
                m.normals.push([0.0, 0.0, 1.0]);
                m.uvs.push([0.0, 0.0]);
            }
        }
        let w = n + 1;
        for y in 0..n {
            for x in 0..n {
                let a = (y * w + x) as u16;
                m.triangles.push([a, a + 1, a + w as u16]);
                m.triangles.push([a + 1, a + 1 + w as u16, a + w as u16]);
            }
        }
        m
    }

    /// A garment grid 0.5 above a larger body plate, as a scene with the clearance measured.
    fn scene() -> Scene {
        let mut model = Model::from_meshes(vec![(grid(10, 0.5, "Cloth"), None)]);
        let mut body = grid(10, 0.0, "Body");
        for p in &mut body.positions {
            p[0] -= 5.0;
            p[1] -= 5.0;
        }
        // Make the plate bigger than the garment so every garment point is over it.
        for p in &mut body.positions {
            p[0] *= 3.0;
            p[1] *= 3.0;
        }
        model.merge_underlay(Model::from_meshes(vec![(body, None)]));
        Scene::from_model_clearance(&model, &[0], &[])
    }

    const UP: [f32; 3] = [0.0, 0.0, 1.0];

    fn middle(_scene: &Scene) -> Hit {
        Hit { part: 0, tri: 110, distance: 1.0, point: [5.0, 5.0, 0.5], garment: true }
    }

    fn z_at(scene: &Scene, x: f32, y: f32) -> f32 {
        // By index (the grid is 11 vertices a row): a moved vertex can slide a little sideways along a tilted normal.
        scene.positions(0)[y as usize * 11 + x as usize][2]
    }

    #[test]
    fn push_raises_the_points_under_the_brush_and_leaves_the_rest() {
        let scene = scene();
        let mut s = Sculpt::new();
        s.settings = Settings { mode: Mode::Push, radius: 2.5, strength: 0.1, lock: false, margin: 0.15 };
        s.dab(&scene, &middle(&scene), UP, 1.0);
        assert!(z_at(&scene, 5.0, 5.0) > 0.55, "the centre rose");
        assert!(z_at(&scene, 5.0, 6.0) > 0.5 && z_at(&scene, 5.0, 6.0) < z_at(&scene, 5.0, 5.0), "the falloff");
        assert_eq!(z_at(&scene, 0.0, 0.0), 0.5, "far points stay");
    }

    #[test]
    fn pulling_with_the_lock_on_never_goes_inside_the_margin() {
        let scene = scene();
        let mut s = Sculpt::new();
        s.settings = Settings { mode: Mode::Pull, radius: 3.0, strength: 0.2, lock: true, margin: 0.15 };
        for _ in 0..40 {
            s.dab(&scene, &middle(&scene), UP, 1.0);
        }
        let lowest = scene.positions(0).iter().map(|p| p[2]).fold(f32::MAX, f32::min);
        assert!(lowest >= 0.15 - 1e-4, "stopped at the margin, not {lowest}");
        assert!(z_at(&scene, 5.0, 5.0) < 0.2, "it did come down to it");
    }

    #[test]
    fn pulling_with_the_lock_off_goes_through_the_body() {
        let scene = scene();
        let mut s = Sculpt::new();
        s.settings = Settings { mode: Mode::Pull, radius: 3.0, strength: 0.2, lock: false, margin: 0.15 };
        for _ in 0..40 {
            s.dab(&scene, &middle(&scene), UP, 1.0);
        }
        assert!(z_at(&scene, 5.0, 5.0) < 0.0);
    }

    #[test]
    fn smooth_flattens_a_spike() {
        let scene = scene();
        let mut s = Sculpt::new();
        let spike = Settings { mode: Mode::Push, radius: 0.6, strength: 2.0, lock: false, margin: 0.15 };
        s.settings = spike;
        s.dab(&scene, &middle(&scene), UP, 1.0);
        let high = z_at(&scene, 5.0, 5.0);
        assert!(high > 2.0);
        s.settings = Settings { mode: Mode::Smooth, radius: 2.0, strength: 0.1, lock: false, margin: 0.15 };
        let on_the_spike = Hit { part: 0, tri: 110, distance: 1.0, point: [5.0, 5.0, high], garment: true };
        for _ in 0..10 {
            s.dab(&scene, &on_the_spike, UP, 1.0);
        }
        assert!(z_at(&scene, 5.0, 5.0) < high / 2.0, "the spike came down from {high} to {}", z_at(&scene, 5.0, 5.0));
    }

    #[test]
    fn a_stroke_undoes_and_redoes_as_one_step() {
        let scene = scene();
        let mut s = Sculpt::new();
        s.settings = Settings { mode: Mode::Push, radius: 2.5, strength: 0.1, lock: false, margin: 0.15 };
        for _ in 0..5 {
            s.dab(&scene, &middle(&scene), UP, 1.0);
        }
        s.end_stroke(&scene);
        let moved = z_at(&scene, 5.0, 5.0);
        assert!(moved > 0.6 && s.can_undo() && !s.can_redo());
        s.undo(&scene);
        assert_eq!(z_at(&scene, 5.0, 5.0), 0.5);
        assert!(!s.dirty(&scene));
        s.redo(&scene);
        assert!((z_at(&scene, 5.0, 5.0) - moved).abs() < 1e-6);
    }

    #[test]
    fn edits_are_offsets_from_the_loaded_positions_and_name_their_model() {
        let scene = scene();
        let mut s = Sculpt::new();
        s.settings = Settings { mode: Mode::Push, radius: 1.5, strength: 0.1, lock: false, margin: 0.15 };
        s.dab(&scene, &middle(&scene), UP, 1.0);
        s.end_stroke(&scene);
        let edits = s.edits(&scene);
        assert_eq!(edits.len(), 1);
        let centre = edits[0].offsets.iter().find(|(i, _)| *i == 5 * 11 + 5).expect("the centre vertex moved");
        assert!((centre.1[2] - (z_at(&scene, 5.0, 5.0) - 0.5)).abs() < 1e-6 && centre.1[0].abs() < 1e-6);
        let json = s.to_json(&scene, &["meshes/a/cloth_1.nif".to_string()]);
        assert_eq!(json["format"], "arcanaeum-edits");
        assert_eq!(json["garments"][0]["model"], "meshes/a/cloth_1.nif");
        assert_eq!(json["garments"][0]["shape"], "Cloth");
        assert_eq!(json["garments"][0]["offsets"][0].as_array().unwrap().len(), 4);
    }

    #[test]
    fn the_footprint_stays_on_the_surface_that_faces_the_viewer() {
        // The same grid, but its far half (x > 6) faces away, as the back of a fold does.
        let mut model = Model::from_meshes(vec![(
            {
                let mut m = grid(10, 0.5, "Cloth");
                for (i, p) in m.positions.iter().enumerate() {
                    if p[0] > 6.0 {
                        m.normals[i] = [0.0, 0.0, -1.0];
                    }
                }
                m
            },
            None,
        )]);
        model.merge_underlay(Model::from_meshes(vec![(grid(10, 0.0, "Body"), None)]));
        let scene = Scene::from_model_clearance(&model, &[0], &[]);
        let mut s = Sculpt::new();
        s.settings.radius = 4.0;
        let hit = Hit { part: 0, tri: 110, distance: 1.0, point: [5.0, 5.0, 0.5], garment: true };
        let pos = scene.positions(0);
        let reached: Vec<[f32; 3]> = s.footprint(&scene, &hit, UP).iter().map(|(i, _)| pos[*i]).collect();
        assert!(reached.iter().any(|p| p[0] == 4.0), "the facing side is reached");
        assert!(reached.iter().all(|p| p[0] <= 6.0), "the part facing away is not, though it is within the radius");
    }

    #[test]
    fn the_footprint_is_limited_by_the_distance_along_the_surface() {
        let scene = scene();
        let mut s = Sculpt::new();
        s.settings.radius = 2.5;
        let hit = middle(&scene);
        let pos = scene.positions(0);
        let fp = s.footprint(&scene, &hit, UP);
        assert!(fp.iter().all(|(i, _)| dist(pos[*i], hit.point) <= 2.5 + 1e-4));
        // Straight edges on a flat grid: a vertex 2 along each axis is reached, one 3 along is not.
        assert!(fp.iter().any(|(i, _)| pos[*i][0] == 7.0 && pos[*i][1] == 5.0));
        assert!(!fp.iter().any(|(i, _)| pos[*i][0] == 8.0 && pos[*i][1] == 5.0));
        let centre = fp.iter().find(|(i, _)| pos[*i][0] == 5.0 && pos[*i][1] == 5.0).unwrap();
        assert!((centre.1 - 1.0).abs() < 1e-6, "full weight at the point");
    }

    #[test]
    fn a_transparent_part_of_a_garment_is_looked_through_when_picking() {
        use skyplug_core::nif::Alpha;
        use skyplug_core::render::Texture;
        let mut cloth = grid(10, 0.5, "Cloth");
        cloth.alpha = Some(Alpha { blend: false, test: true, threshold: 128 });
        let mut model = Model::from_meshes(vec![(cloth, Some(Texture::solid([255, 0, 0, 0])))]);
        model.merge_underlay(Model::from_meshes(vec![(grid(10, 0.0, "Body"), None)]));
        let scene = Scene::from_model_clearance(&model, &[0], &[]);
        let hit = scene.pick([5.5, 5.5, 20.0], [0.0, 0.0, -1.0], &[]).expect("a hit");
        assert!(!hit.garment, "the clear cloth is not picked; the body behind it is");
        // The same cloth opaque is picked.
        let mut cloth = grid(10, 0.5, "Cloth");
        cloth.alpha = Some(Alpha { blend: false, test: true, threshold: 128 });
        let mut model = Model::from_meshes(vec![(cloth, Some(Texture::solid([255, 0, 0, 255])))]);
        model.merge_underlay(Model::from_meshes(vec![(grid(10, 0.0, "Body"), None)]));
        let scene = Scene::from_model_clearance(&model, &[0], &[]);
        assert!(scene.pick([5.5, 5.5, 20.0], [0.0, 0.0, -1.0], &[]).expect("a hit").garment);
    }

    #[test]
    fn a_ray_from_above_reaches_the_garment_before_the_body() {
        let scene = scene();
        let hit = scene.pick([5.0, 5.0, 20.0], [0.0, 0.0, -1.0], &[]).expect("a hit");
        assert!(hit.garment && (hit.point[2] - 0.5).abs() < 1e-4);
        let from_below = scene.pick([5.0, 5.0, -20.0], [0.0, 0.0, 1.0], &[]).expect("a hit");
        assert!(!from_below.garment, "from below the body is in front");
    }

    #[test]
    fn picking_only_the_selected_item_reaches_it_through_another_garment() {
        // Garment 0 lies under garment 1 (as pants under straps), both over the body.
        let mut model = Model::from_meshes(vec![(grid(10, 0.5, "Under"), None), (grid(10, 1.0, "Over"), None)]);
        model.merge_underlay(Model::from_meshes(vec![(grid(10, 0.0, "Body"), None)]));
        let scene = Scene::from_model_clearance(&model, &[0, 1], &[]);
        let (o, d) = ([5.5, 5.5, 20.0], [0.0, 0.0, -1.0]);
        let top = scene.pick(o, d, &[]).expect("a hit");
        assert!((top.point[2] - 1.0).abs() < 1e-4, "the plain pick stops at the garment on top");
        let under = scene.pick_only(o, d, &[0], &[]).expect("the garment underneath");
        assert!(under.garment && (under.point[2] - 0.5).abs() < 1e-4, "the item asked for is reached through the other one");
        let over = scene.pick_only(o, d, &[1], &[]).expect("the garment on top");
        assert!((over.point[2] - 1.0).abs() < 1e-4);
        assert!(scene.pick_only(o, d, &[0], &[0]).is_none(), "a hidden group is not picked even when asked for");
        assert!(scene.pick_only(o, d, &[], &[]).is_none(), "no selected item, nothing to pick");
    }

    #[test]
    fn a_collision_shape_is_not_picked_but_still_moves_with_its_garment() {
        let mut collision = grid(10, 1.0, "Col");
        collision.no_shader = true;
        let model = Model::from_meshes(vec![(grid(10, 0.5, "Cloth"), None), (collision, None)]);
        let scene = Scene::from_model_grouped(&model, &[0, 0]);
        let hit = scene.pick([5.5, 5.5, 20.0], [0.0, 0.0, -1.0], &[]).expect("the cloth under it");
        assert!((hit.point[2] - 0.5).abs() < 1e-4, "what can't be seen can't be clicked");
        assert_eq!((scene.part_count(), scene.is_drawn(0), scene.is_drawn(1)), (2, true, false));
        scene.set_positions(1, &[(0, [0.0, 0.0, 7.0])]);
        assert_eq!(scene.positions(1)[0], [0.0, 0.0, 7.0]);
    }

    #[test]
    fn panning_moves_the_picture_and_picking_follows_it() {
        use skyplug_core::render::Camera;
        let scene = scene();
        let camera = Camera::default();
        let size = [400.0, 400.0];
        let point = [5.0, 5.0, 0.5];
        let still = scene.project(&camera, [0.0, 0.0], size, point);
        let panned = scene.project(&camera, [2.0, -1.0], size, point);
        assert!((still[0] - panned[0]).abs() > 1.0 && (still[1] - panned[1]).abs() > 1.0, "the pan moves where the point lands on screen");
        // The ray through where the point lands passes through the point, with the pan as without it.
        for pan in [[0.0, 0.0], [2.0, -1.0], [-3.0, 4.0]] {
            let at = scene.project(&camera, pan, size, point);
            let (o, d) = scene.pick_ray(&camera, pan, size, at);
            let w = [point[0] - o[0], point[1] - o[1], point[2] - o[2]];
            let along = w[0] * d[0] + w[1] * d[1] + w[2] * d[2];
            let off = [w[0] - d[0] * along, w[1] - d[1] * along, w[2] - d[2] * along];
            assert!((off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt() < 1e-3, "pan {pan:?}: the ray misses the point");
        }
    }

    #[test]
    fn reset_puts_a_mesh_back_as_loaded_and_can_be_undone() {
        let scene = scene();
        let mut s = Sculpt::new();
        s.settings = Settings { mode: Mode::Push, radius: 2.5, strength: 0.1, lock: false, margin: 0.15 };
        let before = scene.positions(0);
        s.dab(&scene, &middle(&scene), UP, 1.0);
        s.end_stroke(&scene);
        assert!(s.dirty(&scene));
        assert!(s.moved_by_group(&scene).get(&0).is_some_and(|&n| n > 0));
        // Another group's reset leaves it alone.
        assert_eq!(s.reset(&scene, Some(&[5])), 0);
        assert!(s.dirty(&scene));
        let back = s.reset(&scene, Some(&[0]));
        assert!(back > 0);
        assert_eq!(scene.positions(0), before, "every point is back where it was loaded");
        assert!(!s.dirty(&scene) && s.moved_by_group(&scene).is_empty());
        assert_eq!(s.reset(&scene, None), 0, "nothing left to reset");
        // The reset is one step, and undoing it brings the edit back.
        s.undo(&scene);
        assert!(s.dirty(&scene));
        s.redo(&scene);
        assert!(!s.dirty(&scene));
    }

    #[test]
    fn a_preview_is_replaced_kept_as_one_step_or_dropped() {
        let scene = scene();
        let mut s = Sculpt::new();
        let before = scene.positions(0);
        let lifted = |dz: f32| -> Vec<(usize, Vec<[f32; 3]>)> { vec![(0, before.iter().map(|p| [p[0], p[1], p[2] + dz]).collect())] };
        s.set_preview(&scene, &lifted(1.0));
        assert!(s.has_preview() && (scene.positions(0)[5][2] - (before[5][2] + 1.0)).abs() < 1e-5);
        s.set_preview(&scene, &lifted(2.0));
        assert!((scene.positions(0)[5][2] - (before[5][2] + 2.0)).abs() < 1e-5, "a new preview replaces the old one, not on top of it");
        assert!(!s.can_undo(), "a preview is not in the history yet");
        s.cancel_preview(&scene);
        assert_eq!(scene.positions(0), before, "dropped: back as it was");
        assert!(!s.has_preview() && !s.dirty(&scene));
        s.set_preview(&scene, &lifted(1.5));
        s.commit_preview();
        assert!(!s.has_preview() && s.dirty(&scene) && s.can_undo());
        s.undo(&scene);
        assert_eq!(scene.positions(0), before, "kept as one step: one undo takes it all back");
    }

    #[test]
    fn cut_triangles_undo_redo_save_come_back_and_reset() {
        let items = vec!["meshes/cloth.nif".to_string()];
        let first = scene();
        let all = first.live_indices(0).len() / 3;
        let mut s = Sculpt::new();
        assert_eq!(s.cut(&first, 0, &[3, 4, 4]), 2, "each counts once");
        assert_eq!(first.live_indices(0).len() / 3, all, "the cuts are kept but not shown until the Cut tool shows them");
        first.set_cuts_shown(true);
        assert_eq!(s.cut(&first, 0, &[4]), 0, "already gone");
        assert_eq!(first.live_indices(0).len() / 3, all - 2);
        assert!(first.is_removed(0, 3) && !first.is_removed(0, 5));
        assert!(s.dirty(&first) && s.can_undo());
        assert_eq!(s.removed_by_group(&first).get(&0), Some(&2));
        s.undo(&first);
        assert!(!first.is_removed(0, 3) && !s.dirty(&first));
        s.redo(&first);
        assert!(first.is_removed(0, 3));
        // Saved with the triangle count (apart from the moved points), and applied to a fresh scene.
        assert!(s.to_json_model(&first, &items, None)["garments"].as_array().unwrap().is_empty(), "cuts are not in the moved points' file");
        let cuts: Vec<serde_json::Value> = s.cut_garments(&first, &items).into_iter().map(|(model, g)| {
            assert_eq!(model, "meshes/cloth.nif");
            g
        }).collect();
        assert_eq!(cuts[0]["removed"], serde_json::json!([3, 4]));
        assert_eq!(cuts[0]["triangles"], serde_json::json!(all));
        let second = scene();
        let mut t = Sculpt::new();
        assert_eq!(t.load_cuts(&second, &items, &cuts), Ok(2));
        assert_eq!(second.removed(0), [3, 4]);
        assert!(t.dirty(&second) && !t.can_undo());
        let mut bad = cuts.clone();
        bad[0]["triangles"] = serde_json::json!(7);
        assert!(Sculpt::new().load_cuts(&scene(), &items, &bad).is_err());
        // Reset brings them back, and one undo takes the reset back.
        assert_eq!(t.reset(&second, None), 2);
        assert!(second.removed(0).is_empty() && !t.dirty(&second));
        t.undo(&second);
        assert_eq!(second.removed(0), [3, 4]);
    }

    #[test]
    fn saved_edits_come_back_on_a_fresh_scene_and_reset_goes_to_the_original() {
        let items = vec!["meshes/cloth.nif".to_string()];
        let first = scene();
        let original = first.positions(0);
        let mut s = Sculpt::new();
        s.settings = Settings { mode: Mode::Push, radius: 2.5, strength: 0.1, lock: false, margin: 0.15 };
        s.dab(&first, &middle(&first), UP, 1.0);
        s.end_stroke(&first);
        let edited = first.positions(0);
        assert_ne!(edited, original);
        let json = s.to_json_model(&first, &items, Some("meshes/cloth.nif"));
        assert!(s.to_json_model(&first, &items, Some("meshes/other.nif"))["garments"].as_array().unwrap().is_empty(), "only that model's meshes");

        // Later: the models are read again, a new scene and a new sculpt. The edits are still the mesh.
        let second = scene();
        assert_eq!(second.positions(0), original, "a fresh scene is the game's own mesh");
        let mut t = Sculpt::new();
        let moved = t.load_saved(&second, &items, &json).expect("fits");
        assert!(moved > 0);
        assert_eq!(second.positions(0), edited, "the saved edits are applied");
        assert!(t.dirty(&second) && !t.can_undo() && t.revision() == 0, "marked as edited, and not a step in the history");
        assert_eq!(t.moved_by_group(&second).get(&0).copied(), Some(moved), "measured from the game's mesh, not from the edited one");
        // Only a reset goes back to the game's version.
        assert!(t.reset(&second, None) > 0);
        assert_eq!(second.positions(0), original);
        assert!(!t.dirty(&second));
        // Edits that don't fit the mesh are refused and move nothing.
        let third = scene();
        let mut bad = json.clone();
        bad["garments"][0]["vertices"] = serde_json::json!(5);
        let mut u = Sculpt::new();
        assert!(u.load_saved(&third, &items, &bad).is_err());
        assert_eq!(third.positions(0), original);
        assert!(!u.dirty(&third));
    }

    #[test]
    fn the_body_is_not_edited() {
        let scene = scene();
        let mut s = Sculpt::new();
        s.dab(&scene, &Hit { part: 1, tri: 0, distance: 1.0, point: [5.0, 5.0, 0.0], garment: false }, UP, 1.0);
        assert!(s.edits(&scene).is_empty());
    }
}
