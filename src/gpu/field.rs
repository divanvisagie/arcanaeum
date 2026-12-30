//! A landscape: many copies of many models, each copy with its own place, turn and size (ADR-0067).
//!
//! A model is an ordinary [`Scene`]; a [`Field`] says where its copies stand. Each mesh of a model is drawn once for all of them. The set
//! being placed is a field of its own, so that moving it rewrites a few transforms and nothing else.

use super::*;
use skyplug_core::armour::FormKey;
use skyplug_core::nif::Transform;

/// What a thing is, for what is shown and what something can be put down on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Class {
    Ground,
    Solid,
    /// Trees, bushes and flowers.
    Plant,
    Water,
    /// Shown where something is that can't be seen in the game, such as a place to sit.
    Mark,
}

#[derive(Debug, Clone)]
pub struct Thing {
    /// Which of the field's models.
    pub model: usize,
    pub at: Transform,
    pub class: Class,
    /// What to call it.
    pub name: String,
    /// The record that puts it there, if one does: what can be moved.
    pub key: Option<FormKey>,
}

/// Built off the UI thread; uploaded on first draw.
pub struct Field {
    id: u64,
    /// Another one for each arrangement of the same things.
    version: u64,
    pub models: Vec<Arc<Scene>>,
    pub things: Vec<Thing>,
}

/// Where a ray hit a field.
#[derive(Debug, Clone, Copy)]
pub struct Touch {
    pub thing: usize,
    pub distance: f32,
    pub point: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Instance([[f32; 4]; 4]);

pub(super) fn instance_attrs() -> [wgpu::VertexAttribute; 4] {
    wgpu::vertex_attr_array![5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4]
}

impl Instance {
    fn new(t: &Transform, class: Class) -> Instance {
        let [x, y, z] = std::array::from_fn(|i| [t.r[i][0] * t.s, t.r[i][1] * t.s, t.r[i][2] * t.s, t.t[i]]);
        Instance([x, y, z, [if class == Class::Plant { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0]])
    }
}

/// Scenes that were loaded apart from each other share the textures that are the same.
pub fn share_textures(scenes: &mut [Scene]) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut seen: HashMap<(usize, usize, u64), Arc<Texture>> = HashMap::new();
    let mut known: HashMap<usize, Arc<Texture>> = HashMap::new();
    for t in scenes.iter_mut().flat_map(|s| &mut s.parts).flat_map(|p| [&mut p.diffuse, &mut p.normal]).flatten() {
        let shared = known.entry(Arc::as_ptr(t) as usize).or_insert_with(|| {
            let mut h = DefaultHasher::new();
            t.pixels.hash(&mut h);
            seen.entry((t.width, t.height, h.finish())).or_insert_with(|| t.clone()).clone()
        });
        *t = shared.clone();
    }
}

fn next_number() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Field {
    pub fn new(models: Vec<Arc<Scene>>, things: Vec<Thing>) -> Field {
        Field { id: next_number(), version: 0, models, things }
    }

    /// The same things with some of them elsewhere. What the GPU has of the models stays.
    pub fn rearranged(&self, to: impl Fn(&Thing) -> Option<Transform>) -> Field {
        let things = self.things.iter().map(|t| Thing { at: to(t).unwrap_or(t.at), ..t.clone() }).collect();
        Field { id: self.id, version: next_number(), models: self.models.clone(), things }
    }

    /// The first thing the ray hits among those `wanted` lets through. `moved` is where the whole field stands.
    pub fn pick(&self, moved: &Transform, origin: [f32; 3], dir: [f32; 3], wanted: impl Fn(&Thing) -> bool + Sync) -> Option<Touch> {
        self.things
            .par_iter()
            .enumerate()
            .filter(|(_, t)| wanted(t))
            .filter_map(|(i, t)| {
                let (scene, at) = (&self.models[t.model], moved.then(&t.at));
                // Is the ray anywhere near it?
                let (middle, radius) = (at.point(scene.center), scene.radius * at.s);
                let to: [f32; 3] = std::array::from_fn(|k| middle[k] - origin[k]);
                let along = to[0] * dir[0] + to[1] * dir[1] + to[2] * dir[2];
                let off = to.iter().map(|v| v * v).sum::<f32>() - along * along;
                if off > radius * radius || along < -radius {
                    return None;
                }
                // The ray as the model sees it: the direction keeps its length, so a distance there is one here over the size. It starts
                // next to the model and is turned by itself: far away the last digits of a position are big enough to miss by.
                let start = (along - radius).max(0.0);
                let from = at.inverse_point(std::array::from_fn(|k| origin[k] + dir[k] * start));
                let hit = scene.pick(from, std::array::from_fn(|k| (0..3).map(|j| at.r[j][k] * dir[j]).sum()), &[])?;
                let distance = start + hit.distance * at.s;
                Some(Touch { thing: i, distance, point: std::array::from_fn(|k| origin[k] + dir[k] * distance) })
            })
            .min_by(|a, b| a.distance.total_cmp(&b.distance))
    }

    /// The ball a thing is in: its middle and its radius.
    pub fn round(&self, thing: &Thing) -> ([f32; 3], f32) {
        let scene = &self.models[thing.model];
        (thing.at.point(scene.center), scene.radius * thing.at.s)
    }

    /// How far a thing standing there is over what is under it: the most that one of its feet hangs in the air, or less than nothing
    /// when they are all sunk. Its feet are what of it is about as low as its lowest point.
    pub fn gap(&self, thing: &Thing, at: &Transform) -> Option<f32> {
        let gaps = self.gaps(thing, at);
        // One foot over a hole doesn't bury the rest.
        Some(gaps.last()?.min(gaps[gaps.len() / 2] + 15.0))
    }

    /// How far each of its feet is over what is under it, the deepest first.
    pub fn gaps(&self, thing: &Thing, at: &Transform) -> Vec<f32> {
        const SIDE: usize = 10;
        let points: Vec<[f32; 3]> = self.models[thing.model].parts.iter().filter(|p| p.drawn).flat_map(|p| p.vertices.lock().unwrap().iter().map(|v| at.point(v.pos)).collect::<Vec<_>>()).collect();
        let ends = |k: usize| points.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[k]), b.max(p[k])));
        let (x, y, lowest) = (ends(0), ends(1), ends(2).0);
        // The lowest point in each square of what it covers.
        let mut feet = [None::<[f32; 3]>; SIDE * SIDE];
        for p in points.iter().filter(|p| p[2] < lowest + 2.0) {
            let square = |v: f32, (a, b): (f32, f32)| (((v - a) / (b - a).max(1.0) * SIDE as f32) as usize).min(SIDE - 1);
            let foot = &mut feet[square(p[1], y) * SIDE + square(p[0], x)];
            if foot.is_none_or(|f| p[2] < f[2]) {
                *foot = Some(*p);
            }
        }
        let on = |t: &Thing| matches!(t.class, Class::Ground | Class::Solid) && (t.key.is_none() || t.key != thing.key);
        let mut gaps: Vec<f32> = feet.iter().flatten().filter_map(|f| Some(f[2] - self.pick(&Transform::IDENT, [f[0], f[1], f[2].max(at.t[2]) + 40.0], [0.0, 0.0, -1.0], on)?.point[2])).collect();
        gaps.sort_by(f32::total_cmp);
        gaps
    }

    /// The ground and the solid things straight under a place, from no higher than `top`.
    pub fn floor(&self, x: f32, y: f32, top: f32) -> Option<Touch> {
        self.pick(&Transform::IDENT, [x, y, top], [0.0, 0.0, -1.0], |t| matches!(t.class, Class::Ground | Class::Solid))
    }
}

/// How the landscape is looked at: like the model preview, without perspective.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub middle: [f32; 3],
    /// At zoom 1 this much round the middle fills the picture; it is also what is near enough to be drawn at all.
    pub radius: f32,
    pub camera: Camera,
    /// Only the lowest part of plants, so that a wood shows where its trees stand and not their crowns.
    pub trunks: bool,
}

/// How much of a plant is left then.
pub const TRUNK: f32 = 110.0;

impl View {
    fn globals(&self, size: [f32; 2]) -> Globals {
        let mut g = GpuResources::globals_at(self.middle, self.radius, &self.camera, [0.0; 2], [size[0] as u32, size[1] as u32], 0.0);
        g.overlay[1] = if self.trunks { TRUNK } else { 0.0 };
        g
    }

    /// The ray into the picture at a pixel, as [`Scene::pick_ray`].
    pub fn ray(&self, size: [f32; 2], at: [f32; 2]) -> ([f32; 3], [f32; 3]) {
        let g = self.globals(size);
        let (a, b) = ((at[0] / size[0] * 2.0 - 1.0) / g.scale[0], (1.0 - at[1] / size[1] * 2.0) / g.scale[1]);
        let far = self.radius * 4.0;
        (std::array::from_fn(|k| self.middle[k] + g.right[k] * a + g.up[k] * b + g.toward[k] * far), std::array::from_fn(|k| -g.toward[k]))
    }

    /// Where a point of the world is in the picture.
    pub fn project(&self, size: [f32; 2], p: [f32; 3]) -> [f32; 2] {
        let g = self.globals(size);
        let dot = |a: [f32; 4]| (0..3).map(|k| a[k] * (p[k] - self.middle[k])).sum::<f32>();
        [(dot(g.right) * g.scale[0] + 1.0) / 2.0 * size[0], (1.0 - dot(g.up) * g.scale[1]) / 2.0 * size[1]]
    }

    /// How far the middle goes when the picture is dragged by these pixels: along the ground, so that it stays at its height.
    pub fn slide(&self, size: [f32; 2], drag: [f32; 2]) -> [f32; 2] {
        let g = self.globals(size);
        let (right, up) = (drag[0] / size[0] * 2.0 / g.scale[0], drag[1] / size[1] * 2.0 / g.scale[1]);
        // Seen from low down the ground is foreshortened; not so much that a small drag goes a mile.
        let ahead = [-g.toward[0], -g.toward[1]];
        let flat = (ahead[0] * ahead[0] + ahead[1] * ahead[1]).sqrt();
        let ahead = if flat > 1e-3 { ahead.map(|v| v / flat) } else { [g.up[0], g.up[1]] };
        let up = up / g.toward[2].abs().max(0.25);
        [-g.right[0] * right + ahead[0] * up, -g.right[1] * right + ahead[1] * up]
    }
}

struct Mesh {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    count: u32,
    bind: wgpu::BindGroup,
    pipeline: usize,
}

/// A run of copies in the instance buffer, all of one model and one class.
struct Run {
    model: usize,
    class: Class,
    copies: std::ops::Range<u32>,
}

pub(super) struct Uploaded {
    id: u64,
    version: u64,
    at: Transform,
    /// The things' numbers in the order of the instances.
    order: Vec<usize>,
    instances: wgpu::Buffer,
    runs: Vec<Run>,
    models: Vec<Vec<Mesh>>,
}

fn instances(field: &Field, order: &[usize], at: &Transform) -> Vec<Instance> {
    order.iter().map(|&i| Instance::new(&at.then(&field.things[i].at), field.things[i].class)).collect()
}

impl GpuResources {
    fn ensure_field(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, field: &Field, at: &Transform) {
        if field.things.is_empty() {
            return;
        }
        if let Some(u) = self.fields.iter_mut().find(|u| u.id == field.id) {
            if u.at != *at || u.version != field.version {
                queue.write_buffer(&u.instances, 0, bytemuck::cast_slice(&instances(field, &u.order, at)));
                (u.at, u.version) = (*at, field.version);
            }
            return;
        }
        let mut order: Vec<usize> = (0..field.things.len()).collect();
        let key = |i: usize| (field.things[i].model, field.things[i].class as u8);
        order.sort_by_key(|&i| key(i));
        let mut runs: Vec<Run> = Vec::new();
        for (n, &i) in order.iter().enumerate() {
            let t = &field.things[i];
            match runs.last_mut().filter(|r| r.model == t.model && r.class == t.class) {
                Some(run) => run.copies.end += 1,
                None => runs.push(Run { model: t.model, class: t.class, copies: n as u32..n as u32 + 1 }),
            }
        }
        let models = field
            .models
            .iter()
            .map(|scene| {
                scene
                    .parts
                    .iter()
                    .filter(|p| p.drawn && !p.indices.is_empty())
                    .map(|p| Mesh {
                        vbuf: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("placed vertices"), contents: bytemuck::cast_slice(&p.vertices.lock().unwrap()), usage: wgpu::BufferUsages::VERTEX }),
                        ibuf: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("placed indices"), contents: bytemuck::cast_slice(&p.indices), usage: wgpu::BufferUsages::INDEX }),
                        count: p.indices.len() as u32,
                        bind: self.bind_part(device, queue, p),
                        pipeline: usize::from(p.blend) * 2 + usize::from(p.double_sided),
                    })
                    .collect()
            })
            .collect();
        let instances = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("placed"),
            contents: bytemuck::cast_slice(&instances(field, &order, at)),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });
        self.fields.push(Uploaded { id: field.id, version: field.version, at: *at, order, instances, runs, models });
    }

    fn render_fields(&self, encoder: &mut wgpu::CommandEncoder, queue: &wgpu::Queue, view: &View, hidden: &[Class]) {
        let Some(target) = &self.target else { return };
        queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(&view.globals(target.size.map(|v| v as f32))));
        let resolve_view = target.resolve.create_view(&wgpu::TextureViewDescriptor::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("landscape"),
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
        // What can be seen through comes after what can't, and the water last of all.
        for (blended, water) in [(false, false), (true, false), (true, true)] {
            for u in &self.fields {
                pass.set_vertex_buffer(1, u.instances.slice(..));
                for run in u.runs.iter().filter(|r| !hidden.contains(&r.class) && (r.class == Class::Water) == water) {
                    for m in u.models[run.model].iter().filter(|m| (m.pipeline >= 2) == blended) {
                        pass.set_pipeline(&self.placed_pipelines[m.pipeline]);
                        pass.set_bind_group(1, &m.bind, &[]);
                        pass.set_vertex_buffer(0, m.vbuf.slice(..));
                        pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..m.count, 0, run.copies.clone());
                    }
                }
            }
        }
    }

    /// Only these fields stay on the GPU, and the textures they use.
    fn keep_fields(&mut self, fields: &[(Arc<Field>, Transform)]) {
        if self.fields.iter().all(|u| fields.iter().any(|(f, _)| f.id == u.id)) {
            return;
        }
        self.fields.retain(|u| fields.iter().any(|(f, _)| f.id == u.id));
        let used: std::collections::HashSet<usize> =
            fields.iter().flat_map(|(f, _)| &f.models).flat_map(|m| &m.parts).flat_map(|p| [&p.diffuse, &p.normal]).flatten().map(|t| Arc::as_ptr(t) as usize).collect();
        self.textures.retain(|(texture, _), _| used.contains(texture));
        self.uploaded = None;
    }
}

/// The paint callback: these fields, each where it stands.
pub struct PaintFields {
    pub fields: Vec<(Arc<Field>, Transform)>,
    pub view: View,
    pub hidden: Vec<Class>,
    pub size_px: [u32; 2],
}

impl CallbackTrait for PaintFields {
    fn prepare(&self, device: &wgpu::Device, queue: &wgpu::Queue, _: &ScreenDescriptor, encoder: &mut wgpu::CommandEncoder, resources: &mut egui_wgpu::CallbackResources) -> Vec<wgpu::CommandBuffer> {
        if let Some(res) = resources.get_mut::<GpuResources>() {
            res.keep_fields(&self.fields);
            for (field, at) in &self.fields {
                res.ensure_field(device, queue, field, at);
            }
            res.ensure_target(device, self.size_px);
            res.render_fields(encoder, queue, &self.view, &self.hidden);
        }
        Vec::new()
    }

    fn paint(&self, _: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &egui_wgpu::CallbackResources) {
        if let Some((res, target)) = resources.get::<GpuResources>().and_then(|r| Some((r, r.target.as_ref()?))) {
            pass.set_pipeline(&res.blit);
            pass.set_bind_group(0, &target.blit_bind, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

impl Offscreen {
    /// A landscape read back like [`Offscreen::image`].
    pub fn fields(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, fields: &[(Arc<Field>, Transform)], view: &View, hidden: &[Class], size: [u32; 2], background: [u8; 3]) -> (u32, u32, Vec<u8>) {
        self.res.keep_fields(fields);
        for (field, at) in fields {
            self.res.ensure_field(device, queue, field, at);
        }
        self.res.ensure_target(device, size);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("offscreen landscape") });
        self.res.render_fields(&mut encoder, queue, view, hidden);
        over(self.read_back(device, queue, encoder), background)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skyplug_core::nif::Mesh as NifMesh;

    fn square(half: f32) -> Arc<Scene> {
        let mesh = NifMesh { positions: vec![[-half, -half, 0.0], [half, -half, 0.0], [half, half, 0.0], [-half, half, 0.0]], triangles: vec![[0, 1, 2], [0, 2, 3]], ..NifMesh::default() };
        Arc::new(Scene::from_model(&Model::from_meshes(vec![(mesh, None)])))
    }

    fn at(t: [f32; 3], s: f32) -> Transform {
        Transform { t, s, ..Transform::IDENT }
    }

    #[test]
    fn a_ray_finds_the_nearest_copy_where_it_stands_and_at_its_size() {
        let thing = |t, s, class| Thing { model: 0, at: at(t, s), class, name: String::new(), key: None };
        let field = Field::new(vec![square(10.0)], vec![thing([0.0, 0.0, 0.0], 10.0, Class::Ground), thing([50.0, 0.0, 30.0], 2.0, Class::Solid), thing([50.0, 0.0, 60.0], 1.0, Class::Plant)]);
        let floor = |x, top| field.floor(x, 0.0, top).map(|t| (t.thing, t.point[2].round()));
        assert_eq!(floor(50.0, 500.0), Some((1, 30.0)), "nothing stands on a plant");
        assert_eq!(floor(69.0, 500.0), Some((1, 30.0)), "twice the size, so twice as wide");
        assert_eq!(floor(71.0, 500.0), Some((0, 0.0)));
        assert_eq!(floor(50.0, 20.0), Some((0, 0.0)), "from under the solid one");
        assert_eq!(floor(150.0, 500.0), None);
        let up = field.pick(&at([0.0, 0.0, 5.0], 1.0), [50.0, 0.0, 500.0], [0.0, 0.0, -1.0], |t| t.class == Class::Plant).unwrap();
        assert!((up.point[2] - 65.0).abs() < 1e-3, "the whole field moved up by 5: {up:?}");
    }

    #[test]
    fn a_slanted_ray_from_far_away_lands_on_the_ground_it_hits() {
        let field = Field::new(vec![square(2048.0)], vec![Thing { model: 0, at: at([-40960.0, -65536.0, 384.0], 1.0), class: Class::Ground, name: String::new(), key: None }]);
        let view = View { middle: [-41000.0, -65600.0, 384.0], radius: 6000.0, camera: Camera { azimuth: 341.0, elevation: 50.0, zoom: 7.0 }, trunks: false };
        for x in 0..20 {
            let (o, d) = view.ray([1900.0, 1300.0], [x as f32 * 95.0, 650.0]);
            let hit = field.pick(&Transform::IDENT, o, d, |_| true).unwrap();
            assert!((hit.point[2] - 384.0).abs() < 0.1, "{hit:?}");
        }
    }

    #[test]
    fn the_ray_at_a_projected_point_goes_through_it_and_a_drag_takes_the_ground_along() {
        let mut view = View { middle: [1000.0, -500.0, 40.0], radius: 800.0, camera: Camera { azimuth: 200.0, elevation: 50.0, zoom: 1.7 }, trunks: false };
        let size = [900.0, 600.0];
        let p = [1100.0, -420.0, 40.0];
        let on = view.project(size, p);
        let (o, d) = view.ray(size, on);
        let along = (0..3).map(|k| (p[k] - o[k]) * d[k]).sum::<f32>();
        assert!((0..3).all(|k| (o[k] + d[k] * along - p[k]).abs() < 0.05));
        let by = view.slide(size, [30.0, -45.0]);
        view.middle = [view.middle[0] + by[0], view.middle[1] + by[1], view.middle[2]];
        let after = view.project(size, p);
        assert!((after[0] - on[0] - 30.0).abs() < 0.1 && (after[1] - on[1] + 45.0).abs() < 0.1, "{on:?} to {after:?}");
    }
}
