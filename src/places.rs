//! The Places tab: a stretch of Skyrim as the load order has it, to put things down in (ADR-0067). It writes no plugin: what is saved is a
//! file in `arcanaeum-edits/places/`, for whatever builds one.
//!
//! What is put down is a *set*: pieces of the game or of mods that belong together, such as a ring of stones with a light and a book. Sets
//! are files too, in `arcanaeum-edits/places/sets/`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{self, Color32, FontId, Sense, Stroke, vec2};
use rayon::prelude::*;
use serde_json::{Value, json};
use skyplug_core::GamePaths;
use skyplug_core::armour::{AltTexture, FormKey, apply_alternate_textures};
use skyplug_core::assets::AssetResolver;
use skyplug_core::nif::{self, Alpha, Mesh, Transform};
use skyplug_core::render::{Camera, Model, Texture, TextureCache, TextureResult};
use skyplug_core::world::{self, Area, Base, CELL, Land, MapMarker, SIDE, STEP, World};

use crate::dropdown::Dropdown;
use crate::gpu::Scene;
use crate::gpu::field::{Class, Field, PaintFields, Thing, TRUNK, View, share_textures};

/// Cells on each side of the one looked at: 1 is nine cells, some 170 metres across.
const REACH: i32 = 1;
/// Textures are only this big: a whole landscape of them has to fit.
const TEXTURE: usize = 256;
/// Between two contour lines on the ground, in game units.
const CONTOUR: f32 = 64.0;
/// The view at zoom 1.
const RADIUS: f32 = 6000.0;
const ZOOM: std::ops::RangeInclusive<f32> = 0.6..=60.0;
/// A game unit in metres.
const METRE: f32 = 70.0;

// ------------------------------------------------------------------ what is put down

#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub base: FormKey,
    /// What it is for, to whoever builds the plugin.
    pub role: String,
    /// From the middle of the set, on the ground.
    pub at: Transform,
    /// What it is an extra of, such as a lantern and its light: those of one name come and go together, spot by spot.
    pub extra: Option<String>,
    /// Its height counts from the ground under itself and not from the middle, for what lies loose on a slope.
    pub on_ground: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Set {
    pub name: String,
    /// How much ground it takes up.
    pub radius: f32,
    /// How high it is.
    pub height: f32,
    pub pieces: Vec<Piece>,
}

fn key_text(key: &FormKey) -> String {
    format!("{}|{:06X}", key.plugin, key.id)
}

fn key_from(text: &str) -> Option<FormKey> {
    let (plugin, id) = text.rsplit_once('|')?;
    Some(FormKey { plugin: plugin.to_lowercase(), id: u32::from_str_radix(id, 16).ok()? & 0x00FF_FFFF })
}

fn three(v: &Value) -> Option<[f32; 3]> {
    let v = v.as_array().filter(|a| a.len() == 3)?;
    Some([v[0].as_f64()? as f32, v[1].as_f64()? as f32, v[2].as_f64()? as f32])
}

impl Set {
    pub fn from_json(v: &Value) -> Result<Set, String> {
        if v["format"] != "arcanaeum-set" {
            return Err("not an arcanaeum-set file".into());
        }
        let pieces = v["pieces"].as_array().ok_or("it has no pieces")?;
        let piece = |p: &Value| {
            Some(Piece {
                base: key_from(p["base"].as_str()?)?,
                role: p["role"].as_str().unwrap_or_default().to_string(),
                at: Transform { t: three(&p["position"])?, r: world::rotation(three(&p["turn"]).unwrap_or_default().map(f32::to_radians)), s: p["scale"].as_f64().unwrap_or(1.0) as f32 },
                extra: p["extra"].as_str().map(str::to_string),
                on_ground: p["on_ground"] == true,
            })
        };
        Ok(Set {
            name: v["name"].as_str().ok_or("it has no name")?.to_string(),
            radius: v["radius"].as_f64().unwrap_or(200.0) as f32,
            height: v["height"].as_f64().unwrap_or(250.0) as f32,
            pieces: pieces.iter().enumerate().map(|(i, p)| piece(p).ok_or_else(|| format!("piece {} needs a base (\"plugin|id\") and a position", i + 1))).collect::<Result<_, _>>()?,
        })
    }
}

impl Set {
    /// The extras it has, each once.
    fn extras(&self) -> Vec<String> {
        self.pieces.iter().filter_map(|p| p.extra.clone()).collect::<BTreeSet<_>>().into_iter().collect()
    }
}

/// Where a set stands.
#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    pub name: String,
    pub set: String,
    /// The middle, on the ground.
    pub at: [f32; 3],
    /// Clockwise from above, in degrees.
    pub turn: f32,
    /// Above the ground, or in it.
    pub raise: f32,
    /// The extras of the set that are wanted here.
    pub extras: BTreeSet<String>,
}

impl Spot {
    /// Every piece from the middle of the set, those on the ground lifted or lowered to it.
    fn settled(&self, set: &Set, field: Option<&Field>) -> Vec<Transform> {
        let at = self.transform();
        let settle = |p: &Piece| {
            let mut to = p.at;
            if let Some(field) = field.filter(|_| p.on_ground) {
                let [x, y, _] = at.then(&p.at).t;
                // No higher than a step over the middle, or it would lie on a branch or a roof.
                if let Some(land) = field.floor(x, y, self.at[2] + 80.0) {
                    to.t[2] += land.point[2] - at.t[2];
                }
            }
            to
        };
        set.pieces.iter().map(settle).collect()
    }

    fn has(&self, piece: &Piece) -> bool {
        piece.extra.as_ref().is_none_or(|e| self.extras.contains(e))
    }

    pub fn transform(&self) -> Transform {
        Transform { t: [self.at[0], self.at[1], self.at[2] + self.raise], r: world::rotation([0.0, 0.0, self.turn.to_radians()]), s: 1.0 }
    }

    /// The spot, and every piece as a plugin's `REFR` would have it: a position, turns in radians and a scale.
    fn to_json(&self, set: &Set, field: Option<&Field>) -> Value {
        let pieces: Vec<Value> = set
            .pieces
            .iter()
            .zip(self.settled(set, field))
            .filter(|(p, _)| self.has(p))
            .map(|(p, to)| {
                let at = self.transform().then(&to);
                let (x, y) = world::cell_of(at.t[0], at.t[1]);
                json!({ "role": p.role, "base": key_text(&p.base), "position": at.t, "rotation": world::turns(&at.r), "scale": at.s, "cell": [x, y] })
            })
            .collect();
        json!({ "format": "arcanaeum-place", "version": 1, "name": self.name, "set": self.set, "world": key_text(&world::tamriel()),
            "at": self.at, "turn": self.turn, "raise": self.raise, "extras": self.extras, "pieces": pieces })
    }

    fn from_json(v: &Value) -> Option<Spot> {
        (v["format"] == "arcanaeum-place").then_some(())?;
        let number = |k: &str| v[k].as_f64().unwrap_or_default() as f32;
        Some(Spot { name: v["name"].as_str()?.to_string(), set: v["set"].as_str()?.to_string(), at: three(&v["at"])?, turn: number("turn"), raise: number("raise"), extras: v["extras"].as_array().into_iter().flatten().filter_map(|e| Some(e.as_str()?.to_string())).collect() })
    }
}

pub fn folder(data_dir: &Path) -> PathBuf {
    crate::edits::dir(data_dir).join("places")
}

fn file_of(folder: &Path, name: &str) -> PathBuf {
    let name: String = name.trim().to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    folder.join(format!("{name}.json"))
}

/// The JSON files of a folder, by name.
fn files(folder: &Path) -> Vec<(PathBuf, Value)> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    paths.sort();
    let read = |p: &PathBuf| serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok();
    paths.into_iter().map(|p| {
        let v = read(&p).unwrap_or(Value::Null);
        (p, v)
    }).collect()
}

/// What a plugin that was built from these files has in the world, by the key in here: `built.json`, which whatever builds it writes. With it
/// a thing isn't there twice, once from the plugin and once from the files.
fn built(folder: &Path) -> HashMap<FormKey, Option<FormKey>> {
    let v: Value = std::fs::read_to_string(folder.join("built.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    let all = v["things"].as_object().filter(|_| v["format"] == "arcanaeum-built");
    all.into_iter().flatten().filter_map(|(k, v)| Some((key_from(k)?, v.as_str().and_then(key_from)))).collect()
}

/// Without what the files here have themselves; a copy of a moved thing gets the key of the thing.
fn without_built(area: &mut Area, built: &HashMap<FormKey, Option<FormKey>>) {
    area.things.retain_mut(|t| match built.get(&t.key) {
        None => true,
        Some(Some(key)) if key.plugin != ADDED => {
            t.key = key.clone();
            true
        }
        Some(_) => false,
    });
}

pub fn spots(folder: &Path) -> Vec<Spot> {
    files(folder).iter().filter_map(|(_, v)| Spot::from_json(v)).collect()
}

fn sets(folder: &Path) -> (Vec<Set>, Vec<String>) {
    let (mut good, mut bad) = (Vec::new(), Vec::new());
    for (path, v) in files(&folder.join("sets")) {
        match Set::from_json(&v) {
            Ok(s) => good.push(s),
            Err(e) => bad.push(format!("{}: {e}", path.display())),
        }
    }
    (good, bad)
}

// ------------------------------------------------------------------ building the landscape

fn ground(land: &Land) -> Scene {
    let at = |x: usize, y: usize| land.heights[y * SIDE + x];
    let last = SIDE - 1;
    let mut m = Mesh { normals: land.normals.clone(), ..Mesh::default() };
    for y in 0..SIDE {
        for x in 0..SIDE {
            m.positions.push([x as f32 * STEP, y as f32 * STEP, at(x, y)]);
            m.uvs.push([x as f32 / last as f32, y as f32 / last as f32]);
        }
    }
    for y in 0..last {
        for x in 0..last {
            let [a, b, c, d] = [y * SIDE + x, y * SIDE + x + 1, (y + 1) * SIDE + x + 1, (y + 1) * SIDE + x].map(|i| i as u16);
            m.triangles.extend(if (x + y) % 2 == 0 { [[a, b, c], [a, c, d]] } else { [[a, b, d], [b, c, d]] });
        }
    }
    // Plain earth with the shading painted on the land, and contour lines to see the slope by.
    const PIXELS: usize = 512;
    let between = |u: f32, get: &dyn Fn(usize, usize) -> f32, v: f32| {
        let (x, y) = ((u as usize).min(last - 1), (v as usize).min(last - 1));
        let (fx, fy) = (u - x as f32, v - y as f32);
        (get(x, y) * (1.0 - fx) + get(x + 1, y) * fx) * (1.0 - fy) + (get(x, y + 1) * (1.0 - fx) + get(x + 1, y + 1) * fx) * fy
    };
    let height = |x: f32, y: f32| between(x, &at, y);
    let mut pixels = Vec::with_capacity(PIXELS * PIXELS * 4);
    for py in 0..PIXELS {
        for px in 0..PIXELS {
            let [u, v] = [px, py].map(|p| (p as f32 + 0.5) / PIXELS as f32 * last as f32);
            let step = last as f32 / PIXELS as f32;
            let h = height(u, v);
            let crosses = |other: f32| (h / CONTOUR).floor() != (other / CONTOUR).floor();
            let line = if crosses(height((u + step).min(last as f32), v)) || crosses(height(u, (v + step).min(last as f32))) { 0.72 } else { 1.0 };
            for (k, earth) in [126.0, 124.0, 98.0].into_iter().enumerate() {
                let shade = if land.colors.is_empty() { 255.0 } else { between(u, &|x, y| f32::from(land.colors[y * SIDE + x][k]), v) };
                pixels.push((earth * line * (0.35 + 0.65 * shade / 255.0)) as u8);
            }
            pixels.push(255);
        }
    }
    Scene::from_model(&Model::from_meshes(vec![(m, Some(Texture { width: PIXELS, height: PIXELS, pixels }))]))
}

fn water() -> Scene {
    let m = Mesh {
        positions: vec![[0.0, 0.0, 0.0], [CELL, 0.0, 0.0], [CELL, CELL, 0.0], [0.0, CELL, 0.0]],
        uvs: vec![[0.5; 2]; 4],
        triangles: vec![[0, 1, 2], [0, 2, 3]],
        alpha: Some(Alpha { blend: true, test: false, threshold: 0 }),
        double_sided: true,
        ..Mesh::default()
    };
    Scene::from_model(&Model::from_meshes(vec![(m, Some(Texture::solid([70, 110, 135, 150])))]))
}

/// The ground and the water of an area.
fn bare(area: &Area) -> (Vec<Arc<Scene>>, Vec<Thing>) {
    let corner = |cell: &(i32, i32), z: f32| Transform { t: [cell.0 as f32 * CELL, cell.1 as f32 * CELL, z], ..Transform::IDENT };
    let cells: Vec<_> = area.land.iter().collect();
    let mut models: Vec<Arc<Scene>> = cells.par_iter().map(|(_, land)| Arc::new(ground(land))).collect();
    let mut things: Vec<Thing> = cells.iter().enumerate().map(|(model, (cell, _))| Thing { model, at: corner(cell, 0.0), class: Class::Ground, name: "the ground".into(), key: None }).collect();
    if !area.water.is_empty() {
        things.extend(area.water.iter().map(|(cell, z)| Thing { model: models.len(), at: corner(cell, *z), class: Class::Water, name: "water".into(), key: None }));
        models.push(Arc::new(water()));
    }
    (models, things)
}

/// Whether there is something to see of it, and what it counts as.
fn class_of(base: &Base) -> Option<Class> {
    let m = &base.model;
    // The game's effects are planes of mist and light that would hide what is behind them.
    // "Marker" in a name means nothing to see, except at these: their models are the thing itself (TanningRackMarker.nif).
    let station = &base.kind == b"FURN" && ["tanningrack", "smelter", "forgemarker", "skyforge", "oven"].iter().any(|n| m.contains(n));
    if base.marker || m.is_empty() || (m.contains("marker") && !station) || m.starts_with("meshes\\effects\\") || m.starts_with("meshes\\sky\\") {
        return None;
    }
    if m.starts_with("meshes\\water\\") {
        return Some(Class::Water);
    }
    let plant = matches!(&base.kind, b"TREE" | b"FLOR") || ["\\trees\\", "\\plants\\", "\\grass\\"].iter().any(|p| m.contains(p));
    Some(if plant { Class::Plant } else { Class::Solid })
}

fn name_of(base: &Base) -> String {
    if !base.editor_id.is_empty() { base.editor_id.clone() } else { base.model.rsplit('\\').next().unwrap_or_default().to_string() }
}

/// A model and the textures it has in place of its own.
type Look = (String, Vec<AltTexture>);

fn look_of(base: &Base) -> Look {
    (base.model.clone(), base.swaps.clone())
}

/// Each look once, in the order of the models' names, so that what shares textures is mostly read together.
fn looks<'a>(bases: impl Iterator<Item = &'a Base>) -> Vec<Look> {
    let mut all: Vec<Look> = bases.map(look_of).collect::<HashSet<_>>().into_iter().collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

fn load_model(resolver: &AssetResolver, (path, swaps): &Look, cache: &mut TextureCache) -> anyhow::Result<Option<Model>> {
    let Some(bytes) = resolver.read_asset(path)? else { return Ok(None) };
    let mut nif = nif::parse(&bytes)?;
    apply_alternate_textures(&mut nif, swaps);
    // Glows and beams have a shader that isn't a surface's. Drawn as one they would be balls and sheets.
    // So is the shimmer over a fire, which has a normal map for a picture.
    let shimmer = |m: &Mesh| m.textures.first().is_some_and(|t| t.to_lowercase().ends_with("_n.dds"));
    nif.meshes.retain(|m| m.shader_type.is_some() && !shimmer(m));
    Ok(Some(Model::load_cached(resolver, &nif, TEXTURE, true, cache)))
}

/// These models, those that can be read; `done` counts them as they come.
fn load_models(resolver: &AssetResolver, paths: &[Look], done: &AtomicUsize) -> HashMap<Look, Arc<Scene>> {
    let share = paths.len().div_ceil(rayon::current_num_threads().max(1)).max(1);
    let mut loaded: Vec<(Look, Scene)> = paths
        .par_chunks(share)
        .flat_map_iter(|some| {
            let mut cache = TextureCache::default();
            some.iter()
                .filter_map(|look| {
                    let path = &look.0;
                    let model = load_model(resolver, look, &mut cache);
                    done.fetch_add(1, Ordering::Relaxed);
                    if let Ok(Some(m)) = &model {
                        let lost = |r: &TextureResult| !matches!(r, TextureResult::Found { .. });
                        m.textures.iter().filter(|t| t.slot == 0 && lost(&t.result)).for_each(|t| tracing::warn!("{path}: {}: {:?}", t.path, t.result));
                    }
                    match model {
                        Ok(Some(m)) if m.mesh_count() > 0 => Some((look.clone(), Scene::from_model(&m))),
                        Ok(_) => None,
                        Err(e) => {
                            tracing::warn!("{path}: {e:#}");
                            None
                        }
                    }
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let (names, mut scenes): (Vec<Look>, Vec<Scene>) = loaded.drain(..).unzip();
    share_textures(&mut scenes);
    names.into_iter().zip(scenes.into_iter().map(Arc::new)).collect()
}

/// An area with everything on it.
fn furnished(area: &Area, resolver: &AssetResolver, done: &AtomicUsize, of: &AtomicUsize) -> Field {
    let (mut models, mut things) = bare(area);
    let shown: Vec<_> = area.things.iter().filter_map(|t| area.bases.get(&t.base).and_then(|b| Some((t, b, class_of(b)?)))).collect();
    let paths = looks(shown.iter().map(|(_, b, _)| *b));
    of.store(paths.len(), Ordering::Relaxed);
    let loaded = load_models(resolver, &paths, done);
    let mut numbers = HashMap::new();
    for (path, scene) in loaded {
        numbers.insert(path, models.len());
        models.push(scene);
    }
    things.extend(shown.into_iter().filter_map(|(t, b, class)| Some(Thing { model: *numbers.get(&look_of(b))?, at: t.at, class, name: name_of(b), key: Some(t.key.clone()) })));
    Field::new(models, things)
}

/// A set to draw, with the model and the name of each piece that has one.
pub struct Shown {
    pub set: Set,
    models: Vec<Option<(Arc<Scene>, String)>>,
}

/// The pieces of a set a spot has: what has a model, and where the rest is (a light, the point where someone arrives).
#[derive(Clone)]
struct Dressed {
    field: Arc<Field>,
    marks: Vec<(String, Transform)>,
}

impl Shown {
    fn dressed(&self, spot: &Spot, settled: &[Transform]) -> Dressed {
        let (mut models, mut things, mut marks) = (Vec::new(), Vec::new(), Vec::new());
        for ((p, at), model) in self.set.pieces.iter().zip(settled).zip(&self.models).filter(|((p, _), _)| spot.has(p)) {
            match model {
                Some((scene, name)) => {
                    things.push(Thing { model: models.len(), at: *at, class: Class::Solid, name: name.clone(), key: None });
                    models.push(scene.clone());
                }
                None => marks.push((p.role.clone(), *at)),
            }
        }
        Dressed { field: Arc::new(Field::new(models, things)), marks }
    }
}

fn show_set(set: Set, world: &World, resolver: &AssetResolver) -> Shown {
    let bases = world.bases(&set.pieces.iter().map(|p| p.base.clone()).collect());
    let model = |p: &Piece| bases.get(&p.base).filter(|b| class_of(b).is_some());
    let paths = looks(set.pieces.iter().filter_map(model));
    let loaded = load_models(resolver, &paths, &AtomicUsize::new(0));
    let models = set.pieces.iter().map(|p| model(p).and_then(|b| Some((loaded.get(&look_of(b))?.clone(), name_of(b))))).collect();
    Shown { set, models }
}

// ------------------------------------------------------------------ is it a good spot?

/// What the ground under a set is like.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Check {
    /// The lowest and the highest ground under it, from where it stands.
    pub low: f32,
    pub high: f32,
    /// Things that stand in it, and how many of each.
    pub in_the_way: BTreeMap<String, usize>,
    pub in_water: bool,
}

pub fn check(field: &Field, spot: &Spot, set: &Set) -> Check {
    let at = spot.transform().t;
    let points: Vec<[f32; 2]> = (0..17 * 17)
        .map(|i| [(i % 17) as f32 / 8.0 - 1.0, (i / 17) as f32 / 8.0 - 1.0])
        .filter(|p| p[0] * p[0] + p[1] * p[1] <= 1.01)
        .map(|p| [at[0] + p[0] * set.radius, at[1] + p[1] * set.radius])
        .collect();
    let mut out = Check { low: f32::MAX, high: f32::MIN, ..Check::default() };
    let mut there: HashSet<usize> = HashSet::new();
    for [x, y] in points {
        let from = [x, y, at[2] + set.height];
        if let Some(land) = field.pick(&Transform::IDENT, [x, y, at[2] + 4000.0], [0.0, 0.0, -1.0], |t| t.class == Class::Ground) {
            out.low = out.low.min(land.point[2] - at[2]);
            out.high = out.high.max(land.point[2] - at[2]);
        }
        // Whatever stands higher than a doorstep. Not plants: a branch overhead is no trouble.
        if let Some(t) = field.pick(&Transform::IDENT, from, [0.0, 0.0, -1.0], |t| matches!(t.class, Class::Solid | Class::Water)) {
            if t.point[2] > at[2] + 16.0 {
                there.insert(t.thing);
            }
        }
    }
    // Those by where they grow.
    let near = |t: &Thing| t.class == Class::Plant && (t.at.t[0] - at[0]).hypot(t.at.t[1] - at[1]) < set.radius && (t.at.t[2] - at[2]).abs() < set.height;
    there.extend(field.things.iter().enumerate().filter(|(_, t)| near(t)).map(|(i, _)| i));
    for i in there {
        match &field.things[i] {
            t if t.class == Class::Water => out.in_water = true,
            t => *out.in_the_way.entry(t.name.clone()).or_default() += 1,
        }
    }
    if out.low > out.high {
        (out.low, out.high) = (0.0, 0.0);
    }
    out
}

// ------------------------------------------------------------------ the worker

enum Ask {
    /// Read the load order (again) and the names on the map.
    Open(Box<GamePaths>),
    Area([f32; 2]),
    /// The models of things to add.
    Stock(HashSet<FormKey>),
}

enum Told {
    Map(Vec<MapMarker>),
    Sets(Vec<Shown>, Vec<String>),
    /// The ground first, then with everything on it.
    Area { field: Field, whole: bool },
    Stock(Stock),
    Catalogue(Vec<(FormKey, Base)>),
    Failed(String),
}

fn work(ctx: &egui::Context, asks: &Receiver<Ask>, tell: &Sender<Told>, done: &AtomicUsize, of: &AtomicUsize) {
    let mut open: Option<(World, AssetResolver)> = None;
    let mut saved = PathBuf::new();
    let say = |t: Told| {
        let _ = tell.send(t);
        ctx.request_repaint();
    };
    while let Ok(mut ask) = asks.recv() {
        // Only the last place asked for matters.
        while matches!(ask, Ask::Area(_)) {
            match asks.try_recv() {
                Ok(next) => ask = next,
                Err(_) => break,
            }
        }
        match ask {
            Ask::Open(paths) => match World::for_game(&paths).and_then(|w| Ok((w, AssetResolver::for_game(&paths)?))) {
                Ok((world, resolver)) => {
                    say(Told::Map(world.map_markers(&world::tamriel(), Some(&resolver))));
                    saved = folder(&paths.data_dir);
                    let (good, bad) = sets(&saved);
                    say(Told::Sets(good.into_iter().map(|s| show_set(s, &world, &resolver)).collect(), bad));
                    say(Told::Catalogue(world.catalogue()));
                    open = Some((world, resolver));
                }
                Err(e) => say(Told::Failed(format!("{e:#}"))),
            },
            Ask::Stock(wanted) => {
                let Some((world, resolver)) = &open else { continue };
                let mut found = stock(world, resolver, &wanted);
                // What isn't there any more is still told of, or it would be waited for.
                let mark = Arc::new(arrow());
                for key in wanted {
                    let name = format!("{} is gone", key_text(&key));
                    found.entry(key).or_insert_with(|| (mark.clone(), Class::Mark, name));
                }
                say(Told::Stock(found));
            }
            Ask::Area(at) => {
                let Some((world, resolver)) = &open else { continue };
                let mut area = world.area(&world::tamriel(), at, REACH);
                without_built(&mut area, &built(&saved));
                area.problems.iter().for_each(|p| tracing::warn!("{p}"));
                if area.land.is_empty() {
                    say(Told::Failed("There is no land there".into()));
                    continue;
                }
                let (models, things) = bare(&area);
                (done.store(0, Ordering::Relaxed), of.store(0, Ordering::Relaxed));
                say(Told::Area { field: Field::new(models, things), whole: false });
                say(Told::Area { field: furnished(&area, resolver, done, of), whole: true });
            }
        }
    }
}

// ------------------------------------------------------------------ the tab

// ------------------------------------------------------------------ things of the game, moved

/// Something a plugin puts in the world, put somewhere else.
#[derive(Debug, Clone, PartialEq)]
pub struct Moved {
    pub key: FormKey,
    pub name: String,
    /// Where it was when it was first moved.
    pub from: Transform,
    /// What it stands on now.
    pub at: [f32; 3],
    /// Its own middle over what it stood on before, kept wherever it goes.
    pub lift: f32,
    /// More than it was turned, clockwise from above, in degrees.
    pub turn: f32,
    pub raise: f32,
    /// For something that isn't in the game yet: what it is a copy of. Its key is a number under the plugin `+`.
    pub base: Option<FormKey>,
    /// Added things that came together, and move together.
    pub group: Option<String>,
}

/// The plugin in the keys of what has been added.
const ADDED: &str = "+";

impl Moved {
    pub fn transform(&self) -> Transform {
        let turn = Transform { r: world::rotation([0.0, 0.0, self.turn.to_radians()]), ..Transform::IDENT };
        Transform { t: [self.at[0], self.at[1], self.at[2] + self.lift + self.raise], r: turn.then(&self.from).r, s: self.from.s }
    }

    /// With its old and its new place as a plugin's `REFR` would have them.
    fn to_json(&self) -> Value {
        let to = self.transform();
        let place = |t: &Transform| {
            let (x, y) = world::cell_of(t.t[0], t.t[1]);
            json!({ "position": t.t, "rotation": world::turns(&t.r), "scale": t.s, "cell": [x, y] })
        };
        json!({ "thing": key_text(&self.key), "name": self.name, "from": place(&self.from), "to": place(&to),
            "at": self.at, "lift": self.lift, "turn": self.turn, "raise": self.raise, "base": self.base.as_ref().map(key_text), "group": self.group })
    }

    fn from_json(v: &Value) -> Option<Moved> {
        let number = |k: &str| v[k].as_f64().unwrap_or_default() as f32;
        let from = &v["from"];
        Some(Moved {
            key: key_from(v["thing"].as_str()?)?,
            name: v["name"].as_str()?.to_string(),
            from: Transform { t: three(&from["position"])?, r: world::rotation(three(&from["rotation"])?), s: from["scale"].as_f64()? as f32 },
            at: three(&v["at"])?,
            lift: number("lift"),
            turn: number("turn"),
            raise: number("raise"),
            base: v["base"].as_str().and_then(key_from),
            group: v["group"].as_str().map(str::to_string),
        })
    }
}

/// What added things are drawn with: a model, what it counts as, and a name.
type Stock = HashMap<FormKey, (Arc<Scene>, Class, String)>;

/// A flat arrow for what the game doesn't show: it points the way someone there faces.
fn arrow() -> Scene {
    let m = Mesh {
        positions: vec![[-9.0, -22.0, 2.0], [9.0, -22.0, 2.0], [9.0, 8.0, 2.0], [-9.0, 8.0, 2.0], [-22.0, 8.0, 2.0], [22.0, 8.0, 2.0], [0.0, 36.0, 2.0]],
        uvs: vec![[0.5; 2]; 7],
        triangles: vec![[0, 1, 2], [0, 2, 3], [4, 5, 6]],
        double_sided: true,
        ..Mesh::default()
    };
    Scene::from_model(&Model::from_meshes(vec![(m, Some(Texture::solid([90, 230, 200, 255])))]))
}

/// A small diamond for a light, which faces no way.
fn spark() -> Scene {
    let m = Mesh {
        positions: vec![[0.0, 0.0, 6.0], [6.0, 0.0, 0.0], [0.0, 6.0, 0.0], [-6.0, 0.0, 0.0], [0.0, -6.0, 0.0], [0.0, 0.0, -6.0]],
        uvs: vec![[0.5; 2]; 6],
        triangles: vec![[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 1], [5, 2, 1], [5, 3, 2], [5, 4, 3], [5, 1, 4]],
        double_sided: true,
        ..Mesh::default()
    };
    Scene::from_model(&Model::from_meshes(vec![(m, Some(Texture::solid([255, 220, 120, 255])))]))
}

fn stock(world: &World, resolver: &AssetResolver, wanted: &HashSet<FormKey>) -> Stock {
    let bases = world.bases(wanted);
    let loaded = load_models(resolver, &looks(bases.values().filter(|b| class_of(b).is_some())), &AtomicUsize::new(0));
    let (mark, light) = (Arc::new(arrow()), Arc::new(spark()));
    let one = |(key, b): (FormKey, Base)| {
        let seen = class_of(&b).and_then(|c| Some((loaded.get(&look_of(&b))?.clone(), c)));
        let (scene, class) = seen.unwrap_or_else(|| (if b.kind == *b"LIGH" { light.clone() } else { mark.clone() }, Class::Mark));
        (key, (scene, class, name_of(&b)))
    };
    bases.into_iter().map(one).collect()
}

/// A field with what has been added to it.
fn with_added(field: &Field, moved: &[Moved], stock: &Stock) -> Field {
    let (mut models, mut things) = (field.models.clone(), field.things.clone());
    let mut numbers: HashMap<&FormKey, usize> = HashMap::new();
    for m in moved {
        let Some((base, (scene, class, _))) = m.base.as_ref().and_then(|b| Some((b, stock.get(b)?))) else { continue };
        let model = *numbers.entry(base).or_insert_with(|| {
            models.push(scene.clone());
            models.len() - 1
        });
        things.push(Thing { model, at: m.transform(), class: *class, name: m.name.clone(), key: Some(m.key.clone()) });
    }
    Field::new(models, things)
}

/// Something to pick from a shelf: one thing, or some that belong together.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub name: String,
    pub about: String,
    pieces: Vec<ItemPiece>,
}

#[derive(Debug, Clone, PartialEq)]
struct ItemPiece {
    base: FormKey,
    name: String,
    /// From the middle, the height from the ground under it.
    at: [f32; 3],
    turn: f32,
    scale: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shelf {
    pub name: String,
    pub items: Vec<Item>,
}

impl Item {
    fn single(base: FormKey, name: &str) -> Item {
        Item { name: name.into(), about: String::new(), pieces: vec![ItemPiece { base, name: name.into(), at: [0.0; 3], turn: 0.0, scale: 1.0 }] }
    }

    fn from_json(v: &Value) -> Option<Item> {
        let name = v["name"].as_str()?;
        let piece = |p: &Value| {
            Some(ItemPiece {
                base: key_from(p["base"].as_str()?)?,
                name: p["name"].as_str().unwrap_or(name).to_string(),
                at: three(&p["position"]).unwrap_or_default(),
                turn: p["turn"].as_f64().unwrap_or(0.0) as f32,
                scale: p["scale"].as_f64().unwrap_or(1.0) as f32,
            })
        };
        let pieces = match v["pieces"].as_array() {
            Some(list) => list.iter().map(piece).collect::<Option<Vec<_>>>()?,
            None => vec![piece(v)?],
        };
        (!pieces.is_empty()).then(|| Item { name: name.to_string(), about: v["about"].as_str().unwrap_or_default().to_string(), pieces })
    }
}

/// The shelves of the Add tab: files in `shelves`, by file name.
fn shelves(folder: &Path) -> (Vec<Shelf>, Vec<String>) {
    let (mut good, mut bad) = (Vec::new(), Vec::new());
    for (path, v) in files(&folder.join("shelves")) {
        let items: Option<Vec<Item>> = v["items"].as_array().filter(|_| v["format"] == "arcanaeum-shelf").and_then(|l| l.iter().map(Item::from_json).collect());
        match (v["name"].as_str(), items) {
            (Some(name), Some(items)) => good.push(Shelf { name: name.to_string(), items }),
            _ => bad.push(format!("{}: not a shelf that can be read", path.display())),
        }
    }
    (good, bad)
}

/// One file for all of them, wherever they are. In a folder of its own, where no spot's name can be its.
fn moved_file(folder: &Path) -> PathBuf {
    folder.join("moved").join("things.json")
}

fn read_moved(folder: &Path) -> Result<Vec<Moved>, String> {
    let file = moved_file(folder);
    if !file.exists() {
        return Ok(Vec::new());
    }
    let said = |e: String| format!("{}: {e}", file.display());
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).map_err(|e| said(e.to_string()))?).map_err(|e| said(e.to_string()))?;
    let list = v["things"].as_array().filter(|_| v["format"] == "arcanaeum-moved").ok_or_else(|| said("not an arcanaeum-moved file".into()))?;
    list.iter().map(|m| Moved::from_json(m).ok_or_else(|| said("one of its things can't be read".into()))).collect()
}

/// A field with these things where they have been moved to.
fn with_moved(field: &Field, moved: &[Moved]) -> Field {
    field.rearranged(|t| moved.iter().find(|m| t.key.as_ref() == Some(&m.key)).map(Moved::transform))
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Trees {
    Whole,
    Trunks,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Loading {
    No,
    Map,
    Area,
}

pub struct Places {
    asks: Sender<Ask>,
    told: Receiver<Told>,
    done: Arc<AtomicUsize>,
    of: Arc<AtomicUsize>,
    opened: bool,
    loading: Loading,
    /// To look at once the map is read.
    then: Option<(String, [f32; 3])>,
    error: Option<String>,
    map: Vec<MapMarker>,
    sets: Vec<Shown>,
    folder: PathBuf,
    /// The place being looked at.
    place: Option<(String, [f32; 3])>,
    /// As the plugins have it.
    land: Option<Arc<Field>>,
    /// The same with what has been moved.
    field: Option<Arc<Field>>,
    moved: Vec<Moved>,
    saved_moved: Vec<Moved>,
    stock: Stock,
    /// The land with these added things, made again when there are others.
    furnished: Option<(Vec<FormKey>, Arc<Field>)>,
    shelves: Vec<Shelf>,
    catalogue: Vec<(FormKey, Base)>,
    search: String,
    adding: bool,
    /// Waiting for its models; where it goes, or else it goes with the pointer.
    wanted: Option<(Item, Option<[f32; 2]>)>,
    /// Whether what came together moves together.
    together: bool,
    /// The thing that is moved, turned and named in the panel; the set when there is none.
    chosen: Option<FormKey>,
    view: View,
    hidden: Vec<Class>,
    spot: Option<Spot>,
    /// As it is on disk.
    saved: Option<Spot>,
    /// Pixels from the pointer to the middle of the set being dragged.
    held: Option<egui::Vec2>,
    checked: Option<(Spot, Check)>,
    dressed: Option<(String, BTreeSet<String>, Vec<Transform>, Dressed)>,
    /// The set or the chosen thing goes with the pointer until the next click; how all was before, for Escape.
    carried: Option<(Option<Spot>, Vec<Moved>)>,
}

impl Places {
    pub fn start(ctx: &egui::Context) -> Places {
        let (asks, from_window) = channel();
        let (to_window, told) = channel();
        let (done, of) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (ctx, done2, of2) = (ctx.clone(), done.clone(), of.clone());
        std::thread::spawn(move || work(&ctx, &from_window, &to_window, &done2, &of2));
        Places {
            asks,
            told,
            done,
            of,
            opened: false,
            loading: Loading::No,
            then: None,
            error: None,
            map: Vec::new(),
            sets: Vec::new(),
            folder: PathBuf::new(),
            place: None,
            land: None,
            field: None,
            moved: Vec::new(),
            saved_moved: Vec::new(),
            stock: Stock::new(),
            furnished: None,
            shelves: Vec::new(),
            catalogue: Vec::new(),
            search: String::new(),
            adding: false,
            wanted: None,
            together: true,
            chosen: None,
            view: View { middle: [0.0; 3], radius: RADIUS, camera: Camera { azimuth: 200.0, elevation: 45.0, zoom: 1.5 }, trunks: true },
            hidden: Vec::new(),
            spot: None,
            saved: None,
            held: None,
            checked: None,
            dressed: None,
            carried: None,
        }
    }

    /// Another install is shown, or its load order changed: start over the next time the tab is.
    pub fn reset(&mut self) {
        self.opened = false;
        self.map.clear();
        (self.land, self.field, self.chosen) = (None, None, None);
        self.place = None;
    }

    pub fn busy(&self) -> bool {
        self.loading != Loading::No || self.wanted.is_some()
    }

    fn open(&mut self, paths: &GamePaths) {
        if !self.opened {
            self.opened = true;
            self.loading = Loading::Map;
            self.error = None;
            self.folder = folder(&paths.data_dir);
            match read_moved(&self.folder) {
                Ok(moved) => (self.moved, self.saved_moved) = (moved.clone(), moved),
                Err(e) => self.error = Some(e),
            }
            let (shelves, bad) = shelves(&self.folder);
            self.shelves = shelves;
            if !bad.is_empty() {
                self.error = Some(bad.join("\n"));
            }
            self.stock.clear();
            let _ = self.asks.send(Ask::Open(Box::new(paths.clone())));
            self.fetch(self.moved.iter().filter_map(|m| m.base.clone()).collect());
        }
    }

    fn hear(&mut self) {
        while let Ok(t) = self.told.try_recv() {
            match t {
                Told::Map(map) => {
                    self.map = map;
                    self.loading = Loading::No;
                    if let Some((name, at)) = self.then.take() {
                        self.go(name, at);
                    }
                }
                Told::Sets(sets, bad) => {
                    self.sets = sets;
                    self.dressed = None;
                    if !bad.is_empty() {
                        self.error = Some(bad.join("\n"));
                    }
                }
                Told::Catalogue(all) => self.catalogue = all,
                Told::Stock(found) => {
                    self.stock.extend(found);
                    self.furnished = None;
                    self.arrange();
                    self.place_wanted();
                }
                Told::Area { field, whole } => {
                    // The first time, the eye goes to the ground and not to the height the mark has.
                    if self.field.is_none() {
                        let [x, y, _] = self.view.middle;
                        if let Some(t) = field.floor(x, y, 1e5) {
                            self.view.middle[2] = t.point[2];
                        }
                    }
                    self.land = Some(Arc::new(field));
                    self.furnished = None;
                    self.arrange();
                    if whole {
                        self.loading = Loading::No;
                    }
                }
                Told::Failed(e) => {
                    self.error = Some(e);
                    self.loading = Loading::No;
                }
            }
        }
    }

    /// Look at a place.
    fn go(&mut self, name: String, at: [f32; 3]) {
        // What was put down somewhere else stays there: moved here it would be saved over itself.
        (self.spot, self.saved, self.held, self.carried) = (None, None, None, None);
        (self.land, self.field, self.chosen) = (None, None, None);
        self.view.middle = at;
        self.place = Some((name, at));
        self.loading = Loading::Area;
        self.error = None;
        let _ = self.asks.send(Ask::Area([at[0], at[1]]));
    }

    /// Everything where it has been moved to.
    fn arrange(&mut self) {
        self.checked = None;
        let Some(land) = &self.land else {
            self.field = None;
            return;
        };
        let added: Vec<FormKey> = self.moved.iter().filter(|m| m.base.is_some()).map(|m| m.key.clone()).collect();
        if self.furnished.as_ref().is_none_or(|(have, _)| *have != added) {
            let field = if added.is_empty() { land.clone() } else { Arc::new(with_added(land, &self.moved, &self.stock)) };
            self.furnished = Some((added, field));
        }
        let whole = self.furnished.as_ref().map(|(_, f)| f.clone()).unwrap_or_else(|| land.clone());
        self.field = Some(if self.moved.is_empty() { whole } else { Arc::new(with_moved(&whole, &self.moved)) });
    }

    fn thing(&self, key: &FormKey) -> Option<&Thing> {
        self.field.as_ref()?.things.iter().find(|t| t.key.as_ref() == Some(key))
    }

    /// The chosen thing as it was moved, or as it would be if it were moved to where it is.
    fn chosen_now(&self) -> Option<Moved> {
        let key = self.chosen.as_ref()?;
        if let Some(m) = self.moved.iter().find(|m| m.key == *key) {
            return Some(m.clone());
        }
        let t = self.thing(key)?;
        let [x, y, z] = t.at.t;
        // From a little above its middle, for what is sunk into the ground.
        let ground = self.ground(x, y, z + 50.0).unwrap_or(z);
        Some(Moved { key: key.clone(), name: t.name.clone(), from: t.at, at: [x, y, ground], lift: z - ground, turn: 0.0, raise: 0.0, base: None, group: None })
    }

    /// Ask for the models that aren't here yet.
    fn fetch(&self, keys: HashSet<FormKey>) -> bool {
        let missing: HashSet<FormKey> = keys.into_iter().filter(|k| !self.stock.contains_key(k)).collect();
        !missing.is_empty() && self.asks.send(Ask::Stock(missing)).is_ok()
    }

    fn add(&mut self, item: Item, at: Option<[f32; 2]>) {
        let waits = self.fetch(item.pieces.iter().map(|p| p.base.clone()).collect());
        self.wanted = Some((item, at));
        if !waits {
            self.place_wanted();
        }
    }

    fn place_wanted(&mut self) {
        if self.field.is_none() || self.wanted.as_ref().is_none_or(|(item, _)| item.pieces.iter().any(|p| !self.stock.contains_key(&p.base))) {
            return;
        }
        let Some((item, at)) = self.wanted.take() else { return };
        let before = (self.spot.clone(), self.moved.clone());
        let number = self.moved.iter().chain(&self.saved_moved).filter(|m| m.base.is_some()).map(|m| m.key.id).max().unwrap_or(0) + 1;
        let [x, y] = at.unwrap_or([self.view.middle[0], self.view.middle[1]]);
        (self.chosen, self.together) = (None, true);
        let top = self.view.middle[2] + 200.0;
        let middle = self.ground(x, y, if at.is_some() { 1e5 } else { top }).unwrap_or(self.view.middle[2]);
        let group = (item.pieces.len() > 1).then(|| format!("{} {number}", item.name));
        let first = FormKey { plugin: ADDED.into(), id: number };
        for (number, p) in (number..).zip(item.pieces) {
            let (px, py) = (x + p.at[0], y + p.at[1]);
            let ground = self.ground(px, py, middle + 80.0).unwrap_or(middle);
            let from = Transform { t: [px, py, p.at[2]], s: p.scale, ..Transform::IDENT };
            self.moved.push(Moved { key: FormKey { plugin: ADDED.into(), id: number }, name: p.name, from, at: [px, py, ground], lift: p.at[2], turn: p.turn.rem_euclid(360.0), raise: 0.0, base: Some(p.base), group: group.clone() });
        }
        self.arrange();
        self.chosen = Some(first);
        self.carried = at.is_none().then_some(before);
    }

    /// What moves when the chosen thing does.
    fn moving(&self) -> Vec<FormKey> {
        let Some(key) = &self.chosen else { return Vec::new() };
        let group = self.moved.iter().find(|m| m.key == *key).and_then(|m| m.group.as_ref()).filter(|_| self.together);
        match group {
            Some(g) => self.moved.iter().filter(|m| m.group.as_ref() == Some(g)).map(|m| m.key.clone()).collect(),
            None => vec![key.clone()],
        }
    }

    /// Move the chosen thing and what goes with it: each to another place on the ground there, and another turn.
    fn move_all(&mut self, to: impl Fn(&Moved) -> ([f32; 2], f32)) {
        let keys = self.moving();
        for i in 0..self.moved.len() {
            if !keys.contains(&self.moved[i].key) {
                continue;
            }
            let ([x, y], turn) = to(&self.moved[i]);
            let z = self.ground(x, y, self.moved[i].at[2] + 120.0).unwrap_or(self.moved[i].at[2]);
            (self.moved[i].at, self.moved[i].turn) = ([x, y, z], turn.rem_euclid(360.0));
        }
        self.arrange();
    }

    /// The ground or a solid thing there, other than what is being moved.
    fn ground(&self, x: f32, y: f32, top: f32) -> Option<f32> {
        let field = self.field.as_ref()?;
        let moving = self.moving();
        let on = |t: &Thing| matches!(t.class, Class::Ground | Class::Solid) && t.key.as_ref().is_none_or(|k| !moving.contains(k));
        field.pick(&Transform::IDENT, [x, y, top], [0.0, 0.0, -1.0], on).map(|t| t.point[2])
    }

    fn set_moved(&mut self, m: Moved) {
        match self.moved.iter_mut().find(|o| o.key == m.key) {
            Some(old) if *old == m => return,
            Some(old) => *old = m,
            None => self.moved.push(m),
        }
        self.arrange();
    }

    /// How far the chosen thing hangs over the floor (or is under it), more than where the game has it: there it may be sunk on purpose,
    /// as trees are.
    fn off_floor(&self) -> Option<f32> {
        let m = self.chosen_now()?;
        let (field, thing) = (self.field.as_ref()?, self.thing(&m.key)?);
        if thing.class == Class::Mark || (m.base.is_some() && m.from.t[2] != 0.0) {
            // How deep it belongs came with it.
            return Some(m.transform().t[2] - self.ground(m.at[0], m.at[1], m.transform().t[2] + 80.0)? - m.from.t[2]);
        }
        let sunk = if m.base.is_some() { 0.0 } else { field.gap(thing, &m.from).unwrap_or(0.0).min(0.0) };
        Some(field.gap(thing, &m.transform())? - sunk)
    }

    /// How far its feet are over the floor, the least, the middle and the most, now and where the game has it.
    fn feet(&self, m: &Moved) -> Value {
        let Some((field, thing)) = self.field.as_ref().zip(self.thing(&m.key)) else { return Value::Null };
        let of = |at: &Transform| {
            let g = field.gaps(thing, at);
            g.first().map(|low| json!([low, g[g.len() / 2], g[g.len() - 1], g.len()]))
        };
        json!({ "now": of(&m.transform()), "from": of(&m.from) })
    }

    /// Let the chosen thing or the set down onto the floor, or up onto it.
    fn to_floor(&mut self) -> Result<(), String> {
        let none = "there is no floor under it in what is loaded";
        if self.chosen.is_some() {
            let (m, off) = self.chosen_now().zip(self.off_floor()).ok_or(none)?;
            let [x, y, z] = m.transform().t;
            let to = z - off;
            let ground = self.ground(x, y, to + 50.0).ok_or(none)?;
            self.set_moved(Moved { at: [x, y, ground], lift: to - ground, raise: 0.0, ..m });
        } else {
            let [x, y, z] = self.spot.as_ref().ok_or("nothing is put down")?.transform().t;
            let ground = self.ground(x, y, z + 50.0).ok_or(none)?;
            if let Some(spot) = &mut self.spot {
                (spot.at[2], spot.raise) = (ground, 0.0);
            }
        }
        Ok(())
    }

    fn put_back(&mut self, key: &FormKey) {
        // What was added has nowhere to go back to: it goes, with what moves with it.
        let gone = if key.plugin == ADDED && self.chosen.as_ref() == Some(key) { self.moving() } else { vec![key.clone()] };
        self.moved.retain(|m| !gone.contains(&m.key));
        if key.plugin == ADDED {
            self.chosen = None;
        }
        self.arrange();
    }

    fn save_moved(&mut self) -> Result<PathBuf, String> {
        let file = moved_file(&self.folder);
        let v = json!({ "format": "arcanaeum-moved", "version": 1, "world": key_text(&world::tamriel()), "things": self.moved.iter().map(Moved::to_json).collect::<Vec<_>>() });
        let text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(self.folder.join("moved")).and_then(|()| std::fs::write(&file, text + "\n")).map_err(|e| format!("{}: {e}", file.display()))?;
        self.saved_moved = self.moved.clone();
        Ok(file)
    }

    /// What the chosen thing or else the set stands on.
    fn stands(&self) -> Option<[f32; 3]> {
        match &self.chosen {
            Some(_) => self.chosen_now().map(|m| m.at),
            None => self.spot.as_ref().map(|s| s.at),
        }
    }

    fn stand(&mut self, at: [f32; 3]) {
        if self.chosen.is_some() {
            if let Some(m) = self.chosen_now() {
                if self.moving().len() > 1 {
                    let by = [at[0] - m.at[0], at[1] - m.at[1]];
                    self.move_all(|o| ([o.at[0] + by[0], o.at[1] + by[1]], o.turn));
                } else {
                    self.set_moved(Moved { at, ..m });
                }
            }
        } else if let Some(spot) = &mut self.spot {
            spot.at = at;
        }
    }

    fn turn_by(&mut self, by: f32) {
        let keys = self.moving();
        if keys.len() > 1 {
            // Round the middle of them all.
            let all: Vec<[f32; 3]> = self.moved.iter().filter(|m| keys.contains(&m.key)).map(|m| m.at).collect();
            let [cx, cy] = [0, 1].map(|k| all.iter().map(|p| p[k]).sum::<f32>() / all.len() as f32);
            let round = Transform { r: world::rotation([0.0, 0.0, by.to_radians()]), ..Transform::IDENT };
            self.move_all(|m| {
                let p = round.point([m.at[0] - cx, m.at[1] - cy, 0.0]);
                ([cx + p[0], cy + p[1]], m.turn + by)
            });
        } else if self.chosen.is_some() {
            if let Some(m) = self.chosen_now() {
                self.set_moved(Moved { turn: (m.turn + by).rem_euclid(360.0), ..m });
            }
        } else if let Some(spot) = &mut self.spot {
            spot.turn = (spot.turn + by).rem_euclid(360.0);
        }
    }

    fn carry(&mut self) {
        self.carried = if self.carried.is_some() { None } else { Some((self.spot.clone(), self.moved.clone())) };
    }

    fn set_of(&self, spot: &Spot) -> Option<&Shown> {
        self.sets.iter().find(|s| s.set.name == spot.set)
    }

    /// The set as the spot has it, made again when it has other pieces or other ground under them.
    fn dress(&mut self) -> Option<Dressed> {
        let spot = self.spot.as_ref()?;
        let set = self.set_of(spot)?;
        let settled = spot.settled(&set.set, self.field.as_deref());
        if self.dressed.as_ref().is_none_or(|(name, extras, at, _)| *name != spot.set || *extras != spot.extras || *at != settled) {
            let made = set.dressed(spot, &settled);
            self.dressed = Some((spot.set.clone(), spot.extras.clone(), settled, made));
        }
        self.dressed.as_ref().map(|(.., d)| d.clone())
    }

    /// Put the set down on whatever is highest there below `top`; a new one if there is none yet.
    fn put(&mut self, x: f32, y: f32, top: f32) -> Result<(), String> {
        let z = self.field.as_ref().and_then(|f| f.floor(x, y, top)).ok_or("there is no ground there in what is loaded")?.point[2];
        match &mut self.spot {
            Some(spot) => spot.at = [x, y, z],
            None => {
                let set = &self.sets.first().ok_or_else(|| format!("there is no set to put down: they are files in {}", self.folder.join("sets").display()))?.set;
                let (set, extras) = (set.name.clone(), set.extras().into_iter().collect());
                let place = self.place.as_ref().map_or("somewhere", |(n, _)| n);
                self.spot = Some(Spot { name: format!("{set}, {place}"), set, at: [x, y, z], turn: 0.0, raise: 0.0, extras });
            }
        }
        Ok(())
    }

    fn save(&mut self) -> Result<PathBuf, String> {
        let spot = self.spot.clone().ok_or("nothing is put down")?;
        if spot.name.trim().is_empty() {
            return Err("it needs a name".into());
        }
        if self.field.is_none() {
            return Err("the ground there isn't loaded yet".into());
        }
        let set = self.set_of(&spot).ok_or_else(|| format!("its set {:?} is gone", spot.set))?;
        let file = file_of(&self.folder, &spot.name);
        if file.exists() && self.saved.as_ref().is_none_or(|s| file_of(&self.folder, &s.name) != file) {
            return Err(format!("There is one called {:?} already: give this another name", spot.name));
        }
        let text = serde_json::to_string_pretty(&spot.to_json(&set.set, self.field.as_deref())).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&self.folder).and_then(|()| std::fs::write(&file, text + "\n")).map_err(|e| format!("{}: {e}", file.display()))?;
        self.saved = Some(spot);
        Ok(file)
    }

    /// Bring a saved one back, and look at it.
    fn load(&mut self, spot: Spot) {
        let loaded = self.field.is_some() && self.place.as_ref().is_some_and(|(_, at)| world::cell_of(at[0], at[1]) == world::cell_of(spot.at[0], spot.at[1]));
        self.view.camera.zoom = self.view.camera.zoom.max(8.0);
        if !loaded {
            self.go(spot.name.clone(), spot.at);
        }
        self.view.middle = spot.at;
        (self.spot, self.saved, self.carried) = (Some(spot.clone()), Some(spot), None);
        self.chosen = None;
    }

    /// What the spot is like, worked out again when it has moved.
    fn check_now(&mut self) -> Option<Check> {
        let (spot, field) = (self.spot.clone()?, self.field.clone()?);
        if self.held.is_some() || self.carried.is_some() {
            return None;
        }
        if self.checked.as_ref().is_none_or(|(s, _)| *s != spot) {
            let set = self.set_of(&spot)?.set.clone();
            self.checked = Some((spot.clone(), check(&field, &spot, &set)));
        }
        self.checked.as_ref().map(|(_, c)| c.clone())
    }

    // ---------------------------------------------------------------- the control socket (ADR-0033)

    pub fn describe(&self) -> Value {
        json!({
            "loading": if self.wanted.is_some() { "models".to_string() } else { format!("{:?}", self.loading).to_lowercase() },
            "shelves": self.shelves.iter().map(|s| json!({ "name": s.name, "items": s.items.iter().map(|i| i.name.clone()).collect::<Vec<_>>() })).collect::<Vec<_>>(),
            "error": self.error,
            "place": self.place.as_ref().map(|(n, at)| json!({ "name": n, "at": at })),
            "things": self.field.as_ref().map(|f| f.things.len()),
            "sets": self.sets.iter().map(|s| s.set.name.clone()).collect::<Vec<_>>(),
            "saved": spots(&self.folder).into_iter().map(|s| s.name).collect::<Vec<_>>(),
            "view": { "middle": self.view.middle, "azimuth": self.view.camera.azimuth, "elevation": self.view.camera.elevation, "zoom": self.view.camera.zoom },
            "spot": self.spot.as_ref().map(|s| json!({ "name": s.name, "set": s.set, "at": s.at, "turn": s.turn, "raise": s.raise, "extras": s.extras, "is_saved": self.saved.as_ref() == Some(s) })),
            "chosen": self.chosen_now().map(|m| { let mut v = m.to_json(); v["off_floor"] = json!(self.off_floor()); v["feet"] = self.feet(&m); v["is_moved"] = json!(self.moved.iter().any(|o| o.key == m.key)); v }),
            "moved": self.moved.iter().map(|m| json!({ "thing": key_text(&m.key), "name": m.name, "group": m.group, "at": m.transform().t, "is_saved": self.saved_moved.contains(m) })).collect::<Vec<_>>(),
            "check": self.checked.as_ref().filter(|(s, _)| Some(s) == self.spot.as_ref()).map(|(_, c)| json!({ "low": c.low, "high": c.high, "in_the_way": c.in_the_way, "in_water": c.in_water })),
        })
    }

    pub fn remote(&mut self, args: &Value, paths: &GamePaths) -> Result<Value, String> {
        self.open(paths);
        self.hear();
        let number = |k: &str| args[k].as_f64().map(|v| v as f32);
        if let Some(text) = args["open"].as_str() {
            if self.map.is_empty() {
                return Err("the map isn't read yet: ask again when `state` says it isn't loading".into());
            }
            let want = text.to_lowercase();
            let mark = self.map.iter().find(|m| m.name.to_lowercase() == want).or_else(|| self.map.iter().find(|m| m.name.to_lowercase().contains(&want)));
            let mark = mark.cloned().ok_or_else(|| format!("nothing on the map is called {text:?}"))?;
            self.go(mark.name, mark.at);
        }
        if let Some(name) = args["load"].as_str() {
            let spot = spots(&self.folder).into_iter().find(|s| s.name.eq_ignore_ascii_case(name)).ok_or_else(|| format!("nothing saved is called {name:?}"))?;
            self.load(spot);
        }
        if let Some(name) = args["set"].as_str() {
            let name = self.sets.iter().find(|s| s.set.name.eq_ignore_ascii_case(name)).map(|s| s.set.name.clone()).ok_or_else(|| format!("no set is called {name:?}"))?;
            self.spot.as_mut().ok_or("nothing is put down")?.set = name;
        }
        if let Some(want) = args["thing"].as_str() {
            self.chosen = if want.is_empty() || want == "none" { None } else { Some(self.find(want)?) };
        }
        if let Some(on) = args["together"].as_bool() {
            self.together = on;
        }
        if let Some(text) = args["search"].as_str() {
            (self.adding, self.search) = (true, text.to_string());
        }
        if let Some(want) = args["add"].as_str() {
            let (Some(x), Some(y)) = (number("x"), number("y")) else { return Err("add needs x and y".into()) };
            let shelved = self.shelves.iter().flat_map(|s| &s.items).find(|i| i.name.eq_ignore_ascii_case(want)).cloned();
            let known = || self.catalogue.iter().find(|(k, b)| Some(k) == key_from(want).as_ref() || b.editor_id.eq_ignore_ascii_case(want)).map(|(k, b)| Item::single(k.clone(), &name_of(b)));
            let item = shelved.or_else(known).ok_or_else(|| format!("nothing on the shelves or in the load order is called {want:?}"))?;
            self.add(item, Some([x, y]));
            return Ok(json!({ "ok": true, "places": self.describe() }));
        }
        if args["back"] == true {
            let key = self.chosen.clone().ok_or("no thing is chosen")?;
            self.put_back(&key);
        }
        if let (Some(x), Some(y)) = (number("x"), number("y")) {
            let top = number("top").unwrap_or(1e5);
            if self.chosen.is_some() {
                let z = self.ground(x, y, top).ok_or("there is no ground there in what is loaded")?;
                self.stand([x, y, z]);
            } else {
                self.put(x, y, top)?;
            }
        }
        for (k, v) in [("turn", number("turn")), ("raise", number("raise"))] {
            if let Some(v) = v {
                if let Some(mut m) = self.chosen_now() {
                    if k == "turn" {
                        self.turn_by(v - m.turn);
                    } else {
                        m.raise = v;
                        self.set_moved(m);
                    }
                    continue;
                }
                let spot = self.spot.as_mut().ok_or("nothing is put down")?;
                if k == "turn" { spot.turn = v.rem_euclid(360.0) } else { spot.raise = v }
            }
        }
        if let Some(list) = args["extras"].as_str() {
            let have = self.spot.as_ref().and_then(|s| self.set_of(s)).ok_or("nothing is put down")?.set.extras();
            let find = |n: &str| have.iter().find(|h| h.eq_ignore_ascii_case(n)).cloned().ok_or_else(|| format!("the set has no extra called {n:?}, only {have:?}"));
            let want = list.split(',').map(str::trim).filter(|n| !n.is_empty() && *n != "none").map(find).collect::<Result<_, _>>()?;
            self.spot.as_mut().ok_or("nothing is put down")?.extras = want;
        }
        if args["floor"] == true {
            self.to_floor()?;
        }
        if let Some(name) = args["name"].as_str() {
            self.spot.as_mut().ok_or("nothing is put down")?.name = name.to_string();
        }
        if args["look"] == true {
            self.view.middle = self.stands().ok_or("nothing is put down")?;
        }
        if let (Some(x), Some(y)) = (number("look_x"), number("look_y")) {
            let z = self.field.as_ref().and_then(|f| f.floor(x, y, 1e5)).map_or(self.view.middle[2], |t| t.point[2]);
            self.view.middle = [x, y, z];
        }
        let c = &mut self.view.camera;
        c.azimuth = number("azimuth").unwrap_or(c.azimuth).rem_euclid(360.0);
        c.elevation = number("elevation").unwrap_or(c.elevation).clamp(2.0, 90.0);
        c.zoom = number("zoom").unwrap_or(c.zoom).clamp(*ZOOM.start(), *ZOOM.end());
        match args["trees"].as_str() {
            None => {}
            Some("whole") => self.show_trees(Trees::Whole),
            Some("trunks") => self.show_trees(Trees::Trunks),
            Some("none") => self.show_trees(Trees::None),
            Some(other) => return Err(format!("trees is whole, trunks or none, not {other:?}")),
        }
        if let Some(on) = args["water"].as_bool() {
            self.show_class(Class::Water, on);
        }
        self.check_now();
        let mut out = json!({ "ok": true });
        if args["save"] == true {
            out["file"] = json!(if self.chosen.is_some() { self.save_moved()? } else { self.save()? });
        }
        out["places"] = self.describe();
        Ok(out)
    }

    /// A thing by its record, or the nearest one to the middle of the view with that name.
    fn find(&self, want: &str) -> Result<FormKey, String> {
        let field = self.field.as_ref().ok_or("no place is loaded")?;
        let key = key_from(want);
        let far = |t: &Thing| (t.at.t[0] - self.view.middle[0]).hypot(t.at.t[1] - self.view.middle[1]);
        let found = field.things.iter().filter(|t| t.key.is_some() && (t.key == key || t.name.to_lowercase().contains(&want.to_lowercase()))).min_by(|a, b| far(a).total_cmp(&far(b)));
        found.and_then(|t| t.key.clone()).ok_or_else(|| format!("nothing here is called {want:?}"))
    }

    fn trees(&self) -> Trees {
        match (self.hidden.contains(&Class::Plant), self.view.trunks) {
            (true, _) => Trees::None,
            (_, true) => Trees::Trunks,
            _ => Trees::Whole,
        }
    }

    fn show_trees(&mut self, how: Trees) {
        self.show_class(Class::Plant, how != Trees::None);
        self.view.trunks = how == Trees::Trunks;
    }

    fn show_class(&mut self, class: Class, on: bool) {
        self.hidden.retain(|c| *c != class);
        if !on {
            self.hidden.push(class);
        }
    }

    // ---------------------------------------------------------------- the window

    pub fn ui(&mut self, ui: &mut egui::Ui, paths: &GamePaths) {
        self.open(paths);
        self.hear();
        if self.busy() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        egui::Panel::right("places").default_size(290.0).resizable(true).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.panel(ui));
        });
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.picture(ui));
    }

    fn panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.strong("Place");
        let now = self.place.as_ref().map_or("Pick one…".to_string(), |(n, _)| n.clone());
        let map = &self.map;
        let chosen = Dropdown::new("places map", now).hint("Search the map").width(ui.available_width() - 8.0).show(ui, None, || map.iter().map(|m| format!("{}  ·  {}", m.name, m.plugin).into()).collect());
        if let Some(m) = chosen.map(|i| self.map[i].clone()) {
            self.go(m.name, m.at);
        }
        ui.horizontal(|ui| {
            ui.label("Trees");
            let now = self.trees();
            for (label, how, hint) in [("Whole", Trees::Whole, "As the game has them"), ("Trunks", Trees::Trunks, "Only the foot of trees and bushes: where they stand, without the crowns in the way"), ("None", Trees::None, "")] {
                if ui.selectable_label(now == how, label).on_hover_text(hint).clicked() {
                    self.show_trees(how);
                }
            }
            let mut water = !self.hidden.contains(&Class::Water);
            if ui.checkbox(&mut water, "Water").changed() {
                self.show_class(Class::Water, water);
            }
        });
        match self.loading {
            Loading::No => {}
            Loading::Map => {
                ui.weak("Reading the map…");
            }
            Loading::Area => {
                let (done, of) = (self.done.load(Ordering::Relaxed), self.of.load(Ordering::Relaxed));
                ui.weak(if of == 0 || self.field.is_none() { "Reading the land…".to_string() } else { format!("Loading models: {done} of {of}") });
            }
        }
        if let Some(e) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        ui.separator();

        let saved = spots(&self.folder);
        if !saved.is_empty() {
            ui.strong("Saved");
            let on = self.spot.as_ref().map(|s| s.name.clone());
            let chosen = saved.iter().find(|s| ui.selectable_label(on.as_ref() == Some(&s.name), &s.name).clicked()).cloned();
            if let Some(s) = chosen {
                self.load(s);
            }
            ui.separator();
        }

        ui.horizontal(|ui| {
            for (label, on) in [("Arrange", false), ("Add", true)] {
                if ui.selectable_label(self.adding == on, label).clicked() {
                    self.adding = on;
                    if on {
                        // They are files that may have been written since.
                        let (shelves, bad) = shelves(&self.folder);
                        self.shelves = shelves;
                        self.error = (!bad.is_empty()).then(|| bad.join("\n"));
                    }
                }
            }
        });
        ui.separator();
        if self.adding {
            self.shelf_panel(ui);
            return;
        }
        self.things_panel(ui);

        let Some(mut spot) = self.spot.clone() else {
            ui.weak(if self.field.is_some() { "Double-click the ground to put a ring down. Click a thing to move it." } else { "Pick a place first." });
            return;
        };
        ui.strong("Put down");
        ui.add(egui::TextEdit::singleline(&mut spot.name).desired_width(f32::INFINITY).hint_text("Name"));
        if self.sets.len() > 1 {
            let on = self.sets.iter().position(|s| s.set.name == spot.set);
            let sets = &self.sets;
            if let Some(i) = Dropdown::new("places set", spot.set.clone()).show(ui, on, || sets.iter().map(|s| s.set.name.clone().into()).collect()) {
                spot.set = self.sets[i].set.name.clone();
            }
        }
        egui::Grid::new("places numbers").num_columns(2).show(ui, |ui| {
            ui.label("Turn");
            ui.add(egui::Slider::new(&mut spot.turn, 0.0..=360.0).suffix("°").fixed_decimals(0));
            ui.end_row();
            ui.label("Height");
            ui.add(egui::Slider::new(&mut spot.raise, -120.0..=120.0).fixed_decimals(0)).on_hover_text("Above the ground, or sunk into it, in game units (70 to a metre)");
            ui.end_row();
        });
        let extras = self.set_of(&spot).map(|s| s.set.extras()).unwrap_or_default();
        if !extras.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label("With");
                for e in extras {
                    let mut on = spot.extras.contains(&e);
                    if ui.checkbox(&mut on, &e).changed() {
                        if on { spot.extras.insert(e) } else { spot.extras.remove(&e) };
                    }
                }
            });
        }
        self.spot = Some(spot);
        ui.add_space(4.0);
        if let Some(c) = self.check_now() {
            let metres = (c.high - c.low) / METRE;
            let (text, fine) = match metres {
                m if m < 0.4 => ("Level ground".to_string(), true),
                m if m < 1.0 => (format!("Slopes a little: {m:.1} m across it"), true),
                m => (format!("Steep: {m:.1} m between its low and high side"), false),
            };
            let warn = ui.visuals().warn_fg_color;
            let say = |ui: &mut egui::Ui, text: String, fine: bool| if fine { ui.label(text) } else { ui.colored_label(warn, text) };
            say(ui, text, fine);
            if c.in_water {
                say(ui, "In the water".into(), false);
            }
            if !c.in_the_way.is_empty() {
                let list: Vec<String> = c.in_the_way.iter().map(|(n, k)| if *k > 1 { format!("{n} ×{k}") } else { n.clone() }).collect();
                say(ui, format!("In the way: {}", list.join(", ")), false);
            }
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if ui.add(egui::Button::new("Move").selected(self.carried.is_some() && self.chosen.is_none())).on_hover_text("It goes with the mouse until you click. Escape puts it back").clicked() {
                self.chosen = None;
                self.carry();
            }
            if ui.button("To Floor").on_hover_text("Stand it on the ground, at height 0").clicked() {
                (self.chosen, self.carried) = (None, None);
                self.error = self.to_floor().err();
            }
            if ui.button("Look at It").clicked() {
                self.view.middle = self.spot.as_ref().map_or(self.view.middle, |s| s.at);
                self.view.camera.zoom = self.view.camera.zoom.max(10.0);
            }
            let changed = self.spot != self.saved;
            if ui.add_enabled(changed, egui::Button::new("Save")).clicked() {
                self.error = self.save().err();
            }
            let old = self.saved.clone().filter(|_| changed);
            if ui.add_enabled(old.is_some(), egui::Button::new("Undo")).on_hover_text("Back to how it was saved").clicked() {
                (self.spot, self.carried) = (old, None);
            }
            if ui.button("Clear").on_hover_text("Take it off the picture; what is saved stays saved").clicked() {
                (self.spot, self.saved, self.carried) = (None, None, None);
            }
        });
    }

    /// The chosen thing, and what else has been moved.
    fn things_panel(&mut self, ui: &mut egui::Ui) {
        let was = self.chosen_now();
        if let Some(mut m) = was.clone() {
            ui.strong(&m.name).on_hover_text(key_text(&m.key));
            egui::Grid::new("places thing numbers").num_columns(2).show(ui, |ui| {
                ui.label("Turn");
                ui.add(egui::Slider::new(&mut m.turn, 0.0..=360.0).suffix("°").fixed_decimals(0));
                ui.end_row();
                ui.label("Height");
                ui.add(egui::Slider::new(&mut m.raise, -120.0..=120.0).fixed_decimals(0));
                ui.end_row();
            });
            if let Some(w) = was.as_ref().filter(|w| **w != m) {
                if w.turn != m.turn {
                    self.turn_by(m.turn - w.turn);
                } else {
                    self.set_moved(m.clone());
                }
            }
            if let Some(g) = &m.group {
                ui.checkbox(&mut self.together, "Move All Together").on_hover_text(g);
            }
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new("Move").selected(self.carried.is_some())).on_hover_text("It goes with the mouse until you click. Escape puts it back").clicked() {
                    self.carry();
                }
                if ui.button("To Floor").on_hover_text("Stand it on what is under it, as deep as the game had it").clicked() {
                    self.carried = None;
                    self.error = self.to_floor().err();
                }
                let (label, hint) = if m.base.is_some() { ("Remove", "Take it away, with what moves with it") } else { ("Put Back", "Where the game has it") };
                if ui.add_enabled(self.moved.iter().any(|o| o.key == m.key), egui::Button::new(label)).on_hover_text(hint).clicked() {
                    self.carried = None;
                    self.put_back(&m.key);
                }
                if ui.button("Done").on_hover_text("Choose nothing; it stays where it is").clicked() {
                    (self.chosen, self.carried) = (None, None);
                }
            });
            ui.separator();
        }
        if self.moved.is_empty() && self.saved_moved.is_empty() {
            return;
        }
        let mut picked = None;
        for (title, added) in [("Moved", false), ("Added", true)] {
            // Of what came together only the first has a line.
            let mut seen = HashSet::new();
            let list: Vec<&Moved> = self.moved.iter().filter(|m| m.base.is_some() == added && m.group.as_ref().is_none_or(|g| seen.insert(g.clone()))).collect();
            if list.is_empty() {
                continue;
            }
            ui.strong(title);
            for m in list {
                let on = self.chosen.as_ref() == Some(&m.key) || (m.group.is_some() && self.chosen_now().is_some_and(|c| c.group == m.group));
                if ui.selectable_label(on, m.group.as_ref().unwrap_or(&m.name)).on_hover_text(key_text(m.base.as_ref().unwrap_or(&m.key))).clicked() {
                    picked = Some(m.clone());
                }
            }
        }
        if let Some(m) = picked {
            if self.thing(&m.key).is_none() {
                self.go(m.name.clone(), m.at);
            }
            self.view.middle = m.at;
            (self.chosen, self.carried) = (Some(m.key), None);
        }
        let changed = self.moved != self.saved_moved;
        ui.horizontal(|ui| {
            if ui.add_enabled(changed, egui::Button::new("Save These")).clicked() {
                self.error = self.save_moved().err();
            }
            if ui.add_enabled(changed, egui::Button::new("Undo")).on_hover_text("Back to how they were saved").clicked() {
                self.moved = self.saved_moved.clone();
                self.carried = None;
                self.arrange();
            }
        });
        ui.separator();
    }

    /// What can be added: the shelves, and with something in the search field everything the load order has.
    fn shelf_panel(&mut self, ui: &mut egui::Ui) {
        if self.field.is_none() {
            ui.weak("Pick a place first.");
            return;
        }
        ui.add(egui::TextEdit::singleline(&mut self.search).desired_width(f32::INFINITY).hint_text("Search everything in the load order"));
        ui.add_space(4.0);
        if self.wanted.is_some() {
            ui.weak("Loading its models…");
        }
        let words: Vec<String> = self.search.to_lowercase().split_whitespace().map(str::to_string).collect();
        let has = |text: &str| { let t = text.to_lowercase(); words.iter().all(|w| t.contains(w)) };
        let mut picked = None;
        let line = |ui: &mut egui::Ui, name: &str, about: &str| ui.selectable_label(false, name).on_hover_text(about).clicked();
        for shelf in &self.shelves {
            let items: Vec<&Item> = shelf.items.iter().filter(|i| has(&i.name)).collect();
            if items.is_empty() {
                continue;
            }
            egui::CollapsingHeader::new(&shelf.name).default_open(true).show(ui, |ui| {
                for i in items {
                    if line(ui, &i.name, if i.about.is_empty() { "Click it, then click where it goes" } else { &i.about }) {
                        picked = Some(i.clone());
                    }
                }
            });
        }
        if !words.is_empty() {
            const MOST: usize = 60;
            let found: Vec<&(FormKey, Base)> = self.catalogue.iter().filter(|(k, b)| has(&format!("{} {} {}", b.editor_id, b.model, k.plugin))).take(MOST + 1).collect();
            ui.add_space(4.0);
            ui.strong("Everything");
            for (k, b) in found.iter().take(MOST) {
                if line(ui, &b.editor_id, &format!("{}\n{}", key_text(k), b.model)) {
                    picked = Some(Item::single(k.clone(), &name_of(b)));
                }
            }
            if found.is_empty() {
                ui.weak("Nothing is called that.");
            } else if found.len() > MOST {
                ui.weak("There is more: type another word.");
            }
        }
        if let Some(item) = picked {
            self.carried = None;
            self.add(item, None);
        }
    }

    fn picture(&mut self, ui: &mut egui::Ui) {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let ppp = ui.pixels_per_point();
        let size = [(rect.width() * ppp).round().max(16.0), (rect.height() * ppp).round().max(16.0)];
        let Some(field) = self.field.clone() else {
            let text = if self.busy() { "Loading…" } else { "Pick a place on the right" };
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, FontId::proportional(15.0), ui.visuals().weak_text_color());
            return;
        };
        let to_px = |p: egui::Pos2| [(p.x - rect.left()) * ppp, (p.y - rect.top()) * ppp];
        let on_screen = |v: &View, p: [f32; 3]| {
            let [x, y] = v.project(size, p);
            rect.min + vec2(x, y) / ppp
        };
        let hidden = self.hidden.clone();
        // Something can be put on what can be seen, except on plants and water, and on itself.
        let moving = self.moving();
        let under = |v: &View, p: egui::Pos2| {
            let (o, d) = v.ray(size, to_px(p));
            field.pick(&Transform::IDENT, o, d, |t| matches!(t.class, Class::Ground | Class::Solid) && !hidden.contains(&t.class) && t.key.as_ref().is_none_or(|k| !moving.contains(k))).map(|t| t.point)
        };
        // What can be chosen there: the first thing that is seen.
        let thing_under = |v: &View, p: egui::Pos2| {
            let (o, d) = v.ray(size, to_px(p));
            let solid = field.pick(&Transform::IDENT, o, d, |t| matches!(t.class, Class::Ground | Class::Solid | Class::Mark) && !hidden.contains(&t.class));
            let mut from = 0.0;
            if v.trunks {
                // Under the crowns that aren't drawn.
                from = solid.map_or(0.0, |s| s.distance - TRUNK / d[2].abs().max(0.1)).max(0.0);
            }
            let start = std::array::from_fn(|k| o[k] + d[k] * from);
            let plant = field.pick(&Transform::IDENT, start, d, |t| t.class == Class::Plant && !hidden.contains(&t.class));
            let plant = plant.filter(|p| solid.is_none_or(|s| p.distance + from < s.distance));
            plant.or(solid).filter(|t| field.things[t.thing].key.is_some()).map(|t| t.thing)
        };

        // Where the set is held when the pointer is on it: on a stone of it, or on the ground in its circle.
        let dressed = self.dress();
        let on_stone = |me: &Self, p: egui::Pos2| {
            let (o, d) = me.view.ray(size, to_px(p));
            me.spot.as_ref().zip(dressed.as_ref()).is_some_and(|(spot, s)| s.field.pick(&spot.transform(), o, d, |_| true).is_some())
        };
        let on_it = |me: &Self, p: egui::Pos2| {
            let spot = me.spot.as_ref()?;
            let at = spot.transform();
            let middle = on_screen(&me.view, at.t);
            let on_ground = under(&me.view, p).is_some_and(|g| (g[0] - at.t[0]).hypot(g[1] - at.t[1]) < me.set_of(spot).map_or(100.0, |s| s.set.radius));
            (on_ground || middle.distance(p) < 14.0 || on_stone(me, p)).then_some(middle - p)
        };
        if self.carried.is_some() {
            if let Some(g) = response.hover_pos().and_then(|p| under(&self.view, p)) {
                self.stand(g);
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                if let Some((spot, moved)) = self.carried.take() {
                    (self.spot, self.moved) = (spot, moved);
                    self.arrange();
                }
            } else if response.clicked() {
                self.carried = None;
            }
        } else if let Some(p) = response.interact_pointer_pos().filter(|_| response.clicked()) {
            // A click chooses the thing it is on, or the set, or nothing.
            self.chosen = if on_stone(self, p) { None } else { thing_under(&self.view, p).and_then(|i| field.things[i].key.clone()) };
        }
        // The left button moves the chosen thing or the set when it goes down on it, and turns the view anywhere else.
        if response.drag_started_by(egui::PointerButton::Primary) && self.carried.is_none() {
            self.held = ui.input(|i| i.pointer.press_origin()).and_then(|p| {
                let on_chosen = thing_under(&self.view, p).and_then(|i| field.things[i].key.as_ref()).is_some_and(|k| moving.contains(k));
                if on_chosen {
                    return self.stands().map(|at| on_screen(&self.view, at) - p);
                }
                let held = on_it(self, p);
                if held.is_some() {
                    self.chosen = None;
                }
                held
            });
        }
        let pointed = response.hover_pos().filter(|_| self.carried.is_none() && !response.dragged());
        let pointed_at = pointed.filter(|p| !on_stone(self, *p)).and_then(|p| thing_under(&self.view, p));
        let on_chosen = pointed_at.and_then(|i| field.things[i].key.as_ref()).is_some_and(|k| moving.contains(k));
        let hovered = self.held.is_some() || on_chosen || pointed.is_some_and(|p| on_it(self, p).is_some());
        if self.held.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        // The arrow keys nudge it, as seen on the screen.
        if self.stands().is_some() && self.carried.is_none() && ui.memory(|m| m.focused().is_none()) {
            use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp};
            let (x, y, step) = ui.input(|i| {
                let n = |k| i.num_presses(k) as f32;
                (n(ArrowRight) - n(ArrowLeft), n(ArrowUp) - n(ArrowDown), if i.modifiers.shift { 50.0 } else { 10.0 })
            });
            if (x, y) != (0.0, 0.0) {
                let way = |px: [f32; 2]| {
                    let [a, b] = self.view.slide(size, px);
                    let long = a.hypot(b).max(1e-6);
                    [-a / long, -b / long]
                };
                let (right, up) = (way([10.0, 0.0]), way([0.0, -10.0]));
                let at = self.stands().unwrap_or_default();
                // From a little above where it is, so that it climbs a slope and doesn't jump onto a roof.
                let (x, y) = (at[0] + (right[0] * x + up[0] * y) * step, at[1] + (right[1] * x + up[1] * y) * step);
                if let Some(z) = self.ground(x, y, at[2] + 100.0) {
                    self.stand([x, y, z]);
                }
            }
        }
        if let (Some(held), Some(at)) = (self.held, response.interact_pointer_pos()) {
            if let Some(p) = under(&self.view, at + held) {
                self.stand(p);
            }
            if !response.dragged_by(egui::PointerButton::Primary) {
                self.held = None;
            }
        } else {
            self.held = None;
        }
        let d = response.drag_delta();
        if response.dragged_by(egui::PointerButton::Secondary) || (response.dragged_by(egui::PointerButton::Primary) && self.held.is_none()) {
            let c = &mut self.view.camera;
            c.azimuth = (c.azimuth + d.x * 0.4).rem_euclid(360.0);
            c.elevation = (c.elevation + d.y * 0.3).clamp(2.0, 90.0);
        } else if response.dragged_by(egui::PointerButton::Middle) {
            let by = self.view.slide(size, [d.x * ppp, d.y * ppp]);
            let [x, y, z] = self.view.middle;
            let (x, y) = (x + by[0], y + by[1]);
            self.view.middle = [x, y, field.pick(&Transform::IDENT, [x, y, 1e5], [0.0, 0.0, -1.0], |t| t.class == Class::Ground).map_or(z, |t| t.point[2])];
        }
        if let Some(at) = response.hover_pos() {
            let (scroll, shift) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.shift));
            if shift && scroll != egui::Vec2::ZERO {
                self.turn_by((scroll.x + scroll.y) * 0.25);
            } else if scroll.y != 0.0 {
                // What is under the pointer stays under it.
                let kept = under(&self.view, at);
                let c = &mut self.view.camera;
                c.zoom = (c.zoom * (1.0 + scroll.y * 0.003)).clamp(*ZOOM.start(), *ZOOM.end());
                if let Some(p) = kept {
                    let off = (at - on_screen(&self.view, p)) * ppp;
                    let by = self.view.slide(size, [off.x, off.y]);
                    self.view.middle[0] += by[0];
                    self.view.middle[1] += by[1];
                }
            }
            if response.double_clicked() && self.carried.is_none() {
                if let Some(p) = under(&self.view, at) {
                    self.error = self.put(p[0], p[1], p[2] + 1.0).err();
                }
            }
        }

        let mut fields = vec![(self.field.clone().unwrap_or_else(|| field.clone()), Transform::IDENT)];
        let shown = self.spot.as_ref().and_then(|s| Some((s.clone(), self.set_of(s)?.set.radius, dressed?)));
        if let Some((spot, _, set)) = &shown {
            fields.push((set.field.clone(), spot.transform()));
        }
        ui.painter().add(egui_wgpu::Callback::new_paint_callback(rect, PaintFields { fields, view: self.view, hidden: self.hidden.clone(), size_px: size.map(|v| v as u32) }));

        let painter = ui.painter().with_clip_rect(rect);
        let accent = ui.visuals().hyperlink_color;
        let outlined = |at: egui::Pos2, align, text: &str, size: f32| {
            painter.text(at + vec2(1.0, 1.0), align, text, FontId::proportional(size), Color32::from_black_alpha(200));
            painter.text(at, align, text, FontId::proportional(size), Color32::WHITE);
        };
        if let Some((spot, radius, set)) = &shown {
            let at = spot.transform();
            let round: Vec<egui::Pos2> = (0..=48)
                .map(|i| (i as f32 / 48.0 * std::f32::consts::TAU).sin_cos())
                .map(|(s, c)| on_screen(&self.view, [at.t[0] + c * radius, at.t[1] + s * radius, at.t[2]]))
                .collect();
            painter.add(egui::Shape::line(round, Stroke::new(if hovered || self.carried.is_some() { 3.0 } else { 1.5 }, accent)));
            for (role, mark) in &set.marks {
                let p = at.then(mark);
                let here = on_screen(&self.view, p.t);
                painter.circle(here, 3.5, accent, Stroke::new(1.0, Color32::BLACK));
                // Which way they face when they arrive.
                if role.contains("arriv") {
                    painter.arrow(here, on_screen(&self.view, p.point([0.0, 70.0, 0.0])) - here, Stroke::new(2.0, accent));
                }
                outlined(here + vec2(6.0, 0.0), egui::Align2::LEFT_CENTER, role, 11.0);
            }
        }
        if let Some((m, t)) = self.chosen_now().and_then(|m| Some((self.thing(&m.key)?, m))).map(|(t, m)| (m, t)) {
            let (middle, radius) = self.field.as_ref().unwrap_or(&field).round(t);
            let side = self.view.slide(size, [1.0, 0.0]);
            let px = 1.0 / side[0].hypot(side[1]).max(1e-6) / ppp;
            let radius = (radius * px).clamp(12.0, 400.0);
            let here = on_screen(&self.view, middle);
            painter.circle_stroke(here, radius, Stroke::new(if on_chosen || self.held.is_some() || self.carried.is_some() { 3.0 } else { 1.5 }, accent));
            outlined(here + vec2(0.0, -radius - 4.0), egui::Align2::CENTER_BOTTOM, &m.name, 12.0);
        }
        if let (Some(p), Some(t)) = (pointed, pointed_at.map(|i| &field.things[i]).filter(|t| t.key != self.chosen)) {
            outlined(p + vec2(14.0, 14.0), egui::Align2::LEFT_TOP, &t.name, 11.0);
        }
        // North, and how the mouse works.
        let compass = rect.right_top() + vec2(-34.0, 38.0);
        let origin = self.view.project(size, self.view.middle);
        let north = self.view.project(size, [self.view.middle[0], self.view.middle[1] + self.view.radius * 0.02, self.view.middle[2]]);
        let dir = vec2(north[0] - origin[0], north[1] - origin[1]);
        let dir = if dir.length() > 1e-3 { dir.normalized() * 20.0 } else { vec2(0.0, -20.0) };
        painter.circle_filled(compass, 26.0, Color32::from_black_alpha(110));
        painter.arrow(compass - dir * 0.7, dir * 1.4, Stroke::new(2.0, Color32::WHITE));
        outlined(compass + dir * 1.55, egui::Align2::CENTER_CENTER, "N", 11.0);
        let help = if self.carried.is_some() {
            "Click: leave it here · Escape: put it back · Shift+scroll: turn it"
        } else if self.stands().is_some() {
            "Click a thing: choose it · drag it or the ring, or arrow keys: move · Shift+scroll: turn · drag: look round · middle drag: go · scroll: zoom"
        } else {
            "Click a thing: choose it · double-click: put a ring down · drag: look round · middle drag: go · scroll: zoom"
        };
        outlined(rect.left_bottom() + vec2(8.0, -8.0), egui::Align2::LEFT_BOTTOM, help, 11.5);
    }
}

// ------------------------------------------------------------------ without a window

/// What `arcanaeum shot --place` draws.
pub struct PlaceShot<'a> {
    pub place: &'a str,
    pub views: &'a [f32],
    pub size: u32,
    pub zoom: f32,
    pub elevation: f32,
    pub plants: bool,
    pub trunks: bool,
    pub out: &'a Path,
}

/// A place by its name on the map, or a saved spot with what is put down there, to a PNG.
pub fn shot(paths: &GamePaths, ask: &PlaceShot) -> Result<Vec<String>, String> {
    let text = |e: anyhow::Error| format!("{e:#}");
    let world = World::for_game(paths).map_err(text)?;
    let resolver = AssetResolver::for_game(paths).map_err(text)?;
    let folder = folder(&paths.data_dir);
    let want = ask.place.to_lowercase();
    let spot = spots(&folder).into_iter().find(|s| s.name.to_lowercase() == want);
    let at = match &spot {
        Some(s) => s.at,
        None => {
            let map = world.map_markers(&world::tamriel(), Some(&resolver));
            let found = map.iter().find(|m| m.name.to_lowercase() == want).or_else(|| map.iter().find(|m| m.name.to_lowercase().contains(&want)));
            found.ok_or_else(|| format!("nothing saved or on the map is called {:?}", ask.place))?.at
        }
    };
    let mut area = world.area(&world::tamriel(), [at[0], at[1]], REACH);
    without_built(&mut area, &built(&folder));
    let moved = read_moved(&folder)?;
    let extra = stock(&world, &resolver, &moved.iter().filter_map(|m| m.base.clone()).collect());
    let land = furnished(&area, &resolver, &AtomicUsize::new(0), &AtomicUsize::new(0));
    let field = Arc::new(with_moved(&with_added(&land, &moved, &extra), &moved));
    let mut notes = area.problems;
    notes.push(format!("{} things of {} models", field.things.len(), field.models.len()));
    let mut fields = vec![(field.clone(), Transform::IDENT)];
    let mut middle = at;
    if let Some(s) = &spot {
        let set = sets(&folder).0.into_iter().find(|x| x.name == s.set).ok_or_else(|| format!("its set {:?} is gone", s.set))?;
        notes.push(format!("{:?}", check(&field, s, &set)));
        let settled = s.settled(&set, Some(&field));
        fields.push((show_set(set, &world, &resolver).dressed(s, &settled).field, s.transform()));
    } else if let Some(t) = field.floor(at[0], at[1], 1e5) {
        middle = t.point;
    }
    let (device, queue) = crate::preview::headless_gpu()?;
    let mut off = crate::gpu::Offscreen::new(&device, &queue);
    let hidden: &[Class] = if ask.plants { &[] } else { &[Class::Plant] };
    let mut sheet = image::RgbaImage::new(ask.size * ask.views.len() as u32, ask.size);
    for (i, azimuth) in ask.views.iter().enumerate() {
        let view = View { middle, radius: RADIUS, camera: Camera { azimuth: *azimuth, elevation: ask.elevation, zoom: ask.zoom }, trunks: ask.trunks };
        let (w, h, px) = off.fields(&device, &queue, &fields, &view, hidden, [ask.size; 2], [150, 170, 185]);
        let picture = image::RgbaImage::from_raw(w, h, px).ok_or("the picture has the wrong size")?;
        image::imageops::replace(&mut sheet, &picture, i as u32 * ask.size, 0);
    }
    sheet.save(ask.out).map_err(|e| e.to_string())?;
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set() -> Set {
        Set::from_json(&json!({ "format": "arcanaeum-set", "name": "Ring", "radius": 200, "height": 250, "pieces": [
            { "base": "Skyrim.esm|0C1ADE", "role": "ring", "position": [0, 0, -50], "turn": [0, 0, 30] },
            { "base": "Skyrim.esm|000034", "role": "arrival", "position": [0, 100, 0], "scale": 2 },
            { "base": "Skyrim.esm|000539", "role": "lantern", "position": [100, 0, 15], "extra": "Lantern", "on_ground": true },
        ] })).unwrap()
    }

    fn slope(rise: f32) -> Land {
        Land { heights: (0..SIDE * SIDE).map(|i| (i % SIDE) as f32 * rise).collect(), normals: Vec::new(), colors: Vec::new(), plugin: String::new() }
    }

    fn field(rise: f32) -> Field {
        let mut area = Area::default();
        area.land.insert((0, 0), slope(rise));
        let (models, things) = bare(&area);
        Field::new(models, things)
    }

    #[test]
    fn a_saved_spot_has_every_piece_where_it_stands_and_comes_back_the_same() {
        let spot = Spot { name: "Ring, Druid's Hut".into(), set: "Ring".into(), at: [1000.0, -5000.0, 300.0], turn: 90.0, raise: -10.0, extras: BTreeSet::new() };
        let v = spot.to_json(&set(), None);
        assert_eq!(Spot::from_json(&v), Some(spot.clone()));
        let near = |v: &Value, want: [f32; 3]| three(v).unwrap().iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-2);
        let [ring, arrival] = [&v["pieces"][0], &v["pieces"][1]];
        assert!(near(&ring["position"], [1000.0, -5000.0, 240.0]) && near(&ring["rotation"], [0.0, 0.0, 120f32.to_radians()]), "{ring}");
        // North of the middle, turned a quarter clockwise: east of it.
        assert!(near(&arrival["position"], [1100.0, -5000.0, 290.0]), "{arrival}");
        assert_eq!((&arrival["cell"], &arrival["scale"], &arrival["base"]), (&json!([0, -2]), &json!(2.0), &json!("skyrim.esm|000034")));
        assert_eq!(v["pieces"].as_array().unwrap().len(), 2, "no lantern unless it is asked for");
        let lit = Spot { extras: ["Lantern".to_string()].into(), ..spot.clone() };
        assert_eq!(lit.to_json(&set(), None)["pieces"].as_array().unwrap().len(), 3);
        assert_eq!(Spot::from_json(&lit.to_json(&set(), None)), Some(lit));
        // On a slope the lantern stands on the ground 100 east of the middle, sunk ring or not: 16 up for each 128.
        let hill = Spot { at: [2048.0, 2000.0, 256.0], turn: 0.0, extras: ["Lantern".to_string()].into(), ..spot.clone() };
        let z = hill.to_json(&set(), Some(&field(16.0)))["pieces"][2]["position"][2].as_f64().unwrap();
        assert!((z - (256.0 + 12.5 + 15.0)).abs() < 0.1, "{z}");
        assert_eq!(file_of(Path::new("/p"), &spot.name), Path::new("/p/ring--druid-s-hut.json"));
    }

    #[test]
    fn going_elsewhere_leaves_the_ring_and_a_name_in_use_isnt_saved_over() {
        let dir = std::env::temp_dir().join(format!("arcanaeum-places-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut p = Places::start(&egui::Context::default());
        p.folder = dir.clone();
        p.sets = vec![Shown { set: set(), models: vec![None; set().pieces.len()] }];
        p.go("Here".into(), [2000.0, 2000.0, 0.0]);
        p.land = Some(Arc::new(field(0.0)));
        p.arrange();
        p.put(2000.0, 2000.0, 1e5).unwrap();
        let file = p.save().unwrap();
        p.put(2100.0, 2000.0, 1e5).unwrap();
        assert_eq!(p.save().unwrap(), file, "its own file is written again");
        p.go("There".into(), [2000.0, 2000.0, 0.0]);
        assert_eq!(p.spot, None);
        p.land = Some(Arc::new(field(0.0)));
        p.arrange();
        p.put(500.0, 500.0, 1e5).unwrap();
        p.spot.as_mut().unwrap().name = "Ring, Here".into();
        assert!(p.save().unwrap_err().contains("already"));
        assert_eq!(spots(&dir).iter().map(|s| s.at[0]).collect::<Vec<_>>(), [2100.0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A window with a ring in the middle of flat ground, for the mouse to work on.
    fn window(p: &mut Places, ctx: &egui::Context, events: Vec<egui::Event>) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0));
        let _ = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| p.picture(ui));
    }

    #[test]
    fn the_ring_moves_by_mouse_and_keys() {
        use egui::{Event, Key, Modifiers, PointerButton, pos2};
        let ctx = egui::Context::default();
        let mut p = Places::start(&ctx);
        p.sets = vec![Shown { set: set(), models: vec![None; set().pieces.len()] }];
        p.go("Here".into(), [2000.0, 2000.0, 0.0]);
        p.land = Some(Arc::new(field(0.0)));
        p.arrange();
        p.view.camera = Camera { azimuth: 0.0, elevation: 60.0, zoom: 6.0 };
        p.put(2000.0, 2000.0, 1e5).unwrap();
        let at = |p: &Places| p.spot.as_ref().unwrap().at;
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let key = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let middle = pos2(400.0, 300.0);
        window(&mut p, &ctx, vec![Event::PointerMoved(middle)]);

        // Dragged: it moves, and the view stays.
        let eye = p.view.camera.azimuth;
        window(&mut p, &ctx, vec![button(middle, true)]);
        window(&mut p, &ctx, vec![Event::PointerMoved(pos2(440.0, 300.0))]);
        window(&mut p, &ctx, vec![Event::PointerMoved(pos2(480.0, 300.0))]);
        window(&mut p, &ctx, vec![button(pos2(480.0, 300.0), false)]);
        let dragged = at(&p);
        assert!((dragged[0] - 2000.0).hypot(dragged[1] - 2000.0) > 50.0, "{dragged:?}");
        assert_eq!(p.view.camera.azimuth, eye);

        // An arrow key is a step of 10 the same way, and the other one goes back.
        window(&mut p, &ctx, vec![key(Key::ArrowRight)]);
        let step = [at(&p)[0] - dragged[0], at(&p)[1] - dragged[1]];
        assert!((step[0].hypot(step[1]) - 10.0).abs() < 0.1, "{step:?}");
        assert!(step[0] * (dragged[0] - 2000.0) + step[1] * (dragged[1] - 2000.0) > 0.0, "right is right on the screen: {step:?}");
        window(&mut p, &ctx, vec![key(Key::ArrowLeft)]);
        assert!((at(&p)[0] - dragged[0]).abs() < 0.1);

        // Carried: it goes with the pointer; Escape puts it back, a click leaves it.
        let before = at(&p);
        p.carry();
        window(&mut p, &ctx, vec![Event::PointerMoved(pos2(300.0, 350.0))]);
        assert_ne!(at(&p), before);
        window(&mut p, &ctx, vec![key(Key::Escape)]);
        assert_eq!((at(&p), p.carried.is_none()), (before, true));
        p.carry();
        window(&mut p, &ctx, vec![Event::PointerMoved(pos2(310.0, 350.0))]);
        let there = at(&p);
        window(&mut p, &ctx, vec![button(pos2(310.0, 350.0), true)]);
        window(&mut p, &ctx, vec![button(pos2(310.0, 350.0), false)]);
        assert!(p.carried.is_none());
        window(&mut p, &ctx, vec![Event::PointerMoved(pos2(500.0, 200.0))]);
        assert_eq!(at(&p), there);

        // Picked from a shelf: the same, but Escape takes it away again and leaves the ring.
        let base = FormKey { plugin: "a.esp".into(), id: 1 };
        p.stock.insert(base.clone(), (Arc::new(arrow()), Class::Mark, "Seat".into()));
        for keep in [false, true] {
            p.add(Item::single(base.clone(), "Seat"), None);
            window(&mut p, &ctx, vec![Event::PointerMoved(pos2(300.0, 350.0))]);
            let first = p.moved[0].at;
            window(&mut p, &ctx, vec![Event::PointerMoved(pos2(420.0, 330.0))]);
            assert_ne!(p.moved[0].at, first);
            if keep {
                window(&mut p, &ctx, vec![button(pos2(420.0, 330.0), true)]);
                window(&mut p, &ctx, vec![button(pos2(420.0, 330.0), false)]);
            } else {
                window(&mut p, &ctx, vec![key(Key::Escape)]);
            }
            assert_eq!((p.moved.len(), p.carried.is_none(), at(&p)), (keep as usize, true, there));
        }
    }

    #[test]
    fn a_thing_is_chosen_moved_put_back_and_saved() {
        use egui::{Event, Key, Modifiers, PointerButton, pos2};
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("arcanaeum-moved-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut p = Places::start(&ctx);
        p.folder = dir.clone();
        p.go("Here".into(), [2000.0, 2000.0, 0.0]);
        let mut land = field(0.0);
        let top = Mesh { positions: vec![[-60.0, -60.0, 40.0], [60.0, -60.0, 40.0], [60.0, 60.0, 40.0], [-60.0, 60.0, 40.0]], triangles: vec![[0, 1, 2], [0, 2, 3]], ..Mesh::default() };
        land.models.push(Arc::new(Scene::from_model(&Model::from_meshes(vec![(top, None)]))));
        let key = FormKey { plugin: "house.esp".into(), id: 0x1E17 };
        let was = Transform { t: [2000.0, 2000.0, 6.0], r: world::rotation([0.0, 0.0, 0.5]), s: 1.0 };
        land.things.push(Thing { model: land.models.len() - 1, at: was, class: Class::Solid, name: "Block".into(), key: Some(key.clone()) });
        p.land = Some(Arc::new(land));
        p.arrange();
        p.view.camera = Camera { azimuth: 0.0, elevation: 80.0, zoom: 6.0 };
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let middle = pos2(400.0, 300.0);
        window(&mut p, &ctx, vec![Event::PointerMoved(middle)]);

        // Not chosen yet, a drag on it turns the view.
        let eye = p.view.camera;
        for e in [button(middle, true), Event::PointerMoved(pos2(440.0, 300.0)), button(pos2(440.0, 300.0), false)] {
            window(&mut p, &ctx, vec![e]);
        }
        assert!(p.moved.is_empty() && p.view.camera.azimuth != eye.azimuth);
        p.view.camera = eye;

        for e in [Event::PointerMoved(middle), button(middle, true), button(middle, false)] {
            window(&mut p, &ctx, vec![e]);
        }
        assert_eq!(p.chosen, Some(key.clone()));
        assert!(p.moved.is_empty(), "choosing it moves nothing");
        for e in [button(middle, true), Event::PointerMoved(pos2(450.0, 300.0)), Event::PointerMoved(pos2(500.0, 300.0)), button(pos2(500.0, 300.0), false)] {
            window(&mut p, &ctx, vec![e]);
        }
        let now = p.thing(&key).unwrap().at;
        assert!((now.t[0] - 2000.0).hypot(now.t[1] - 2000.0) > 50.0, "{now:?}");
        assert!((now.t[2] - 6.0).abs() < 0.1, "as high over the ground as it was, and not on itself: {now:?}");
        assert_eq!(p.land.as_ref().unwrap().things.last().unwrap().at, was, "how the plugins have it is kept");
        p.turn_by(30.0);

        // Raised or on a slope, it can be let down: its flat underside is 40 over its middle.
        let loose = p.moved[0].clone();
        p.set_moved(Moved { raise: 30.0, ..loose.clone() });
        p.to_floor().unwrap();
        assert!((p.thing(&key).unwrap().at.t[2] + 40.0).abs() < 0.1 && p.off_floor().unwrap().abs() < 0.1, "{:?}", p.moved);
        p.set_moved(loose);

        // What is saved comes back the same, with the place as a plugin has it.
        let file = p.save_moved().unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v["things"][0]["thing"], "house.esp|001E17");
        let turned = three(&v["things"][0]["to"]["rotation"]).unwrap()[2];
        assert!((turned - 0.5 - 30f32.to_radians()).abs() < 1e-3, "{turned}");
        let read = read_moved(&dir).unwrap();
        let (a, b) = (read[0].transform(), p.moved[0].transform());
        assert!((0..3).all(|i| (a.t[i] - b.t[i]).abs() < 0.01 && (0..3).all(|j| (a.r[i][j] - b.r[i][j]).abs() < 1e-4)));
        assert!(spots(&dir).is_empty());

        p.carry();
        window(&mut p, &ctx, vec![Event::PointerMoved(pos2(300.0, 200.0))]);
        window(&mut p, &ctx, vec![Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
        assert_eq!(p.moved, p.saved_moved);
        p.put_back(&key);
        assert_eq!(p.thing(&key).unwrap().at, was);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_arrangement_is_added_moves_as_one_and_comes_back() {
        let dir = std::env::temp_dir().join(format!("arcanaeum-added-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut p = Places::start(&egui::Context::default());
        p.folder = dir.clone();
        p.go("Here".into(), [2048.0, 2000.0, 256.0]);
        p.land = Some(Arc::new(field(16.0)));
        p.arrange();
        let item = Item::from_json(&json!({ "name": "Seats", "pieces": [
            { "base": "a.esp|000001", "name": "West", "position": [-128, 0, -7], "turn": 90 },
            { "base": "a.esp|000002", "name": "East", "position": [128, 0, 0], "turn": 270, "scale": 0.5 },
        ] })).unwrap();
        p.add(item, Some([2048.0, 2000.0]));
        assert!(p.busy() && p.moved.is_empty(), "it waits for the models");
        for id in [1, 2] {
            p.stock.insert(FormKey { plugin: "a.esp".into(), id }, (Arc::new(arrow()), Class::Mark, "Seat".into()));
        }
        p.place_wanted();
        let at = |p: &Places, i: usize| p.thing(&p.moved[i].key).unwrap().at;
        // 16 up for each 128 east, each on its own ground.
        assert!((at(&p, 0).t[2] - 233.0).abs() < 0.1 && (at(&p, 1).t[2] - 272.0).abs() < 0.1, "{:?}", p.moved);
        assert_eq!(p.field.as_ref().unwrap().things.len(), field(16.0).things.len() + 2);

        // The other one comes along, over the ground where it gets to.
        p.stand([1920.0 + 128.0, 2100.0, 256.0]);
        assert_eq!((at(&p, 1).t[0], at(&p, 1).t[1]), (2304.0, 2100.0));
        assert!((at(&p, 1).t[2] - 288.0).abs() < 0.1, "{:?}", at(&p, 1));
        // A half turn changes their places.
        p.turn_by(180.0);
        assert!((at(&p, 0).t[0] - 2304.0).abs() < 0.1 && (at(&p, 1).t[0] - 2048.0).abs() < 0.1 && (p.moved[0].turn - 270.0).abs() < 0.1);
        // One alone.
        p.together = false;
        p.stand([2000.0, 2000.0, 250.0]);
        assert!((at(&p, 1).t[0] - 2048.0).abs() < 0.1);
        p.together = true;

        p.save_moved().unwrap();
        let read = read_moved(&dir).unwrap();
        assert_eq!((read.len(), &read[1].base, &read[1].group), (2, &p.moved[1].base, &p.moved[1].group));
        assert!((read[1].transform().s - 0.5).abs() < 1e-6);
        let key = p.moved[0].key.clone();
        p.put_back(&key);
        assert!(p.moved.is_empty() && p.chosen.is_none());
        assert_eq!(p.field.as_ref().unwrap().things.len(), field(16.0).things.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_a_plugin_was_built_from_isnt_there_twice() {
        let dir = std::env::temp_dir().join(format!("arcanaeum-built-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(built(&dir).is_empty());
        let file = json!({ "format": "arcanaeum-built", "things": { "Mine.esp|000901": "+|000001", "mine.esp|0008D0": null, "mine.esp|0008F0": "a.esp|000005" } });
        std::fs::write(dir.join("built.json"), file.to_string()).unwrap();
        let key = |plugin: &str, id| FormKey { plugin: plugin.into(), id };
        let thing = |k: FormKey| world::Placed { key: k, base: key("a.esp", 1), at: Transform::IDENT, plugin: "mine.esp".into() };
        let mut area = Area { things: [0x901, 0x8D0, 0x8F0, 0x777].map(|id| thing(key("mine.esp", id))).into(), ..Area::default() };
        without_built(&mut area, &built(&dir));
        assert_eq!(area.things.iter().map(|t| t.key.clone()).collect::<Vec<_>>(), [key("a.esp", 5), key("mine.esp", 0x777)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tanning_rack_is_seen_though_its_model_is_called_a_marker() {
        let base = |model: &str| Base { kind: *b"FURN", model: model.into(), ..Base::default() };
        assert_eq!(class_of(&base("meshes\\furniture\\tanningrackmarker.nif")), Some(Class::Solid));
        assert_eq!(class_of(&base("meshes\\furniture\\wallleanmarker.nif")), None);
    }

    #[test]
    fn a_broken_set_says_what_is_wrong() {
        let bad = json!({ "format": "arcanaeum-set", "name": "Ring", "pieces": [{ "base": "000034", "position": [0, 0, 0] }] });
        assert!(Set::from_json(&bad).unwrap_err().contains("piece 1"));
        assert!(Set::from_json(&Value::Null).is_err());
    }

    #[test]
    fn the_check_sees_the_slope_and_what_stands_in_the_ring() {
        let spot = |at: [f32; 3]| Spot { name: String::new(), set: "Ring".into(), at, turn: 0.0, raise: 0.0, extras: BTreeSet::new() };
        let flat = check(&field(0.0), &spot([2000.0, 2000.0, 0.0]), &set());
        assert_eq!(flat, Check::default());
        // 16 up for each 128 east: 200 to each side is 25 down and up.
        let steep = check(&field(16.0), &spot([2048.0, 2000.0, 256.0]), &set());
        assert!((steep.low + 25.0).abs() < 0.5 && (steep.high - 25.0).abs() < 0.5, "{steep:?}");

        let mut busy = field(0.0);
        let post = Mesh { positions: vec![[-30.0, -30.0, 90.0], [30.0, -30.0, 90.0], [0.0, 30.0, 90.0]], triangles: vec![[0, 1, 2]], ..Mesh::default() };
        busy.models.push(Arc::new(Scene::from_model(&Model::from_meshes(vec![(post, None)]))));
        let model = busy.models.len() - 1;
        for (x, class, name) in [(2100.0, Class::Solid, "Rock"), (2900.0, Class::Solid, "Far rock"), (1850.0, Class::Plant, "Pine")] {
            busy.things.push(Thing { model, at: Transform { t: [x, 2000.0, 0.0], ..Transform::IDENT }, class, name: name.into(), key: Some(FormKey { plugin: "a.esp".into(), id: x as u32 }) });
        }
        let found = check(&busy, &spot([2000.0, 2000.0, 0.0]), &set());
        assert_eq!(found.in_the_way.keys().collect::<Vec<_>>(), ["Pine", "Rock"]);
    }
}
