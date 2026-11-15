//! Previewing models (ADR-0009): a view that draws a Skyrim model with the
//! textures the game would use, and says where each texture comes from.
//!
//! Reading models, decoding textures and drawing all happen on a worker
//! thread of their own (ADR-0002), driven by [`Job`]s and answering with
//! [`Reply`]s. Orbiting asks for a new picture on every frame, so the worker
//! keeps only the newest picture asked for. It also watches the files a model
//! uses, and says when the file the game would use for one of them changes,
//! so a recoloured texture shows up as it is saved.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, SystemTime};

use skyplug_core::armour::{self, AltTexture, ArmourCatalog, BodySex};
use skyplug_core::assets::{AssetResolver, Source};
use skyplug_core::dds::Rgba;
use skyplug_core::nif::Skeleton;
use skyplug_core::render::{self, Camera, Model, Options, PoseReport, TextureResult, TextureStatus};
use skyplug_core::GamePaths;

use crate::table::Colours;

/// Plugins that have armour records, with how many, and what couldn't be read.
type PluginList = (Vec<(String, usize)>, Vec<String>);

/// How often the worker looks for changed files.
const POLL: Duration = Duration::from_millis(1000);
/// Textures are decoded at a mip level of about this many pixels a side.
const MAX_TEXTURE_SIDE: usize = 1024;

/// One model to draw: a game path or a file on disk, and any texture swaps an armour that wears
/// it applies (an armour's Tartan variant is the same model with another texture set).
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub path: String,
    pub alts: Vec<AltTexture>,
    /// The biped slots of the armature that wears it, as a bit set (bit 0 is slot 30); 0 for
    /// a model that isn't from an armour.
    pub slots: u32,
    /// The armour's name in the game, for a model that comes from one that has a name.
    pub name: Option<String>,
    /// The armour record it comes from, for the details; `None` for a model typed or picked as a file.
    pub origin: Option<Origin>,
}

/// An armour record, as the details name it.
#[derive(Debug, Clone, PartialEq)]
pub struct Origin {
    pub editor_id: String,
    /// The plugin the entry was read from, and the one that first defines the armour (the same
    /// unless the first only changes it).
    pub plugin: String,
    pub defined_in: String,
    /// The FormID without its plugin index.
    pub form_id: u32,
    /// What the game says about it: type, rating, weight, value, enchantment.
    pub stats: armour::ArmourStats,
    /// The load order has Survival Mode, so its warmth is worth showing.
    pub survival: bool,
    /// For a weapon, what its record says; it is not an armour, and is placed on its sheath node.
    pub weapon: Option<armour::WeaponStats>,
    /// A weapon held in the left hand, the off-hand one; the right hand's is the main weapon.
    pub left_hand: bool,
}

/// The Creation Club plugin that adds Survival Mode.
const SURVIVAL_PLUGIN: &str = "ccQDRSSE001-SurvivalMode.esl";

impl Origin {
    fn of_weapon(w: &armour::Weapon, left_hand: bool) -> Self {
        Origin {
            editor_id: w.editor_id.clone(),
            plugin: w.plugin.clone(),
            defined_in: w.defined_in.clone(),
            form_id: w.key.id,
            stats: armour::ArmourStats::default(),
            survival: false,
            weapon: Some(w.stats.clone()),
            left_hand,
        }
    }

    fn of(a: &armour::Armour, catalog: &ArmourCatalog) -> Self {
        Origin {
            editor_id: a.editor_id.clone(),
            plugin: a.plugin.clone(),
            defined_in: a.defined_in.clone(),
            form_id: a.key.id,
            stats: a.stats.clone(),
            survival: catalog.has_plugin(SURVIVAL_PLUGIN),
            weapon: None,
            left_hand: false,
        }
    }
}

/// A number as the game shows it: whole when it is, else one decimal.
fn number(v: f32) -> String {
    if (v - v.round()).abs() < 0.05 { format!("{v:.0}") } else { format!("{v:.1}") }
}

/// What the game says about an item, as rows of label and value: its type, rating, weight, value,
/// slots, enchantment and the mod it comes from. Empty for a model that came from a file.
fn stat_rows(item: &Item) -> Vec<(&'static str, String)> {
    let Some(origin) = &item.origin else { return Vec::new() };
    if let Some(weapon) = &origin.weapon {
        return weapon_rows(origin, weapon);
    }
    let stats = &origin.stats;
    let mut rows = Vec::new();
    // What it is: the keywords the game sorts armour by.
    let piece = stats.keywords.iter().find_map(|k| {
        Some(match k.as_str() {
            "ArmorHelmet" => "Helmet",
            "ArmorCuirass" => "Cuirass",
            "ArmorGauntlets" => "Gauntlets",
            "ArmorBoots" => "Boots",
            "ArmorShield" => "Shield",
            "ClothingBody" => "Body clothing",
            "ClothingHead" => "Headwear",
            "ClothingHands" => "Gloves",
            "ClothingFeet" => "Footwear",
            "ClothingCirclet" => "Circlet",
            "ClothingNecklace" => "Necklace",
            "ClothingRing" => "Ring",
            _ => return None,
        })
    });
    let kind = stats.kind.map(|k| match k {
        armour::ArmourKind::Light => "Light armour",
        armour::ArmourKind::Heavy => "Heavy armour",
        armour::ArmourKind::Clothing => "Clothing",
    });
    match (kind, piece) {
        (Some(kind), Some(piece)) => rows.push(("Type", format!("{kind}, {piece}"))),
        (Some(one), None) | (None, Some(one)) => rows.push(("Type", one.to_string())),
        (None, None) => {}
    }
    if let Some(material) = stats.keywords.iter().find_map(|k| k.split_once("ArmorMaterial").map(|(_, m)| m)).filter(|m| !m.is_empty()) {
        rows.push(("Material", material.to_string()));
    }
    if stats.kind != Some(armour::ArmourKind::Clothing) || stats.rating > 0.0 {
        rows.push(("Armour rating", number(stats.rating)));
    }
    rows.push(("Weight", number(stats.weight)));
    rows.push(("Value", format!("{} gold", stats.value)));
    if item.slots != 0 {
        let slots = (0..32).filter(|b| item.slots & (1 << b) != 0).map(|b| slot_label(30 + b)).collect::<Vec<_>>().join(", ");
        rows.push((if item.slots.count_ones() == 1 { "Slot" } else { "Slots" }, slots));
    }
    if origin.survival {
        if let Some(warmth) = survival_warmth(item) {
            rows.push(("Survival warmth", warmth));
        }
    }
    enchantment_rows(&mut rows, stats.enchantment.as_ref(), &stats.keywords);
    rows.push(("Mod", origin.defined_in.clone()));
    if !origin.plugin.eq_ignore_ascii_case(&origin.defined_in) {
        rows.push(("Changed by", origin.plugin.clone()));
    }
    rows.push(("Editor ID", origin.editor_id.clone()));
    rows
}

/// An enchantment as rows: its name, and its effects with their strength and how long they last.
fn enchantment_rows(rows: &mut Vec<(&'static str, String)>, enchantment: Option<&armour::Enchantment>, keywords: &[String]) {
    if let Some(ench) = enchantment {
        let line = |e: &armour::EnchantEffect| {
            let lasts = if e.duration > 0 { format!(" for {} s", e.duration) } else { String::new() };
            format!("{} {}{lasts}", e.name, number(e.magnitude))
        };
        match ench.effects.as_slice() {
            // One effect that is named as the enchantment is: say it once.
            [only] if only.name == ench.name => rows.push(("Enchantment", line(only))),
            effects => {
                rows.push(("Enchantment", ench.name.clone()));
                rows.extend(effects.iter().map(|e| ("", line(e))));
            }
        }
    } else if keywords.iter().any(|k| k == "MagicDisallowEnchanting") {
        rows.push(("Enchantment", "can't be enchanted".to_string()));
    }
}

/// A weapon's rows: what it is, damage, speed, reach, weight, value and enchantment.
fn weapon_rows(origin: &Origin, w: &armour::WeaponStats) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    if let Some(kind) = w.kind {
        rows.push(("Type", kind.label().to_string()));
    }
    if let Some(material) = w.keywords.iter().find_map(|k| k.split_once("WeapMaterial").map(|(_, m)| m)).filter(|m| !m.is_empty()) {
        rows.push(("Material", material.to_string()));
    }
    if w.kind.is_some_and(|k| k != armour::WeaponKind::HandToHand) {
        rows.push(("Held in", if origin.left_hand { "Left hand (off-hand)" } else { "Right hand (main)" }.to_string()));
    }
    rows.push(("Damage", w.damage.to_string()));
    rows.push(("Speed", number(w.speed)));
    rows.push(("Reach", number(w.reach)));
    rows.push(("Crit damage", w.crit_damage.to_string()));
    rows.push(("Weight", number(w.weight)));
    rows.push(("Value", format!("{} gold", w.value)));
    enchantment_rows(&mut rows, w.enchantment.as_ref(), &w.keywords);
    rows.push(("Mod", origin.defined_in.clone()));
    if !origin.plugin.eq_ignore_ascii_case(&origin.defined_in) {
        rows.push(("Changed by", origin.plugin.clone()));
    }
    rows.push(("Editor ID", origin.editor_id.clone()));
    rows
}

/// How warm an item is in Survival Mode: the tier the game's keywords give it. Armour with
/// neither keyword is the normal tier, but only for what the game warms with (head and hair, body, hands
/// and feet); jewellery and the like don't count, so they say nothing. The game turns the tier
/// into a number itself, in its engine, so there is no number here.
fn survival_warmth(item: &Item) -> Option<String> {
    let keywords = &item.origin.as_ref()?.stats.keywords;
    let has = |name: &str| keywords.iter().any(|k| k == name);
    let tier = if has("Survival_ArmorWarm") {
        "Warm"
    } else if has("Survival_ArmorCold") {
        "Cold"
    } else if [30, 31, 32, 33, 37].iter().any(|slot| item.slots & (1 << (slot - 30)) != 0) {
        "Normal"
    } else {
        return None;
    };
    Some(if has("Survival_BodyAndHead") { format!("{tier}, counts for body and head") } else { tier.to_string() })
}

/// The biped slot's name, for the ones the game names.
fn slot_label(slot: u32) -> String {
    let names = ["Head", "Hair", "Body", "Hands", "Forearms", "Amulet", "Ring", "Feet", "Calves", "Shield", "Tail", "Long hair", "Circlet", "Ears"];
    match names.get((slot as usize).wrapping_sub(30)) {
        Some(name) => format!("{slot} {name}"),
        None => slot.to_string(),
    }
}

impl From<&str> for Item {
    fn from(path: &str) -> Self {
        Item { path: path.to_string(), alts: Vec::new(), slots: 0, name: None, origin: None }
    }
}

impl Item {
    /// A weapon, which the game keeps on a sheath node and the preview puts there.
    pub fn is_weapon(&self) -> bool {
        self.origin.as_ref().is_some_and(|o| o.weapon.is_some())
    }

    /// The file name, with a mark if it has texture swaps.
    fn label(&self) -> String {
        let name = self.path.rsplit(['/', '\\']).next().unwrap_or(&self.path);
        if self.alts.is_empty() { name.to_string() } else { format!("{name} (alt textures)") }
    }

    /// The biped slot numbers it covers, "32, 33", or nothing for a model without any.
    fn slot_numbers(&self) -> String {
        (0..32).filter(|b| self.slots & (1 << b) != 0).map(|b| (30 + b).to_string()).collect::<Vec<_>>().join(", ")
    }
}

/// One thing added to the preview: a model typed or picked as a file, or an armour, which is
/// worn as other models on a woman and on a man. Switching the body swaps the models without
/// reading anything again.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub female: Vec<Item>,
    pub male: Vec<Item>,
}

impl Piece {
    /// A model file: the same on either body.
    pub fn file(item: Item) -> Self {
        Piece { female: vec![item.clone()], male: vec![item] }
    }

    /// The models to draw on `sex`'s body.
    pub fn items(&self, sex: BodySex) -> &[Item] {
        match sex {
            BodySex::Female => &self.female,
            BodySex::Male => &self.male,
        }
    }
}

/// What to draw: models, as game paths or files on disk, and whether to put
/// the installed body under them.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub items: Vec<Item>,
    pub body: bool,
    /// Pose skinned models on the game's skeleton, as the game does; off draws them as stored.
    pub pose: bool,
    /// The body to put under the models, and the skeleton to pose them on.
    pub sex: BodySex,
}

/// How to draw it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewParams {
    pub camera: Camera,
    pub width: usize,
    pub height: usize,
    pub supersample: usize,
}

pub enum Job {
    /// Read the models. `fresh` starts over with the archives too, instead of
    /// only looking at `Data` again.
    Load { id: u64, paths: Box<GamePaths>, request: Request, fresh: bool },
    /// Draw the models loaded with this `id`; dropped if another load has
    /// happened since.
    Render { id: u64, view: ViewParams },
    /// Read the load order's armours (the catalog the picker lists from).
    Plugins { paths: Box<GamePaths>, fresh: bool },
    /// The armours of one plugin; `sex` is whose models are checked for what the game won't draw.
    Armours { plugin: String, sex: BodySex },
    /// What the character of a save wears, as the models the load order has for `sex`.
    Outfit { path: PathBuf, paths: Box<GamePaths>, sex: BodySex },
}

/// What a save's character wears, ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct Dressed {
    /// One piece per armour worn, with its models for a woman and for a man, so the body can be
    /// switched after.
    pub pieces: Vec<Piece>,
    /// Models to start hidden: a weapon in the left hand, since the sheath node shows the main one.
    pub hidden: Vec<String>,
    /// What the picture leaves out and why.
    pub notes: Vec<String>,
}

/// One armour as the picker shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct ArmourRow {
    pub label: String,
    pub editor_id: String,
    pub slots: String,
    /// The models it's worn as by women and by men, with their texture swaps.
    pub female: Vec<Item>,
    pub male: Vec<Item>,
    /// For an armour the plugin only changes: the plugin that adds it.
    pub changes: Option<String>,
    /// What the game won't draw of its models (for the body asked for): a shape whose skin
    /// partition is on a slot the armature isn't worn on.
    pub problems: Vec<String>,
}

impl ArmourRow {
    /// The models worn on `sex`'s body.
    pub fn models(&self, sex: BodySex) -> &[Item] {
        match sex {
            BodySex::Female => &self.female,
            BodySex::Male => &self.male,
        }
    }

    /// This armour as something to add to the preview.
    pub fn piece(&self) -> Piece {
        Piece { female: self.female.clone(), male: self.male.clone() }
    }
}

/// What loading a request found.
#[derive(Debug, Clone)]
pub struct Loaded {
    /// The paths of the items the scene was made from, in order: the tags on its meshes are
    /// positions in this list.
    pub items: Vec<String>,
    pub meshes: usize,
    /// What posing on the skeleton did, or `None` if it was off or the install has no skeleton.
    pub pose: Option<PoseReport>,
    pub textures: Vec<TextureStatus>,
    /// Problems worth showing: models that couldn't be read, and what the
    /// model reader and the texture loader complained about.
    pub warnings: Vec<String>,
    /// The model flattened for the GPU renderer ([`crate::gpu`]); the picture draws from this.
    pub scene: Option<std::sync::Arc<crate::gpu::Scene>>,
}

pub enum Reply {
    Loaded { id: u64, result: Result<Loaded, String> },
    Image { id: u64, view: ViewParams, image: Rgba },
    /// A file the game would use for something the model needs has changed.
    Changed { id: u64 },
    /// Plugins with armour records and how many; with what couldn't be read.
    Plugins { result: Result<PluginList, String> },
    Armours { plugin: String, result: Result<Vec<ArmourRow>, String> },
    Outfit { path: PathBuf, result: Result<Dressed, String> },
}

// ------------------------------------------------------------------ worker

/// A file the model depends on: a game asset path (the winner can change) or
/// a file on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Watch {
    Asset(String),
    File(PathBuf),
}

/// Which file wins for a watched path and when it was last changed.
type Print = Option<(Source, Option<SystemTime>)>;

struct Current {
    id: u64,
    model: Model,
    watched: Vec<(Watch, Print)>,
}

/// A model as read, before posing, with the files it depends on and how they were when it was read.
struct Cached {
    model: Model,
    watched: Vec<(Watch, Print)>,
}

/// Models kept for the next load, so one that hasn't changed isn't read again; past this many,
/// those not used by the latest load are dropped.
const CACHE_LIMIT: usize = 120;

/// The model under `key`, from the cache if every file it depends on is as it was, else read
/// with `read` and kept. Returns a copy to merge and the files it depends on. A model that
/// isn't there or can't be read isn't kept.
fn cached(
    cache: &mut HashMap<String, Cached>,
    resolver: &AssetResolver,
    key: String,
    watch: &Watch,
    read: impl FnOnce() -> Result<Option<Model>, String>,
) -> Result<Option<(Model, Vec<(Watch, Print)>)>, String> {
    if let Some(hit) = cache.get(&key) {
        if hit.watched.iter().all(|(w, print)| Worker::print(resolver, w) == *print) {
            return Ok(Some((hit.model.clone(), hit.watched.clone())));
        }
    }
    cache.remove(&key);
    let Some(model) = read()? else { return Ok(None) };
    let mut files = vec![watch.clone()];
    files.extend(model.textures.iter().map(|t| Watch::Asset(t.path.clone())));
    let mut watched: Vec<(Watch, Print)> = Vec::new();
    add_watched(&mut watched, files.into_iter().map(|w| {
        let print = Worker::print(resolver, &w);
        (w, print)
    }).collect());
    cache.insert(key, Cached { model: model.clone(), watched: watched.clone() });
    Ok(Some((model, watched)))
}

/// Add the files not already there.
fn add_watched(into: &mut Vec<(Watch, Print)>, files: Vec<(Watch, Print)>) {
    for file in files {
        if !into.iter().any(|(w, _)| *w == file.0) {
            into.push(file);
        }
    }
}

struct Worker {
    poll: Duration,
    /// Models read before, by what they are (see [`cached`]).
    cache: HashMap<String, Cached>,
    /// The game's files, and its female and male skeletons (read once with them).
    resolver: Option<(PathBuf, AssetResolver, [Option<Skeleton>; 2])>,
    current: Option<Current>,
    catalog: Option<ArmourCatalog>,
}

/// A model from the game's files with an armour's texture swaps applied, textures resolved.
fn read_asset(resolver: &AssetResolver, path: &str, alts: &[AltTexture]) -> Result<Option<Model>, String> {
    let Some(bytes) = resolver.read_asset(path).map_err(|e| format!("{e:#}"))? else { return Ok(None) };
    let mut nif = skyplug_core::nif::parse(&bytes).map_err(|e| format!("{e:#}"))?;
    armour::apply_alternate_textures(&mut nif, alts);
    Ok(Some(Model::load_shaded(resolver, &nif, MAX_TEXTURE_SIDE)))
}

/// A model file on disk, with its textures resolved through the game's files.
fn read_file(resolver: &AssetResolver, path: &Path) -> Result<Model, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let nif = skyplug_core::nif::parse(&bytes).map_err(|e| format!("{e:#}"))?;
    Ok(Model::load_shaded(resolver, &nif, MAX_TEXTURE_SIDE))
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// A model set as items: each model with the texture swaps its armature applies.
fn items_of(set: armour::ModelSet, name: Option<&str>, origin: &Origin) -> Vec<Item> {
    let slots = set.slots.into_iter().chain(std::iter::repeat(0));
    set.models.into_iter().zip(set.alt_textures).zip(slots).map(|((path, alts), slots)| Item { path, alts, slots, name: name.map(str::to_string), origin: Some(origin.clone()) }).collect()
}

impl Worker {
    fn new(poll: Duration) -> Self {
        Worker { poll, cache: HashMap::new(), resolver: None, current: None, catalog: None }
    }

    fn resolver(&mut self, paths: &GamePaths, fresh: bool) -> Result<(&AssetResolver, &[Option<Skeleton>; 2]), String> {
        let stale = fresh || self.resolver.as_ref().is_none_or(|(data, _, _)| data != &paths.data_dir);
        if stale {
            let resolver = AssetResolver::for_game(paths).map_err(|e| format!("{e:#}"))?;
            let skeletons = [render::load_skeleton_for(&resolver, BodySex::Female), render::load_skeleton_for(&resolver, BodySex::Male)];
            self.resolver = Some((paths.data_dir.clone(), resolver, skeletons));
        } else if let Some((_, r, _)) = &self.resolver {
            r.clear_cache();
        }
        let (_, resolver, skeletons) = self.resolver.as_ref().expect("set above");
        Ok((resolver, skeletons))
    }

    fn print(resolver: &AssetResolver, watch: &Watch) -> Print {
        match watch {
            Watch::File(path) => modified(path).map(|t| (Source::Loose(path.clone()), Some(t))),
            Watch::Asset(name) => resolver.resolve(name).map(|r| {
                let when = match &r.winner {
                    Source::Loose(file) => modified(file),
                    Source::Archive { .. } => None,
                };
                (r.winner, when)
            }),
        }
    }

    fn load(&mut self, id: u64, paths: &GamePaths, request: &Request, fresh: bool) -> Result<Loaded, String> {
        self.resolver(paths, fresh)?;
        if fresh {
            self.cache.clear();
        }
        let Worker { resolver, cache, .. } = self;
        let (_, resolver, skeletons) = resolver.as_ref().expect("set by resolver()");
        let skeleton = skeletons[request.sex as usize].as_ref();
        let mut model = Model::default();
        let mut problems = Vec::new();
        let mut watched: Vec<(Watch, Print)> = Vec::new();
        let mut used = HashSet::new();
        // For each mesh, the index of the item it came from, so the picture can leave an item out.
        let mut groups: Vec<usize> = Vec::new();
        for (index, item) in request.items.iter().enumerate() {
            let on_disk = Path::new(&item.path).is_file();
            let watch = if on_disk { Watch::File(PathBuf::from(&item.path)) } else { Watch::Asset(item.path.clone()) };
            let key = format!("{}|{:?}", item.path, item.alts);
            used.insert(key.clone());
            let read = || if on_disk { read_file(resolver, Path::new(&item.path)).map(Some) } else { read_asset(resolver, &item.path, &item.alts) };
            match cached(cache, resolver, key, &watch, read) {
                Ok(Some((mut m, files))) => {
                    // A weapon is put where the game sheathes it on this body.
                    if let Some(node) = item.origin.as_ref().and_then(|o| o.weapon.as_ref()).and_then(|w| w.kind).and_then(|k| k.sheath_node()) {
                        if !skeleton.is_some_and(|sk| m.attach(sk, node)) {
                            problems.push(format!("{}: the skeleton has no {node} to put it on, so it is drawn at the origin", item.path));
                        }
                    }
                    model.merge(m);
                    groups.resize(model.mesh_count(), index);
                    add_watched(&mut watched, files);
                }
                Ok(None) => {
                    problems.push(format!("{}: the game has no such file", item.path));
                    add_watched(&mut watched, vec![(watch.clone(), Self::print(resolver, &watch))]);
                }
                Err(e) => {
                    problems.push(format!("{}: {e}", item.path));
                    add_watched(&mut watched, vec![(watch.clone(), Self::print(resolver, &watch))]);
                }
            }
        }
        if request.body {
            for asset in request.sex.body() {
                let key = format!("body|{asset}");
                used.insert(key.clone());
                let read = || Ok(Model::from_asset_shaded(resolver, asset, MAX_TEXTURE_SIDE).ok().flatten());
                if let Ok(Some((body, files))) = cached(cache, resolver, key, &Watch::Asset(asset.to_string()), read) {
                    model.merge_underlay(body);
                    add_watched(&mut watched, files);
                }
            }
        }
        // Models of items taken out stay for a while, so putting one back costs nothing.
        if cache.len() > CACHE_LIMIT {
            cache.retain(|k, _| used.contains(k));
        }
        if model.mesh_count() == 0 {
            return Err(if problems.is_empty() { "nothing to draw: no meshes it can read".into() } else { problems.join("\n") });
        }
        let pose = if request.pose { skeleton.map(|sk| model.pose(sk)) } else { None };
        let loaded = Loaded {
            items: request.items.iter().map(|i| i.path.clone()).collect(),
            meshes: model.mesh_count(),
            pose,
            textures: model.textures.clone(),
            warnings: problems.into_iter().chain(model.warnings.iter().cloned()).collect(),
            scene: Some(std::sync::Arc::new(crate::gpu::Scene::from_model_grouped(&model, &groups))),
        };
        self.current = Some(Current { id, model, watched });
        Ok(loaded)
    }

    fn plugins(&mut self, paths: &GamePaths, fresh: bool) -> Result<PluginList, String> {
        self.resolver(paths, fresh)?;
        let catalog = ArmourCatalog::for_game(paths).map_err(|e| format!("{e:#}"))?;
        let result = (catalog.plugins_with_armours(), catalog.problems().to_vec());
        self.catalog = Some(catalog);
        Ok(result)
    }

    fn armours(&self, plugin: &str, sex: BodySex) -> Result<Vec<ArmourRow>, String> {
        let catalog = self.catalog.as_ref().ok_or("the armours haven't been read yet")?;
        let resolver = self.resolver.as_ref().map(|(_, r, _)| r);
        let armours = catalog.armours_in(plugin, resolver).map_err(|e| format!("{e:#}"))?;
        Ok(armours
            .into_iter()
            .map(|a| {
                let name = a.name.clone().filter(|n| !n.is_empty());
                let origin = Origin::of(&a, catalog);
                ArmourRow {
                label: a.label().to_string(),
                slots: a.slot_names().join(", "),
                changes: a.is_override().then(|| a.defined_in.clone()),
                problems: resolver.map(|r| a.visibility_problems(sex, r)).unwrap_or_default(),
                editor_id: a.editor_id,
                female: items_of(a.female, name.as_deref(), &origin),
                male: items_of(a.male, name.as_deref(), &origin),
                }
            })
            .collect())
    }

    /// The models of what the character in a save wears. Reads the armours too if nothing has yet.
    fn outfit(&mut self, path: &Path, paths: &GamePaths, sex: BodySex) -> Result<Dressed, String> {
        let worn = skyplug_core::outfit::read_outfit_from_file(path).map_err(|e| format!("{e:#}"))?;
        self.resolver(paths, false)?;
        if self.catalog.is_none() {
            self.catalog = Some(ArmourCatalog::for_game(paths).map_err(|e| format!("{e:#}"))?);
        }
        let catalog = self.catalog.as_ref().ok_or("the armours haven't been read yet")?;
        let resolver = self.resolver.as_ref().map(|(_, r, _)| r);
        let keys: Vec<_> = worn.worn.iter().map(|w| w.key.clone()).collect();
        let armours = catalog.armours_for(&keys, resolver);
        let weapons = catalog.weapons_for(&keys, resolver);
        let mut notes = Vec::new();
        if worn.skipped > 0 {
            notes.push(format!("Made in game and not shown: {} (enchanted or renamed copies)", worn.skipped));
        }
        let others = keys.len() - armours.len() - weapons.len();
        if others > 0 {
            notes.push(format!("Worn but neither armour nor a weapon, so not shown: {others} (a torch)"));
        }
        let mut pieces: Vec<Piece> = Vec::new();
        for a in armours {
            let label = a.label().to_string();
            let name = a.name.clone().filter(|n| !n.is_empty());
            let origin = Origin::of(&a, catalog);
            let piece = Piece { female: items_of(a.female, name.as_deref(), &origin), male: items_of(a.male, name.as_deref(), &origin) };
            if piece.items(sex).is_empty() {
                notes.push(format!("{label} has no model to show"));
            }
            if !pieces.contains(&piece) {
                pieces.push(piece);
            }
        }
        if pieces.iter().all(|p| p.items(sex).is_empty()) {
            notes.push("nothing the character wears has a model to show".to_string());
        }
        // Weapons come after the armour, each sheathed where the game puts it.
        let mut hidden: Vec<String> = Vec::new();
        for w in weapons {
            let left = worn.worn.iter().find(|x| x.key == w.key).is_some_and(|x| x.left);
            let item = Item {
                path: w.model.clone().unwrap_or_else(|| w.editor_id.clone()),
                alts: Vec::new(),
                slots: 0,
                name: w.name.clone().filter(|n| !n.is_empty()),
                origin: Some(Origin::of_weapon(&w, left)),
            };
            // Every kind of weapon has one sheath node, so the off-hand one would sit in the main
            // one's place: it starts hidden, and can be shown.
            if left {
                hidden.push(item.path.clone());
            }
            pieces.push(Piece::file(item));
        }
        // A model that is also the main weapon's (one dagger in each hand) stays shown.
        let main: Vec<String> = pieces.iter().flat_map(|p| p.female.iter()).filter(|i| i.is_weapon() && !i.origin.as_ref().is_some_and(|o| o.left_hand)).map(|i| i.path.clone()).collect();
        hidden.retain(|p| !main.contains(p));
        Ok(Dressed { pieces, hidden, notes })
    }

    /// The id of the loaded model if a file it uses has changed since last looked.
    fn changed(&mut self) -> Option<u64> {
        let (_, resolver, _) = self.resolver.as_ref()?;
        let current = self.current.as_mut()?;
        resolver.clear_cache();
        let mut any = false;
        for (watch, print) in &mut current.watched {
            let now = Self::print(resolver, watch);
            if now != *print {
                *print = now;
                any = true;
            }
        }
        any.then_some(current.id)
    }
}

/// Keep only the newest `Render` among `jobs`, everything else in order.
fn coalesce(jobs: Vec<Job>) -> Vec<Job> {
    let last = jobs.iter().rposition(|j| matches!(j, Job::Render { .. }));
    jobs.into_iter()
        .enumerate()
        .filter(|(i, j)| !matches!(j, Job::Render { .. }) || Some(*i) == last)
        .map(|(_, j)| j)
        .collect()
}

fn run(jobs: Receiver<Job>, replies: Sender<Reply>, ctx: egui::Context, poll: Duration) {
    let mut worker = Worker::new(poll);
    loop {
        let mut batch = match jobs.recv_timeout(worker.poll) {
            Ok(job) => vec![job],
            Err(RecvTimeoutError::Timeout) => {
                if let Some(id) = worker.changed() {
                    if replies.send(Reply::Changed { id }).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        batch.extend(jobs.try_iter());
        for job in coalesce(batch) {
            let crashed = "this model crashed the reader or the renderer".to_string();
            let on_panic = match &job {
                Job::Load { id, .. } | Job::Render { id, .. } => Reply::Loaded { id: *id, result: Err(crashed) },
                Job::Plugins { .. } => Reply::Plugins { result: Err("reading the plugins crashed".into()) },
                Job::Armours { plugin, .. } => Reply::Armours { plugin: plugin.clone(), result: Err("reading the armours crashed".into()) },
                Job::Outfit { path, .. } => Reply::Outfit { path: path.clone(), result: Err("reading the outfit crashed".into()) },
            };
            // A model that panics the reader or the renderer is an error to show, not the end of the worker.
            let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match job {
                Job::Load { id, paths, request, fresh } => {
                    Some(Reply::Loaded { id, result: worker.load(id, &paths, &request, fresh) })
                }
                Job::Render { id, view } => {
                    let current = worker.current.as_ref().filter(|c| c.id == id)?;
                    let options = Options {
                        width: view.width,
                        height: view.height,
                        supersample: view.supersample,
                        background: [0, 0, 0, 0],
                        ..Options::default()
                    };
                    Some(Reply::Image { id, view, image: render::render(&current.model, &view.camera, &options) })
                }
                Job::Plugins { paths, fresh } => Some(Reply::Plugins { result: worker.plugins(&paths, fresh) }),
                Job::Armours { plugin, sex } => {
                    let result = worker.armours(&plugin, sex);
                    Some(Reply::Armours { plugin, result })
                }
                Job::Outfit { path, paths, sex } => {
                    let result = worker.outfit(&path, &paths, sex);
                    Some(Reply::Outfit { path, result })
                }
            }));
            let reply = match reply {
                Ok(Some(reply)) => reply,
                Ok(None) => continue,
                Err(_) => {
                    worker.current = None;
                    on_panic
                }
            };
            if replies.send(reply).is_err() {
                return;
            }
            ctx.request_repaint();
        }
    }
}

// -------------------------------------------------------------------- view

/// The preview's state and drawing: what to show, the camera, and the last
/// picture the worker made.
pub struct Preview {
    jobs: Sender<Job>,
    replies: Receiver<Reply>,
    items: Vec<Piece>,
    /// Models hidden from the picture but kept in the list, by path.
    hidden: HashSet<String>,
    /// The item whose details are shown, by path.
    selected: Option<String>,
    body: bool,
    /// Whose body, models and skeleton are drawn.
    sex: BodySex,
    /// Pose skinned models on the game's skeleton (on unless turned off).
    pose: bool,
    /// The text being typed to add a model.
    input: String,
    /// Which load the worker's answers belong to.
    id: u64,
    loading: bool,
    loaded: Option<Result<Loaded, String>>,
    camera: Camera,
    picture: Option<egui::TextureHandle>,
    drawn: Option<ViewParams>,
    in_flight: Option<ViewParams>,
    /// The armour picker, while its window is open.
    picker: Option<Picker>,
    /// The hair picker (ADR-0012), which has its own worker.
    hair: crate::hair::HairPicker,
    /// The save whose outfit is being read.
    dressing: Option<PathBuf>,
    /// What to tell about the models: what an outfit leaves out, or why it couldn't be read.
    notices: Vec<String>,
}

/// The armour picker's state: plugins on the left, the chosen one's armours on the right.
#[derive(Default)]
struct Picker {
    /// Plugins with armour records and how many, and what couldn't be read; `None` while reading.
    plugins: Option<Result<PluginList, String>>,
    plugin_filter: String,
    chosen: Option<String>,
    armours: Option<Result<Vec<ArmourRow>, String>>,
    armour_filter: String,
}

const VIEWS: [(&str, f32); 5] = [("Front", 0.0), ("¾", 35.0), ("Right", 90.0), ("Back", 180.0), ("Left", 270.0)];

fn slot_name(slot: usize) -> String {
    ["diffuse", "normal", "glow / skin tint", "height", "environment", "environment mask", "subsurface", "specular"]
        .get(slot)
        .map_or_else(|| format!("slot {slot}"), |s| (*s).to_string())
}

/// `meshes/a/b.nif` for a file picked under `data_dir`, else the path as is.
fn game_path(data_dir: &Path, picked: &Path) -> String {
    match picked.strip_prefix(data_dir) {
        Ok(rel) => rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"),
        Err(_) => picked.display().to_string(),
    }
}

impl Preview {
    pub fn start(ctx: &egui::Context) -> Self {
        Self::start_polling(ctx, POLL)
    }

    fn start_polling(ctx: &egui::Context, poll: Duration) -> Self {
        let (jobs, inbox) = channel();
        let (outbox, replies) = channel();
        let ctx = ctx.clone();
        let hair = crate::hair::HairPicker::start(&ctx);
        std::thread::spawn(move || run(inbox, outbox, ctx, poll));
        Preview {
            jobs,
            replies,
            items: Vec::new(),
            hidden: HashSet::new(),
            selected: None,
            body: false,
            sex: BodySex::Female,
            pose: true,
            input: String::new(),
            id: 0,
            loading: false,
            loaded: None,
            camera: Camera::default(),
            picture: None,
            drawn: None,
            in_flight: None,
            picker: None,
            hair,
            dressing: None,
            notices: Vec::new(),
        }
    }

    /// Anything being read or drawn, for the status bar's spinner.
    pub fn busy(&self) -> bool {
        self.loading || self.in_flight.is_some() || self.dressing.is_some() || self.hair.busy()
    }

    /// The hair picker, for opening it and for what it changed.
    pub fn hair(&mut self) -> &mut crate::hair::HairPicker {
        &mut self.hair
    }

    /// A picture of the current models is on screen.
    pub fn is_drawn(&self) -> bool {
        let on_gpu = matches!(&self.loaded, Some(Ok(l)) if l.scene.is_some()) && !self.loading;
        on_gpu || (self.picture.is_some() && self.drawn.is_some() && !self.busy())
    }

    /// The models being shown.
    #[cfg(test)]
    pub fn items(&self) -> Vec<&str> {
        self.items.iter().flat_map(|p| p.items(self.sex)).map(|i| i.path.as_str()).collect()
    }

    /// Where the camera is.
    #[cfg(test)]
    pub fn camera(&self) -> Camera {
        self.camera
    }

    /// Start over, for another copy of the game.
    pub fn reset(&mut self) {
        self.items.clear();
        self.hidden.clear();
        self.selected = None;
        self.input.clear();
        self.body = false;
        self.sex = BodySex::Female;
        self.pose = true;
        self.id += 1;
        self.loading = false;
        self.loaded = None;
        self.picture = None;
        self.drawn = None;
        self.in_flight = None;
        self.camera = Camera::default();
        self.picker = None;
        self.dressing = None;
        self.notices.clear();
    }

    /// Set what to show, for screenshot mode.
    pub fn show(&mut self, items: Vec<String>, body: bool, paths: &GamePaths) {
        self.hidden.clear();
        self.selected = None;
        self.items = items.iter().map(|i| Piece::file(Item::from(i.as_str()))).collect();
        self.body = body;
        self.load(paths, false);
    }

    /// Add a model (a game path or a file) and load.
    pub fn add(&mut self, item: &str, paths: &GamePaths) {
        let item = item.trim();
        let piece = Piece::file(Item::from(item));
        if !item.is_empty() && !self.items.contains(&piece) {
            self.items.push(piece);
            self.load(paths, false);
        }
    }

    /// Show what the character in a save wears: the worker reads the save and the armours, then
    /// what it finds replaces the models, with the body under them. The body is the character's
    /// `sex` to start with (it can be changed after: the outfit is only where the list begins, and
    /// nothing is written to the save); `beast` is for an Argonian or a Khajiit,
    /// who are drawn with the human models.
    pub fn show_outfit(&mut self, save: &Path, sex: BodySex, beast: bool, paths: &GamePaths) {
        self.items.clear();
        self.hidden.clear();
        self.selected = None;
        self.body = true;
        self.sex = sex;
        self.notices = if beast { vec!["Argonians and Khajiit are drawn with the human models and body".to_string()] } else { Vec::new() };
        self.dressing = Some(save.to_path_buf());
        self.load(paths, false);
        let job = Job::Outfit { path: save.to_path_buf(), paths: Box::new(paths.clone()), sex };
        if self.jobs.send(job).is_err() {
            self.dressing = None;
            self.notices.push("the preview worker stopped".to_string());
        }
    }

    /// Read everything again, archives included.
    pub fn reload(&mut self, paths: &GamePaths) {
        if !self.items.is_empty() {
            self.load(paths, true);
        }
        if self.picker.is_some() {
            self.open_picker(paths, true);
        }
    }

    /// Screenshot mode: the picker open on `plugin`.
    pub fn show_picker(&mut self, plugin: &str, filter: &str, paths: &GamePaths) {
        self.picker = Some(Picker { chosen: Some(plugin.to_string()), armour_filter: filter.to_string(), ..Picker::default() });
        self.open_picker(paths, false);
    }

    /// The picker is open and has read the armours of the plugin chosen in it.
    pub fn picker_ready(&self) -> bool {
        self.picker.as_ref().is_some_and(|p| matches!(p.armours, Some(Ok(_))))
    }

    /// Open the armour picker and read the load order's armours.
    fn open_picker(&mut self, paths: &GamePaths, fresh: bool) {
        let picker = self.picker.get_or_insert_with(Picker::default);
        picker.plugins = None;
        picker.armours = None;
        let chosen = picker.chosen.clone();
        let _ = self.jobs.send(Job::Plugins { paths: Box::new(paths.clone()), fresh });
        if let Some(plugin) = chosen {
            let _ = self.jobs.send(Job::Armours { plugin, sex: self.sex });
        }
    }

    /// Add pieces not already there, and load once.
    fn add_all(&mut self, pieces: &[Piece], paths: &GamePaths) {
        let before = self.items.len();
        for m in pieces {
            if !self.items.contains(m) {
                self.items.push(m.clone());
            }
        }
        if self.items.len() != before {
            self.load(paths, false);
        }
    }

    /// Take away pieces that are there.
    fn remove_all(&mut self, pieces: &[Piece], paths: &GamePaths) {
        let before = self.items.len();
        self.items.retain(|i| !pieces.contains(i));
        if self.items.len() != before {
            self.load(paths, false);
        }
    }

    /// Empty the list, back to typing or picking models by hand.
    fn clear(&mut self, paths: &GamePaths) {
        self.items.clear();
        self.hidden.clear();
        self.selected = None;
        self.notices.clear();
        self.dressing = None;
        self.load(paths, false);
    }

    /// The models to draw: each piece's, on the chosen body.
    fn models(&self) -> Vec<Item> {
        self.items.iter().flat_map(|p| p.items(self.sex).iter().cloned()).collect()
    }

    /// Which of the drawn scene's items are hidden: the positions its meshes are tagged with.
    /// They are positions in the list the drawn scene was made from, which isn't the current
    /// list while a change is loading.
    fn hidden_groups(&self) -> Vec<usize> {
        let drawn: Vec<String> = match &self.loaded {
            Some(Ok(loaded)) => loaded.items.clone(),
            _ => self.models().into_iter().map(|m| m.path).collect(),
        };
        drawn.iter().enumerate().filter(|(_, path)| self.hidden.contains(*path)).map(|(i, _)| i).collect()
    }

    fn load(&mut self, paths: &GamePaths, fresh: bool) {
        self.id += 1;
        self.loading = true;
        self.in_flight = None;
        self.drawn = None;
        if self.items.is_empty() {
            self.loading = false;
            self.loaded = None;
            self.picture = None;
            return;
        }
        let job = Job::Load {
            id: self.id,
            paths: Box::new(paths.clone()),
            request: Request { items: self.models(), body: self.body, pose: self.pose, sex: self.sex },
            fresh,
        };
        if self.jobs.send(job).is_err() {
            self.loading = false;
            self.loaded = Some(Err("the preview worker stopped".into()));
        }
    }

    fn poll(&mut self, ctx: &egui::Context, paths: &GamePaths) {
        let replies: Vec<_> = self.replies.try_iter().collect();
        for reply in replies {
            match reply {
                Reply::Loaded { id, result } if id == self.id => {
                    self.loading = false;
                    self.in_flight = None;
                    self.loaded = Some(result);
                }
                Reply::Image { id, view, image } if id == self.id => {
                    let color = egui::ColorImage::from_rgba_unmultiplied([image.width, image.height], &image.pixels);
                    match &mut self.picture {
                        Some(texture) => texture.set(color, egui::TextureOptions::LINEAR),
                        None => self.picture = Some(ctx.load_texture("model-preview", color, egui::TextureOptions::LINEAR)),
                    }
                    self.drawn = Some(view);
                    self.in_flight = None;
                }
                Reply::Changed { id } if id == self.id && !self.loading => self.load(paths, false),
                Reply::Plugins { result } => {
                    if let Some(picker) = &mut self.picker {
                        picker.plugins = Some(result);
                    }
                }
                Reply::Outfit { path, result } if self.dressing.as_ref() == Some(&path) => {
                    self.dressing = None;
                    match result {
                        Ok(dressed) => {
                            self.items = dressed.pieces;
                            self.hidden.extend(dressed.hidden);
                            self.notices.extend(dressed.notes);
                            self.load(paths, false);
                        }
                        Err(e) => self.notices.push(format!("Couldn't read what the character wears: {e}")),
                    }
                }
                Reply::Armours { plugin, result } => {
                    if let Some(picker) = self.picker.as_mut().filter(|p| p.chosen.as_deref() == Some(plugin.as_str())) {
                        picker.armours = Some(result);
                    }
                }
                _ => {}
            }
        }
    }

    /// The textures and problems as plain text, for Copy Report.
    pub fn report(&self) -> Option<String> {
        let loaded = self.loaded.as_ref()?.as_ref().ok()?;
        let mut out = format!("Model preview ({})\n{}\n", if self.sex == BodySex::Male { "male" } else { "female" }, self.models().iter().map(Item::label).collect::<Vec<_>>().join("\n"));
        if let Some(p) = loaded.pose.filter(|p| p.posed > 0) {
            out.push_str(&format!("posed on the game's skeleton: {} of {} skinned meshes move, by up to {:.1} units\n", p.moved, p.posed, p.largest));
        }
        for t in &loaded.textures {
            let line = match &t.result {
                TextureResult::Found { source, hides } if hides.is_empty() => format!("from {source}"),
                TextureResult::Found { source, hides } => format!("from {source} (hides {})", hides.join(", ")),
                TextureResult::Missing => "MISSING".to_string(),
                TextureResult::Unreadable(why) => format!("UNREADABLE ({why})"),
            };
            out.push_str(&format!("{} {}: {} {line}\n", t.mesh, slot_name(t.slot), t.path));
        }
        for w in &loaded.warnings {
            out.push_str(&format!("warning: {w}\n"));
        }
        Some(out)
    }

    /// Draw the view in `ui`.
    pub fn ui(&mut self, ui: &mut egui::Ui, paths: &GamePaths, colours: &Colours) {
        self.poll(ui.ctx(), paths);
        // Files dropped on the window are added.
        let dropped: Vec<PathBuf> = ui.ctx().input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        for file in dropped.iter().filter(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("nif"))) {
            self.add(&game_path(&paths.data_dir, file), paths);
        }

        self.picker_ui(ui.ctx(), paths, colours);
        self.hair.ui(ui.ctx(), paths, colours);
        ui.add_space(6.0);
        ui.heading("Model Preview");
        ui.add_space(4.0);
        for notice in &self.notices {
            ui.weak(notice);
        }
        let mut to_add = None;
        let mut changed_body = false;
        let mut changed_sex = false;
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.input)
                    .hint_text("meshes/armor/iron/f/cuirass_1.nif")
                    .desired_width((ui.available_width() - 580.0).max(120.0)),
            );
            let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Add").clicked() || entered {
                to_add = Some(std::mem::take(&mut self.input));
            }
            if ui.button("Add Files…").clicked() {
                let meshes = paths.data_dir.join("meshes");
                let start = if meshes.is_dir() { meshes } else { paths.data_dir.clone() };
                let picked = rfd::FileDialog::new()
                    .set_title("Add Models")
                    .add_filter("Skyrim models", &["nif"])
                    .set_directory(start)
                    .pick_files();
                for file in picked.unwrap_or_default() {
                    self.add(&game_path(&paths.data_dir, &file), paths);
                }
            }
            if ui.button("From a Plugin…").on_hover_text("Pick armours from a plugin's records").clicked() {
                self.open_picker(paths, false);
            }
            if ui.button("Hair…").on_hover_text("Choose which hairs the character creation screen offers").clicked() {
                self.hair.open(paths);
            }
            changed_body = ui.checkbox(&mut self.body, "Body").on_hover_text("Draw the installed female body under the model, for scale").changed();
            changed_body |= ui
                .checkbox(&mut self.pose, "Pose")
                .on_hover_text("Pose skinned models on the game's skeleton, as the game does. Off draws them as stored in the file.")
                .changed();
            ui.separator();
            for (sex, name) in [(BodySex::Female, "Female"), (BodySex::Male, "Male")] {
                let button = ui.selectable_label(self.sex == sex, name).on_hover_text("Draw armours and the body as this sex wears them");
                if button.clicked() && self.sex != sex {
                    self.sex = sex;
                    changed_sex = true;
                }
            }
        });
        if let Some(text) = to_add {
            self.add(&text, paths);
        }
        if changed_body || changed_sex {
            self.load(paths, false);
        }
        if changed_sex && self.picker.is_some() {
            // The picker's slot checks are for one body.
            self.open_picker(paths, false);
        }
        ui.separator();

        if self.dressing.is_some() {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Reading what the character wears…");
            });
            return;
        }
        if self.items.is_empty() {
            if self.notices.is_empty() {
                ui.add_space(8.0);
                ui.weak("Type a model's path inside the game's files, or drop .nif files here.");
                ui.weak("Add the pieces of an outfit one after another to see them together.");
            }
            return;
        }

        egui::Panel::right("preview-report")
            .default_size(380.0)
            .resizable(true)
            .show(ui, |ui| {
                // Nothing here is for selecting text (Copy Report has it): labels that took clicks
                // and showed the text cursor made the rows hard to hit.
                ui.style_mut().interaction.selectable_labels = false;
                self.items_ui(ui, paths);
                self.details_ui(ui);
                ui.separator();
                self.report_ui(ui, colours);
            });
        self.picture_ui(ui);
    }

    /// The armour picker: plugins on the left; click an armour on the right to add its models,
    /// click it again to take them away.
    fn picker_ui(&mut self, ctx: &egui::Context, paths: &GamePaths, colours: &Colours) {
        let Some(mut picker) = self.picker.take() else { return };
        let mut open = true;
        let mut choose = None;
        let mut add: Vec<Piece> = Vec::new();
        let mut remove: Vec<Piece> = Vec::new();
        egui::Window::new("Add Armour from a Plugin")
            .id(egui::Id::new("armour-picker"))
            .default_size([760.0, 520.0])
            .default_pos(ctx.content_rect().center() - egui::vec2(380.0, 260.0))
            .collapsible(false)
            .open(&mut open)
            .show(ctx, |ui| {
                egui::Panel::left("picker-plugins").default_size(250.0).resizable(true).show(ui, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut picker.plugin_filter).hint_text("Filter plugins"));
                    ui.add_space(4.0);
                    match &picker.plugins {
                        None => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.weak("Reading the load order…");
                            });
                        }
                        Some(Err(e)) => {
                            ui.colored_label(ui.visuals().error_fg_color, e);
                        }
                        Some(Ok((plugins, problems))) => {
                            let needle = picker.plugin_filter.to_lowercase();
                            egui::ScrollArea::vertical().id_salt("picker-plugin-list").auto_shrink(false).show(ui, |ui| {
                                // Last loaded first: the mods are what's being looked for, not the base game.
                                for (name, n) in plugins.iter().rev().filter(|(name, _)| name.to_lowercase().contains(&needle)) {
                                    let on = picker.chosen.as_deref() == Some(name.as_str());
                                    let row = ui.add(egui::Button::selectable(on, format!("{name}  ({n})")).truncate());
                                    if row.clicked() && !on {
                                        choose = Some(name.clone());
                                    }
                                }
                                for p in problems {
                                    ui.weak(p);
                                }
                            });
                        }
                    }
                });
                ui.add(egui::TextEdit::singleline(&mut picker.armour_filter).hint_text("Filter armours by name"));
                ui.add_space(4.0);
                match (&picker.chosen, &picker.armours) {
                    (None, _) => {
                        ui.weak("Choose a plugin.");
                    }
                    (Some(_), None) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.weak("Reading…");
                        });
                    }
                    (Some(_), Some(Err(e))) => {
                        ui.colored_label(ui.visuals().error_fg_color, e);
                    }
                    (Some(plugin), Some(Ok(rows))) => {
                        let needle = picker.armour_filter.to_lowercase();
                        let shown: Vec<&ArmourRow> = rows
                            .iter()
                            .filter(|r| r.label.to_lowercase().contains(&needle) || r.editor_id.to_lowercase().contains(&needle))
                            .collect();
                        ui.horizontal(|ui| {
                            ui.weak(format!("{} of {} in {plugin}", shown.len(), rows.len()));
                            let all: Vec<Piece> = shown.iter().filter(|r| !r.models(self.sex).is_empty()).map(|r| r.piece()).collect();
                            if ui.button("Add All Shown").on_hover_text("Add every armour listed, for a whole outfit").clicked() {
                                add = all;
                            }
                        });
                        egui::ScrollArea::vertical().id_salt("picker-armour-list").auto_shrink(false).show(ui, |ui| {
                            for r in shown {
                                let models = r.models(self.sex);
                                let in_use = !models.is_empty() && self.items.contains(&r.piece());
                                let mut text = r.label.clone();
                                if !r.slots.is_empty() {
                                    text.push_str(&format!("   {}", r.slots));
                                }
                                if let Some(base) = &r.changes {
                                    text.push_str(&format!("   changes {base}"));
                                }
                                if models.is_empty() {
                                    text.push_str("   no models");
                                }
                                let broken = !r.problems.is_empty();
                                if broken {
                                    text.push_str("   SLOT MISMATCH");
                                }
                                let label = if broken { egui::RichText::new(text).color(colours.missing) } else { egui::RichText::new(text) };
                                let paths_text: Vec<&str> = models.iter().map(|m| m.path.as_str()).collect();
                                let mut hover = format!("{}\n{}", r.editor_id, paths_text.join("\n"));
                                if models.iter().any(|m| !m.alts.is_empty()) {
                                    hover.push_str("\n(wears alternate textures)");
                                }
                                if broken {
                                    hover.push_str(&format!("\n\n{}", r.problems.join("\n")));
                                }
                                let row = ui
                                    .add_enabled(!models.is_empty(), egui::Button::selectable(in_use, label).truncate())
                                    .on_hover_text(hover);
                                if row.clicked() {
                                    if in_use { remove = vec![r.piece()] } else { add = vec![r.piece()] }
                                }
                            }
                        });
                    }
                }
            });
        if let Some(name) = choose {
            picker.chosen = Some(name.clone());
            picker.armours = None;
            let _ = self.jobs.send(Job::Armours { plugin: name, sex: self.sex });
        }
        if open {
            self.picker = Some(picker);
        }
        self.add_all(&add, paths);
        self.remove_all(&remove, paths);
    }

    /// The models in the picture, each with its biped slots, a switch to hide it without taking
    /// it out of the list, and (once per piece) a button to remove it.
    fn items_ui(&mut self, ui: &mut egui::Ui, paths: &GamePaths) {
        ui.add_space(4.0);
        let mut clear = false;
        ui.horizontal(|ui| {
            ui.heading(format!("Items ({})", self.items.iter().map(|p| p.items(self.sex).len()).sum::<usize>()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                clear = ui.button("Clear").on_hover_text("Empty the list and start again by hand").clicked();
            });
        });
        let mut remove = None;
        let mut toggled = false;
        let share = if self.selected.is_some() { 0.3 } else { 0.45 };
        let height = (ui.available_height() * share).max(120.0);
        let (rows, conflicts) = self.rows();
        let (error, warn) = (ui.visuals().error_fg_color, ui.visuals().warn_fg_color);
        let mut select = None;
        egui::ScrollArea::vertical().id_salt("preview-items").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            // Rows touch, so the stripes read as a table.
            ui.spacing_mut().item_spacing.y = 0.0;
            for (stripe, (&(i, n), conflict)) in rows.iter().zip(&conflicts).enumerate() {
                let item = &self.items[i].items(self.sex)[n];
                let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y + 2.0);
                let rect = egui::Rect::from_min_size(ui.cursor().min, row);
                // Registered before the row's own widgets, so their clicks win over the row's.
                let response = ui.interact(rect, ui.id().with(("item", i, n)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                if response.clicked() {
                    select = Some(item.path.clone());
                }
                let selected = self.selected.as_deref() == Some(item.path.as_str());
                let fill = if selected {
                    ui.visuals().selection.bg_fill
                } else if response.hovered() {
                    ui.visuals().widgets.hovered.weak_bg_fill
                } else if stripe % 2 == 1 {
                    ui.visuals().widgets.inactive.weak_bg_fill.gamma_multiply(0.45)
                } else {
                    egui::Color32::TRANSPARENT
                };
                ui.painter().rect_filled(rect, 0.0, fill);
                // The remove button and the slots hold the right edge; the names truncate.
                ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if n == 0 {
                        if ui.small_button("×").on_hover_text("Remove from the list").clicked() {
                            remove = Some(i);
                        }
                    } else {
                        ui.add_space(ui.spacing().interact_size.y);
                    }
                    let slots = item.slot_numbers();
                    if item.is_weapon() {
                        let left = item.origin.as_ref().is_some_and(|o| o.left_hand);
                        ui.weak(if left { "left hand" } else { "right hand" });
                    } else if let Some((hidden, with)) = conflict {
                        let (colour, what) = if *hidden { (warn, "Slot conflict, hidden") } else { (error, "Slot conflict") };
                        ui.label(egui::RichText::new(format!("slot {slots}")).color(colour)).on_hover_text(format!("{what}: {with}"));
                    } else if !slots.is_empty() {
                        ui.weak(format!("slot {slots}"));
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let mut shown = !self.hidden.contains(&item.path);
                        if ui.checkbox(&mut shown, "").on_hover_text(if shown { "Hide" } else { "Show" }).changed() {
                            if shown {
                                self.hidden.remove(&item.path);
                            } else {
                                self.hidden.insert(item.path.clone());
                            }
                            toggled = true;
                        }
                        let file = egui::RichText::new(item.label());
                        let tip = &item.path;
                        match &item.name {
                            Some(name) => {
                                let name = egui::RichText::new(name);
                                ui.label(if shown { name } else { name.weak() }).on_hover_text(tip);
                                ui.add(egui::Label::new(file.weak()).truncate());
                            }
                            None => {
                                ui.add(egui::Label::new(if shown { file } else { file.weak() }).truncate()).on_hover_text(tip);
                            }
                        }
                    });
                });
            }
        });
        if select.is_some() {
            self.selected = select;
        }
        if clear {
            self.clear(paths);
            return;
        }
        if let Some(i) = remove {
            let gone = self.items.remove(i);
            for item in gone.items(self.sex) {
                if !self.items.iter().any(|p| p.items(self.sex).iter().any(|o| o.path == item.path)) {
                    self.hidden.remove(&item.path);
                    if self.selected.as_deref() == Some(item.path.as_str()) {
                        self.selected = None;
                    }
                }
            }
            self.load(paths, false);
        } else if toggled {
            // Nothing to read again: the next frame leaves the item out.
            ui.ctx().request_repaint();
        }
    }

    /// What the game says about the selected item, under the list.
    fn details_ui(&self, ui: &mut egui::Ui) {
        let Some(path) = self.selected.as_deref() else {
            if !self.items.is_empty() {
                ui.weak("Select an item to see its details.");
            }
            return;
        };
        let Some(item) = self.items.iter().flat_map(|p| p.items(self.sex)).find(|i| i.path == path) else { return };
        let (rows, conflicts) = self.rows();
        let conflict = rows
            .iter()
            .zip(&conflicts)
            .find(|(&(i, n), _)| self.items[i].items(self.sex)[n].path == path)
            .and_then(|(_, c)| c.clone());
        ui.separator();
        let height = (ui.available_height() * 0.7).max(120.0);
        egui::ScrollArea::vertical().id_salt("preview-details").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            ui.strong(item.name.as_deref().unwrap_or(&item.label()));
            let stats = stat_rows(item);
            if stats.is_empty() {
                ui.weak("Nothing from the game's records: this model was added by file.");
            }
            egui::Grid::new("preview-details-grid").num_columns(2).spacing([10.0, 3.0]).show(ui, |ui| {
                for (label, value) in stats {
                    ui.weak(label);
                    ui.add(egui::Label::new(value).wrap());
                    ui.end_row();
                }
            });
            if let Some((hidden_item, why)) = conflict {
                let (colour, what) = if hidden_item { (ui.visuals().warn_fg_color, "Slot conflict, hidden") } else { (ui.visuals().error_fg_color, "Slot conflict") };
                ui.add(egui::Label::new(egui::RichText::new(format!("{what}: {why}")).color(colour)).wrap());
            }
        });
    }

    /// The list's rows, each as a piece and which of its models, in order of the lowest slot they
    /// cover (models with none last); and for each, what it conflicts with: another shown model
    /// that covers one of the same slots, and whether it is hidden itself (the conflict is
    /// the one it would make if shown).
    fn rows(&self) -> (Vec<(usize, usize)>, Vec<Option<(bool, String)>>) {
        let mut rows: Vec<(usize, usize)> = Vec::new();
        for (i, piece) in self.items.iter().enumerate() {
            rows.extend((0..piece.items(self.sex).len()).map(|n| (i, n)));
        }
        let item = |&(i, n): &(usize, usize)| &self.items[i].items(self.sex)[n];
        rows.sort_by_key(|r| match item(r).slots {
            0 => u32::MAX,
            mask => mask.trailing_zeros(),
        });
        let shown = |it: &Item| !self.hidden.contains(&it.path);
        let conflicts = rows
            .iter()
            .map(|r| {
                let this = item(r);
                let others: Vec<String> = rows
                    .iter()
                    .map(item)
                    .filter(|o| !std::ptr::eq(*o, this) && shown(o) && o.slots & this.slots != 0)
                    .map(|o| {
                        let shared = (0..32).filter(|b| o.slots & this.slots & (1 << b) != 0).map(|b| (30 + b).to_string()).collect::<Vec<_>>().join(", ");
                        format!("{} (slot {shared})", o.name.as_deref().unwrap_or(&o.path))
                    })
                    .collect();
                (!others.is_empty()).then(|| (!shown(this), format!("shares a slot with {}", others.join(", "))))
            })
            .collect();
        (rows, conflicts)
    }

    fn report_ui(&self, ui: &mut egui::Ui, colours: &Colours) {
        ui.add_space(4.0);
        ui.heading("Textures");
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let loaded = match &self.loaded {
                Some(Ok(loaded)) => loaded,
                Some(Err(e)) => {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                    return;
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak("Reading…");
                    });
                    return;
                }
            };
            ui.weak(format!("{} meshes", loaded.meshes));
            match loaded.pose {
                Some(p) if p.moved > 0 => {
                    ui.weak(format!("Posed on the game's skeleton: {} of {} skinned meshes move, by up to {:.1} units", p.moved, p.posed, p.largest));
                }
                Some(p) if p.posed > 0 => {
                    ui.weak(format!("Posed on the game's skeleton: all {} skinned meshes already fit it", p.posed));
                }
                _ => {}
            }
            let mut last = "";
            for t in &loaded.textures {
                if t.mesh != last {
                    ui.add_space(4.0);
                    ui.strong(&t.mesh);
                    last = &t.mesh;
                }
                let file = t.path.rsplit(['/', '\\']).next().unwrap_or(&t.path);
                match &t.result {
                    TextureResult::Found { source, hides } => {
                        ui.label(format!("{}: {file}", slot_name(t.slot))).on_hover_text(&t.path);
                        ui.colored_label(colours.installed, format!("    {source}"));
                        if !hides.is_empty() {
                            ui.colored_label(colours.disabled, format!("    hides {}", hides.join(", ")));
                        }
                    }
                    TextureResult::Missing => {
                        ui.colored_label(colours.missing, format!("{}: {file}  MISSING", slot_name(t.slot))).on_hover_text(&t.path);
                    }
                    TextureResult::Unreadable(why) => {
                        ui.colored_label(colours.missing, format!("{}: {file}  unreadable: {why}", slot_name(t.slot)));
                    }
                }
            }
            if !loaded.warnings.is_empty() {
                ui.add_space(8.0);
                ui.strong("Problems");
                for w in &loaded.warnings {
                    ui.colored_label(colours.disabled, w);
                }
            }
        });
    }

    fn picture_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (label, azimuth) in VIEWS {
                if ui.button(label).clicked() {
                    self.camera.azimuth = azimuth;
                }
            }
            if ui.button("Reset").on_hover_text("Also: double-click the picture").clicked() {
                self.camera = Camera::default();
            }
            ui.weak("Drag to turn, scroll to zoom");
        });
        let size = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        let ppp = ui.pixels_per_point();

        let mut moving = false;
        if response.dragged() {
            let d = response.drag_delta();
            self.camera.azimuth = (self.camera.azimuth + d.x * 0.5).rem_euclid(360.0);
            self.camera.elevation = (self.camera.elevation + d.y * 0.4).clamp(-85.0, 85.0);
            moving = true;
        }
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.camera.zoom = (self.camera.zoom * (1.0 + scroll * 0.002)).clamp(0.3, 8.0);
                moving = true;
            }
        }
        if response.double_clicked() {
            self.camera = Camera::default();
        }

        // Drawn live on the GPU: the scene, the camera and the size on screen go to a paint callback.
        let gpu_scene = match &self.loaded {
            // While the next load runs, the last scene stays on screen; the new one replaces it.
            Some(Ok(loaded)) => loaded.scene.clone(),
            _ => None,
        };
        if let Some(scene) = gpu_scene {
            let size_px = [(rect.width() * ppp).round().max(1.0) as u32, (rect.height() * ppp).round().max(1.0) as u32];
            ui.painter().add(egui_wgpu::Callback::new_paint_callback(rect, crate::gpu::Paint { scene, camera: self.camera, hidden: self.hidden_groups(), size_px }));
            return;
        }

        // Ask for a picture of the size on screen, in steps of 16 pixels so a
        // window being resized doesn't draw one per pixel.
        let steps = |points: f32| (((points * ppp) / 16.0).round() as usize * 16).clamp(64, 1600);
        let want = ViewParams {
            camera: self.camera,
            width: steps(rect.width()),
            height: steps(rect.height()),
            supersample: if moving { 1 } else { 2 },
        };
        let ready = matches!(self.loaded, Some(Ok(_))) && !self.loading;
        if ready && self.in_flight.is_none() && self.drawn != Some(want) {
            let job = Job::Render { id: self.id, view: want };
            if self.jobs.send(job).is_ok() {
                self.in_flight = Some(want);
            }
        }

        match &self.picture {
            Some(texture) if self.drawn.is_some() => {
                let drawn = self.drawn.unwrap();
                let shown = egui::vec2(drawn.width as f32, drawn.height as f32) / ppp;
                let at = egui::Rect::from_center_size(rect.center(), shown);
                ui.painter().image(texture.id(), at, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
            }
            _ if matches!(self.loaded, Some(Err(_))) => {}
            _ => {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.weak("Reading the model…");
                        });
                    });
                });
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use skyplug_core::steam::Edition;
    use std::time::Instant;

    const QUAD: &[u8] = include_bytes!("../tests/fixtures/quad.nif");
    const RED: &[u8] = include_bytes!("../tests/fixtures/red.dds");
    const PLUGIN: &[u8] = include_bytes!("../tests/fixtures/Fixture.esp");
    const BLUE: &[u8] = include_bytes!("../tests/fixtures/blue.dds");
    const SKELETON: &[u8] = include_bytes!("../tests/fixtures/skeleton_female.nif");

    /// A game folder in a temp dir whose Data holds the fixture quad and its red texture.
    pub(crate) fn fixture_install(name: &str) -> GamePaths {
        let root = std::env::temp_dir().join(format!("arcanaeum_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("game/Data");
        std::fs::create_dir_all(data.join("meshes/fixture")).unwrap();
        std::fs::create_dir_all(data.join("textures/fixture")).unwrap();
        std::fs::create_dir_all(root.join("docs/Saves")).unwrap();
        std::fs::write(data.join("meshes/fixture/quad.nif"), QUAD).unwrap();
        std::fs::write(data.join("textures/fixture/red.dds"), RED).unwrap();
        std::fs::write(data.join("textures/fixture/blue.dds"), BLUE).unwrap();
        // The game's female skeleton, as a pair of bones.
        let skeleton = data.join("meshes/actors/character/character assets female");
        std::fs::create_dir_all(&skeleton).unwrap();
        std::fs::write(skeleton.join("skeleton_female.nif"), SKELETON).unwrap();
        // A plugin with one armour, worn as the fixture quad, and enabled.
        std::fs::write(data.join("Fixture.esp"), PLUGIN).unwrap();
        std::fs::write(root.join("Plugins.txt"), "*Fixture.esp\n").unwrap();
        GamePaths {
            data_dir: data,
            plugins_txt: root.join("Plugins.txt"),
            ccc_path: root.join("game/Skyrim.ccc"),
            saves_dir: root.join("docs/Saves"),
            edition: Edition::Steam,
            prefix: None,
        }
    }

    fn start(poll_ms: u64) -> (Sender<Job>, Receiver<Reply>) {
        let (jobs, inbox) = channel();
        let (outbox, replies) = channel();
        let poll = Duration::from_millis(poll_ms);
        std::thread::spawn(move || run(inbox, outbox, egui::Context::default(), poll));
        (jobs, replies)
    }

    fn load(jobs: &Sender<Job>, paths: &GamePaths, id: u64, items: &[&str]) {
        let request = Request { items: items.iter().map(|s| Item::from(*s)).collect(), body: false, pose: true, sex: BodySex::Female };
        jobs.send(Job::Load { id, paths: Box::new(paths.clone()), request, fresh: false }).unwrap();
    }

    fn view(az: f32) -> ViewParams {
        ViewParams { camera: Camera { azimuth: az, elevation: 0.0, zoom: 1.0 }, width: 64, height: 64, supersample: 1 }
    }

    fn next(replies: &Receiver<Reply>) -> Reply {
        replies.recv_timeout(Duration::from_secs(10)).expect("the worker answers")
    }

    /// How long it takes to change a character's outfit by one item, on a real install:
    /// `ARCANAEUM_SHOT_DATA`, `ARCANAEUM_SHOT_PLUGINS` and `ARCANAEUM_TIME_SAVE` (a save), then
    /// `cargo test reload_timing -- --ignored --nocapture`. Reads only.
    #[test]
    #[ignore = "needs a real install and a save; see the doc comment"]
    fn reload_timing() {
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
        let data = PathBuf::from(var("ARCANAEUM_SHOT_DATA"));
        let game = data.parent().unwrap().to_path_buf();
        let paths = GamePaths {
            data_dir: data,
            plugins_txt: PathBuf::from(var("ARCANAEUM_SHOT_PLUGINS")),
            ccc_path: game.join("Skyrim.ccc"),
            saves_dir: game.join("no-saves/Saves"),
            edition: Edition::Gog,
            prefix: None,
        };
        let mut worker = Worker::new(Duration::from_secs(60));
        let dressed = worker.outfit(Path::new(&var("ARCANAEUM_TIME_SAVE")), &paths, BodySex::Female).expect("the outfit reads");
        let all: Vec<Item> = dressed.pieces.iter().flat_map(|p| p.female.clone()).collect();
        let request = |items: &[Item]| Request { items: items.to_vec(), body: true, pose: true, sex: BodySex::Female };
        let time = |worker: &mut Worker, what: &str, items: &[Item], fresh: bool| {
            let started = Instant::now();
            worker.load(1, &paths, &request(items), fresh).expect("loads");
            println!("{what}: {:?}", started.elapsed());
        };
        println!("{} items", all.len());
        time(&mut worker, "first load, everything", &all, true);
        time(&mut worker, "load again, nothing changed", &all, false);
        time(&mut worker, "remove one item", &all[..all.len() - 1], false);
        time(&mut worker, "add it back", &all, false);
    }

    /// Renders models from a real install on the GPU, offscreen, and writes a PNG, so the result can be
    /// looked at without a window. Reads only. Run with the game and where to write, e.g.:
    /// `ARCANAEUM_SHOT_DATA=".../Skyrim Special Edition/Data" ARCANAEUM_SHOT_PLUGINS=".../Plugins.txt"
    ///  ARCANAEUM_SHOT_MODELS="meshes/a.nif;meshes/b.nif" ARCANAEUM_SHOT_OUT=out.png
    ///  cargo test gpu_shot -- --ignored --nocapture`
    /// Optional: `ARCANAEUM_SHOT_BODY=1`, `ARCANAEUM_SHOT_VIEWS=0,45,90,180`, `ARCANAEUM_SHOT_SIZE=520`,
    /// `ARCANAEUM_SHOT_ZOOM=1`, `ARCANAEUM_SHOT_ELEVATION=6`.
    #[test]
    #[ignore = "needs a real install and a GPU; see the doc comment"]
    fn gpu_shot() {
        let var = |k: &str| std::env::var(k).ok();
        let (Some(data), Some(plugins), Some(models), Some(out)) =
            (var("ARCANAEUM_SHOT_DATA"), var("ARCANAEUM_SHOT_PLUGINS"), var("ARCANAEUM_SHOT_MODELS"), var("ARCANAEUM_SHOT_OUT"))
        else {
            panic!("set ARCANAEUM_SHOT_DATA, _PLUGINS, _MODELS and _OUT");
        };
        let data = PathBuf::from(data);
        let game = data.parent().unwrap().to_path_buf();
        let paths = GamePaths {
            data_dir: data,
            plugins_txt: PathBuf::from(plugins),
            ccc_path: game.join("Skyrim.ccc"),
            saves_dir: game.join("no-saves/Saves"),
            edition: Edition::Gog,
            prefix: None,
        };
        let request = Request {
            items: models.split(';').map(Item::from).collect(),
            body: var("ARCANAEUM_SHOT_BODY").is_some(),
            pose: true,
            sex: BodySex::Female,
        };
        let mut worker = Worker::new(Duration::from_secs(60));
        let loaded = worker.load(1, &paths, &request, true).expect("the models load");
        for w in &loaded.warnings {
            println!("warning: {w}");
        }
        let scene = loaded.scene.expect("a scene");
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).expect("a GPU adapter");
        println!("adapter: {:?}", adapter.get_info().name);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("a device");
        let size: u32 = var("ARCANAEUM_SHOT_SIZE").and_then(|s| s.parse().ok()).unwrap_or(520);
        let zoom: f32 = var("ARCANAEUM_SHOT_ZOOM").and_then(|s| s.parse().ok()).unwrap_or(1.0);
        let elevation: f32 = var("ARCANAEUM_SHOT_ELEVATION").and_then(|s| s.parse().ok()).unwrap_or(6.0);
        let views: Vec<f32> = var("ARCANAEUM_SHOT_VIEWS").unwrap_or("0,45,90,180".into()).split(',').filter_map(|v| v.parse().ok()).collect();
        let mut offscreen = crate::gpu::Offscreen::new(&device, &queue);
        let mut sheet = image::RgbaImage::new(size * views.len() as u32, size);
        for (i, az) in views.iter().enumerate() {
            let camera = Camera { azimuth: *az, elevation, zoom };
            let started = Instant::now();
            let (w, h, pixels) = offscreen.image(&device, &queue, &scene, &camera, [size, size], [38, 41, 50]);
            let first = if i == 0 { " (includes uploading the scene)" } else { "" };
            println!("view {i} ({az} degrees) at {size}px: {:?}{first}", started.elapsed());
            let img = image::RgbaImage::from_raw(w, h, pixels).unwrap();
            image::imageops::replace(&mut sheet, &img, i as u32 * size, 0);
        }
        // A steadier figure: the same view again, a few times.
        let camera = Camera { azimuth: 30.0, elevation, zoom };
        let started = Instant::now();
        for _ in 0..20 {
            offscreen.image(&device, &queue, &scene, &camera, [size, size], [38, 41, 50]);
        }
        println!("20 more pictures at {size}px, each rendered and read back: {:?} each", started.elapsed() / 20);
        sheet.save(&out).expect("write the PNG");
    }

    #[test]
    fn loads_a_model_reports_its_textures_and_draws_it() {
        let paths = fixture_install("preview_load");
        let (jobs, replies) = start(10_000);
        load(&jobs, &paths, 1, &["meshes/fixture/quad.nif"]);
        let Reply::Loaded { id: 1, result: Ok(loaded) } = next(&replies) else { panic!("expected a loaded model") };
        assert_eq!(loaded.meshes, 1);
        // The skeleton was found and the (unskinned) quad needed no posing.
        assert_eq!(loaded.pose, Some(PoseReport::default()));
        let red = loaded.textures.iter().find(|t| t.path.ends_with("red.dds")).unwrap();
        assert_eq!(red.result, TextureResult::Found { source: "loose: textures/fixture/red.dds".into(), hides: vec![] });
        let gone = loaded.textures.iter().find(|t| t.path.ends_with("gone_n.dds")).unwrap();
        assert_eq!(gone.result, TextureResult::Missing);

        jobs.send(Job::Render { id: 1, view: view(0.0) }).unwrap();
        let Reply::Image { image, .. } = next(&replies) else { panic!("expected a picture") };
        assert_eq!((image.width, image.height), (64, 64));
        let centre = &image.pixels[(32 * 64 + 32) * 4..][..4];
        assert!(centre[0] > 100 && centre[1] < 40 && centre[3] == 255, "the quad is red in the middle: {centre:?}");
        assert_eq!(image.pixels[3], 0, "the corner is transparent background");
    }

    #[test]
    fn a_variant_draws_with_its_own_textures() {
        let paths = fixture_install("preview_variant");
        let (jobs, replies) = start(10_000);
        jobs.send(Job::Plugins { paths: Box::new(paths.clone()), fresh: false }).unwrap();
        let _ = next(&replies);
        jobs.send(Job::Armours { plugin: "Fixture.esp".into(), sex: BodySex::Female }).unwrap();
        let Reply::Armours { result: Ok(rows), .. } = next(&replies) else { panic!() };
        let centre = |item: Item, id: u64| {
            let request = Request { items: vec![item], body: false, pose: false, sex: BodySex::Female };
            jobs.send(Job::Load { id, paths: Box::new(paths.clone()), request, fresh: false }).unwrap();
            let Reply::Loaded { result: Ok(loaded), .. } = next(&replies) else { panic!() };
            jobs.send(Job::Render { id, view: view(0.0) }).unwrap();
            let Reply::Image { image, .. } = next(&replies) else { panic!() };
            (image.pixels[(32 * 64 + 32) * 4..][..4].to_vec(), loaded)
        };
        let (base, _) = centre(rows[0].female[0].clone(), 1);
        let (variant, loaded) = centre(rows[1].female[0].clone(), 2);
        assert!(base[0] > 100 && base[2] < 40, "the base armour is red: {base:?}");
        assert!(variant[2] > 100 && variant[0] < 40, "its variant is blue: {variant:?}");
        // The report names the swapped-in texture, not the model's own.
        let diffuse = loaded.textures.iter().find(|t| t.slot == 0).unwrap();
        assert!(diffuse.path.ends_with("blue.dds"), "{}", diffuse.path);
    }

    #[test]
    fn posing_can_be_turned_off() {
        let paths = fixture_install("preview_pose_off");
        let (jobs, replies) = start(10_000);
        let request = Request { items: vec![Item::from("meshes/fixture/quad.nif")], body: false, pose: false, sex: BodySex::Female };
        jobs.send(Job::Load { id: 1, paths: Box::new(paths), request, fresh: false }).unwrap();
        let Reply::Loaded { result: Ok(loaded), .. } = next(&replies) else { panic!() };
        assert_eq!(loaded.pose, None);
    }

    #[test]
    fn a_missing_or_legacy_model_is_an_error_not_a_crash() {
        let paths = fixture_install("preview_errors");
        let (jobs, replies) = start(10_000);
        load(&jobs, &paths, 1, &["meshes/none.nif"]);
        let Reply::Loaded { result: Err(e), .. } = next(&replies) else { panic!() };
        assert!(e.contains("no such file"), "{e}");

        // The fixture with its stream version changed to Fallout 4's 130: not a Skyrim model.
        let mut legacy = QUAD.to_vec();
        let nl = legacy.iter().position(|&b| b == b'\n').unwrap();
        let at = nl + 1 + 4 + 1 + 4 + 4;
        legacy[at..at + 4].copy_from_slice(&130u32.to_le_bytes());
        std::fs::write(paths.data_dir.join("meshes/fixture/other.nif"), legacy).unwrap();
        load(&jobs, &paths, 2, &["meshes/fixture/other.nif"]);
        let Reply::Loaded { result: Err(e), .. } = next(&replies) else { panic!() };
        assert!(e.contains("isn't Skyrim SE's"), "{e}");

        // Skyrim LE's 83 is read, not refused (ADR-0016).
        let mut le = QUAD.to_vec();
        le[at..at + 4].copy_from_slice(&83u32.to_le_bytes());
        std::fs::write(paths.data_dir.join("meshes/fixture/le.nif"), le).unwrap();
        load(&jobs, &paths, 4, &["meshes/fixture/le.nif"]);
        let Reply::Loaded { result: Ok(loaded), .. } = next(&replies) else { panic!("an LE model should load") };
        assert_eq!(loaded.meshes, 1);

        // One good model and one bad: the good one still draws, with the bad one listed.
        load(&jobs, &paths, 3, &["meshes/fixture/quad.nif", "meshes/none.nif"]);
        let Reply::Loaded { result: Ok(loaded), .. } = next(&replies) else { panic!() };
        assert!(loaded.warnings.iter().any(|w| w.contains("none.nif")), "{:?}", loaded.warnings);
    }

    #[test]
    fn only_the_newest_picture_asked_for_is_drawn_and_stale_ones_are_dropped() {
        let paths = fixture_install("preview_coalesce");
        let (jobs, replies) = start(10_000);
        load(&jobs, &paths, 1, &["meshes/fixture/quad.nif"]);
        let _ = next(&replies);
        // A burst of 40 pictures asked for at once, as a drag does.
        for i in 0..40 {
            jobs.send(Job::Render { id: 1, view: view(i as f32) }).unwrap();
        }
        let mut last = None;
        let mut count = 0;
        while let Ok(Reply::Image { view, .. }) = replies.recv_timeout(Duration::from_millis(1500)) {
            last = Some(view.camera.azimuth);
            count += 1;
        }
        assert_eq!(last, Some(39.0), "the newest request is answered");
        assert!(count < 40, "drew {count} pictures for 40 requests");
        // A picture for a load that isn't current is not drawn.
        jobs.send(Job::Render { id: 99, view: view(0.0) }).unwrap();
        assert!(replies.recv_timeout(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn a_changed_texture_is_noticed_and_so_is_a_new_one_overriding_an_archive() {
        let paths = fixture_install("preview_watch");
        let (jobs, replies) = start(50);
        load(&jobs, &paths, 1, &["meshes/fixture/quad.nif"]);
        assert!(matches!(next(&replies), Reply::Loaded { result: Ok(_), .. }));
        assert!(replies.recv_timeout(Duration::from_millis(300)).is_err(), "nothing changed yet");

        // The texture is saved again, later.
        let file = std::fs::File::options().write(true).open(paths.data_dir.join("textures/fixture/red.dds")).unwrap();
        file.set_modified(SystemTime::now() + Duration::from_secs(60)).unwrap();
        let started = Instant::now();
        loop {
            match replies.recv_timeout(Duration::from_secs(5)) {
                Ok(Reply::Changed { id: 1 }) => break,
                Ok(_) => {}
                Err(_) => panic!("no change noticed after {:?}", started.elapsed()),
            }
        }
        // Once told, it doesn't repeat.
        assert!(replies.recv_timeout(Duration::from_millis(300)).is_err());

        // The missing normal map appears as a new loose file.
        std::fs::write(paths.data_dir.join("textures/fixture/gone_n.dds"), RED).unwrap();
        assert!(matches!(replies.recv_timeout(Duration::from_secs(5)), Ok(Reply::Changed { id: 1 })));
    }

    #[test]
    fn an_outfit_from_a_file_that_is_not_a_save_is_an_error_not_a_crash() {
        let paths = fixture_install("preview_outfit");
        let (jobs, replies) = start(10_000);
        let save = paths.data_dir.join("not-a-save.ess");
        std::fs::write(&save, b"not a save").unwrap();
        jobs.send(Job::Outfit { path: save.clone(), paths: Box::new(paths), sex: BodySex::Female }).unwrap();
        let Reply::Outfit { path, result: Err(e) } = next(&replies) else { panic!() };
        assert_eq!(path, save);
        assert!(e.contains("not a Skyrim save") || e.contains("unexpected end"), "{e}");
    }

    #[test]
    fn the_armours_of_a_plugin_are_listed_with_their_models() {
        let paths = fixture_install("preview_armours");
        let (jobs, replies) = start(10_000);
        // Asked before the catalog is read: an error, not a hang or a crash.
        jobs.send(Job::Armours { plugin: "Fixture.esp".into(), sex: BodySex::Female }).unwrap();
        let Reply::Armours { result: Err(e), .. } = next(&replies) else { panic!() };
        assert!(e.contains("haven't been read"), "{e}");

        jobs.send(Job::Plugins { paths: Box::new(paths.clone()), fresh: false }).unwrap();
        let Reply::Plugins { result: Ok((plugins, problems)) } = next(&replies) else { panic!() };
        assert_eq!(plugins, [("Fixture.esp".to_string(), 2)]);
        assert!(problems.is_empty(), "{problems:?}");

        jobs.send(Job::Armours { plugin: "Fixture.esp".into(), sex: BodySex::Female }).unwrap();
        let Reply::Armours { plugin, result: Ok(rows) } = next(&replies) else { panic!() };
        assert_eq!(plugin, "Fixture.esp");
        assert_eq!(rows.len(), 2);
        let origin = Origin { editor_id: "FixtureCuirass".into(), plugin: "Fixture.esp".into(), defined_in: "Fixture.esp".into(), form_id: 0x801, stats: armour::ArmourStats { kind: Some(armour::ArmourKind::Heavy), ..Default::default() }, survival: false, weapon: None, left_hand: false };
        assert_eq!(
            rows[0],
            ArmourRow {
                label: "Fixture Cuirass".into(),
                editor_id: "FixtureCuirass".into(),
                slots: "Body".into(),
                female: vec![Item { name: Some("Fixture Cuirass".into()), origin: Some(origin.clone()), ..Item::from("meshes/fixture/quad.nif") }],
                male: vec![Item { name: Some("Fixture Cuirass".into()), origin: Some(origin.clone()), ..Item::from("meshes/fixture/quad.nif") }],
                changes: None,
                problems: vec![]
            }
        );
        // The variant wears the same model with a texture swap, so it is a different item.
        assert_eq!(rows[1].label, "Fixture Cuirass Alt");
        assert_eq!(rows[1].female[0].path, "meshes/fixture/quad.nif");
        assert_eq!(rows[1].female[0].alts.len(), 1);
        assert_eq!(rows[1].female[0].alts[0].shape, "Quad");
        assert_eq!(rows[1].female[0].alts[0].textures[0], "textures/fixture/blue.dds");
        assert_ne!(rows[0].female[0], rows[1].female[0]);
        jobs.send(Job::Armours { plugin: "Nope.esp".into(), sex: BodySex::Female }).unwrap();
        let Reply::Armours { result: Err(e), .. } = next(&replies) else { panic!() };
        assert!(e.contains("isn't in the load order"), "{e}");
    }

    #[test]
    fn coalescing_keeps_the_newest_render_and_everything_else_in_order() {
        let paths = fixture_install("preview_coalesce_unit");
        let req = || Request { items: vec![], body: false, pose: true, sex: BodySex::Female };
        let load = |id| Job::Load { id, paths: Box::new(paths.clone()), request: req(), fresh: false };
        let render = |id, az| Job::Render { id, view: view(az) };
        let armours = || Job::Armours { plugin: "A.esp".into(), sex: BodySex::Female };
        let out = coalesce(vec![render(1, 1.0), load(2), render(2, 2.0), armours(), render(2, 3.0), load(3)]);
        let shape: Vec<_> = out
            .iter()
            .map(|j| match j {
                Job::Load { id, .. } => format!("load {id}"),
                Job::Render { view, .. } => format!("render {}", view.camera.azimuth),
                Job::Plugins { .. } => "plugins".to_string(),
                Job::Outfit { .. } => "outfit".to_string(),
                Job::Armours { plugin, .. } => format!("armours {plugin}"),
            })
            .collect();
        assert_eq!(shape, ["load 2", "armours A.esp", "render 3", "load 3"]);
    }

    #[test]
    fn an_item_names_its_biped_slots_by_number() {
        let item = Item { slots: 0b11 | (1 << 11), ..Item::from("meshes/a.nif") };
        assert_eq!(item.slot_numbers(), "30, 31, 41");
        assert_eq!(Item::from("meshes/a.nif").slot_numbers(), "");
    }

    #[test]
    fn a_hidden_item_is_marked_for_the_picture_to_skip() {
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        let (a, b) = (Item::from("meshes/a.nif"), Item::from("meshes/b.nif"));
        preview.items = vec![Piece::file(a), Piece::file(b)];
        preview.hidden.insert("meshes/a.nif".into());
        assert_eq!(preview.items.len(), 2);
        assert_eq!(preview.models().len(), 2);
        assert_eq!(preview.hidden_groups(), [0]);
    }

    #[test]
    fn items_are_ordered_by_slot_and_a_shared_slot_is_a_conflict() {
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        let at = |path: &str, slots: u32| Item { slots, ..Item::from(path) };
        // Slots 32 (bit 2), 31 (bit 1) and 32 and 33 (bits 2, 3), and one with no slot.
        preview.items = vec![
            Piece::file(at("meshes/body.nif", 1 << 2)),
            Piece::file(at("meshes/file.nif", 0)),
            Piece::file(at("meshes/hair.nif", 1 << 1)),
            Piece::file(at("meshes/robe.nif", (1 << 2) | (1 << 3))),
        ];
        let (rows, conflicts) = preview.rows();
        assert_eq!(rows, [(2, 0), (0, 0), (3, 0), (1, 0)]);
        assert_eq!(conflicts[0], None);
        assert!(conflicts[1].as_ref().unwrap().1.contains("meshes/robe.nif (slot 32)"));
        assert!(conflicts[2].as_ref().unwrap().1.contains("meshes/body.nif (slot 32)"));
        assert_eq!(conflicts[3], None);
        // A hidden model is no one's conflict, but is marked as one it would make.
        preview.hidden.insert("meshes/robe.nif".into());
        let (rows, conflicts) = preview.rows();
        assert_eq!(rows, [(2, 0), (0, 0), (3, 0), (1, 0)]);
        assert_eq!(conflicts[0], None);
        assert_eq!(conflicts[1], None);
        let (hidden, why) = conflicts[2].clone().unwrap();
        assert!(hidden && why.contains("meshes/body.nif (slot 32)"));
    }

    #[test]
    fn a_model_is_read_once_until_a_file_it_uses_changes() {
        let paths = fixture_install("preview_cache");
        let mut worker = Worker::new(Duration::from_secs(60));
        let request = Request { items: vec![Item::from("meshes/fixture/quad.nif")], body: false, pose: false, sex: BodySex::Female };
        let centre = |worker: &Worker| {
            let options = Options { width: 64, height: 64, supersample: 1, background: [0, 0, 0, 0], ..Options::default() };
            let image = render::render(&worker.current.as_ref().unwrap().model, &Camera::default(), &options);
            image.pixels[(32 * 64 + 32) * 4..][..4].to_vec()
        };
        worker.load(1, &paths, &request, false).unwrap();
        let red = centre(&worker);
        assert!(red[0] > 100 && red[2] < 40, "{red:?}");
        assert_eq!(worker.cache.len(), 1);

        // Loaded again, nothing changed: the same model is used, not read again.
        let before = worker.cache.values().next().unwrap().watched.clone();
        worker.load(2, &paths, &request, false).unwrap();
        assert_eq!(worker.cache.len(), 1);
        assert_eq!(worker.cache.values().next().unwrap().watched, before);
        assert_eq!(centre(&worker), red);

        // The texture is replaced on disk: the next load reads the model again and sees it.
        let texture = paths.data_dir.join("textures/fixture/red.dds");
        std::fs::write(&texture, BLUE).unwrap();
        std::fs::File::options().write(true).open(&texture).unwrap().set_modified(SystemTime::now() + Duration::from_secs(60)).unwrap();
        worker.load(3, &paths, &request, false).unwrap();
        let blue = centre(&worker);
        assert!(blue[2] > 100 && blue[0] < 40, "{blue:?}");
        assert_eq!(worker.cache.len(), 1);

        // Taking the item out keeps its model; a reload from scratch drops it.
        let none = Request { items: vec![Item::from("meshes/fixture/missing.nif")], ..request.clone() };
        let _ = worker.load(4, &paths, &none, false);
        assert_eq!(worker.cache.len(), 1);
        worker.load(5, &paths, &request, true).unwrap();
        assert_eq!(worker.cache.len(), 1);
    }

    #[test]
    fn hiding_follows_the_list_the_drawn_scene_was_made_from() {
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        // The picture on screen was made from a, b, c; a new load (without a) is still running.
        preview.loaded = Some(Ok(Loaded {
            items: ["meshes/a.nif", "meshes/b.nif", "meshes/c.nif"].map(String::from).to_vec(),
            meshes: 3,
            pose: None,
            textures: Vec::new(),
            warnings: Vec::new(),
            scene: None,
        }));
        preview.items = vec![Piece::file(Item::from("meshes/b.nif")), Piece::file(Item::from("meshes/c.nif"))];
        preview.hidden.insert("meshes/c.nif".into());
        assert_eq!(preview.hidden_groups(), [2], "c is the third mesh group of what is drawn, not the second of the list");
    }

    /// The pixel position of the text `text` in a frame's output.
    fn text_at(output: &egui::FullOutput, text: &str) -> Option<egui::Pos2> {
        fn find(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.galley.rect.translate(t.pos.to_vec2()).center()),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }
        output.shapes.iter().rev().find_map(|s| find(&s.shape, text))
    }

    #[test]
    fn clicking_the_text_of_a_row_selects_it_and_shows_a_pointer() {
        let paths = fixture_install("preview_select");
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        let colours = crate::table::SkinColours::default().resolve(&egui::Visuals::dark());
        let named = |name: &str, file: &str| Item { name: Some(name.into()), ..Item::from(file) };
        preview.items = vec![Piece::file(named("Fixture Cuirass", "meshes/fixture/a.nif")), Piece::file(named("Fixture Boots", "meshes/fixture/b.nif"))];
        let frame = |preview: &mut Preview, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 768.0))), events, ..Default::default() };
            ctx.run_ui(input, |ui| preview.ui(ui, &paths, &colours))
        };
        let button = |at, pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };

        // On the name of the second row (the rows are in order of slot, and these have none).
        let at = text_at(&frame(&mut preview, Vec::new()), "Fixture Boots").expect("the row is drawn");
        let moved = frame(&mut preview, vec![egui::Event::PointerMoved(at)]);
        assert_eq!(moved.platform_output.cursor_icon, egui::CursorIcon::PointingHand, "a row isn't a text field");
        frame(&mut preview, vec![button(at, true)]);
        frame(&mut preview, vec![button(at, false)]);
        assert_eq!(preview.selected.as_deref(), Some("meshes/fixture/b.nif"));

        // The other row, by its file name, which is dim text.
        let at = text_at(&frame(&mut preview, Vec::new()), "a.nif").expect("the file name is drawn");
        frame(&mut preview, vec![egui::Event::PointerMoved(at)]);
        frame(&mut preview, vec![button(at, true)]);
        frame(&mut preview, vec![button(at, false)]);
        assert_eq!(preview.selected.as_deref(), Some("meshes/fixture/a.nif"));
    }

    #[test]
    fn an_item_is_described_by_what_the_game_says_about_it() {
        use armour::{ArmourKind, ArmourStats, EnchantEffect, Enchantment};
        let stats = ArmourStats {
            kind: Some(ArmourKind::Heavy),
            rating: 25.0,
            weight: 28.5,
            value: 125,
            keywords: ["ArmorMaterialIron", "ArmorCuirass", "VendorItemArmor"].map(String::from).to_vec(),
            enchantment: Some(Enchantment { name: "Fortify Sneak".into(), effects: vec![EnchantEffect { name: "Fortify Sneak".into(), magnitude: 15.0, duration: 30 }] }),
        };
        let origin = Origin { editor_id: "ArmorIronCuirass".into(), plugin: "Skyrim.esm".into(), defined_in: "Skyrim.esm".into(), form_id: 0x12E49, stats, survival: false, weapon: None, left_hand: false };
        let item = Item { slots: 1 << 2, origin: Some(origin), ..Item::from("meshes/a.nif") };
        let rows = stat_rows(&item);
        let get = |label: &str| rows.iter().find(|(l, _)| *l == label).map(|(_, v)| v.as_str());
        assert_eq!(get("Type"), Some("Heavy armour, Cuirass"));
        assert_eq!(get("Material"), Some("Iron"));
        assert_eq!(get("Armour rating"), Some("25"));
        assert_eq!(get("Weight"), Some("28.5"));
        assert_eq!(get("Value"), Some("125 gold"));
        assert_eq!(get("Slot"), Some("32 Body"));
        assert_eq!(get("Mod"), Some("Skyrim.esm"));
        assert_eq!(get("Enchantment"), Some("Fortify Sneak 15 for 30 s"), "an effect named as its enchantment is one row");
        assert_eq!(get("Changed by"), None, "the plugin that adds it is the one that changes it");
        // A model added by file has no record to describe.
        assert!(stat_rows(&Item::from("meshes/b.nif")).is_empty());
    }

    #[test]
    fn survival_warmth_is_the_keywords_tier_and_only_with_survival_mode() {
        let item = |slots: u32, keywords: &[&str], survival: bool| Item {
            slots,
            origin: Some(Origin {
                editor_id: "X".into(),
                plugin: "A.esp".into(),
                defined_in: "A.esp".into(),
                form_id: 1,
                stats: armour::ArmourStats { keywords: keywords.iter().map(|k| k.to_string()).collect(), ..Default::default() },
                survival,
                weapon: None,
                left_hand: false,
            }),
            ..Item::from("meshes/a.nif")
        };
        let warmth = |i: &Item| stat_rows(i).into_iter().find(|(l, _)| *l == "Survival warmth").map(|(_, v)| v);
        let body = 1 << 2;
        assert_eq!(warmth(&item(body, &["Survival_ArmorWarm"], true)).as_deref(), Some("Warm"));
        assert_eq!(warmth(&item(body, &["Survival_ArmorCold"], true)).as_deref(), Some("Cold"));
        assert_eq!(warmth(&item(body, &[], true)).as_deref(), Some("Normal"));
        assert_eq!(warmth(&item(body, &["Survival_ArmorWarm", "Survival_BodyAndHead"], true)).as_deref(), Some("Warm, counts for body and head"));
        // A hood sits on the hair slot (31), and still counts as headwear.
        assert_eq!(warmth(&item(1 << 1, &[], true)).as_deref(), Some("Normal"));
        // A ring (slot 36) isn't warmed with, unless the game says so.
        assert_eq!(warmth(&item(1 << 6, &[], true)), None);
        // Without Survival Mode there is no such row at all.
        assert_eq!(warmth(&item(body, &["Survival_ArmorWarm"], false)), None);
    }

    fn dagger() -> Item {
        let stats = armour::WeaponStats {
            kind: Some(armour::WeaponKind::OneHandDagger),
            damage: 4,
            speed: 1.3,
            reach: 0.7,
            crit_damage: 2,
            weight: 2.0,
            value: 10,
            keywords: vec!["WeapMaterialIron".into(), "WeapTypeDagger".into()],
            enchantment: None,
        };
        let origin = Origin {
            editor_id: "IronDagger".into(),
            plugin: "Skyrim.esm".into(),
            defined_in: "Skyrim.esm".into(),
            form_id: 0x12EB7,
            stats: Default::default(),
            survival: false,
            weapon: Some(stats),
            left_hand: false,
        };
        Item { name: Some("Iron Dagger".into()), origin: Some(origin), ..Item::from("meshes/weapons/iron/irondagger.nif") }
    }

    #[test]
    fn a_weapon_is_described_by_its_type_damage_speed_and_reach() {
        let rows = stat_rows(&dagger());
        let get = |label: &str| rows.iter().find(|(l, _)| *l == label).map(|(_, v)| v.as_str());
        assert_eq!(get("Type"), Some("One-handed dagger"));
        assert_eq!(get("Held in"), Some("Right hand (main)"));
        assert_eq!(get("Material"), Some("Iron"));
        assert_eq!(get("Damage"), Some("4"));
        assert_eq!(get("Speed"), Some("1.3"));
        assert_eq!(get("Reach"), Some("0.7"));
        assert_eq!(get("Value"), Some("10 gold"));
        // An armour's rows don't belong to it.
        assert_eq!(get("Armour rating"), None);
        // The off-hand one says so.
        let mut off = dagger();
        off.origin.as_mut().unwrap().left_hand = true;
        let rows = stat_rows(&off);
        assert_eq!(rows.iter().find(|(l, _)| *l == "Held in").map(|(_, v)| v.as_str()), Some("Left hand (off-hand)"));
    }

    #[test]
    fn a_weapon_is_drawn_with_the_rest_and_can_be_hidden() {
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        preview.items = vec![Piece::file(Item::from("meshes/a.nif")), Piece::file(dagger())];
        assert!(dagger().is_weapon() && !Item::from("meshes/a.nif").is_weapon());
        assert_eq!(preview.rows().0.len(), 2);
        assert_eq!(preview.models().len(), 2, "the picture is made from the weapon too");
        preview.hidden.insert("meshes/weapons/iron/irondagger.nif".into());
        assert_eq!(preview.hidden_groups(), [1]);
    }

    #[test]
    fn a_piece_has_the_models_of_each_body() {
        let (f, m) = (Item::from("meshes/f.nif"), Item::from("meshes/m.nif"));
        let armour = Piece { female: vec![f.clone()], male: vec![m.clone()] };
        assert_eq!(armour.items(BodySex::Female), std::slice::from_ref(&f));
        assert_eq!(armour.items(BodySex::Male), [m]);
        // A file is what it is on either body.
        let file = Piece::file(f.clone());
        assert_eq!(file.items(BodySex::Female), file.items(BodySex::Male));
    }

    #[test]
    fn a_characters_outfit_is_only_where_the_list_starts() {
        let paths = fixture_install("preview_sex_lock");
        let mut preview = Preview::start(&egui::Context::default());
        assert_eq!(preview.sex, BodySex::Female);

        // The character's body is the first one shown, and the pieces know both bodies' models.
        preview.show_outfit(Path::new("not-a-save.ess"), BodySex::Male, false, &paths);
        assert!(preview.sex == BodySex::Male && preview.body);
        assert!(preview.notices.is_empty());
        let piece = Piece { female: vec![Item::from("meshes/f.nif")], male: vec![Item::from("meshes/m.nif")] };
        preview.items = vec![piece.clone()];
        assert_eq!(preview.items(), ["meshes/m.nif"]);

        // It can be switched with the outfit in place, and the same pieces show the other models.
        preview.sex = BodySex::Female;
        assert_eq!(preview.items(), ["meshes/f.nif"]);

        // Pieces from the picker are removed one by one without changing the body.
        preview.remove_all(&[piece], &paths);
        assert!(preview.items.is_empty());
        assert_eq!(preview.sex, BodySex::Female);

        // Clear empties the list and the notices, whatever was there.
        preview.show_outfit(Path::new("not-a-save.ess"), BodySex::Female, true, &paths);
        assert_eq!(preview.notices.len(), 1, "Argonians and Khajiit are drawn as human, and the view says so");
        preview.items = vec![Piece::file(Item::from("meshes/a.nif"))];
        preview.hidden.insert("meshes/a.nif".into());
        preview.clear(&paths);
        assert!(preview.items.is_empty() && preview.hidden.is_empty() && preview.notices.is_empty());
        assert!(preview.dressing.is_none());

        preview.reset();
        assert_eq!(preview.sex, BodySex::Female);
    }

    #[test]
    fn a_load_draws_the_chosen_bodys_skeleton_and_body() {
        // The fixture install has the female skeleton only: a man's models are drawn unposed
        // (the report says so), a woman's are posed.
        let paths = fixture_install("preview_sex_skeleton");
        let (jobs, replies) = start(10_000);
        for (id, sex, posed) in [(1, BodySex::Female, true), (2, BodySex::Male, false)] {
            let request = Request { items: vec![Item::from("meshes/fixture/quad.nif")], body: false, pose: true, sex };
            jobs.send(Job::Load { id, paths: Box::new(paths.clone()), request, fresh: false }).unwrap();
            let Reply::Loaded { result: Ok(loaded), .. } = next(&replies) else { panic!() };
            assert_eq!(loaded.pose.is_some(), posed, "{sex:?}");
        }
    }

    #[test]
    fn picked_files_become_game_paths() {
        let data = Path::new("/games/Skyrim/Data");
        assert_eq!(game_path(data, Path::new("/games/Skyrim/Data/meshes/a/b.nif")), "meshes/a/b.nif");
        assert_eq!(game_path(data, Path::new("/elsewhere/c.nif")), "/elsewhere/c.nif");
    }
}
