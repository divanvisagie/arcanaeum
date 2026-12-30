//! The model preview drawn on the GPU, the way the game shades it (see ADR-0015).
//!
//! `Scene` is a loaded model flattened for drawing (vertex and index data plus the textures); the
//! worker builds it once per load. `Paint` is the egui paint callback that draws a scene: in `prepare`
//! it renders into a multisampled offscreen target sized to the picture, and in `paint` it blits the
//! result into egui's pass, so nothing is read back to the CPU. `GpuResources` (pipelines, the target,
//! the uploaded scene) lives in egui-wgpu's callback resources; `install` puts it there at start-up.
//!
//! `Offscreen` runs the same render pass and reads the picture back, for tests and for looking at
//! the result without a window.

use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::sync::Arc;

use egui_wgpu::{CallbackTrait, ScreenDescriptor};
use skyplug_core::render::{Camera, Model, Texture, Tint};
use wgpu::util::DeviceExt;

/// Many copies of many models standing in a landscape (ADR-0067).
pub mod field;

const MSAA: u32 = 4;
const COLOUR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// How far an underlay (the body) is pushed back, in game units: only enough to stop it z-fighting with a garment that lies exactly on it.
/// It was 4.0, which hid every garment that clipped the body by less than that, the clipping the game shows (2026-11-15).
const GARMENT_PUSH: f32 = 0.02;

const FLAG_NORMAL_MAP: f32 = 1.0;
const FLAG_SPECULAR: f32 = 2.0;
const FLAG_BROKEN: f32 = 4.0;
const FLAG_NO_DIFFUSE: f32 = 8.0;
const FLAG_BLEND: f32 = 16.0;
const FLAG_MODEL_SPACE: f32 = 32.0;
const FLAG_SKIN_TINT: f32 = 64.0;
const FLAG_HAIR_TINT: f32 = 128.0;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    pos: [f32; 3],
    nrm: [f32; 3],
    uv: [f32; 2],
    /// Signed distance to the body under the garment (ADR-0022), `crate::clearance::FAR` where none was measured.
    clear: f32,
    /// The green of the vertex colour: how much of the hair colour the vertex takes (ADR-0056).
    hair: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Globals {
    center: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    toward: [f32; 4],
    scale: [f32; 4],
    key: [f32; 4],
    fill: [f32; 4],
    /// x: the clearance overlay's margin in game units; 0 turns the overlay off. y: how much of a plant is shown ([`field::View::trunks`]).
    overlay: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PartUniform {
    spec: [f32; 4],
    misc: [f32; 4],
    /// rgb: the character's skin tone or hair colour, for a mesh with one of the tint flags (ADR-0056).
    tint: [f32; 4],
}

// ------------------------------------------------------------------ the scene (CPU side)

struct ScenePart {
    /// Behind a lock so the brush (ADR-0023) can move them while the scene is shared; a change bumps [`Scene::version`].
    vertices: Mutex<Vec<Vertex>>,
    /// The mesh's name in its file, which is what a saved edit is keyed by.
    shape: String,
    /// Every triangle the mesh was loaded with, three indices each, in the file's order (a saved edit numbers triangles by this).
    indices: Vec<u32>,
    /// Which triangles have been cut away (ADR-0054), one flag for each triangle of `indices`.
    gone: Mutex<Vec<bool>>,
    diffuse: Option<Arc<Texture>>,
    normal: Option<Arc<Texture>>,
    uniform: PartUniform,
    blend: bool,
    double_sided: bool,
    centroid: [f32; 3],
    group: usize,
    /// Drawn under the clothes (the body), not a garment.
    underlay: bool,
    /// Whether the game draws it. HDT physics' collision shapes have no shader and are never seen; they are kept, since moving or fitting
    /// the garment has to take them along.
    drawn: bool,
}

impl ScenePart {
    /// Whether the picture shows this part at barycentric weights (u of b, v of c) of a triangle with these vertex UVs: the same
    /// alpha test as the shader (`part.misc.y`), and for an alpha-blended part, not nearly clear.
    fn visible_at(&self, uvs: [[f32; 2]; 3], u: f32, v: f32) -> bool {
        let test = self.uniform.misc[1];
        let Some(tex) = &self.diffuse else { return true };
        if test < 0.0 && !self.blend {
            return true;
        }
        let w = 1.0 - u - v;
        let uv = [w * uvs[0][0] + u * uvs[1][0] + v * uvs[2][0], w * uvs[0][1] + u * uvs[1][1] + v * uvs[2][1]];
        let (tw, th) = (tex.width.max(1), tex.height.max(1));
        let x = ((uv[0].rem_euclid(1.0) * tw as f32) as usize).min(tw - 1);
        let y = ((uv[1].rem_euclid(1.0) * th as f32) as usize).min(th - 1);
        let alpha = tex.pixels.get((y * tw + x) * 4 + 3).copied().unwrap_or(255) as f32;
        if test >= 0.0 && alpha <= test {
            return false;
        }
        !(self.blend && alpha < 25.0)
    }
}

/// The group of a mesh that isn't in one: the body.
pub const NO_GROUP: usize = usize::MAX;

/// A model flattened for drawing. Built off the UI thread; uploaded to the GPU on first draw.
pub struct Scene {
    id: u64,
    /// Bumped whenever a vertex moves: the GPU copy of the vertices is rewritten when it differs.
    version: AtomicU64,
    /// Bumped whenever a triangle is cut away or brought back: the GPU copy of the triangles and edges is rebuilt when it differs.
    topology: AtomicU64,
    /// Whether the cuts are shown (ADR-0054): the Cut tool shows them, everything else draws every triangle the model has, so a model that
    /// is a piece of a group is seen whole when it is looked at for itself. The cuts are kept either way.
    cuts_shown: AtomicBool,
    body: Option<Arc<crate::clearance::Body>>,
    parts: Vec<ScenePart>,
    center: [f32; 3],
    radius: f32,
}

impl std::fmt::Debug for Scene {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Scene({} parts)", self.parts.len())
    }
}

fn smooth_normals(positions: &[[f32; 3]], triangles: &[[u16; 3]]) -> Vec<[f32; 3]> {
    let mut n = vec![[0f32; 3]; positions.len()];
    for t in triangles {
        let [a, b, c] = [t[0] as usize, t[1] as usize, t[2] as usize];
        if a >= positions.len() || b >= positions.len() || c >= positions.len() {
            continue;
        }
        let (pa, pb, pc) = (positions[a], positions[b], positions[c]);
        let e1 = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
        let e2 = [pc[0] - pa[0], pc[1] - pa[1], pc[2] - pa[2]];
        let f = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        for i in [a, b, c] {
            for k in 0..3 {
                n[i][k] += f[k];
            }
        }
    }
    for v in &mut n {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        if l > 1e-12 {
            *v = [v[0] / l, v[1] / l, v[2] / l];
        } else {
            *v = [0.0, 0.0, 1.0];
        }
    }
    n
}

impl Scene {
    /// Flatten `model` (already posed). Meshes with no triangles are dropped.
    pub fn from_model(model: &Model) -> Scene {
        Self::from_model_grouped(model, &[])
    }

    /// As [`Self::from_model`], with each mesh of `model` tagged with the group it belongs to
    /// (`groups[i]` for mesh `i`; `NO_GROUP` where it gives none), so a draw can skip groups.
    pub fn from_model_grouped(model: &Model, groups: &[usize]) -> Scene {
        Self::build(model, groups, None)
    }

    /// As [`Self::from_model_grouped`], and each garment vertex also gets its distance to the body (for the clearance overlay).
    /// The body is every underlay mesh whose group isn't in `covered`: what the game draws under the clothes. Groups of the default
    /// body that worn armour covers are left out, since the game doesn't draw them.
    pub fn from_model_clearance(model: &Model, groups: &[usize], covered: &[usize]) -> Scene {
        Self::build(model, groups, Some(covered))
    }

    fn build(model: &Model, groups: &[usize], covered: Option<&[usize]>) -> Scene {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut parts = Vec::new();
        for (index, p) in model.parts().into_iter().enumerate() {
            let m = p.mesh;
            if m.triangles.is_empty() || m.positions.is_empty() {
                continue;
            }
            let normals = if m.normals.len() == m.positions.len() { m.normals.clone() } else { smooth_normals(&m.positions, &m.triangles) };
            let has_uv = m.uvs.len() == m.positions.len();
            let has_colour = m.colors.len() == m.positions.len();
            let vertices: Vec<Vertex> = (0..m.positions.len())
                .map(|i| Vertex { pos: m.positions[i], nrm: normals[i], uv: if has_uv { m.uvs[i] } else { [0.5, 0.5] }, clear: crate::clearance::FAR, hair: if has_colour { m.colors[i][1] as f32 / 255.0 } else { 1.0 } })
                .collect();
            let indices = m.triangles.iter().flat_map(|t| [t[0] as u32, t[1] as u32, t[2] as u32]).collect();
            let (test, blend, threshold) = m.alpha.map_or((false, false, 0.0), |a| (a.test, a.blend, a.threshold as f32));
            let mut flags = 0.0;
            if p.normal_map.is_some() {
                flags += FLAG_NORMAL_MAP;
            }
            if p.diffuse_broken {
                flags += FLAG_BROKEN;
            } else if p.diffuse.is_none() {
                flags += FLAG_NO_DIFFUSE;
            }
            if blend {
                flags += FLAG_BLEND;
            }
            if m.model_space_normals {
                flags += FLAG_MODEL_SPACE;
            }
            let (spec, gloss) = match m.specular {
                Some(s) => {
                    flags += FLAG_SPECULAR;
                    ([s.color[0], s.color[1], s.color[2], s.strength], s.glossiness)
                }
                None => ([0.0; 4], 1.0),
            };
            let tint = match p.tint {
                Some(Tint::Skin(c)) => {
                    flags += FLAG_SKIN_TINT;
                    [c[0], c[1], c[2], 0.0]
                }
                Some(Tint::Hair(c)) => {
                    flags += FLAG_HAIR_TINT;
                    [c[0], c[1], c[2], 0.0]
                }
                None => [0.0; 4],
            };
            let n = m.positions.len() as f32;
            let centroid = m.positions.iter().fold([0f32; 3], |a, p| [a[0] + p[0] / n, a[1] + p[1] / n, a[2] + p[2] / n]);
            parts.push(ScenePart {
                vertices: Mutex::new(vertices),
                shape: m.name.clone(),
                gone: Mutex::new(vec![false; m.triangles.len()]),
                indices,
                diffuse: p.diffuse,
                normal: p.normal_map,
                uniform: PartUniform { spec, misc: [gloss, if test { threshold } else { -1.0 }, if p.underlay { GARMENT_PUSH } else { 0.0 }, flags], tint },
                blend,
                double_sided: m.double_sided,
                centroid,
                group: groups.get(index).copied().unwrap_or(NO_GROUP),
                underlay: p.underlay,
                drawn: !m.no_shader,
            });
        }
        let mut body_out = None;
        if let Some(covered) = covered {
            let mut body = crate::clearance::Body::new();
            for part in parts.iter().filter(|p| p.underlay && !covered.contains(&p.group)) {
                let vs = part.vertices.lock().unwrap();
                let pos: Vec<[f32; 3]> = vs.iter().map(|v| v.pos).collect();
                let nrm: Vec<[f32; 3]> = vs.iter().map(|v| v.nrm).collect();
                body.add(&pos, &nrm, &part.indices);
            }
            if !body.is_empty() {
                for part in parts.iter_mut().filter(|p| !p.underlay) {
                    part.vertices.get_mut().unwrap().par_iter_mut().for_each(|v| v.clear = body.signed(v.pos));
                }
                body_out = Some(Arc::new(body));
            }
        }
        let (lo, hi) = model.bounds().unwrap_or(([-1.0; 3], [1.0; 3]));
        let center = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0];
        let d = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        let radius = ((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() / 2.0).max(1e-3);
        Scene { id: NEXT.fetch_add(1, Ordering::Relaxed), version: AtomicU64::new(0), topology: AtomicU64::new(0), cuts_shown: AtomicBool::new(false), body: body_out, parts, center, radius }
    }
    // ---------------------------------------------------------------- editing (ADR-0023)

    /// The middle of the scene and the radius of the sphere round it that the camera frames (for aiming the camera at something).
    pub fn extent(&self) -> ([f32; 3], f32) {
        (self.center, self.radius)
    }

    pub fn part_count(&self) -> usize {
        self.parts.len()
    }

    /// Whether mesh `i` is a garment (not the body drawn under the clothes), its group and its name in its file.
    pub fn part_info(&self, i: usize) -> (bool, usize, &str) {
        let p = &self.parts[i];
        (!p.underlay, p.group, &p.shape)
    }

    /// Whether mesh `i` is ever seen: a collision shape is not, and only follows what is done to the rest of its garment.
    pub fn is_drawn(&self, i: usize) -> bool {
        self.parts[i].drawn
    }

    pub fn positions(&self, i: usize) -> Vec<[f32; 3]> {
        self.parts[i].vertices.lock().unwrap().iter().map(|v| v.pos).collect()
    }

    pub fn normals(&self, i: usize) -> Vec<[f32; 3]> {
        self.parts[i].vertices.lock().unwrap().iter().map(|v| v.nrm).collect()
    }

    /// Every triangle mesh `i` was loaded with, three indices each, whether cut away or not: a triangle's number is its place here.
    pub fn indices(&self, i: usize) -> &[u32] {
        &self.parts[i].indices
    }

    /// The triangles of mesh `i` that are still there, three indices each.
    pub fn live_indices(&self, i: usize) -> Vec<u32> {
        self.shown(&self.parts[i])
    }

    /// The triangles of `part` that are drawn: all of them, unless the cuts are shown (see [`Self::set_cuts_shown`]).
    fn shown(&self, part: &ScenePart) -> Vec<u32> {
        if self.cuts_shown.load(Ordering::Acquire) { live(&part.indices, &part.gone.lock().unwrap()) } else { part.indices.clone() }
    }

    /// Show the cuts (the Cut tool) or draw every triangle (every other tool). The cuts themselves are not changed.
    pub fn set_cuts_shown(&self, on: bool) {
        if self.cuts_shown.swap(on, Ordering::AcqRel) == on {
            return;
        }
        for part in &self.parts {
            let mut vs = part.vertices.lock().unwrap();
            let pos: Vec<[f32; 3]> = vs.iter().map(|v| v.pos).collect();
            for (v, n) in vs.iter_mut().zip(smooth_normals_indexed(&pos, &self.shown(part))) {
                v.nrm = n;
            }
        }
        self.version.fetch_add(1, Ordering::Release);
        self.topology.fetch_add(1, Ordering::Release);
    }

    /// How many triangles mesh `i` was loaded with.
    pub fn triangle_count(&self, i: usize) -> usize {
        self.parts[i].indices.len() / 3
    }

    /// The triangles of mesh `i` that have been cut away, in order.
    pub fn removed(&self, i: usize) -> Vec<usize> {
        self.parts[i].gone.lock().unwrap().iter().enumerate().filter(|(_, g)| **g).map(|(t, _)| t).collect()
    }

    /// Whether triangle `tri` of mesh `i` has been cut away.
    pub fn is_removed(&self, i: usize, tri: usize) -> bool {
        self.parts[i].gone.lock().unwrap().get(tri).copied().unwrap_or(false)
    }

    /// Cut triangles of mesh `i` away (`gone`), or bring them back. Returns the ones whose state changed. The picture, the picking and the
    /// shading normals follow; the vertices stay where they are.
    pub fn set_removed(&self, i: usize, tris: &[usize], gone: bool) -> Vec<usize> {
        let part = &self.parts[i];
        let mut changed = Vec::new();
        {
            let mut flags = part.gone.lock().unwrap();
            for &t in tris {
                if let Some(f) = flags.get_mut(t).filter(|f| **f != gone) {
                    *f = gone;
                    changed.push(t);
                }
            }
        }
        if !changed.is_empty() {
            let live = self.live_indices(i);
            let mut vs = part.vertices.lock().unwrap();
            let pos: Vec<[f32; 3]> = vs.iter().map(|v| v.pos).collect();
            for (v, n) in vs.iter_mut().zip(smooth_normals_indexed(&pos, &live)) {
                v.nrm = n;
            }
            drop(vs);
            self.version.fetch_add(1, Ordering::Release);
            self.topology.fetch_add(1, Ordering::Release);
        }
        changed
    }

    /// The body the garments are measured against (see [`Self::from_model_clearance`]), if there is one.
    pub fn body(&self) -> Option<&crate::clearance::Body> {
        self.body.as_deref()
    }

    /// Move vertices of mesh `i` to new positions: `(vertex, position)`. Shading normals of the mesh are recomputed from its
    /// triangles, the vertices' clearance is measured again, and the GPU copy is rewritten on the next draw.
    pub fn set_positions(&self, i: usize, moves: &[(usize, [f32; 3])]) {
        let part = &self.parts[i];
        {
            let mut vs = part.vertices.lock().unwrap();
            for &(v, pos) in moves {
                if let Some(vertex) = vs.get_mut(v) {
                    vertex.pos = pos;
                    if let Some(body) = &self.body {
                        vertex.clear = body.signed(pos);
                    }
                }
            }
            let pos: Vec<[f32; 3]> = vs.iter().map(|v| v.pos).collect();
            let nrm = smooth_normals_indexed(&pos, &self.shown(part));
            for (v, n) in vs.iter_mut().zip(nrm) {
                v.nrm = n;
            }
        }
        self.version.fetch_add(1, Ordering::Release);
    }

    /// The ray through pixel `at` (physical pixels from the picture's top-left) of a picture `size` pixels across, seen from `camera`:
    /// its origin and direction. The preview is orthographic, as [`GpuResources::globals`] lays it out.
    pub fn pick_ray(&self, camera: &Camera, pan: [f32; 2], size: [f32; 2], at: [f32; 2]) -> ([f32; 3], [f32; 3]) {
        let g = GpuResources::globals(self, camera, pan, [size[0] as u32, size[1] as u32], 0.0);
        let scale_px = g.scale[0] * size[0] / 2.0;
        let (a, b) = ((at[0] - size[0] / 2.0) / scale_px, -(at[1] - size[1] / 2.0) / scale_px);
        let far = self.radius * 4.0;
        let o = [
            g.center[0] + g.right[0] * a + g.up[0] * b + g.toward[0] * far,
            g.center[1] + g.right[1] * a + g.up[1] * b + g.toward[1] * far,
            g.center[2] + g.right[2] * a + g.up[2] * b + g.toward[2] * far,
        ];
        (o, [-g.toward[0], -g.toward[1], -g.toward[2]])
    }

    /// Where a point of the scene lands in a picture `size` pixels across (physical pixels from the top-left): the inverse of [`Self::pick_ray`].
    pub fn project(&self, camera: &Camera, pan: [f32; 2], size: [f32; 2], p: [f32; 3]) -> [f32; 2] {
        let g = GpuResources::globals(self, camera, pan, [size[0] as u32, size[1] as u32], 0.0);
        let scale_px = g.scale[0] * size[0] / 2.0;
        let q = [p[0] - g.center[0], p[1] - g.center[1], p[2] - g.center[2]];
        let dot = |a: [f32; 4]| a[0] * q[0] + a[1] * q[1] + a[2] * q[2];
        [size[0] / 2.0 + dot(g.right) * scale_px, size[1] / 2.0 - dot(g.up) * scale_px]
    }

    /// Pixels on screen per game unit, for a picture `size` pixels across (to draw a brush of a given radius).
    pub fn pixels_per_unit(&self, camera: &Camera, size: [f32; 2]) -> f32 {
        size[0].min(size[1]) / (2.0 * self.radius) * 0.96 * camera.zoom.max(0.01)
    }

    /// The first thing the ray hits among the meshes not in `hidden` groups: the body and garments alike, so a garment behind
    /// the body is not reached. A triangle only counts where the picture shows it: the shader's alpha test (and a near-clear alpha
    /// blend) is applied to the texture at the hit, so the transparent parts of a garment are looked through, as the eye does.
    pub fn pick(&self, origin: [f32; 3], dir: [f32; 3], hidden: &[usize]) -> Option<Hit> {
        self.pick_where(origin, dir, |part| !hidden.contains(&part.group))
    }

    /// Like [`Scene::pick`], but among the meshes of `groups` only (ADR-0026): everything else, the body and the other garments,
    /// is looked through, so a garment lying under another can still be reached. `hidden` groups are skipped as usual.
    pub fn pick_only(&self, origin: [f32; 3], dir: [f32; 3], groups: &[usize], hidden: &[usize]) -> Option<Hit> {
        self.pick_where(origin, dir, |part| groups.contains(&part.group) && !hidden.contains(&part.group))
    }

    fn pick_where(&self, origin: [f32; 3], dir: [f32; 3], wanted: impl Fn(&ScenePart) -> bool) -> Option<Hit> {
        let mut best: Option<Hit> = None;
        for (i, part) in self.parts.iter().enumerate() {
            if !part.drawn || !wanted(part) {
                continue;
            }
            let vs = part.vertices.lock().unwrap();
            let gone = part.gone.lock().unwrap();
            let shown = self.cuts_shown.load(Ordering::Acquire);
            for (ti, t) in part.indices.chunks_exact(3).enumerate() {
                if gone[ti] && shown {
                    continue;
                }
                let (a, b, c) = (vs[t[0] as usize].pos, vs[t[1] as usize].pos, vs[t[2] as usize].pos);
                if let Some((d, u, v)) = ray_triangle(origin, dir, a, b, c) {
                    if best.as_ref().is_none_or(|h| d < h.distance) && part.visible_at([vs[t[0] as usize].uv, vs[t[1] as usize].uv, vs[t[2] as usize].uv], u, v) {
                        best = Some(Hit {
                            part: i,
                            tri: ti,
                            distance: d,
                            point: [origin[0] + dir[0] * d, origin[1] + dir[1] * d, origin[2] + dir[2] * d],
                            garment: !part.underlay,
                        });
                    }
                }
            }
        }
        best
    }
}

/// The triangles of `indices` (three each) whose flag in `gone` is not set.
fn live(indices: &[u32], gone: &[bool]) -> Vec<u32> {
    indices.chunks_exact(3).zip(gone).filter(|(_, g)| !**g).flat_map(|(t, _)| t.iter().copied()).collect()
}

/// Each edge of the triangles in `indices` once, as pairs of vertex numbers (a mesh shares most of its edges between two triangles).
fn edges_of(indices: &[u32]) -> Vec<u32> {
    let mut seen = std::collections::HashSet::new();
    let mut wire: Vec<u32> = Vec::new();
    for t in indices.chunks_exact(3) {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            if seen.insert((a.min(b), a.max(b))) {
                wire.extend([a, b]);
            }
        }
    }
    wire
}

/// Where a pick ray hit.
#[derive(Debug, Clone, Copy)]
pub struct Hit {
    /// The mesh, as [`Scene::part_info`] counts them.
    pub part: usize,
    /// The triangle of that mesh, as an index into [`Scene::indices`] divided by 3.
    pub tri: usize,
    pub distance: f32,
    pub point: [f32; 3],
    /// It is a garment, not the body.
    pub garment: bool,
}

/// Möller–Trumbore: the distance along the ray to triangle `abc` and the barycentric weights of b and c at the hit, if it hits (either side).
fn ray_triangle(o: [f32; 3], d: [f32; 3], a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> Option<(f32, f32, f32)> {
    let sub = |p: [f32; 3], q: [f32; 3]| [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
    let cross = |p: [f32; 3], q: [f32; 3]| [p[1] * q[2] - p[2] * q[1], p[2] * q[0] - p[0] * q[2], p[0] * q[1] - p[1] * q[0]];
    let dot = |p: [f32; 3], q: [f32; 3]| p[0] * q[0] + p[1] * q[1] + p[2] * q[2];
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
    let t = dot(e2, q) * inv;
    (t > 0.0).then_some((t, u, v))
}

/// As [`smooth_normals`], for triangles given as a flat list of indices.
fn smooth_normals_indexed(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut n = vec![[0f32; 3]; positions.len()];
    for t in indices.chunks_exact(3) {
        let [a, b, c] = [t[0] as usize, t[1] as usize, t[2] as usize];
        let (pa, pb, pc) = (positions[a], positions[b], positions[c]);
        let e1 = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
        let e2 = [pc[0] - pa[0], pc[1] - pa[1], pc[2] - pa[2]];
        let f = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        for i in [a, b, c] {
            for k in 0..3 {
                n[i][k] += f[k];
            }
        }
    }
    for v in &mut n {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        *v = if l > 1e-12 { [v[0] / l, v[1] / l, v[2] / l] } else { [0.0, 0.0, 1.0] };
    }
    n
}

// ------------------------------------------------------------------ on the GPU

struct GpuPart {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    count: u32,
    bind: wgpu::BindGroup,
    blend: bool,
    double_sided: bool,
    centroid: [f32; 3],
    group: usize,
    /// A skin shape (the body), not a garment.
    underlay: bool,
    /// The mesh's edges as pairs of vertex numbers, for the mesh view.
    wire: wgpu::Buffer,
    wire_count: u32,
    drawn: bool,
}

struct Uploaded {
    id: u64,
    /// The [`Scene::version`] of the vertices uploaded.
    version: u64,
    /// The [`Scene::topology`] of the triangles uploaded.
    topology: u64,
    parts: Vec<GpuPart>,
}

struct Target {
    size: [u32; 2],
    msaa: wgpu::TextureView,
    resolve: wgpu::Texture,
    depth: wgpu::TextureView,
    blit_bind: wgpu::BindGroup,
}

/// Pipelines, the target and the uploaded scene; one per window.
pub struct GpuResources {
    globals_buf: wgpu::Buffer,
    globals_bind: wgpu::BindGroup,
    part_layout: wgpu::BindGroupLayout,
    blit_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    blit_sampler: wgpu::Sampler,
    blit_uniform: wgpu::Buffer,
    /// By `blend * 2 + double_sided`.
    pipelines: [wgpu::RenderPipeline; 4],
    /// The same for things that stand in a landscape, many copies in one draw.
    placed_pipelines: [wgpu::RenderPipeline; 4],
    fields: Vec<field::Uploaded>,
    /// Lines: an item's edges over its surface (the mesh view).
    wire_pipeline: wgpu::RenderPipeline,
    blit: wgpu::RenderPipeline,
    white: wgpu::TextureView,
    uploaded: Option<Uploaded>,
    target: Option<Target>,
    /// Textures already on the GPU, by the decoded texture they came from (kept alive so an address isn't reused).
    textures: HashMap<(usize, bool), (Arc<Texture>, wgpu::TextureView)>,
    /// Keep uploaded textures when the scene changes (a hair picker draws many scenes that share textures);
    /// otherwise they go with the scene.
    keep_textures: bool,
}

fn mip_chain(t: &Texture) -> Vec<(u32, u32, Vec<u8>)> {
    let (mut w, mut h) = (t.width.max(1), t.height.max(1));
    let mut data = t.pixels.clone();
    data.resize(w * h * 4, 0);
    let mut out = vec![(w as u32, h as u32, data.clone())];
    while w > 1 || h > 1 {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut next = vec![0u8; nw * nh * 4];
        for y in 0..nh {
            for x in 0..nw {
                let mut acc = [0u32; 4];
                for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                    let (sx, sy) = ((x * 2 + dx).min(w - 1), (y * 2 + dy).min(h - 1));
                    for k in 0..4 {
                        acc[k] += data[(sy * w + sx) * 4 + k] as u32;
                    }
                }
                for k in 0..4 {
                    next[(y * nw + x) * 4 + k] = ((acc[k] + 2) / 4) as u8;
                }
            }
        }
        out.push((nw as u32, nh as u32, next.clone()));
        data = next;
        w = nw;
        h = nh;
    }
    out
}

fn upload_texture(device: &wgpu::Device, queue: &wgpu::Queue, t: &Texture, srgb: bool) -> wgpu::TextureView {
    let chain = mip_chain(t);
    let format = if srgb { wgpu::TextureFormat::Rgba8UnormSrgb } else { wgpu::TextureFormat::Rgba8Unorm };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("model texture"),
        size: wgpu::Extent3d { width: chain[0].0, height: chain[0].1, depth_or_array_layers: 1 },
        mip_level_count: chain.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, (w, h, data)) in chain.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: level as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * w), rows_per_image: Some(*h) },
            wgpu::Extent3d { width: *w, height: *h, depth_or_array_layers: 1 },
        );
    }
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

fn make_target(device: &wgpu::Device, res: &GpuResources, size: [u32; 2]) -> Target {
    let extent = wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 };
    let msaa = device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("preview msaa"),
            size: extent,
            mip_level_count: 1,
            sample_count: MSAA,
            dimension: wgpu::TextureDimension::D2,
            format: COLOUR,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default());
    let resolve = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("preview picture"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: COLOUR,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let depth = device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("preview depth"),
            size: extent,
            mip_level_count: 1,
            sample_count: MSAA,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default());
    let resolve_view = resolve.create_view(&wgpu::TextureViewDescriptor::default());
    let blit_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("preview blit"),
        layout: &res.blit_layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&resolve_view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&res.blit_sampler) },
            wgpu::BindGroupEntry { binding: 2, resource: res.blit_uniform.as_entire_binding() },
        ],
    });
    Target { size, msaa, resolve, depth, blit_bind }
}

impl GpuResources {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, target_format: wgpu::TextureFormat) -> GpuResources {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("model shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("gpu_model.wgsl").into()),
        });
        let uniform_entry = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let both = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("globals"), entries: &[uniform_entry(0, both)] });
        let part_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("part"),
            entries: &[
                uniform_entry(0, both),
                texture_entry(1),
                texture_entry(2),
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit"),
            entries: &[
                texture_entry(0),
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                uniform_entry(2, wgpu::ShaderStages::FRAGMENT),
            ],
        });
        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals"),
            layout: &globals_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals_buf.as_entire_binding() }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let is_srgb = if target_format.is_srgb() { 1.0f32 } else { 0.0 };
        let blit_uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("blit uniform"),
            contents: bytemuck::cast_slice(&[is_srgb, 0.0f32, 0.0, 0.0]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let model_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("model"),
            bind_group_layouts: &[Some(&globals_layout), Some(&part_layout)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32, 4 => Float32];
        let vertex_layout = wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<Vertex>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attrs };
        let instance_attrs = field::instance_attrs();
        let instance_layout = wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<field::Instance>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &instance_attrs };
        let make = |blend: bool, double_sided: bool, placed: bool| {
            let both = [vertex_layout.clone(), instance_layout.clone()];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("model"),
                layout: Some(&model_layout),
                vertex: wgpu::VertexState { module: &shader, entry_point: Some(if placed { "vs_placed" } else { "vs" }), compilation_options: Default::default(), buffers: if placed { &both } else { &both[..1] } },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: if double_sided { None } else { Some(wgpu::Face::Back) },
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(!blend),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: MSAA, mask: !0, alpha_to_coverage_enabled: false },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOUR,
                        blend: if blend { Some(wgpu::BlendState::ALPHA_BLENDING) } else { None },
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let all = |placed| [make(false, false, placed), make(false, true, placed), make(true, false, placed), make(true, true, placed)];
        let (pipelines, placed_pipelines) = (all(false), all(true));
        let wire_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh view"),
            layout: Some(&model_layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_wire"), compilation_options: Default::default(), buffers: &[vertex_layout.clone()] },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::LineList, cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState { count: MSAA, mask: !0, alpha_to_coverage_enabled: false },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_wire"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: COLOUR, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let blit_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("blit"), bind_group_layouts: &[Some(&blit_layout)], immediate_size: 0 });
        let blit = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit"),
            layout: Some(&blit_pl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("blit_vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("blit_fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: target_format, blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let white = upload_texture(device, queue, &Texture::solid([255, 255, 255, 255]), true);
        GpuResources { globals_buf, globals_bind, part_layout, blit_layout, sampler, blit_sampler, blit_uniform, pipelines, placed_pipelines, fields: Vec::new(), wire_pipeline, blit, white, uploaded: None, target: None, textures: HashMap::new(), keep_textures: false }
    }

    /// What the shader reads for a mesh: its material and its textures, sent to the GPU if they aren't there yet.
    fn bind_part(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, p: &ScenePart) -> wgpu::BindGroup {
        let (cache, white) = (&mut self.textures, &self.white);
        let mut view_of = |t: &Option<Arc<Texture>>, srgb: bool| -> wgpu::TextureView {
            match t {
                Some(tex) => cache
                    .entry((Arc::as_ptr(tex) as usize, srgb))
                    .or_insert_with(|| (tex.clone(), upload_texture(device, queue, tex, srgb)))
                    .1
                    .clone(),
                None => white.clone(),
            }
        };
        let diffuse = view_of(&p.diffuse, true);
        let normal = view_of(&p.normal, false);
        let ubuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("part"), contents: bytemuck::bytes_of(&p.uniform), usage: wgpu::BufferUsages::UNIFORM });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("part"),
            layout: &self.part_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&diffuse) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&normal) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        })
    }

    fn ensure_scene(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene) {
        if let Some(u) = self.uploaded.as_mut().filter(|u| u.id == scene.id) {
            // The scene is the same; if the brush moved vertices, rewrite their buffers (not the textures).
            let version = scene.version.load(Ordering::Acquire);
            if u.version != version {
                for (gpu, p) in u.parts.iter().zip(&scene.parts) {
                    queue.write_buffer(&gpu.vbuf, 0, bytemuck::cast_slice(&p.vertices.lock().unwrap()));
                }
                u.version = version;
            }
            let topology = scene.topology.load(Ordering::Acquire);
            if u.topology != topology {
                for (gpu, p) in u.parts.iter_mut().zip(&scene.parts) {
                    let indices = scene.shown(p);
                    let wire = edges_of(&indices);
                    gpu.ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("indices"), contents: bytemuck::cast_slice(&indices), usage: wgpu::BufferUsages::INDEX });
                    gpu.count = indices.len() as u32;
                    gpu.wire = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("edges"), contents: bytemuck::cast_slice(&wire), usage: wgpu::BufferUsages::INDEX });
                    gpu.wire_count = wire.len() as u32;
                }
                u.topology = topology;
            }
            return;
        }
        if self.keep_textures && self.textures.len() > 800 {
            self.textures.clear();
        }
        let mut parts = Vec::new();
        for p in &scene.parts {
            let bind = self.bind_part(device, queue, p);
            let indices = scene.shown(p);
            let wire = edges_of(&indices);
            parts.push(GpuPart {
                vbuf: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("vertices"), contents: bytemuck::cast_slice(&p.vertices.lock().unwrap()), usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST }),
                ibuf: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("indices"), contents: bytemuck::cast_slice(&indices), usage: wgpu::BufferUsages::INDEX }),
                count: indices.len() as u32,
                bind,
                blend: p.blend,
                double_sided: p.double_sided,
                centroid: p.centroid,
                group: p.group,
                underlay: p.underlay,
                drawn: p.drawn,
                wire: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("edges"), contents: bytemuck::cast_slice(&wire), usage: wgpu::BufferUsages::INDEX }),
                wire_count: wire.len() as u32,
            });
        }
        // What the scene before had and this one doesn't goes. What both have was not sent again: painting changes a few textures of many.
        if !self.keep_textures {
            let used: std::collections::HashSet<usize> = scene.parts.iter().flat_map(|p| [&p.diffuse, &p.normal]).flatten().map(|t| Arc::as_ptr(t) as usize).collect();
            self.textures.retain(|(texture, _), _| used.contains(texture)); // a landscape's are sent again when it is next drawn
        }
        self.uploaded = Some(Uploaded { id: scene.id, version: scene.version.load(Ordering::Acquire), topology: scene.topology.load(Ordering::Acquire), parts });
    }

    fn ensure_target(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        let size = [size[0].clamp(16, 4096), size[1].clamp(16, 4096)];
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        self.target = Some(make_target(device, self, size));
    }

    /// The camera's frame for `scene` at `size`, as the CPU preview lays it out.
    fn globals(scene: &Scene, camera: &Camera, pan: [f32; 2], size: [u32; 2], clearance: f32) -> Globals {
        Self::globals_at(scene.center, scene.radius, camera, pan, size, clearance)
    }

    /// The same for a view of what is within `radius` of `middle`.
    fn globals_at(middle: [f32; 3], radius: f32, camera: &Camera, pan: [f32; 2], size: [u32; 2], clearance: f32) -> Globals {
        let (az, el) = (camera.azimuth.to_radians(), camera.elevation.to_radians());
        let toward = [az.sin() * el.cos(), az.cos() * el.cos(), el.sin()];
        let f = [-toward[0], -toward[1], -toward[2]];
        let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let norm = |a: [f32; 3]| {
            let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt().max(1e-12);
            [a[0] / l, a[1] / l, a[2] / l]
        };
        let right = norm(cross(f, [0.0, 0.0, 1.0]));
        let up = cross(right, f);
        let (w, h) = (size[0] as f32, size[1] as f32);
        let scale_px = w.min(h) / (2.0 * radius) * 0.96 * camera.zoom.max(0.01);
        let mix = |a: [f32; 3], sa: f32, b: [f32; 3], sb: f32, c: [f32; 3], sc: f32| norm([a[0] * sa + b[0] * sb + c[0] * sc, a[1] * sa + b[1] * sb + c[1] * sc, a[2] * sa + b[2] * sb + c[2] * sc]);
        let key = mix(right, -0.35, up, 0.55, toward, 0.8);
        let fill = mix(right, 0.6, up, -0.15, toward, 0.35);
        let v4 = |v: [f32; 3]| [v[0], v[1], v[2], 0.0];
        Globals {
            // The view's centre, moved along the screen's right and up by the pan (in game units; the middle-button drag).
            center: v4([
                middle[0] + right[0] * pan[0] + up[0] * pan[1],
                middle[1] + right[1] * pan[0] + up[1] * pan[1],
                middle[2] + right[2] * pan[0] + up[2] * pan[1],
            ]),
            right: v4(right),
            up: v4(up),
            toward: v4(toward),
            scale: [scale_px / (w / 2.0), scale_px / (h / 2.0), 1.0 / (8.0 * radius), 0.0],
            key: v4(key),
            fill: v4(fill),
            overlay: [clearance, 0.0, 0.0, 0.0],
        }
    }

    /// Draw the uploaded scene into the target (multisampled, resolved into the picture).
    fn render(&self, encoder: &mut wgpu::CommandEncoder, queue: &wgpu::Queue, scene: &Scene, camera: &Camera, pan: [f32; 2], hidden: &[usize], solo: Option<&[usize]>, wire: Option<&[usize]>, clearance: f32) {
        let (Some(up), Some(target)) = (&self.uploaded, &self.target) else { return };
        queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(&Self::globals(scene, camera, pan, target.size, clearance)));
        let resolve_view = target.resolve.create_view(&wgpu::TextureViewDescriptor::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("model preview"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.msaa,
                depth_slice: None,
                resolve_target: Some(&resolve_view),
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Discard },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &target.depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.globals_bind, &[]);
        // `solo`: draw only these groups' garments, and every skin shape that is drawn at all (the others still count; they are just not shown).
        let shown = |p: &&GpuPart| p.drawn && !hidden.contains(&p.group) && solo.is_none_or(|s| p.underlay || s.contains(&p.group));
        let mut opaque: Vec<&GpuPart> = up.parts.iter().filter(|p| !p.blend).filter(shown).collect();
        let mut blended: Vec<&GpuPart> = up.parts.iter().filter(|p| p.blend).filter(shown).collect();
        let t = Self::globals(scene, camera, pan, target.size, clearance).toward;
        let depth = |p: &GpuPart| (p.centroid[0] - scene.center[0]) * t[0] + (p.centroid[1] - scene.center[1]) * t[1] + (p.centroid[2] - scene.center[2]) * t[2];
        blended.sort_by(|a, b| depth(a).total_cmp(&depth(b)));
        opaque.extend(blended);
        for p in opaque {
            if p.count == 0 {
                continue; // every triangle cut away (ADR-0054): there is nothing to draw, and an empty buffer can't be bound
            }
            pass.set_pipeline(&self.pipelines[usize::from(p.blend) * 2 + usize::from(p.double_sided)]);
            pass.set_bind_group(1, &p.bind, &[]);
            pass.set_vertex_buffer(0, p.vbuf.slice(..));
            pass.set_index_buffer(p.ibuf.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..p.count, 0, 0..1);
        }
        // The mesh view: the edges of the chosen items' garment meshes, over what was drawn.
        if let Some(groups) = wire {
            pass.set_pipeline(&self.wire_pipeline);
            for p in up.parts.iter().filter(|p| p.drawn && !p.underlay && p.wire_count > 0 && !hidden.contains(&p.group) && groups.contains(&p.group)) {
                pass.set_bind_group(1, &p.bind, &[]);
                pass.set_vertex_buffer(0, p.vbuf.slice(..));
                pass.set_index_buffer(p.wire.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..p.wire_count, 0, 0..1);
            }
        }
    }
}

/// Put the renderer where paint callbacks find it. Call once, with eframe's render state.
pub fn install(render_state: &egui_wgpu::RenderState) {
    let resources = GpuResources::new(&render_state.device, &render_state.queue, render_state.target_format);
    render_state.renderer.write().callback_resources.insert(resources);
}

/// The paint callback: draws `scene` from `camera` into the rect it is added for.
pub struct Paint {
    pub scene: Arc<Scene>,
    pub camera: Camera,
    /// How far the view's centre is moved sideways and up, in game units (the middle-button drag).
    pub pan: [f32; 2],
    /// Groups of meshes not to draw.
    pub hidden: Vec<usize>,
    /// Draw only the garments of these groups (and the skin shapes that are drawn at all): the other garments are left out of the
    /// picture only. `None` draws everything not hidden.
    pub solo: Option<Vec<usize>>,
    /// Draw the edges of the garment meshes of these groups over them (the mesh view). `None`: no edges.
    pub wire: Option<Vec<usize>>,
    /// The clearance overlay's margin in game units (garment vertices nearer the body than this are tinted); 0 is off.
    pub clearance: f32,
    /// The size of the rect on screen, in physical pixels.
    pub size_px: [u32; 2],
}

impl CallbackTrait for Paint {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(res) = resources.get_mut::<GpuResources>() {
            res.ensure_scene(device, queue, &self.scene);
            res.ensure_target(device, self.size_px);
            res.render(encoder, queue, &self.scene, &self.camera, self.pan, &self.hidden, self.solo.as_deref(), self.wire.as_deref(), self.clearance);
        }
        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &egui_wgpu::CallbackResources) {
        if let Some(res) = resources.get::<GpuResources>() {
            if let Some(target) = &res.target {
                pass.set_pipeline(&res.blit);
                pass.set_bind_group(0, &target.blit_bind, &[]);
                pass.draw(0..3, 0..1);
            }
        }
    }
}

/// A picture whose colour is already multiplied by its alpha, over a background.
fn over((w, h, mut px): (u32, u32, Vec<u8>), background: [u8; 3]) -> (u32, u32, Vec<u8>) {
    for p in px.chunks_exact_mut(4) {
        let a = p[3] as f32 / 255.0;
        for k in 0..3 {
            p[k] = (p[k] as f32 + background[k] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        }
        p[3] = 255;
    }
    (w, h, px)
}

/// Offscreen rendering with the same pipelines and render pass as the window: keeps the pipelines, the
/// uploaded scene and the target between pictures, so repeated pictures cost what frames cost.
/// For tests and for looking at the result without a window.
pub struct Offscreen {
    res: GpuResources,
    /// Groups left out of the picture (see [`Scene`]'s `group`).
    pub hidden: Vec<usize>,
    /// The clearance overlay's margin (0 is off).
    pub clearance: f32,
    /// How far the view is moved along the screen's right and up, in game units.
    pub pan: [f32; 2],
}

impl Offscreen {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Offscreen {
        Offscreen { res: GpuResources::new(device, queue, wgpu::TextureFormat::Rgba8Unorm), hidden: Vec::new(), clearance: 0.0, pan: [0.0, 0.0] }
    }

    /// Keep textures on the GPU from one scene to the next (for drawing many scenes that share them).
    pub fn keeping_textures(mut self) -> Offscreen {
        self.res.keep_textures = true;
        self
    }

    /// `scene` from `camera` at `size`, read back: RGBA, straight alpha over `background`.
    pub fn image(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene, camera: &Camera, size: [u32; 2], background: [u8; 3]) -> (u32, u32, Vec<u8>) {
        over(self.draw(device, queue, scene, camera, size), background)
    }

    /// `scene` from `camera` at `size`, read back with its transparency: RGBA, straight alpha (what egui's
    /// `ColorImage::from_rgba_unmultiplied` takes), nothing behind it.
    pub fn rgba(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene, camera: &Camera, size: [u32; 2]) -> (u32, u32, Vec<u8>) {
        let (w, h, mut px) = self.draw(device, queue, scene, camera, size);
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as f32 / 255.0;
            if a > 0.0 {
                for c in &mut p[..3] {
                    *c = (*c as f32 / a).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        (w, h, px)
    }

    /// Render and read back the picture as the target holds it: RGBA, colour already multiplied by alpha.
    fn draw(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene, camera: &Camera, size: [u32; 2]) -> (u32, u32, Vec<u8>) {
        let hidden = self.hidden.clone();
        let (clearance, pan) = (self.clearance, self.pan);
        let res = &mut self.res;
        res.ensure_scene(device, queue, scene);
        res.ensure_target(device, size);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("offscreen preview") });
        res.render(&mut encoder, queue, scene, camera, pan, &hidden, None, None, clearance);
        self.read_back(device, queue, encoder)
    }

    /// Run what was drawn into the target and read it back.
    fn read_back(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mut encoder: wgpu::CommandEncoder) -> (u32, u32, Vec<u8>) {
        let res = &self.res;
        let target_size = res.target.as_ref().expect("made before drawing").size;
        let (w, h) = (target_size[0], target_size[1]);
        let padded = (w * 4).div_ceil(256) * 256;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: Some("readback"), size: (padded * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &res.target.as_ref().expect("made above").resolve, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map the readback buffer"));
        device.poll(wgpu::PollType::wait_indefinitely()).expect("the GPU finishes");
        let mapped = slice.get_mapped_range();
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            out.extend_from_slice(&mapped[(y * padded) as usize..(y * padded + w * 4) as usize]);
        }
        (w, h, out)
    }
}
