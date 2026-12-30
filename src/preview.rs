//! Previewing models (ADR-0009): a view that draws a Skyrim model with the
//! textures the game would use, and says where each texture comes from.
//!
//! Reading models, decoding textures and drawing all happen on a worker
//! thread of their own (ADR-0002), driven by [`Job`]s and answering with
//! [`Reply`]s. Orbiting asks for a new picture on every frame, so the worker
//! keeps only the newest picture asked for. It also watches the files a model
//! uses, and says when the file the game would use for one of them changes,
//! so a recoloured texture shows up as it is saved.

use crate::dropdown::{Dropdown, Row};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, SystemTime};

use skyplug_core::armour::{self, AltTexture, ArmourCatalog, BodySex};
use skyplug_core::hair::{HairCatalog, PartKind, ShapeFiles};
use crate::sculpt::{Mode as BrushMode, Sculpt};
use crate::fitjob::{self, FitMethod, WrapKey, WrapSettings, WrapView};
use skyplug_core::assets::{AssetResolver, Source};
use skyplug_core::dds::Rgba;
use skyplug_core::armour::FormKey;
use skyplug_core::nif::Skeleton;
use skyplug_core::npc::{NpcCatalog, NpcEntry};
use skyplug_core::outfit::WornItem;
use skyplug_core::paint::{self, Area, Layer, Overlay, TintMask};
use skyplug_core::render::{self, Camera, Model, Options, PoseReport, TextureResult, TextureStatus, Tint};
use skyplug_core::GamePaths;

use crate::character::{Looks, Who};
use crate::lookedit::{Adjusted, LookEditor, Opened};
use crate::npcstats::StatsView;
use crate::paintedit::{Offer, PaintEditor};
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

/// What the panel beside the picture shows, by its tabs (ADR-0059).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SideTab {
    /// The models, the selected one's details and the textures.
    #[default]
    Items,
    /// The character: head, hair and paint.
    Character,
    /// What a plugin's character can do (ADR-0062).
    Stats,
    /// What a plugin's character has to say, as a tree in the picture's place (ADR-0065).
    Dialogue,
}

impl SideTab {
    const ALL: [SideTab; 4] = [SideTab::Items, SideTab::Character, SideTab::Stats, SideTab::Dialogue];

    fn label(self) -> &'static str {
        match self {
            SideTab::Items => "Items",
            SideTab::Character => "Character",
            SideTab::Stats => "Stats",
            SideTab::Dialogue => "Dialogue",
        }
    }
}

/// What the panel on the left has to choose from, by its tabs (ADR-0061).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum BrowseTab {
    /// The armours of a plugin.
    #[default]
    Armour,
    /// The weapons of a plugin (ADR-0063).
    Weapons,
    /// The characters of the game and the mods.
    Npcs,
}

/// What a picker lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Armour,
    Weapons,
}

impl BrowseTab {
    const ALL: [BrowseTab; 3] = [BrowseTab::Armour, BrowseTab::Weapons, BrowseTab::Npcs];

    fn label(self) -> &'static str {
        match self {
            BrowseTab::Armour => "Armour",
            BrowseTab::Weapons => "Weapons",
            BrowseTab::Npcs => "NPCs",
        }
    }
}

/// The order the item list is shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ItemSort {
    /// By the lowest biped slot, the order the game layers armour in.
    #[default]
    Slot,
    Name,
    /// Edited items first, then by slot.
    Edited,
}

impl ItemSort {
    const ALL: [ItemSort; 3] = [ItemSort::Slot, ItemSort::Name, ItemSort::Edited];

    fn label(self) -> &'static str {
        match self {
            ItemSort::Slot => "Slot",
            ItemSort::Name => "Name",
            ItemSort::Edited => "Edited",
        }
    }
}

/// One effect of an enchantment as the group window holds it.
fn effect_of(e: &armour::EnchantEffect, from: Option<String>) -> crate::groups::Effect {
    crate::groups::Effect { plugin: e.effect.plugin.clone(), id: e.effect.id, name: e.name.clone(), magnitude: e.magnitude, area: e.area, duration: e.duration, from }
}

/// A forge recipe as the group window holds its ingredients.
fn ingredients_of(r: &armour::Recipe) -> Vec<crate::groups::Ingredient> {
    r.ingredients.iter().map(|i| crate::groups::Ingredient { plugin: i.item.plugin.clone(), id: i.item.id, name: i.name.clone(), count: i.count, from: None }).collect()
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
    /// What the armour is made of at the forge, and what improving it takes, when the load order has recipes for it (ADR-0051).
    pub recipe: Option<armour::Recipe>,
    pub tempering: Option<armour::Recipe>,
}

/// The forge and the armour workbench recipes of the load order by the thing they make, read once with the armour catalog.
#[derive(Default)]
struct Recipes {
    forge: HashMap<armour::FormKey, armour::Recipe>,
    tempering: HashMap<armour::FormKey, armour::Recipe>,
}

impl Recipes {
    fn read(catalog: &ArmourCatalog, resolver: Option<&AssetResolver>) -> Self {
        Recipes { forge: catalog.forge_recipes(resolver), tempering: catalog.tempering_recipes(resolver) }
    }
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
            recipe: None,
            tempering: None,
        }
    }

    fn of(a: &armour::Armour, catalog: &ArmourCatalog, recipes: Option<&Recipes>) -> Self {
        Origin {
            recipe: recipes.and_then(|r| r.forge.get(&a.key)).cloned(),
            tempering: recipes.and_then(|r| r.tempering.get(&a.key)).cloned(),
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

/// A save's character as far as it can be drawn above the neck, and in colour (ADR-0056).
#[derive(Debug, Clone, PartialEq)]
pub struct Head {
    /// Whose head it is: it isn't drawn on the other body.
    pub sex: BodySex,
    /// The head parts that have a model, the face first.
    pub parts: Vec<HeadPart>,
    pub skin: [u8; 3],
    pub hair: Option<[u8; 3]>,
    /// The name of the race's shape, and the shapes of the sliders and presets with how strongly (ADR-0057).
    pub race: String,
    pub shapes: Vec<(String, f32)>,
    /// The same for RaceMenu's sliders (ADR-0064), whose shapes are in files of their own.
    pub extra_shapes: Vec<(String, f32)>,
    /// What is painted on the skin (ADR-0058): the game's face paint, and RaceMenu's overlays, the lowest layer first.
    pub makeup: Vec<TintMask>,
    pub overlays: Vec<Overlay>,
}

impl Head {
    fn is_painted(&self) -> bool {
        !self.makeup.is_empty() || !self.overlays.is_empty()
    }
}

/// One head part: a model and the texture set put on it.
#[derive(Debug, Clone, PartialEq)]
pub struct HeadPart {
    pub path: String,
    pub kind: PartKind,
    /// Paths by NIF texture slot; "" keeps the model's own. Empty for none.
    pub textures: Vec<String>,
    /// The files of shapes its model can take.
    pub files: ShapeFiles,
    /// RaceMenu's files of more shapes for it.
    pub extra_files: Vec<String>,
}

const BEAST_NOTE: &str = "Argonians and Khajiit are drawn with the human models and body, without their head";

/// The skeleton node the head parts that aren't skinned hang on.
const HEAD_NODE: &str = "NPC Head [Head]";
/// The biped slots that hide the head: 30 the face and what is on it, 31 the hair.
const HEAD_SLOT: u32 = 1;
const HAIR_SLOT: u32 = 1 << 1;
/// The biped slots of the body, hands and feet: 32, 33 and 37.
const BODY_SLOTS: [u32; 3] = [1 << 2, 1 << 3, 1 << 7];
/// Where the head parts' groups start after the items': the body, hands and feet come first.
const HEAD_GROUPS: usize = 3;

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
    /// Draw the lightest body weight: each `_1.nif` (full weight) is read as its `_0.nif` sibling, the body too, where there is one. The
    /// items keep their own (`_1`) names, so saved edits still belong to them and are applied to the `_0` mesh (ADR-0042).
    pub weight_zero: bool,
    /// The character the models are on: its skin tone and hair colour, and its head if `show_head`.
    pub head: Option<std::sync::Arc<Head>>,
    pub show_head: bool,
    /// Draw what is painted on the character's skin (ADR-0058).
    pub show_paint: bool,
    /// Bones to draw larger or smaller, for the size of parts of a character's body (ADR-0064). Edits are made on the game's own skeleton, so
    /// this is empty while there are any to make.
    pub scales: Vec<(String, f32)>,
}

/// The lightest-weight sibling of a full-weight model path (`..._1.nif` becomes `..._0.nif`), if it is named that way.
pub fn weight_zero_path(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    lower.ends_with("_1.nif").then(|| format!("{}0.nif", &path[..path.len() - "1.nif".len()]))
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
    /// Read the load order's armours or weapons (the catalog the picker lists from).
    Plugins { what: Pick, paths: Box<GamePaths>, fresh: bool },
    /// The armours or weapons of one plugin; `sex` is whose models are checked for what the game won't draw.
    Armours { what: Pick, plugin: String, sex: BodySex },
    /// A character and what they wear, as the models the load order has for their sex, or for `sex` if the source doesn't say.
    Outfit { who: Who, paths: Box<GamePaths>, sex: BodySex },
    /// The characters the load order has.
    Npcs { paths: Box<GamePaths> },
    /// The head of a character whose look was changed.
    Look { who: Who, paths: Box<GamePaths>, sex: BodySex, looks: Looks },
    /// The magic effects and ingredients a group's pickers can search (ADR-0051).
    Choices { paths: Box<GamePaths> },
    /// The body paint the installed packs offer (ADR-0059).
    Paints { paths: Box<GamePaths> },
    /// Save a copy of a save with this paint on its character.
    SavePaint { save: PathBuf, female: bool, layers: Vec<Overlay> },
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
    /// The character's head and colours, if the save has them.
    pub head: Option<Head>,
    pub sex: BodySex,
    /// For a character whose look can be adjusted (ADR-0060).
    pub look: Option<Opened>,
    pub stats: Option<skyplug_core::npcstats::NpcStats>,
}

/// One armour, or weapon, as the picker shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct ArmourRow {
    pub label: String,
    pub editor_id: String,
    /// The slots; for a weapon what it is and its damage.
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
    /// For each item of `items`, the biped slots it covers (bit 0 is slot 30): its armour addon's, or for a model that came from a
    /// file the body parts of its own shapes. A covered slot is not drawn from the default body.
    pub covers: Vec<u32>,
    /// The default body, hands and feet put under the models, and the head parts: the group their meshes are tagged with, and the slot
    /// bit they are.
    pub defaults: Vec<(usize, u32)>,
    pub meshes: usize,
    /// Parts of the body have another size ([`Request::scales`]): no edit is made or kept.
    pub scaled: bool,
    /// What posing on the skeleton did, or `None` if it was off or the install has no skeleton.
    pub pose: Option<PoseReport>,
    pub textures: Vec<TextureStatus>,
    /// Problems worth showing: models that couldn't be read, and what the
    /// model reader and the texture loader complained about.
    pub warnings: Vec<String>,
    /// The model flattened for the GPU renderer ([`crate::gpu`]); the picture draws from this.
    pub scene: Option<std::sync::Arc<crate::gpu::Scene>>,
}

impl Loaded {
    /// The groups of the default body, hands and feet that the game would not draw: those whose slot a shown item covers
    /// (`hidden` says which items are left out). Worn armour hides the body it covers; its own bundled body is what shows.
    pub fn covered_defaults(&self, hidden: impl Fn(&str) -> bool) -> Vec<usize> {
        self.defaults
            .iter()
            .filter(|(_, bit)| self.items.iter().zip(&self.covers).any(|(path, c)| !hidden(path) && c & bit != 0))
            .map(|(g, _)| *g)
            .collect()
    }

    /// Whether a group is a head part other than the face (hair, eyes, brows, mouth): drawn, but not skin that clothes are measured
    /// against or fitted to.
    fn is_loose_head_part(&self, group: usize) -> bool {
        group != crate::gpu::NO_GROUP && group > self.items.len() + HEAD_GROUPS
    }

    /// The groups to frame for a look at the face: the face alone if it is there, as long hair would push the camera back.
    fn face_groups(&self) -> Vec<usize> {
        let face = self.items.len() + HEAD_GROUPS;
        let head: Vec<usize> = self.defaults.iter().map(|(g, _)| *g).filter(|g| *g >= face).collect();
        if head.contains(&face) { vec![face] } else { head }
    }
}

pub enum Reply {
    Loaded { id: u64, result: Result<Loaded, String> },
    Image { id: u64, view: ViewParams, image: Rgba },
    /// A file the game would use for something the model needs has changed.
    Changed { id: u64 },
    /// Plugins with records of the kind and how many; with what couldn't be read.
    Plugins { what: Pick, result: Result<PluginList, String> },
    Armours { what: Pick, plugin: String, result: Result<Vec<ArmourRow>, String> },
    Outfit { who: Who, result: Result<Dressed, String> },
    Npcs { result: Result<Vec<NpcEntry>, String> },
    Look { who: Who, result: Result<(Head, Vec<String>), String> },
    Choices { result: Result<std::sync::Arc<crate::groups::Choices>, String> },
    Paints { result: Result<Offer, String> },
    PaintSaved { save: PathBuf, layers: Vec<Overlay>, result: Result<PathBuf, String> },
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
    paint_cache: PaintCache,
    tris: Tris,
    /// RaceMenu's face sliders, read with the first character.
    sliders: Option<skyplug_core::racemenu::Sliders>,
    /// The game's files, and its female and male skeletons (read once with them).
    resolver: Option<(PathBuf, AssetResolver, [Option<Skeleton>; 2])>,
    current: Option<Current>,
    catalog: Option<ArmourCatalog>,
    /// The forge recipes read with the catalog.
    recipes: Option<Recipes>,
    /// Folders laid over `Data` when looking files up (`arcanaeum shot --overlay`), first listed first.
    overlays: Vec<PathBuf>,
}

/// A model from the game's files with an armour's texture swaps applied, textures resolved.
fn read_asset(resolver: &AssetResolver, path: &str, alts: &[AltTexture]) -> Result<Option<Model>, String> {
    let Some(bytes) = resolver.read_asset(path).map_err(|e| format!("{e:#}"))? else { return Ok(None) };
    let mut nif = skyplug_core::nif::parse(&bytes).map_err(|e| format!("{e:#}"))?;
    armour::apply_alternate_textures(&mut nif, alts);
    Ok(Some(Model::load_shaded(resolver, &nif, MAX_TEXTURE_SIDE)))
}

/// The files of shapes read so far: a slider being dragged needs the same dozen of them for every picture. Emptied by a reload.
#[derive(Default)]
struct Tris(HashMap<String, Option<std::sync::Arc<skyplug_core::tri::Tri>>>);

impl Tris {
    fn read(&mut self, resolver: &AssetResolver, file: &str) -> Result<Option<std::sync::Arc<skyplug_core::tri::Tri>>, String> {
        if let Some(tri) = self.0.get(file) {
            return Ok(tri.clone());
        }
        let bytes = resolver.read_asset(file).map_err(|e| format!("{e:#}"))?;
        let tri = bytes.map(|b| skyplug_core::tri::parse(&b)).transpose().map_err(|e| format!("{e:#}"))?.map(std::sync::Arc::new);
        self.0.insert(file.to_string(), tri.clone());
        Ok(tri)
    }
}

/// A head part's model with its texture set applied to every shape, pulled into the character's face. `thin` is for the lightest
/// body, whose neck is narrower.
fn read_head_part(resolver: &AssetResolver, tris: &mut Tris, head: &Head, part: &HeadPart, thin: bool) -> Result<Option<Model>, String> {
    let Some(bytes) = resolver.read_asset(&part.path).map_err(|e| format!("{e:#}"))? else { return Ok(None) };
    let mut nif = skyplug_core::nif::parse(&bytes).map_err(|e| format!("{e:#}"))?;
    for mesh in &mut nif.meshes {
        if mesh.textures.len() < part.textures.len() {
            mesh.textures.resize(part.textures.len(), String::new());
        }
        for (slot, path) in part.textures.iter().enumerate().filter(|(_, p)| !p.is_empty()) {
            mesh.textures[slot] = path.clone();
        }
    }
    let mut problems = Vec::new();
    let race = [(head.race.clone(), 1.0)];
    let neck = [(skyplug_core::face::THIN_SHAPE.to_string(), 1.0)];
    // Some of RaceMenu's sliders pull into the game's own shapes.
    let sliders = [&head.shapes[..], &head.extra_shapes].concat();
    let own = [(&part.files.race, &race[..]), (&part.files.expressions, if thin { &neck[..] } else { &[] }), (&part.files.sliders, &sliders)];
    let extra = part.extra_files.iter().map(|file| (file, &head.extra_shapes[..]));
    for (file, strengths) in own.into_iter().chain(extra).filter(|(file, strengths)| !file.is_empty() && !strengths.is_empty()) {
        // A file the game hasn't got changes nothing there either.
        match tris.read(resolver, file) {
            Ok(None) => {}
            Ok(Some(tri)) => {
                let moves = tri.sum(strengths.iter().map(|(name, strength)| (name.as_str(), *strength)));
                if !nif.meshes.iter_mut().fold(false, |any, mesh| mesh.shift(&moves) || any) {
                    problems.push(format!("{file}: its shapes are for another model, so they aren't applied"));
                }
            }
            Err(e) => problems.push(format!("{file}: {e}, so its shapes aren't applied")),
        }
    }
    let mut model = Model::load_shaded(resolver, &nif, MAX_TEXTURE_SIDE);
    model.warnings.extend(problems);
    Ok(Some(model))
}

/// A model file on disk, with its textures resolved through the game's files.
fn read_file(resolver: &AssetResolver, path: &Path) -> Result<Model, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let nif = skyplug_core::nif::parse(&bytes).map_err(|e| format!("{e:#}"))?;
    Ok(Model::load_shaded(resolver, &nif, MAX_TEXTURE_SIDE))
}

/// Paint read before, so changing a colour doesn't read every texture again. Emptied when a file the picture uses changes.
#[derive(Default)]
struct PaintCache {
    /// The face's tones, by what they are mixed from.
    tone: Option<(([u8; 3], Vec<TintMask>), Option<std::sync::Arc<render::Texture>>, Vec<TextureStatus>)>,
    /// Each layer's texture; the colour and strength in it are of when it was read.
    layers: HashMap<(Area, u32, String), (Option<Layer>, Vec<TextureStatus>)>,
    /// The skins painted for the last picture: a mesh whose paint is the same keeps its texture, so it isn't sent to the GPU again.
    painted: Vec<Painted>,
}

/// A painted skin and what it was made of. Holding those textures keeps their addresses theirs.
struct Painted {
    base: std::sync::Arc<render::Texture>,
    skin: [u8; 3],
    tone: Option<std::sync::Arc<render::Texture>>,
    layers: Vec<Layer>,
    result: std::sync::Arc<render::Texture>,
}

impl Painted {
    fn is_of(&self, base: &std::sync::Arc<render::Texture>, skin: [u8; 3], tone: Option<&std::sync::Arc<render::Texture>>, layers: &[Layer]) -> bool {
        use std::sync::Arc;
        let same = |a: &Layer, b: &Layer| Arc::ptr_eq(&a.texture, &b.texture) && a.colour == b.colour && a.alpha == b.alpha;
        Arc::ptr_eq(&self.base, base)
            && self.skin == skin
            && self.tone.as_ref().map(Arc::as_ptr) == tone.map(Arc::as_ptr)
            && self.layers.len() == layers.len()
            && self.layers.iter().zip(layers).all(|(a, b)| same(a, b))
    }
}

impl PaintCache {
    /// Past this many layers' textures, they are dropped: trying one design after another would keep them all.
    const LIMIT: usize = 24;

    fn layer(&mut self, resolver: &AssetResolver, o: &Overlay, textures: &mut Vec<TextureStatus>) -> Option<Layer> {
        let key = (o.area, o.layer, o.texture.clone());
        if self.layers.len() >= Self::LIMIT && !self.layers.contains_key(&key) {
            self.layers.clear();
        }
        let (read, status) = self.layers.entry(key).or_insert_with(|| {
            let mut status = Vec::new();
            (paint::load_layers(resolver, [o], MAX_TEXTURE_SIDE, &mut status).pop(), status)
        });
        textures.extend(status.iter().cloned());
        read.as_ref().map(|l| Layer { texture: l.texture.clone(), colour: o.colour, alpha: o.alpha })
    }

    fn tone(&mut self, resolver: &AssetResolver, head: &Head, textures: &mut Vec<TextureStatus>) -> Option<std::sync::Arc<render::Texture>> {
        let from = (head.skin, head.makeup.clone());
        if self.tone.as_ref().is_none_or(|(before, ..)| *before != from) {
            let mut status = Vec::new();
            let tone = paint::face_tone(resolver, head.skin, &head.makeup, MAX_TEXTURE_SIDE, &mut status);
            self.tone = Some((from, tone.map(std::sync::Arc::new), status));
        }
        let (_, tone, status) = self.tone.as_ref()?;
        textures.extend(status.iter().cloned());
        tone.clone()
    }
}

/// Put the character's paint on the skin of a loaded model: the face paint on the face, and each area's overlays on the first skin mesh
/// of what is on that area's slot, the default body or a worn item, which is where RaceMenu puts them (`GetFirstShaderType`). `groups` is
/// each mesh's group and `covers` each item's slots. The textures used are added to the model's report.
fn paint_skin(resolver: &AssetResolver, read_before: &mut PaintCache, model: &mut Model, head: &Head, groups: &[usize], covers: &[u32]) {
    let skins: Vec<Option<u32>> = model.parts().iter().map(|p| p.mesh.shader_type.filter(|_| matches!(p.tint, Some(Tint::Skin(_))))).collect();
    let mut textures = Vec::new();
    let mut layers: HashMap<usize, Vec<Layer>> = HashMap::new();
    let face = covers.len() + HEAD_GROUPS;
    let first_skin = |group: usize, shader: u32| (0..skins.len()).find(|i| groups[*i] == group && skins[*i] == Some(shader));
    for (k, area) in [Area::Body, Area::Hands, Area::Feet, Area::Face].into_iter().enumerate() {
        let on: Vec<usize> = match BODY_SLOTS.get(k) {
            Some(bit) => (0..covers.len()).filter(|i| covers[*i] & bit != 0).chain([covers.len() + k]).filter_map(|g| first_skin(g, render::SHADER_SKIN_TINT)).collect(),
            None => first_skin(face, render::SHADER_FACE_TINT).into_iter().collect(),
        };
        let worn = head.overlays.iter().filter(|o| o.area == area);
        if !on.is_empty() {
            let read: Vec<Layer> = worn.filter_map(|o| read_before.layer(resolver, o, &mut textures)).collect();
            on.into_iter().for_each(|mesh| layers.entry(mesh).or_default().extend(read.iter().cloned()));
        }
    }
    let face = first_skin(face, render::SHADER_FACE_TINT);
    let tone = face.filter(|_| !head.makeup.is_empty()).and_then(|_| read_before.tone(resolver, head, &mut textures));
    let mut painted = Vec::new();
    for (mesh, layers) in layers {
        let Some(base) = model.parts()[mesh].diffuse.clone() else { continue };
        let tone = tone.as_ref().filter(|_| face == Some(mesh));
        if let Some(i) = read_before.painted.iter().position(|p| p.is_of(&base, head.skin, tone, &layers)) {
            let before = read_before.painted.swap_remove(i);
            model.set_painted(mesh, before.result.clone());
            painted.push(before);
            continue;
        }
        model.paint(mesh, tone.map(|t| &**t), &layers);
        if let Some(result) = model.parts()[mesh].diffuse.clone().filter(|r| !std::sync::Arc::ptr_eq(r, &base)) {
            painted.push(Painted { base, skin: head.skin, tone: tone.cloned(), layers, result });
        }
    }
    read_before.painted = painted;
    model.textures.extend(textures);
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
        Worker { poll, cache: HashMap::new(), paint_cache: PaintCache::default(), tris: Tris::default(), sliders: None, resolver: None, current: None, catalog: None, recipes: None, overlays: Vec::new() }
    }

    fn resolver(&mut self, paths: &GamePaths, fresh: bool) -> Result<(&AssetResolver, &[Option<Skeleton>; 2]), String> {
        let stale = fresh || self.resolver.as_ref().is_none_or(|(data, _, _)| data != &paths.data_dir);
        if stale {
            let resolver = AssetResolver::for_game(paths).map_err(|e| format!("{e:#}"))?.with_overlays(self.overlays.clone());
            let skeletons = [render::load_skeleton_for(&resolver, BodySex::Female), render::load_skeleton_for(&resolver, BodySex::Male)];
            self.resolver = Some((paths.data_dir.clone(), resolver, skeletons));
            self.paint_cache = PaintCache::default();
            self.tris = Tris::default();
            self.sliders = None;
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
        let Worker { resolver, cache, paint_cache, tris, .. } = self;
        let (_, resolver, skeletons) = resolver.as_ref().expect("set by resolver()");
        let scaled = skeletons[request.sex as usize].as_ref().filter(|_| !request.scales.is_empty()).map(|s| s.scaled(request.scales.iter().map(|(b, v)| (b.as_str(), *v))));
        let skeleton = scaled.as_ref().or(skeletons[request.sex as usize].as_ref());
        let mut model = Model::default();
        let mut problems = Vec::new();
        let mut watched: Vec<(Watch, Print)> = Vec::new();
        let mut used = HashSet::new();
        // For each mesh, the index of the item it came from, so the picture can leave an item out.
        let mut groups: Vec<usize> = Vec::new();
        let mut covers: Vec<u32> = vec![0; request.items.len()];
        let mut defaults: Vec<(usize, u32)> = Vec::new();
        for (index, item) in request.items.iter().enumerate() {
            let on_disk = Path::new(&item.path).is_file();
            // At the lightest weight the `_0` sibling is read in its place; without one, the full-weight model is drawn and it is said.
            let read_path = match request.weight_zero.then(|| weight_zero_path(&item.path)).flatten() {
                Some(zero) if (if on_disk { Path::new(&zero).is_file() } else { resolver.resolve(&zero).is_some() }) => zero,
                Some(_) => {
                    problems.push(format!("{}: there is no _0 version, so the full-weight one is drawn", item.path));
                    item.path.clone()
                }
                None => item.path.clone(),
            };
            let watch = if on_disk { Watch::File(PathBuf::from(&read_path)) } else { Watch::Asset(read_path.clone()) };
            let key = format!("{}|{:?}", read_path, item.alts);
            used.insert(key.clone());
            let read = || if on_disk { read_file(resolver, Path::new(&read_path)).map(Some) } else { read_asset(resolver, &read_path, &item.alts) };
            match cached(cache, resolver, key, &watch, read) {
                Ok(Some((mut m, files))) => {
                    // A weapon is put where the game sheathes it on this body.
                    if let Some(node) = item.origin.as_ref().and_then(|o| o.weapon.as_ref()).and_then(|w| w.kind).and_then(|k| k.sheath_node()) {
                        if !skeleton.is_some_and(|sk| m.attach(sk, node)) {
                            problems.push(format!("{}: the skeleton has no {node} to put it on, so it is drawn at the origin", item.path));
                        }
                    }
                    covers[index] = if item.slots != 0 {
                        item.slots
                    } else {
                        m.parts().iter().flat_map(|p| p.mesh.body_parts.iter()).filter(|b| (30..62).contains(*b)).fold(0, |acc, b| acc | 1 << (b - 30))
                    };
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
            for (k, (asset, bit)) in request.sex.body().iter().zip(BODY_SLOTS).enumerate() {
                let zero = request.weight_zero.then(|| weight_zero_path(asset)).flatten().filter(|z| resolver.resolve(z).is_some());
                let asset: &str = zero.as_deref().unwrap_or(asset);
                let key = format!("body|{asset}");
                used.insert(key.clone());
                let read = || Ok(Model::from_asset_shaded(resolver, asset, MAX_TEXTURE_SIDE).ok().flatten());
                if let Ok(Some((body, files))) = cached(cache, resolver, key, &Watch::Asset(asset.to_string()), read) {
                    model.merge_underlay(body);
                    groups.resize(model.mesh_count(), request.items.len() + k);
                    defaults.push((request.items.len() + k, bit));
                    add_watched(&mut watched, files);
                }
            }
        }
        // The character, unless the other body was picked since.
        let head = request.head.as_deref().filter(|h| h.sex == request.sex);
        if let Some(head) = head.filter(|_| request.show_head) {
            for (k, part) in head.parts.iter().enumerate() {
                // A hair that has no shapes of its own isn't read again for each step of a slider.
                let shapes = (!part.files.sliders.is_empty() || !part.extra_files.is_empty()).then_some((&head.shapes, &head.extra_shapes));
                let key = format!("head|{part:?}|{}|{shapes:?}|{}", head.race, request.weight_zero);
                used.insert(key.clone());
                match cached(cache, resolver, key, &Watch::Asset(part.path.clone()), || read_head_part(resolver, tris, head, part, request.weight_zero)) {
                    Ok(Some((mut m, files))) => {
                        if let Some(sk) = skeleton {
                            m.attach(sk, HEAD_NODE);
                        }
                        // Face parts sit behind a mask or a hood as the body does behind clothes.
                        model.merge_underlay(m);
                        // A face that can't be drawn still keeps its place, so the numbers say what a part is.
                        let group = request.items.len() + HEAD_GROUPS + k + usize::from(head.parts[0].kind != PartKind::Face);
                        groups.resize(model.mesh_count(), group);
                        defaults.push((group, if part.kind == PartKind::Hair { HAIR_SLOT } else { HEAD_SLOT }));
                        add_watched(&mut watched, files);
                    }
                    Ok(None) => problems.push(format!("{}: the game has no such head part", part.path)),
                    Err(e) => problems.push(format!("{}: {e}", part.path)),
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
        if let Some(head) = head {
            model.tint(Some(Tint::skin(head.skin)), head.hair.map(Tint::hair));
            if request.show_paint && head.is_painted() {
                let before = model.textures.len();
                paint_skin(resolver, paint_cache, &mut model, head, &groups, &covers);
                let files = model.textures[before..].iter().map(|t| Watch::Asset(t.path.clone()));
                add_watched(&mut watched, files.map(|w| (w.clone(), Self::print(resolver, &w))).collect());
            }
        }
        let pose = if request.pose { skeleton.map(|sk| model.pose(sk)) } else { None };
        // The default body the worn armour covers isn't drawn, so it isn't what the clothes are measured against.
        // Neither are hair, eyes and the like.
        let first_loose = request.items.len() + HEAD_GROUPS + 1;
        let covered_groups: Vec<usize> = defaults.iter().filter(|(g, bit)| *g >= first_loose || covers.iter().any(|c| c & bit != 0)).map(|(g, _)| *g).collect();
        let loaded = Loaded {
            items: request.items.iter().map(|i| i.path.clone()).collect(),
            covers,
            defaults,
            scaled: !request.scales.is_empty(),
            meshes: model.mesh_count(),
            pose,
            textures: model.textures.clone(),
            warnings: problems.into_iter().chain(model.warnings.iter().cloned()).collect(),
            scene: Some(std::sync::Arc::new(crate::gpu::Scene::from_model_clearance(&model, &groups, &covered_groups))),
        };
        self.current = Some(Current { id, model, watched });
        Ok(loaded)
    }

    fn plugins(&mut self, what: Pick, paths: &GamePaths, fresh: bool) -> Result<PluginList, String> {
        // The weapons are in the catalog the armours were read into.
        if let (Pick::Weapons, false, Some(catalog)) = (what, fresh, &self.catalog) {
            return Ok((catalog.plugins_with_weapons(), catalog.problems().to_vec()));
        }
        self.resolver(paths, fresh)?;
        let catalog = crate::gameapply::armour_catalog(paths).map_err(|e| format!("{e:#}"))?;
        let list = match what {
            Pick::Armour => catalog.plugins_with_armours(),
            Pick::Weapons => catalog.plugins_with_weapons(),
        };
        let result = (list, catalog.problems().to_vec());
        self.recipes = Some(Recipes::read(&catalog, self.resolver.as_ref().map(|(_, r, _)| r)));
        self.catalog = Some(catalog);
        Ok(result)
    }

    /// The magic effects that work while worn and the items that can be ingredients, for a group's pickers.
    fn choices(&mut self, paths: &GamePaths) -> Result<crate::groups::Choices, String> {
        self.resolver(paths, false)?;
        if self.catalog.is_none() {
            let catalog = crate::gameapply::armour_catalog(paths).map_err(|e| format!("{e:#}"))?;
            self.recipes = Some(Recipes::read(&catalog, self.resolver.as_ref().map(|(_, r, _)| r)));
            self.catalog = Some(catalog);
        }
        let catalog = self.catalog.as_ref().ok_or("the armours haven't been read yet")?;
        let resolver = self.resolver.as_ref().map(|(_, r, _)| r);
        let effect_of = |e: &armour::EnchantEffect| crate::groups::Effect { plugin: e.effect.plugin.clone(), id: e.effect.id, name: e.name.clone(), magnitude: e.magnitude, area: e.area, duration: e.duration, from: None };
        let effects = catalog
            .magic_effects(resolver)
            .into_iter()
            .map(|e| (crate::groups::Effect { plugin: e.effect.plugin, id: e.effect.id, name: e.name, magnitude: 10.0, area: 0, duration: 0, from: None }, e.worn))
            .collect();
        let enchantments = catalog.worn_enchantments(resolver).into_iter().map(|(_, e)| (e.name.clone(), e.effects.iter().map(effect_of).collect())).collect();
        let items = catalog
            .ingredient_choices(resolver)
            .into_iter()
            .map(|c| (crate::groups::Ingredient { plugin: c.item.plugin, id: c.item.id, name: c.name, count: 1, from: None }, c.kind == armour::ItemKind::Ingredient))
            .collect();
        Ok(crate::groups::Choices { effects, enchantments, items })
    }

    /// Everyone in the load order.
    fn npcs(&mut self, paths: &GamePaths) -> Result<Vec<NpcEntry>, String> {
        let (resolver, _) = self.resolver(paths, false)?;
        Ok(NpcCatalog::for_game(paths).map_err(|e| format!("{e:#}"))?.all(Some(resolver)))
    }

    /// The designs of the installed paint packs that have their texture, and how many layers RaceMenu has.
    fn paints(&mut self, paths: &GamePaths) -> Result<Offer, String> {
        let (resolver, _) = self.resolver(paths, false)?;
        let (designs, missing): (Vec<_>, Vec<_>) = skyplug_core::paintpacks::designs(resolver).into_iter().partition(|d| d.found);
        Ok(Offer { designs, missing: missing.len(), counts: paint::read_layer_counts(&paths.data_dir) })
    }

    fn armours(&self, plugin: &str, sex: BodySex) -> Result<Vec<ArmourRow>, String> {
        let catalog = self.catalog.as_ref().ok_or("the armours haven't been read yet")?;
        let resolver = self.resolver.as_ref().map(|(_, r, _)| r);
        let armours = catalog.armours_in(plugin, resolver).map_err(|e| format!("{e:#}"))?;
        Ok(armours
            .into_iter()
            .map(|a| {
                let name = a.name.clone().filter(|n| !n.is_empty());
                let origin = Origin::of(&a, catalog, self.recipes.as_ref());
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

    fn weapons(&self, plugin: &str) -> Result<Vec<ArmourRow>, String> {
        let catalog = self.catalog.as_ref().ok_or("the armours haven't been read yet")?;
        let weapons = catalog.weapons_in(plugin, self.resolver.as_ref().map(|(_, r, _)| r)).map_err(|e| format!("{e:#}"))?;
        let row = |w: armour::Weapon| {
            let kind = w.stats.kind.map_or("Weapon", |k| k.label());
            // Without a model there is nothing to add; the game has such weapons for traps and creatures.
            let models = if w.model.is_some() { vec![weapon_item(&w, false)] } else { Vec::new() };
            ArmourRow {
                label: w.label().to_string(),
                slots: format!("{kind}, {} damage", w.stats.damage),
                changes: (!w.plugin.eq_ignore_ascii_case(&w.defined_in)).then(|| w.defined_in.clone()),
                problems: Vec::new(),
                editor_id: w.editor_id,
                female: models.clone(),
                male: models,
            }
        };
        Ok(weapons.into_iter().map(row).collect())
    }

    /// A character: the models of what they wear, and their head. Reads the armours too if nothing has yet. `sex` is for a source that
    /// doesn't say.
    fn outfit(&mut self, who: &Who, paths: &GamePaths, sex: BodySex) -> Result<Dressed, String> {
        let source = who.source(paths, Some(self.resolver(paths, false)?.0)).map_err(|e| format!("{e:#}"))?;
        let sex = source.sex().unwrap_or(sex);
        let worn = source.outfit().map_err(|e| format!("{e:#}"))?;
        if self.catalog.is_none() {
            let catalog = crate::gameapply::armour_catalog(paths).map_err(|e| format!("{e:#}"))?;
            self.recipes = Some(Recipes::read(&catalog, self.resolver.as_ref().map(|(_, r, _)| r)));
            self.catalog = Some(catalog);
        }
        if self.sliders.is_none() {
            let resolver = self.resolver(paths, false)?.0;
            self.sliders = Some(skyplug_core::racemenu::Sliders::for_game(resolver, paths).map_err(|e| format!("{e:#}"))?);
        }
        let catalog = self.catalog.as_ref().ok_or("the armours haven't been read yet")?;
        let resolver = self.resolver.as_ref().map(|(_, r, _)| r);
        let keys: Vec<_> = worn.worn.iter().map(|w| w.key.clone()).collect();
        let armours = catalog.armours_for(&keys, resolver);
        let weapons = catalog.weapons_for(&keys, resolver);
        let mut notes = source.notes();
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
            let origin = Origin::of(&a, catalog, self.recipes.as_ref());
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
            let item = weapon_item(&w, left);
            // Every kind of weapon has one sheath node, so the off-hand one would sit in the main
            // one's place: it starts hidden, and can be shown. A plugin's character is opened for their looks, so theirs starts hidden too.
            if left || matches!(who, Who::Npc(_)) {
                hidden.push(item.path.clone());
            }
            pieces.push(Piece::file(item));
        }
        // A model that is also the main weapon's (one dagger in each hand) stays shown.
        let main: Vec<String> = pieces.iter().flat_map(|p| p.female.iter()).filter(|i| i.is_weapon() && !i.origin.as_ref().is_some_and(|o| o.left_hand)).map(|i| i.path.clone()).collect();
        if matches!(who, Who::Save(_)) {
            hidden.retain(|p| !main.contains(p));
        }
        let looks = source.looks(sex).map_err(|e| format!("{e:#}"));
        // Only a plugin's character has their look adjusted here; the player's is the save's.
        let look = match (&looks, who) {
            (Ok(Some(l)), Who::Npc(_)) => {
                let heads = HairCatalog::for_game(paths).map_err(|e| format!("{e:#}"))?;
                let now = Adjusted { face: l.face.clone(), weight: source.weight().unwrap_or(100.0), more: l.more.clone(), worn: worn_of(&pieces), overlays: l.overlays.clone() };
                let paint = catalog.face_choices(&l.face.race, sex == BodySex::Female);
                let sliders = self.sliders.as_ref().map_or(&[][..], |s| s.of(&l.face.race, sex));
                Some(Opened { now, choices: crate::lookedit::Choices::read(&heads, sex, sliders, paint) })
            }
            _ => None,
        };
        let head = match looks.and_then(|l| l.map(|l| self.head(l, paths, sex, &mut notes)).transpose()) {
            Ok(head) => head,
            Err(e) => {
                notes.push(format!("The head isn't drawn: {e}"));
                None
            }
        };
        Ok(Dressed { pieces, hidden, notes, head, sex, look, stats: source.stats() })
    }

    /// The head and colours of a character (ADR-0056): the head parts, and the extra parts those bring along, as models with their
    /// texture sets.
    fn head(&self, looks: Looks, paths: &GamePaths, sex: BodySex, notes: &mut Vec<String>) -> Result<Head, String> {
        let Looks { face, more, overlays, notes: unread } = looks;
        notes.extend(unread);
        let armours = self.catalog.as_ref().ok_or("the plugins haven't been read yet")?;
        let catalog = HairCatalog::for_game(paths).map_err(|e| format!("{e:#}"))?;
        let mut keys: Vec<(FormKey, Option<PartKind>)> = face.parts.iter().map(|k| (k.clone(), None)).collect();
        let mut parts: Vec<HeadPart> = Vec::new();
        let mut at = 0;
        // An extra part can have extras of its own, so the list grows as it is read; a part is taken once. What a hair
        // brings along (its hairline, a second layer) is hair too, though its record says "misc": a hood hides it by its slot.
        while let Some((part, of)) = keys.get(at).cloned() {
            at += 1;
            let Some(part) = catalog.find(&part) else { continue };
            let kind = of.unwrap_or(part.kind);
            for extra in &part.extras {
                if !keys.iter().any(|(k, _)| k == extra) {
                    keys.push((extra.clone(), Some(kind).filter(|k| *k == PartKind::Hair)));
                }
            }
            if part.model.is_empty() {
                continue; // "no scar" is a part too
            }
            let own = part.texture_set.as_ref();
            let set = if part.kind == PartKind::Face { face.skin_texture.as_ref().or(own) } else { own };
            let textures = set.and_then(|key| armours.texture_set(key)).map(<[String]>::to_vec).unwrap_or_default();
            let extra_files = self.sliders.as_ref().map_or(Vec::new(), |s| s.files(&part.shapes.sliders).to_vec());
            parts.push(HeadPart { path: part.model.clone(), kind, textures, files: part.shapes.clone(), extra_files });
        }
        parts.sort_by_key(|p| p.kind != PartKind::Face);
        let race = skyplug_core::face::race_shape(&face.race).to_string();
        let shapes = skyplug_core::face::shapes(&face.race, &face.sliders, &face.presets);
        let extra_shapes = self.sliders.as_ref().map_or(Vec::new(), |s| skyplug_core::racemenu::shapes(s.of(&face.race, sex), &more.sliders));
        let (makeup, unknown) = armours.face_choices(&face.race, sex == BodySex::Female).make_up(&more.tints);
        notes.extend(unknown.into_iter().map(|i| format!("Face paint {i} isn't drawn: the race has no such mask in this load order")));
        Ok(Head { sex, parts, skin: face.skin_tone, hair: more.hair.or_else(|| catalog.colour(&face.hair_colour?)), race, shapes, extra_shapes, makeup, overlays })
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
        if any {
            self.paint_cache = PaintCache::default();
        }
        any.then_some(current.id)
    }
}

fn matches_npc(n: &NpcEntry, needle: &str) -> bool {
    let has = |t: &str| t.to_lowercase().contains(needle);
    n.name.as_deref().is_some_and(has) || has(&n.editor_id) || has(&n.plugin)
}

/// A weapon as something to draw and to keep in the list.
fn weapon_item(w: &armour::Weapon, left: bool) -> Item {
    Item {
        path: w.model.clone().unwrap_or_else(|| w.editor_id.clone()),
        alts: Vec::new(),
        slots: 0,
        name: w.name.clone().filter(|n| !n.is_empty()),
        origin: Some(Origin::of_weapon(w, left)),
    }
}

/// The armours and weapons among the pieces, as the records they are; models added as files have none.
fn worn_of(pieces: &[Piece]) -> Vec<WornItem> {
    let origins = pieces.iter().filter_map(|p| p.female.iter().chain(&p.male).find_map(|i| i.origin.as_ref()));
    origins.map(|o| WornItem { key: FormKey { plugin: o.defined_in.to_lowercase(), id: o.form_id }, left: o.left_hand }).collect()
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
                Job::Plugins { what, .. } => Reply::Plugins { what: *what, result: Err("reading the plugins crashed".into()) },
                Job::Armours { what, plugin, .. } => Reply::Armours { what: *what, plugin: plugin.clone(), result: Err("reading the armours crashed".into()) },
                Job::Outfit { who, .. } => Reply::Outfit { who: who.clone(), result: Err("reading the character crashed".into()) },
                Job::Npcs { .. } => Reply::Npcs { result: Err("reading the characters crashed".into()) },
                Job::Look { who, .. } => Reply::Look { who: who.clone(), result: Err("reading the head parts crashed".into()) },
                Job::Choices { .. } => Reply::Choices { result: Err("reading the game's effects and items crashed".into()) },
                Job::Paints { .. } => Reply::Paints { result: Err("reading the paint packs crashed".into()) },
                Job::SavePaint { save, layers, .. } => Reply::PaintSaved { save: save.clone(), layers: layers.clone(), result: Err("saving the paint crashed".into()) },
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
                Job::Paints { paths } => Some(Reply::Paints { result: worker.paints(&paths) }),
                Job::SavePaint { save, female, layers } => {
                    let result = paint::save_painted_copy(&save, female, &layers).map_err(|e| format!("{e:#}"));
                    Some(Reply::PaintSaved { save, layers, result })
                }
                Job::Plugins { what, paths, fresh } => Some(Reply::Plugins { what, result: worker.plugins(what, &paths, fresh) }),
                Job::Armours { what, plugin, sex } => {
                    let result = match what {
                        Pick::Armour => worker.armours(&plugin, sex),
                        Pick::Weapons => worker.weapons(&plugin),
                    };
                    Some(Reply::Armours { what, plugin, result })
                }
                Job::Outfit { who, paths, sex } => {
                    let result = worker.outfit(&who, &paths, sex);
                    Some(Reply::Outfit { who, result })
                }
                Job::Npcs { paths } => Some(Reply::Npcs { result: worker.npcs(&paths) }),
                Job::Look { who, paths, sex, looks } => {
                    let mut notes = Vec::new();
                    let result = worker.head(looks, &paths, sex, &mut notes).map(|head| (head, notes));
                    Some(Reply::Look { who, result })
                }
                Job::Choices { paths } => Some(Reply::Choices { result: worker.choices(&paths).map(std::sync::Arc::new) }),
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
    /// The save's character (ADR-0056), and whether its head is drawn.
    character: Option<std::sync::Arc<Head>>,
    head: bool,
    /// Draw what is painted on the character's skin.
    paint: bool,
    /// Draw what the character wears; off shows their skin, and leaves each item's own switch as it is.
    clothes: bool,
    /// Which tab the panel beside the picture shows.
    tab: SideTab,
    /// The character's body paint, being edited (ADR-0059).
    painter: PaintEditor,
    paints_asked: bool,
    /// The look of a plugin's character, being edited (ADR-0060), whether the worker is making a head of it, and whether it changed since.
    look: Option<LookEditor>,
    /// What that character can do.
    stats: Option<StatsView>,
    /// What that character has to say.
    dialogue: crate::dialogue::DialogueView,
    ctx: egui::Context,
    look_busy: bool,
    look_stale: bool,
    /// The list of the load order's characters, when it is open, and everyone in it once read.
    npc_filter: String,
    npcs: Option<Result<Vec<NpcEntry>, String>>,
    npcs_asked: bool,
    /// The models are loaded with the sizes of the character's body: no edit can be made on them.
    scaled: bool,
    /// Something changed what is drawn while the models were loading: load again once they have.
    stale: bool,
    /// A painted copy was saved: the list of saves needs reading again.
    save_made: bool,
    /// Argonians and Khajiit are drawn with the human body, which their heads don't fit.
    beast: bool,
    /// Whose body, models and skeleton are drawn.
    sex: BodySex,
    /// Pose skinned models on the game's skeleton (on unless turned off).
    pose: bool,
    /// Tint garments where they are inside the body or nearer than [`CLEARANCE_MARGIN`] (ADR-0022).
    clearance: bool,
    /// The overlay's margin in game units.
    clearance_margin: f32,
    /// Draw only the selected item and the body; the others still count as colliders for the fit.
    solo: bool,
    /// Draw the edges of the selected item's meshes over it (the mesh view).
    wire: bool,
    /// Draw the `_0` (lightest body weight) meshes of items and body instead of the `_1` ones (ADR-0042).
    weight_zero: bool,
    /// The brush is on: dragging with the left button moves points of the garments instead of turning the camera (ADR-0023).
    brush: bool,
    sculpt: Sculpt,
    /// The scene `sculpt`'s edits are on; a different scene (the models reloaded) starts a fresh `Sculpt`.
    sculpt_for: Option<std::sync::Arc<crate::gpu::Scene>>,
    stroking: bool,
    /// The Cut tool is the tool (ADR-0054), the triangles chosen to cut, where a box drag began, whether a box takes only what faces the viewer,
    /// and the picture's place on screen at the last frame (for `ctl`).
    cut_tool: bool,
    cut_sel: crate::meshedit::Selection,
    cut_drag: Option<egui::Pos2>,
    cut_front: bool,
    cut_view: Option<(egui::Rect, f32)>,
    /// Screenshot mode: a box (fractions of the picture) to choose once the picture is drawn.
    cut_demo: Option<[f32; 4]>,
    /// The shrink wrap tool is the active one (ADR-0028); `brush` is off then.
    wrap: bool,
    /// The Move tool is the active one: arrows on the selected item move it as a whole (ADR-0038).
    move_tool: bool,
    /// The Scale tool is the active one: handles on the selected item grow and shrink it about its middle (ADR-0045).
    scale_tool: bool,
    /// An arrow being dragged.
    gizmo_drag: Option<GizmoDrag>,
    wrap_set: WrapSettings,
    /// The items the fit stops at (ticked "Collide"). The body always collides; a garment only when the user asks, because items
    /// are often meant to overlap (a belt over a top, under a cape) and pushing the fit off them dents it.
    collide: HashSet<String>,
    /// The items the fit goes over (ticked "Over"): treated as the body is, the surface to sit on, so the item ends outside them and
    /// close to them (ADR-0046).
    over: HashSet<String>,
    /// How the item list is ordered, and the text its names are filtered by (the list only; nothing is removed).
    item_sort: ItemSort,
    item_filter: String,
    /// Items ticked with Ctrl-click besides the selected one, to make a group of (ADR-0051).
    multi: HashSet<String>,
    /// The saved groups, and the window that makes or changes one.
    groups: Vec<crate::groups::Group>,
    group_draft: Option<crate::groups::Draft>,
    /// Every effect and ingredient the group window can search, read on the worker once the window is first opened.
    choices: Option<std::sync::Arc<crate::groups::Choices>>,
    choices_asked: bool,
    wrap_cache: Option<WrapView>,
    /// The thread that measures and fits (ADR-0031): jobs go to it, results come back, and `fit_id` numbers the measurings.
    fit_jobs: Sender<fitjob::Job>,
    fit_replies: Receiver<fitjob::Reply>,
    fit_id: u64,
    /// Where edits are kept (`arcanaeum-edits/` beside the game's Data), set when the models are loaded (ADR-0029).
    edits_dir: Option<PathBuf>,
    /// The sculpt's `revision` at the last save, so a change in the history is noticed.
    saved_revision: u64,
    /// Models whose saved edits did not fit the mesh as it is now: their files are left alone, never overwritten or deleted.
    edit_conflicts: HashSet<String>,
    /// Screenshot mode: where the pointer is taken to be, as fractions of the picture, when there is no real one.
    brush_probe: Option<[f32; 2]>,
    /// The text being typed to add a model.
    input: String,
    /// Which load the worker's answers belong to.
    id: u64,
    loading: bool,
    loaded: Option<Result<Loaded, String>>,
    camera: Camera,
    /// The view moved sideways and up, in game units (middle-button drag); the camera's turn and zoom stay in `camera`.
    pan: [f32; 2],
    picture: Option<egui::TextureHandle>,
    drawn: Option<ViewParams>,
    in_flight: Option<ViewParams>,
    /// The panel on the left, which tab it shows, and its pickers of armours and of weapons.
    browse: bool,
    browse_tab: BrowseTab,
    picker: Picker,
    weapon_picker: Picker,
    /// The window that lists what putting the saved edits in the game as a mod would write (ADR-0044), once worked out.
    install: Option<crate::gameapply::Plan>,
    /// Being worked out on another thread (it reads every plugin of the load order).
    installing: Option<std::sync::Arc<std::sync::Mutex<Option<Result<crate::gameapply::Plan, String>>>>>,
    /// The hair picker (ADR-0012), which has its own worker.
    hair: crate::hair::HairPicker,
    /// The save whose outfit is being read.
    dressing: Option<Who>,
    /// What to tell about the models: what an outfit leaves out, or why it couldn't be read.
    notices: Vec<String>,
}

/// How a click or box changes what the Cut tool has chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CutMode {
    Replace,
    Add,
    Remove,
}

/// An arrow of the Move tool being dragged: which axis, where every vertex of the item was when the drag began, where the pointer
/// was, which way the arrow points on screen and how many points of screen one game unit along it is.
struct GizmoDrag {
    /// 0, 1, 2 for x, y, z; 3 (the Scale tool only) for all three together.
    axis: usize,
    /// The Scale tool's drag: `amount` is a factor, and `pivot` is what it scales about.
    scale: bool,
    pivot: [f32; 3],
    start: Vec<(usize, Vec<[f32; 3]>)>,
    mouse0: egui::Pos2,
    dir: egui::Vec2,
    per_unit: f32,
    amount: f32,
}

/// The arrows' colours, as in Blender: X red, Y green, Z blue.
const GIZMO_COLOURS: [egui::Color32; 3] = [egui::Color32::from_rgb(235, 70, 70), egui::Color32::from_rgb(110, 210, 70), egui::Color32::from_rgb(70, 130, 245)];
/// How long an arrow is on screen (points), and how near the pointer must be to grab it.
const GIZMO_LENGTH: f32 = 90.0;
const GIZMO_GRAB: f32 = 9.0;
/// The radius (points) of the Scale tool's middle circle.
const GIZMO_CENTRE: f32 = 13.0;

/// The armour picker's state: the plugins, and the chosen one's armours under them.
#[derive(Default)]
struct Picker {
    /// The load order's armours have been asked for.
    asked: bool,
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
        let own = ctx.clone();
        let ctx = ctx.clone();
        let hair = crate::hair::HairPicker::start(&ctx);
        let (fit_jobs, fit_replies) = fitjob::start(&ctx);
        std::thread::spawn(move || run(inbox, outbox, ctx, poll));
        Preview {
            jobs,
            replies,
            items: Vec::new(),
            hidden: HashSet::new(),
            selected: None,
            body: false,
            character: None,
            head: true,
            paint: true,
            clothes: true,
            tab: SideTab::default(),
            painter: PaintEditor::default(),
            paints_asked: false,
            look: None,
            stats: None,
            dialogue: crate::dialogue::DialogueView::start(&own),
            ctx: own,
            look_busy: false,
            look_stale: false,
            scaled: false,
            npc_filter: String::new(),
            npcs: None,
            npcs_asked: false,
            stale: false,
            save_made: false,
            beast: false,
            sex: BodySex::Female,
            pose: true,
            clearance: false,
            clearance_margin: CLEARANCE_MARGIN,
            solo: false,
            wire: false,
            weight_zero: false,
            brush: false,
            sculpt: Sculpt::new(),
            sculpt_for: None,
            stroking: false,
            cut_tool: false,
            cut_sel: Default::default(),
            cut_drag: None,
            cut_front: true,
            cut_view: None,
            cut_demo: None,
            wrap: false,
            wrap_set: WrapSettings::default(),
            collide: HashSet::new(),
            over: HashSet::new(),
            item_sort: ItemSort::Slot,
            item_filter: String::new(),
            multi: HashSet::new(),
            groups: Vec::new(),
            group_draft: None,
            choices: None,
            choices_asked: false,
            move_tool: false,
            scale_tool: false,
            gizmo_drag: None,
            wrap_cache: None,
            fit_jobs,
            fit_replies,
            fit_id: 0,
            edits_dir: None,
            saved_revision: 0,
            edit_conflicts: HashSet::new(),
            brush_probe: None,
            input: String::new(),
            id: 0,
            loading: false,
            loaded: None,
            camera: Camera::default(),
            pan: [0.0, 0.0],
            picture: None,
            drawn: None,
            in_flight: None,
            browse: true,
            browse_tab: BrowseTab::default(),
            picker: Picker::default(),
            weapon_picker: Picker::default(),
            install: None,
            installing: None,
            hair,
            dressing: None,
            notices: Vec::new(),
        }
    }

    /// Whether a new save was made since last asked.
    pub fn take_save_made(&mut self) -> bool {
        std::mem::take(&mut self.save_made)
    }

    /// Screenshot mode: the Character tab.
    pub fn show_character_tab(&mut self) {
        self.tab = SideTab::Character;
    }

    /// The character, if it is drawn: not once the other body was picked.
    fn drawn_character(&self) -> Option<&std::sync::Arc<Head>> {
        self.character.as_ref().filter(|c| c.sex == self.sex)
    }

    /// The look, clothes or paint of a plugin's character differ from what is saved.
    fn look_changed(&self) -> bool {
        self.look.as_ref().is_some_and(|l| l.is_changed(worn_of(&self.items), self.painter.layers()))
    }

    /// Draw the paint as it is now edited.
    fn repaint(&mut self) {
        if let Some(character) = &mut self.character {
            std::sync::Arc::make_mut(character).overlays = self.painter.layers().to_vec();
            self.paint = true;
            self.stale = true;
        }
    }

    /// Draw the shapes and colours of the look as it is now edited. Its head parts need the worker ([`Self::ask_look`]).
    fn reshape(&mut self) {
        let (Some(look), Some(character)) = (&self.look, &mut self.character) else { return };
        let head = std::sync::Arc::make_mut(character);
        head.shapes = skyplug_core::face::shapes(&look.face.race, &look.face.sliders, &look.face.presets);
        head.extra_shapes = look.extra_shapes();
        head.skin = look.face.skin_tone;
        head.hair = look.hair();
        head.makeup = look.make_up();
        self.stale = true;
    }

    /// The bones of the open character that have another size.
    fn scales(&self) -> Vec<(String, f32)> {
        self.look.as_ref().map_or(Vec::new(), |l| l.more.bones())
    }

    /// Whether to draw them: only where a look is adjusted, as an edit made on a body of another size would be saved wrong (ADR-0064).
    fn draws_scales(&self) -> bool {
        let tool = self.brush || self.cut_tool || self.wrap || self.move_tool || self.scale_tool;
        self.tab == SideTab::Character && !tool && !self.scales().is_empty()
    }

    /// Have the worker find the models of the look's head parts; while it does, later changes wait.
    fn ask_look(&mut self, paths: &GamePaths) {
        let Some(look) = &self.look else { return };
        if self.look_busy {
            self.look_stale = true;
            return;
        }
        let looks = Looks { face: look.face.clone(), more: look.more.clone(), overlays: self.painter.layers().to_vec(), notes: Vec::new() };
        self.look_busy = self.jobs.send(Job::Look { who: Who::Npc(look.key.clone()), paths: Box::new(paths.clone()), sex: self.sex, looks }).is_ok();
    }

    /// Do what the look editor, or the control socket, asked for.
    fn look_asked(&mut self, asked: crate::lookedit::Asked, paths: &GamePaths) -> Result<(), String> {
        if asked.shapes {
            self.reshape();
        }
        if asked.parts {
            self.ask_look(paths);
        }
        self.stale |= asked.scales;
        let worn = worn_of(&self.items);
        let Some(look) = &mut self.look else { return Err("no plugin's character is open: open_npc first".into()) };
        if asked.weight {
            let zero = look.weight < 50.0;
            self.stale |= zero != self.weight_zero;
            self.weight_zero = zero;
        }
        let file = crate::character::look_file(&crate::edits::dir(&paths.data_dir), &look.key);
        if asked.save {
            look.save(&file, worn, self.painter.layers())?;
        }
        if asked.reset {
            if let Err(e) = std::fs::remove_file(&file).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) {
                return Err(format!("{}: {e}", file.display()));
            }
        }
        if asked.reset || asked.revert {
            let key = look.key.clone();
            self.show_npc(key, paths);
        }
        Ok(())
    }

    /// The NPCs tab: the load order's characters; click one to open them.
    fn npcs_ui(&mut self, ui: &mut egui::Ui, paths: &GamePaths) {
        self.ask_npcs(paths);
        let mut choose = None;
        ui.add(egui::TextEdit::singleline(&mut self.npc_filter).hint_text("Filter by name, editor ID or plugin").desired_width(f32::INFINITY));
        ui.add_space(4.0);
        match &self.npcs {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak("Reading the load order…");
                });
            }
            Some(Err(e)) => drop(ui.colored_label(ui.visuals().error_fg_color, e)),
            Some(Ok(all)) => {
                let needle = self.npc_filter.to_lowercase();
                // Last loaded first, as in the armour picker: the mods are what's being looked for.
                let rows: Vec<_> = all.iter().rev().filter(|n| matches_npc(n, &needle)).collect();
                ui.weak(format!("{} of {}", rows.len(), all.len()));
                let open = self.look.as_ref().map(|l| &l.key);
                let height = ui.spacing().interact_size.y;
                egui::ScrollArea::vertical().id_salt("npc-list").auto_shrink(false).show_rows(ui, height, rows.len(), |ui, range| {
                    for n in &rows[range] {
                        let name = n.name.as_deref().unwrap_or("(no name)");
                        let row = ui.add(egui::Button::selectable(open == Some(&n.key), format!("{name}   {}", n.editor_id)).truncate());
                        if row.on_hover_text(format!("{name}\n{}\n{}", n.editor_id, n.plugin)).clicked() {
                            choose = Some(n.key.clone());
                        }
                    }
                });
            }
        }
        if let Some(key) = choose {
            self.show_npc(key, paths);
        }
    }

    /// Have the worker save the painted copy.
    fn save_paint(&mut self) {
        let Some(female) = self.character.as_ref().map(|c| c.sex == BodySex::Female) else { return };
        if let Some((save, layers)) = self.painter.start_save() {
            if self.jobs.send(Job::SavePaint { save: save.clone(), female, layers: layers.clone() }).is_err() {
                self.painter.saved(&save, layers, Err("the preview worker stopped".into()));
            }
        }
    }

    /// Have the worker read the paint packs, once.
    fn ask_paints(&mut self, paths: &GamePaths) {
        if !self.paints_asked {
            self.paints_asked = self.jobs.send(Job::Paints { paths: Box::new(paths.clone()) }).is_ok();
        }
    }

    /// Anything being read or drawn, for the status bar's spinner.
    pub fn busy(&self) -> bool {
        self.loading || self.in_flight.is_some() || self.dressing.is_some() || self.look_busy || self.hair.busy()
    }

    /// The hair picker, for opening it and for what it changed.
    pub fn hair(&mut self) -> &mut crate::hair::HairPicker {
        &mut self.hair
    }

    /// A picture of the current models is on screen.
    /// What the preview is showing, for the control socket (ADR-0025): the list, the view switches, the tool, the camera.
    pub fn describe(&self) -> serde_json::Value {
        let edited = self.edited_items();
        let mut colliding: Vec<&String> = self.collide.iter().collect();
        colliding.sort();
        let mut over: Vec<&String> = self.over.iter().collect();
        over.sort();
        let items: Vec<serde_json::Value> = self
            .items
            .iter()
            .flat_map(|piece| piece.items(self.sex))
            .map(|item| {
                let slots: Vec<u32> = (0..32).filter(|b| item.slots >> b & 1 == 1).map(|b| b + 30).collect();
                serde_json::json!({
                    "name": item.name.clone().unwrap_or_else(|| item.path.rsplit(['/', '\\']).next().unwrap_or(&item.path).to_string()),
                    "path": item.path,
                    "slots": slots,
                    "hidden": self.hidden.contains(&item.path),
                    "edited": edited.get(&item.path).copied().unwrap_or(0),
                })
            })
            .collect();
        let tool = if self.wrap {
            "fit"
        } else if self.cut_tool {
            "cut"
        } else if self.scale_tool {
            "scale"
        } else if self.move_tool {
            "move"
        } else if self.brush {
            Self::tool_text(Some(self.sculpt.settings.mode)).0
        } else {
            Self::tool_text(None).0
        };
        serde_json::json!({
            "sex": match self.sex { BodySex::Female => "female", BodySex::Male => "male" },
            "body": self.body,
            "head": self.head && self.character.as_ref().is_some_and(|c| c.sex == self.sex),
            "paint": self.paint && self.character.as_ref().is_some_and(|c| c.sex == self.sex && c.is_painted()),
            "clothes": self.clothes_on(),
            "tab": self.tab.label().to_lowercase(),
            "body_paint": self.painter.describe(),
            "pose": self.pose,
            "clearance": self.clearance,
            "clearance_margin": self.clearance_margin,
            "solo": self.solo,
            "wire": self.wire,
            "weight": if self.weight_zero { 0 } else { 100 },
            "tool": tool.to_lowercase(),
            "camera": { "azimuth": self.camera.azimuth, "elevation": self.camera.elevation, "zoom": self.camera.zoom, "pan": self.pan, "looking_at": self.loaded.as_ref().and_then(|l| l.as_ref().ok()).and_then(|l| l.scene.as_ref()).map(|sc| self.view_centre(sc)) },
            "selected": self.selected,
            "fit": {
                "method": match self.wrap_set.method { FitMethod::Fit => "move, scale, refit", FitMethod::Around => "around the body", FitMethod::Nearest => "nearest surface" },
                "offset": self.wrap_set.offset,
                "busy": self.fit_busy(),
                "rigid": self.wrap_set.rigid,
                "refit": self.wrap_set.refit,
                "amount": self.wrap_set.amount,
                "move": self.wrap_set.translate,
                "lock": self.wrap_set.lock.iter().enumerate().filter(|(_, l)| **l).map(|(k, _)| ["x", "y", "z"][k]).collect::<Vec<_>>().join(""),
                "scale": self.wrap_set.scale,
                "uniform": self.wrap_set.uniform,
                "stiffness": self.wrap_set.stiffness,
                "smooth_radius": self.wrap_set.smooth,
                "smooth_strength": self.wrap_set.smooth_strength,
                "max_strain": self.wrap_set.max_strain,
                "body": self.wrap_set.body,
                "colliding": colliding,
                "over": over,
                "rigid_move": self.wrap_cache.as_ref().and_then(|c| c.rigid).map(|r| serde_json::json!({ "move": r.t, "scale": r.s, "centre": r.centre })),
                "report": self.wrap_cache.as_ref().and_then(|c| c.report).map(|r| serde_json::json!({
                    "inside_before": r.inside_before, "inside_after": r.inside_after, "least_gap": r.min_gap,
                    "size": r.size, "bend_mean": r.bend_mean, "bend_p95": r.bend_p95, "bend_max": r.bend_max, "seam_max": r.seam_max,
                })),
            },
            "look": self.look.as_ref().map(|l| l.describe(worn_of(&self.items), self.painter.layers())),
            "dialogue": if self.tab == SideTab::Dialogue && self.look.is_some() { Some(self.dialogue.describe()) } else { None },
            "browse": if self.browse { Some(self.browse_tab.label().to_lowercase()) } else { None },
            "picker": { "open": self.browse && self.browse_tab != BrowseTab::Npcs, "ready": self.picker_ready() },
            "cut": { "selected": crate::meshedit::count(&self.cut_sel), "front_only": self.cut_front, "removed": self.sculpt_scene().map(|scene| self.sculpt.removed_by_group(&scene).values().sum::<usize>()).unwrap_or(0) },
            "items": items,
            "notices": self.notices,
        })
    }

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
        self.character = None;
        self.head = true;
        self.paint = true;
        self.clothes = true;
        self.painter = PaintEditor::default();
        self.paints_asked = false;
        self.look = None;
        self.stats = None;
        self.dialogue.forget();
        self.npcs = None;
        self.npcs_asked = false;
        self.stale = false;
        self.sex = BodySex::Female;
        self.pose = true;
        self.id += 1;
        self.loading = false;
        self.loaded = None;
        self.picture = None;
        self.drawn = None;
        self.in_flight = None;
        self.camera = Camera::default();
        self.pan = [0.0, 0.0];
        self.picker = Picker::default();
        self.weapon_picker = Picker::default();
        self.dressing = None;
        self.notices.clear();
    }

    /// Start with the brush and the clearance overlay on, for screenshot mode.
    pub fn show_brush(&mut self, probe: Option<[f32; 2]>) {
        self.brush = true;
        self.clearance = true;
        self.brush_probe = probe;
    }

    /// Start with the Cut tool on the first item, and a box of it chosen (`x0,y0,x1,y1` as fractions of the picture), for screenshot mode.
    pub fn show_cut(&mut self, boxed: Option<[f32; 4]>) {
        self.selected = self.items.first().and_then(|p| p.items(self.sex).first().map(|i| i.path.clone()));
        self.cut_tool = true;
        self.cut_demo = boxed;
    }

    /// Set what to show, for screenshot mode.
    pub fn show(&mut self, items: Vec<String>, body: bool, paths: &GamePaths) {
        self.hidden.clear();
        self.selected = None;
        self.items = items.iter().map(|i| Piece::file(Item::from(i.as_str()))).collect();
        self.character = None;
        self.clothes = true;
        self.painter.close();
        self.look = None;
        self.stats = None;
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
        self.open_character(Who::Save(save.to_path_buf()), sex, paths);
        self.beast = beast;
        if beast {
            self.notices.push(BEAST_NOTE.to_string());
        }
    }

    /// Show a plugin's character as the load order has them, with what was adjusted here (ADR-0060).
    pub fn show_npc(&mut self, key: FormKey, paths: &GamePaths) {
        self.open_character(Who::Npc(key), self.sex, paths);
        // Going through characters by their stats or their dialogue stays on it.
        if !matches!(self.tab, SideTab::Stats | SideTab::Dialogue) {
            self.tab = SideTab::Character;
        }
    }

    /// Empty the list and have the worker read a character into it.
    fn open_character(&mut self, who: Who, sex: BodySex, paths: &GamePaths) {
        self.items.clear();
        self.hidden.clear();
        self.selected = None;
        self.body = true;
        self.character = None;
        self.clothes = true;
        self.painter.close();
        self.look = None;
        self.stats = None;
        self.beast = false;
        self.sex = sex;
        self.notices.clear();
        self.dressing = Some(who.clone());
        self.load(paths, false);
        if self.jobs.send(Job::Outfit { who, paths: Box::new(paths.clone()), sex }).is_err() {
            self.dressing = None;
            self.notices.push("the preview worker stopped".to_string());
        }
    }

    /// Have the worker list the load order's characters, once.
    fn ask_npcs(&mut self, paths: &GamePaths) {
        if !self.npcs_asked {
            self.npcs = None;
            self.npcs_asked = self.jobs.send(Job::Npcs { paths: Box::new(paths.clone()) }).is_ok();
        }
    }

    /// Read everything again, archives included.
    pub fn reload(&mut self, paths: &GamePaths) {
        self.paints_asked = false;
        self.npcs_asked = false;
        self.dialogue.forget();
        if !self.items.is_empty() {
            self.load(paths, true);
        }
        for what in [Pick::Armour, Pick::Weapons] {
            if self.picker_of(what).asked {
                self.open_picker(what, paths, true);
            }
        }
    }

    fn picker_of(&mut self, what: Pick) -> &mut Picker {
        match what {
            Pick::Armour => &mut self.picker,
            Pick::Weapons => &mut self.weapon_picker,
        }
    }

    /// What the tab shown picks: weapons on theirs, armours on any other.
    fn picking(&self) -> Pick {
        if self.browse_tab == BrowseTab::Weapons { Pick::Weapons } else { Pick::Armour }
    }

    /// The left panel's Armour or Weapons tab, on `plugin`.
    pub fn show_picker(&mut self, what: Pick, plugin: &str, filter: &str, paths: &GamePaths) {
        let tab = match what {
            Pick::Armour => BrowseTab::Armour,
            Pick::Weapons => BrowseTab::Weapons,
        };
        (self.browse, self.browse_tab) = (true, tab);
        *self.picker_of(what) = Picker { chosen: Some(plugin.to_string()), armour_filter: filter.to_string(), ..Picker::default() };
        self.open_picker(what, paths, false);
    }

    /// The picker is open and has read the armours of the plugin chosen in it.
    pub fn picker_ready(&self) -> bool {
        let picker = if self.picking() == Pick::Weapons { &self.weapon_picker } else { &self.picker };
        matches!(picker.armours, Some(Ok(_)))
    }

    /// Have the worker read the load order's armours or weapons for their picker.
    fn open_picker(&mut self, what: Pick, paths: &GamePaths, fresh: bool) {
        let picker = self.picker_of(what);
        picker.asked = true;
        picker.plugins = None;
        picker.armours = None;
        let chosen = picker.chosen.clone();
        let _ = self.jobs.send(Job::Plugins { what, paths: Box::new(paths.clone()), fresh });
        if let Some(plugin) = chosen {
            let _ = self.jobs.send(Job::Armours { what, plugin, sex: self.sex });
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

    /// Make a weapon about to be added the one seen in its place: the game sheathes one weapon of a kind there, and two are drawn
    /// through each other. The others stay in the list, hidden.
    fn show_weapon(&mut self, added: &[Piece]) {
        let node = |i: &Item| i.origin.as_ref().and_then(|o| o.weapon.as_ref()).and_then(|w| w.kind).and_then(|k| k.sheath_node());
        for new in added.iter().filter_map(|p| p.female.first()) {
            let same: Vec<String> = self.items.iter().filter_map(|p| p.female.first()).filter(|i| node(i).is_some() && node(i) == node(new)).map(|i| i.path.clone()).collect();
            self.hidden.extend(same);
            self.hidden.remove(&new.path);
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
        self.character = None;
        self.clothes = true;
        self.painter.close();
        self.look = None;
        self.stats = None;
        self.load(paths, false);
    }

    /// The models to draw: each piece's, on the chosen body.
    fn models(&self) -> Vec<Item> {
        self.items.iter().flat_map(|p| p.items(self.sex).iter().cloned()).collect()
    }

    /// Whether an item isn't drawn: hidden in the list, or all of them are with the clothes off.
    fn is_hidden(&self, path: &str) -> bool {
        !self.clothes_on() || self.hidden.contains(path)
    }

    /// With the clothes off there has to be a body to see: puts it on if it was off, and says whether it was.
    fn show_body(&mut self) -> bool {
        let missing = !self.clothes && !self.body;
        self.body |= missing;
        missing
    }

    /// The clothes are only ever off a character, on whose tab the switch is.
    fn clothes_on(&self) -> bool {
        self.clothes || self.drawn_character().is_none()
    }

    /// Which of the drawn scene's items are hidden: the positions its meshes are tagged with.
    /// They are positions in the list the drawn scene was made from, which isn't the current
    /// list while a change is loading.
    fn hidden_groups(&self) -> Vec<usize> {
        let drawn: Vec<String> = match &self.loaded {
            Some(Ok(loaded)) => loaded.items.clone(),
            _ => self.models().into_iter().map(|m| m.path).collect(),
        };
        let mut groups: Vec<usize> = drawn.iter().enumerate().filter(|(_, path)| self.is_hidden(path)).map(|(i, _)| i).collect();
        if let Some(Ok(loaded)) = &self.loaded {
            groups.extend(loaded.covered_defaults(|p| self.is_hidden(p)));
        }
        groups
    }

    fn load(&mut self, paths: &GamePaths, fresh: bool) {
        let edits_dir = crate::edits::dir(&paths.data_dir);
        if self.edits_dir.is_none() {
            crate::edits::migrate(&edits_dir); // once: files from before edits were kept per model
        }
        self.groups = crate::groups::read(&edits_dir);
        self.edits_dir = Some(edits_dir);
        self.id += 1;
        self.loading = true;
        self.stale = false;
        self.scaled = self.draws_scales();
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
            request: Request { items: self.models(), body: self.body, pose: self.pose, sex: self.sex, weight_zero: self.weight_zero, head: self.character.clone(), show_head: self.head, show_paint: self.paint, scales: if self.scaled { self.scales() } else { Vec::new() } },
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
                Reply::Plugins { what, result } => {
                    let picker = self.picker_of(what);
                    if picker.asked {
                        picker.plugins = Some(result);
                    }
                }
                Reply::Outfit { who, result } if self.dressing.as_ref() == Some(&who) => {
                    self.dressing = None;
                    match result {
                        Ok(dressed) => {
                            self.sex = dressed.sex;
                            self.stats = dressed.stats.map(StatsView::new);
                            if let (Who::Npc(key), Some(opened)) = (&who, dressed.look) {
                                self.beast = crate::character::is_beast_race(&opened.now.face.race);
                                if self.beast {
                                    self.notices.push(BEAST_NOTE.to_string());
                                }
                                self.weight_zero = opened.now.weight < 50.0;
                                let entry = self.npcs.iter().flatten().flatten().find(|n| n.key == *key);
                                let name = entry.map_or_else(|| format!("{:06X}", key.id), |n| n.name.clone().unwrap_or_else(|| n.editor_id.clone()));
                                self.look = Some(LookEditor::new(key.clone(), name, opened));
                            }
                            self.items = dressed.pieces;
                            self.hidden.extend(dressed.hidden);
                            self.notices.extend(dressed.notes);
                            self.character = dressed.head.filter(|_| !self.beast).map(std::sync::Arc::new);
                            if let Some(character) = &self.character {
                                let save = match &who {
                                    Who::Save(path) => Some(path.as_path()),
                                    Who::Npc(_) => None,
                                };
                                self.painter.open(save, character.overlays.clone());
                            }
                            self.load(paths, false);
                        }
                        Err(e) => self.notices.push(format!("Couldn't read what the character wears: {e}")),
                    }
                }
                Reply::Npcs { result } => self.npcs = Some(result),
                Reply::Look { who, result } => {
                    self.look_busy = false;
                    if self.look.as_ref().is_some_and(|l| Who::Npc(l.key.clone()) == who) {
                        match result {
                            Ok((head, notes)) => {
                                self.character = Some(std::sync::Arc::new(head));
                                self.notices.extend(notes.into_iter().filter(|n| !self.notices.contains(n)).collect::<Vec<_>>());
                                self.stale = true;
                                self.reshape(); // what was changed meanwhile
                            }
                            Err(e) => self.notices.push(format!("Couldn't change the look: {e}")),
                        }
                    }
                    if std::mem::take(&mut self.look_stale) {
                        self.ask_look(paths);
                    }
                }
                Reply::Paints { result } => match result {
                    Ok(offer) => self.painter.offer = Some(offer),
                    Err(e) => {
                        self.painter.offer = Some(Offer::default());
                        self.notices.push(format!("Couldn't read the paint packs: {e}"));
                    }
                },
                Reply::PaintSaved { save, layers, result } => {
                    self.save_made |= result.is_ok();
                    self.painter.saved(&save, layers, result);
                }
                Reply::Choices { result } => match result {
                    Ok(choices) => self.choices = Some(choices),
                    Err(e) => {
                        self.choices_asked = false;
                        self.notices.push(format!("Couldn't read the effects and items to search: {e}"));
                    }
                },
                Reply::Armours { what, plugin, result } => {
                    let picker = self.picker_of(what);
                    if picker.chosen.as_deref() == Some(plugin.as_str()) {
                        picker.armours = Some(result);
                    }
                }
                _ => {}
            }
        }
        // Leaving the Character tab or taking up a tool puts the body back to the size edits are made at.
        self.stale |= self.draws_scales() != self.scaled && !self.items.is_empty();
        // One load at a time: dragging a colour asks for many, and only the newest matters.
        if self.stale && !self.loading {
            self.load(paths, false);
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

        self.install_ui(ui.ctx(), paths);
        // Whichever way the group window was opened (a new group, or Change on a saved one), it can search the whole game.
        if self.group_draft.is_some() {
            self.ask_choices(paths);
        }
        self.group_ui(ui.ctx());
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
                    .desired_width((ui.available_width() - 420.0).max(120.0)),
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
            if ui.selectable_label(self.browse, "Browse").on_hover_text("Show the panel on the left, to pick armours from a plugin and open the characters of the game and the mods").clicked() {
                self.browse = !self.browse;
            }
        });
        // The view switches on their own row, which wraps when the window is narrow.
        ui.horizontal_wrapped(|ui| {
            changed_body = ui.checkbox(&mut self.body, "Body").on_hover_text("Draw the installed female body under the model, for scale").changed();
            changed_body |= ui
                .checkbox(&mut self.pose, "Pose")
                .on_hover_text("Pose skinned models on the game's skeleton, as the game does. Off draws them as stored in the file.")
                .changed();
            ui.checkbox(&mut self.clearance, "Clearance").on_hover_text(
                "Tint the clothes where they are inside the body (red) or nearer to it than the margin (orange), measured to the body the game draws under them. Measured when the models load.",
            );
            if self.clearance {
                ui.add(egui::DragValue::new(&mut self.clearance_margin).range(0.0..=2.0).speed(0.01).fixed_decimals(2).suffix(" units"))
                    .on_hover_text("The margin: tinted orange where nearer than this. 0.15 is the install's rule for loose cloth; a tight jacket sits closer by design.");
            }
            ui.checkbox(&mut self.wire, "Mesh").on_hover_text("Draw the edges of the selected item's triangles over it, and only that item's, so you can see how its mesh moves.");
            ui.checkbox(&mut self.solo, "Solo").on_hover_text("Draw only the selected item and the body. The other items are still there for the fit, the collisions and the clearance: they are just not drawn, so the selected one can be seen.");
            ui.separator();
            for (zero, name, tip) in [(false, "Weight 100", "Draw the full-weight meshes (the _1 files), the ones the game's records name"), (true, "Weight 0", "Draw the lightest-weight meshes (the _0 files) of the items and the body, to see whether a fit works there too. Edits are applied to them as they are to the _1 ones. An item with no _0 file is drawn at full weight.")] {
                if ui.selectable_label(self.weight_zero == zero, name).on_hover_text(tip).clicked() && self.weight_zero != zero {
                    self.weight_zero = zero;
                    changed_sex = true;
                }
            }
            ui.separator();
            for (sex, name) in [(BodySex::Female, "Female"), (BodySex::Male, "Male")] {
                let button = ui.selectable_label(self.sex == sex, name).on_hover_text("Draw armours and the body as this sex wears them");
                if button.clicked() && self.sex != sex {
                    self.sex = sex;
                    changed_sex = true;
                }
            }
        });
        if self.brush {
            ui.horizontal_wrapped(|ui| {
                let (name, _) = Self::tool_text(Some(self.sculpt.settings.mode));
                ui.strong(format!("{name} tool"));
                match self.selected_label() {
                    Some(label) => ui.label(format!("on {label}")),
                    None => ui.colored_label(egui::Color32::from_rgb(255, 200, 90), "select an item in the list"),
                };
                ui.add(egui::DragValue::new(&mut self.sculpt.settings.radius).range(0.3..=15.0).speed(0.05).fixed_decimals(1).prefix("radius ").suffix(" units"))
                    .on_hover_text("How far along the surface the brush reaches. The dots show the points it would move.");
                ui.add(egui::DragValue::new(&mut self.sculpt.settings.strength).range(0.05..=10.0).speed(0.02).fixed_decimals(2).prefix("strength ").suffix(" /s"))
                    .on_hover_text("Units per second a point at the centre moves while the button is down (Smooth: four times this is the share per second it closes towards its neighbours)");
                ui.checkbox(&mut self.sculpt.settings.lock, "Keep clear")
                    .on_hover_text("A moved point that would end inside the body or nearer than the margin is pushed back out. The margin is the Clearance one.");
                let scene = self.sculpt_for.clone();
                let (undo, redo) = (self.sculpt.can_undo(), self.sculpt.can_redo());
                if ui.add_enabled(undo, egui::Button::new("Undo")).clicked() {
                    if let Some(scene) = &scene {
                        self.sculpt.undo(scene);
                    }
                }
                if ui.add_enabled(redo, egui::Button::new("Redo")).clicked() {
                    if let Some(scene) = &scene {
                        self.sculpt.redo(scene);
                    }
                }
                ui.weak("left drag: paint the selected item · right drag: turn · middle drag: pan · wheel: zoom. Dots: what would move. Edits are saved as you go; Reset takes them away");
            });
        }
        if self.wrap {
            let report = self.wrap_cache.as_ref().and_then(|c| c.report);
            let preview = self.sculpt.has_preview();
            let busy = self.fit_busy();
            // Rows of a fixed layout, every control with an id of its own: while the fit thread works a spinner comes and goes, and with
            // ids numbered by position every control after it would change id under the pointer, which made hovering and dragging
            // the numbers misbehave. The spinner is last in its row, and each control is named.
            let slider = |ui: &mut egui::Ui, id: &str, value: &mut f32, label: &str, tip: &str| {
                ui.push_id(id, |ui| {
                    let mut percent = *value * 100.0;
                    if ui.add(egui::Slider::new(&mut percent, 0.0..=100.0).fixed_decimals(0).suffix(" %").text(label)).on_hover_text(tip).changed() {
                        *value = percent / 100.0;
                    }
                });
            };
            ui.horizontal(|ui| {
                ui.strong("Fit");
                match self.selected_label() {
                    Some(label) => ui.label(format!("on {label}")),
                    None => ui.colored_label(egui::Color32::from_rgb(255, 200, 90), "select an item in the list"),
                };
                const METHODS: [(FitMethod, &str, &str); 3] = [
                    (FitMethod::Fit, "Move, scale, refit", "First the whole item is moved and scaled (about the body's axis) so nothing is inside and it sits as near as its shape allows; then the standoff that is left is taken away while its relief (ridges, layers, rims) and shape are kept. The way for belts, collars and anything stiff."),
                    (FitMethod::Around, "Around the body", "Each point goes along the line out from the body's middle at its height, to just beyond the skin. It works from wherever the item starts and leaves nothing inside, but flattens the item's thickness. For skirts, coats and torso pieces."),
                    (FitMethod::Nearest, "Nearest surface", "Each point goes to the nearest surface of the body and the items that collide. For pieces on a limb, and pieces that are already near."),
                ];
                let on = METHODS.iter().position(|(m, ..)| *m == self.wrap_set.method);
                let rows = || METHODS.iter().map(|(_, name, hint)| Row { label: name.to_string(), hint, swatch: None }).collect();
                if let Some(i) = Dropdown::new("fit-method", on.map_or("", |i| METHODS[i].1)).show(ui, on, rows) {
                    self.wrap_set.method = METHODS[i].0;
                }
                ui.push_id("fit-offset", |ui| {
                    ui.add(egui::DragValue::new(&mut self.wrap_set.offset).range(0.0..=5.0).speed(0.01).fixed_decimals(2).prefix("offset ").suffix(" units"))
                        .on_hover_text("How far above the surface of the body and the other items the item ends up. 0.15 is the install's rule for loose cloth.");
                });
                ui.checkbox(&mut self.wrap_set.body, "Body").on_hover_text("The skin counts as something to stop at. Untick it to fit onto the other items only.");
                if ui.add_enabled(preview, egui::Button::new("Apply")).on_hover_text("Keep it, as one step that Undo can take back").clicked() {
                    self.fit_apply();
                }
                if ui.add_enabled(preview, egui::Button::new("Cancel")).on_hover_text("Drop it: the item goes back as it was").clicked() {
                    self.fit_cancel();
                }
                if busy {
                    ui.spinner();
                }
            });
            ui.horizontal_wrapped(|ui| {
                match self.wrap_set.method {
                    FitMethod::Fit => {
                        slider(ui, "fit-rigid", &mut self.wrap_set.rigid, "move and scale", "How far the item is moved and scaled as a whole. 0 changes nothing. Nothing is kept until Apply.");
                        slider(ui, "fit-refit", &mut self.wrap_set.refit, "refit", "How far the standoff left after that is taken away, keeping the item's relief. Edges are not stretched past the stretch limit, and nothing is left inside the body.");
                        ui.push_id("fit-move", |ui| ui.checkbox(&mut self.wrap_set.translate, "Move").on_hover_text("The whole item may be moved."));
                        ui.push_id("fit-scale", |ui| ui.checkbox(&mut self.wrap_set.scale, "Scale").on_hover_text("The whole item may be scaled (in width and depth, about the body's axis)."));
                        ui.push_id("fit-uniform", |ui| ui.checkbox(&mut self.wrap_set.uniform, "Uniform").on_hover_text("One scale for width and depth, so the item keeps its proportions (a buckle is not made thinner front to back than across). Off: width and depth are scaled separately, which fits closer but can squash the item."));
                    }
                    FitMethod::Around | FitMethod::Nearest => {
                        slider(ui, "fit-amount", &mut self.wrap_set.amount, "amount", "How far towards the wrapped position the points are taken. 0 changes nothing. Nothing is kept until Apply.");
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                if self.wrap_set.method == FitMethod::Fit {
                    ui.push_id("fit-stiffness", |ui| {
                        ui.add(egui::DragValue::new(&mut self.wrap_set.stiffness).range(0.0..=100.0).speed(0.1).fixed_decimals(1).prefix("stiffness ").suffix(" units"))
                            .on_hover_text("How stiff the item is, as the distance over which a pull on one point is felt by the others, like a piece of leather or a cloth. 0: every point goes to its own spot (a cloth that follows every dent of the body). Larger: points near each other move together and keep their place relative to each other, the item stays as round (or flat) as it is, and a dent in the body narrower than this is not followed. Very large: it moves as one piece. A thin fabric is a few units, leather around ten.");
                    });
                    ui.push_id("fit-stretch", |ui| {
                        let mut stretch = self.wrap_set.max_strain * 100.0;
                        if ui.add(egui::DragValue::new(&mut stretch).range(0.0..=200.0).speed(1.0).fixed_decimals(0).prefix("stretch ≤ ").suffix(" %")).on_hover_text("Where the refit would stretch or squash an edge by more than this, it gives way and the item keeps its own form. 0: no limit.").changed() {
                            self.wrap_set.max_strain = stretch / 100.0;
                        }
                    });
                    ui.push_id("fit-lock", |ui| {
                        ui.label("lock");
                        for (k, name) in ["X", "Y", "Z"].iter().enumerate() {
                            ui.push_id(k, |ui| {
                                ui.checkbox(&mut self.wrap_set.lock[k], *name).on_hover_text("The item may not move along this axis, in the move and in what comes after it: it works within the constraint, so lock Z to keep a belt from sliding up or down the body (game axes: Z is up).");
                            });
                        }
                    });
                } else {
                    ui.push_id("fit-smooth-strength", |ui| {
                        let mut percent = self.wrap_set.smooth_strength * 100.0;
                        if ui.add(egui::DragValue::new(&mut percent).range(0.0..=100.0).speed(1.0).fixed_decimals(0).prefix("smooth ").suffix(" %")).on_hover_text("How much of the smoothing is taken. 0: none, every point goes exactly to its spot. 100: all of it.").changed() {
                            self.wrap_set.smooth_strength = percent / 100.0;
                        }
                    });
                    ui.push_id("fit-smooth", |ui| {
                        ui.add(egui::DragValue::new(&mut self.wrap_set.smooth).range(0.0..=60.0).speed(0.1).fixed_decimals(1).prefix("radius ").suffix(" units"))
                            .on_hover_text("How far the smoothing reaches. A point's neighbours count most and the rest fall off smoothly with distance.");
                    });
                }
                if let Some(r) = report {
                    ui.weak(format!(
                        "inside {} → {} · least gap {:.2} · size {:.0}% · bent mean {:.2}, 95% {:.2}, max {:.2} units",
                        r.inside_before, r.inside_after, r.min_gap, r.size * 100.0, r.bend_mean, r.bend_p95, r.bend_max
                    ));
                }
                if let Some(r) = report.filter(|r| r.seam_max > 0.05) {
                    ui.colored_label(ui.visuals().warn_fg_color, format!("seams torn by up to {:.2} units", r.seam_max));
                }
                ui.weak("Only the body collides. Tick Collide on an item in the list to make the fit stop at it.");
            });
        }
        if let Some(text) = to_add {
            self.add(&text, paths);
        }
        if changed_body || changed_sex {
            self.load(paths, false);
        }
        if changed_sex && self.picker.asked {
            // The picker's slot checks are for one body.
            self.open_picker(Pick::Armour, paths, false);
        }
        ui.separator();

        if self.browse {
            egui::Panel::left("preview-browse").default_size(300.0).min_size(180.0).resizable(true).show(ui, |ui| self.browse_ui(ui, paths, colours));
        }
        if self.dressing.is_some() {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Reading what the character wears…");
            });
            return;
        }
        self.open_dialogue(paths);
        egui::Panel::right("preview-report")
            .default_size(460.0)
            .resizable(true)
            .show(ui, |ui| {
                // Nothing here is for selecting text (Copy Report has it): labels that took clicks
                // and showed the text cursor made the rows hard to hit.
                ui.style_mut().interaction.selectable_labels = false;
                let titles = SideTab::ALL.map(SideTab::label);
                let bar = patina::pane_tabs::PaneTabs::new(&titles, self.tab as usize).id_salt("preview-side").closable(false).show(ui);
                if let Some(patina::pane_tabs::PaneTabAction::Show(i)) = bar.action {
                    self.tab = SideTab::ALL[i];
                }
                if self.tab == SideTab::Character {
                    self.character_ui(ui, paths);
                    // What changed here is loaded at the start of the next frame.
                    if self.stale && !self.loading {
                        ui.ctx().request_repaint();
                    }
                    return;
                }
                if self.tab == SideTab::Stats {
                    self.stats_ui(ui);
                    return;
                }
                if self.tab == SideTab::Dialogue {
                    self.dialogue_ui(ui);
                    return;
                }
                // Three areas with a bar between each to drag: the list, the details, the textures.
                let whole = ui.available_height();
                egui::Panel::top("preview-items")
                    .frame(egui::Frame::NONE)
                    .resizable(true)
                    .default_size(whole * if self.selected.is_some() { 0.3 } else { 0.45 })
                    .min_size(90.0)
                    .max_size((whole - 90.0).max(90.0))
                    .show(ui, |ui| self.items_ui(ui, paths));
                if self.selected.is_some() {
                    egui::Panel::top("preview-details")
                        .frame(egui::Frame::NONE)
                        .resizable(true)
                        .default_size(whole * 0.25)
                        .min_size(60.0)
                        .max_size((whole - 150.0).max(60.0))
                        .show(ui, |ui| self.details_ui(ui));
                } else {
                    self.details_ui(ui);
                }
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    ui.separator();
                    self.report_ui(ui, colours);
                });
            });
        if self.tab == SideTab::Dialogue && self.look.is_some() {
            self.dialogue.canvas(ui);
            return;
        }
        if self.items.is_empty() {
            if self.notices.is_empty() {
                ui.add_space(8.0);
                ui.weak("Pick an armour or a character on the left.");
                ui.weak("Type a model's path inside the game's files, or drop .nif files here.");
                ui.weak("Add the pieces of an outfit one after another to see them together.");
            }
            return;
        }
        self.picture_ui(ui);
    }

    /// The Stats tab (ADR-0062).
    fn stats_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        match (&mut self.stats, &self.look) {
            (Some(stats), Some(look)) => {
                ui.heading(&look.name);
                stats.ui(ui);
            }
            _ => drop(ui.add(egui::Label::new(egui::RichText::new("Choose a character on the NPCs tab on the left to see their level, skills, spells and perks.").weak()).wrap())),
        }
    }

    /// Have the open character's dialogue read, once its tab is shown.
    fn open_dialogue(&mut self, paths: &GamePaths) {
        if let Some(look) = self.look.as_ref().filter(|_| self.tab == SideTab::Dialogue) {
            self.dialogue.open(&look.key, paths);
        }
    }

    /// The Dialogue tab (ADR-0065); the tree itself is where the picture is.
    fn dialogue_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        match &self.look {
            Some(look) => {
                ui.heading(&look.name);
                self.dialogue.side(ui);
            }
            None => drop(ui.add(egui::Label::new(egui::RichText::new("Choose a character on the NPCs tab on the left to see what they have to say.").weak()).wrap())),
        }
    }

    /// The Character tab (ADR-0059): what is drawn of the save's character, the hair picker, and the body paint.
    fn character_ui(&mut self, ui: &mut egui::Ui, paths: &GamePaths) {
        ui.add_space(6.0);
        let (drawn, painted) = (self.drawn_character().is_some(), self.drawn_character().is_some_and(|c| c.is_painted()));
        ui.horizontal_wrapped(|ui| {
            if drawn {
                self.stale |= ui
                    .checkbox(&mut self.head, "Head")
                    .on_hover_text("Draw the character's own face, hair, eyes and brows, shaped as the save has them. RaceMenu sculpting isn't drawn. A helmet or hood hides what it hides in the game.")
                    .changed();
                self.stale |= ui
                    .add_enabled(painted, egui::Checkbox::new(&mut self.paint, "Paint"))
                    .on_hover_text("Draw what is painted on the character's skin: makeup, warpaint and dirt on the face, and RaceMenu's body, hand, foot and face paint.")
                    .changed();
                let clothes = ui.checkbox(&mut self.clothes, "Clothes")
                    .on_hover_text("Draw what the character wears. Off shows the body under it, to see the paint; what is hidden in the Items tab stays as it is.");
                if clothes.changed() {
                    self.stale |= self.show_body();
                }
                if ui.add_enabled(self.head, egui::Button::new("Face")).on_hover_text("Look at the face from close by, from the front").clicked() {
                    self.camera = Camera::default();
                    let _ = self.aim_at_head(1.3);
                }
            }
            if ui.button("Hair…").on_hover_text("Choose which hairs the character creation screen offers").clicked() {
                self.hair.open(paths);
            }
        });
        ui.separator();
        if !drawn {
            let why = if self.character.is_some() {
                "The character isn't drawn on the other sex's body, so there is no paint to change."
            } else if self.beast && !self.items.is_empty() {
                "Argonians and Khajiit aren't drawn with their own skin, so their paint can't be changed here."
            } else {
                "To change a character's body paint, open one of their saves on the Characters tab and choose Preview Character. The NPCs tab on the left shows someone else."
            };
            ui.add(egui::Label::new(egui::RichText::new(why).weak()).wrap());
            return;
        }
        if self.look.is_some() {
            self.ask_paints(paths);
            let changed = self.look_changed();
            let mut asked = Default::default();
            let mut painted = false;
            if let Some(look) = &mut self.look {
                ui.heading(&look.name);
                asked = look.ui(ui, changed, |ui| painted = self.painter.layers_ui(ui));
            }
            if painted {
                self.repaint();
            }
            if let Err(e) = self.look_asked(asked, paths) {
                self.notices.push(e);
            }
            return;
        }
        ui.heading("Body Paint");
        self.ask_paints(paths);
        let asked = self.painter.ui(ui);
        if asked.changed {
            self.repaint();
        }
        if asked.save {
            self.save_paint();
        }
    }

    /// The panel on the left (ADR-0061): the armours of a plugin, or the characters.
    fn browse_ui(&mut self, ui: &mut egui::Ui, paths: &GamePaths, colours: &Colours) {
        let titles = BrowseTab::ALL.map(BrowseTab::label);
        let bar = patina::pane_tabs::PaneTabs::new(&titles, self.browse_tab as usize).id_salt("preview-browse").closable(false).show(ui);
        if let Some(patina::pane_tabs::PaneTabAction::Show(i)) = bar.action {
            self.browse_tab = BrowseTab::ALL[i];
        }
        ui.add_space(6.0);
        match self.browse_tab {
            BrowseTab::Armour => self.picker_ui(Pick::Armour, ui, paths, colours),
            BrowseTab::Weapons => self.picker_ui(Pick::Weapons, ui, paths, colours),
            BrowseTab::Npcs => self.npcs_ui(ui, paths),
        }
    }

    /// The Armour and Weapons tabs: the plugins, and under them what the chosen one has; click one to add its models,
    /// click it again to take them away.
    fn picker_ui(&mut self, what: Pick, ui: &mut egui::Ui, paths: &GamePaths, colours: &Colours) {
        if !self.picker_of(what).asked {
            self.open_picker(what, paths, false);
        }
        let mut picker = std::mem::take(self.picker_of(what));
        let mut choose = None;
        let mut add: Vec<Piece> = Vec::new();
        let mut remove: Vec<Piece> = Vec::new();
        let whole = ui.available_height();
        egui::Panel::top(egui::Id::new(("picker-plugins", what as u8))).frame(egui::Frame::NONE).resizable(true).default_size(whole * 0.4).min_size(90.0).max_size((whole - 120.0).max(90.0)).show(ui, |ui| {
            // A panel keeps the height of what is in it, and while the plugins are read that is one line.
            ui.set_min_height(ui.available_height());
            ui.add(egui::TextEdit::singleline(&mut picker.plugin_filter).hint_text("Filter plugins").desired_width(f32::INFINITY));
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
                    egui::ScrollArea::vertical().id_salt(("picker-plugin-list", what as u8)).auto_shrink(false).show(ui, |ui| {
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
        ui.add_space(4.0);
        ui.add(egui::TextEdit::singleline(&mut picker.armour_filter).hint_text(if what == Pick::Weapons { "Filter weapons by name or type" } else { "Filter armours by name" }).desired_width(f32::INFINITY));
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
                    .filter(|r| r.label.to_lowercase().contains(&needle) || r.editor_id.to_lowercase().contains(&needle) || what == Pick::Weapons && r.slots.to_lowercase().contains(&needle))
                    .collect();
                ui.horizontal(|ui| {
                    ui.weak(format!("{} of {} in {plugin}", shown.len(), rows.len()));
                    let all: Vec<Piece> = shown.iter().filter(|r| !r.models(self.sex).is_empty()).map(|r| r.piece()).collect();
                    if what == Pick::Armour && ui.button("Add All Shown").on_hover_text("Add every armour listed, for a whole outfit").clicked() {
                        add = all;
                    }
                });
                egui::ScrollArea::vertical().id_salt(("picker-armour-list", what as u8)).auto_shrink(false).show(ui, |ui| {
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
        if let Some(name) = choose {
            picker.chosen = Some(name.clone());
            picker.armours = None;
            let _ = self.jobs.send(Job::Armours { what, plugin: name, sex: self.sex });
        }
        *self.picker_of(what) = picker;
        if what == Pick::Weapons {
            self.show_weapon(&add);
        }
        self.add_all(&add, paths);
        self.remove_all(&remove, paths);
    }

    /// The models in the picture, each with its biped slots, a switch to hide it without taking
    /// it out of the list, and (once per piece) a button to remove it.
    /// What putting the saved edits in the game would write (nothing is written). It reads the armours of the whole load order, which
    /// takes a few seconds; `sex` and `pose` are what the picture shows.
    fn plan_install(paths: &GamePaths, sex: BodySex, pose: bool) -> Result<crate::gameapply::Plan, String> {
        let resolver = AssetResolver::for_game(paths).map_err(|e| format!("{e:#}"))?;
        let skeleton = if pose { render::load_skeleton_for(&resolver, sex) } else { None };
        // The armours as the other plugins leave them: without the plugin this makes, which overrides them (the editor's own view too).
        let catalog = crate::gameapply::armour_catalog(paths).map_err(|e| format!("{e:#}"))?;
        let dir = crate::edits::dir(&paths.data_dir);
        Ok(crate::gameapply::plan(&dir, &resolver, skeleton.as_ref(), &catalog, &crate::groups::read(&dir)))
    }

    /// Start working out what to write, on another thread; the window opens when it is done.
    fn start_install_plan(&mut self, paths: &GamePaths, ctx: &egui::Context) {
        if self.installing.is_some() {
            return;
        }
        let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
        self.installing = Some(slot.clone());
        let (paths, sex, pose, ctx) = (paths.clone(), self.sex, self.pose, ctx.clone());
        std::thread::spawn(move || {
            let result = Self::plan_install(&paths, sex, pose);
            *slot.lock().unwrap() = Some(result);
            ctx.request_repaint();
        });
    }

    /// The window of the Put in game button: what the mod would write, and what to do about it.
    fn install_ui(&mut self, ctx: &egui::Context, paths: &GamePaths) {
        if let Some(slot) = &self.installing {
            let done = slot.lock().unwrap().take();
            match done {
                Some(Ok(plan)) => {
                    self.install = Some(plan);
                    self.installing = None;
                }
                Some(Err(e)) => {
                    self.notices.push(format!("Couldn't work out what to write: {e}"));
                    self.installing = None;
                }
                None => {
                    egui::Window::new("Put the edits in the game").collapsible(false).show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Reading the armours of the load order…");
                        });
                    });
                    ctx.request_repaint_after(Duration::from_millis(200));
                    return;
                }
            }
        }
        let Some(plan) = self.install.clone() else { return };
        let dir = crate::edits::dir(&paths.data_dir);
        let (applied, applied_addons) = crate::gameapply::applied(&dir);
        let applied_groups = crate::gameapply::applied_groups(&dir);
        let in_game = !applied.is_empty() || applied_groups > 0;
        let something = !plan.files.is_empty() || plan.groups > 0;
        let group_names: Vec<String> = self.groups.iter().map(|g| g.name.clone()).collect();
        let mut close = false;
        let mut write = false;
        let mut restore = false;
        egui::Window::new("Put the edits in the game").collapsible(false).resizable(true).default_width(580.0).show(ctx, |ui| {
            ui.label(format!("Makes a mod, {}: the edited meshes as new files in one archive, {}, and a plugin that points the armour addons using the originals at them. It loads last. Nothing the game has is changed; untick the plugin in the Load Order and the originals are used again.", crate::gameapply::PLUGIN, crate::gameapply::ARCHIVE));
            ui.label("The groups you made are written to a plugin for each package, Arcanaeum Group <package>.esp: each group is a new armour in the game, worn as all its pieces.");
            ui.label("The editor always shows the game's own meshes, as if this mod were off, so your edits are against the originals and Reset goes back to them. After you change or reset edits, Update the mod.");
            ui.colored_label(egui::Color32::from_rgb(255, 200, 90), "It adds files to the game's Data folder: snapshot the game first: in the install's folder (/games/skyrim for GOG), make snapshot before-<what>.");
            ui.separator();
            if !something {
                ui.label("Nothing to put in the game: no saved edit has an armour addon that uses its model, and there are no groups.");
            } else if plan.files.is_empty() {
                ui.label("No saved edit has an armour addon that uses its model.");
            } else {
                ui.label(format!("{} armour addon{} will use the edited meshes. Every item that uses one of these models changes, at both body weights where a _0 file exists.", plan.addons, if plan.addons == 1 { "" } else { "s" }));
            }
            for file in &plan.files {
                let cut = if file.cut > 0 { format!(", {} triangles cut", file.cut) } else { String::new() };
                ui.label(format!("{}  ({} points{cut} of {} shape{})", file.path, file.moved, file.shapes, if file.shapes == 1 { "" } else { "s" }));
            }
            if plan.groups > 0 {
                ui.label(format!("{} group{} will be new armours: {}.", plan.groups, if plan.groups == 1 { "" } else { "s" }, group_names.join(", ")));
                ui.weak("A save that holds one of these items needs the plugin: with it unticked or removed, the item is missing from that save.");
            }
            for w in &plan.warnings {
                ui.colored_label(ui.visuals().warn_fg_color, w);
            }
            if in_game {
                ui.separator();
                ui.label(format!("The mod is in the game now: {} mesh file{}, {applied_addons} armour addons, {applied_groups} group{}.", applied.len(), if applied.len() == 1 { "" } else { "s" }, if applied_groups == 1 { "" } else { "s" }));
            }
            ui.horizontal(|ui| {
                write = ui.add_enabled(something, egui::Button::new(if !in_game { "Make the mod" } else { "Update the mod" })).clicked();
                restore = ui.add_enabled(in_game, egui::Button::new("Remove the mod")).on_hover_text("Delete the plugin and the meshes it made, and switch it off. To only switch it off, untick it in the Load Order.").clicked();
                close = ui.button("Close").clicked();
            });
        });
        if write {
            match crate::gameapply::write(&paths.data_dir, &paths.plugins_txt, &dir, &plan) {
                Ok(done) => {
                    let mut made = Vec::new();
                    if done.plugin.is_some() {
                        made.push(format!("{} and {} with {} mesh file{}", crate::gameapply::PLUGIN, crate::gameapply::ARCHIVE, done.meshes, if done.meshes == 1 { "" } else { "s" }));
                    }
                    if !done.group_plugins.is_empty() {
                        made.push(format!("{} package plugin{} with {} group{}", done.group_plugins.len(), if done.group_plugins.len() == 1 { "" } else { "s" }, plan.groups, if plan.groups == 1 { "" } else { "s" }));
                    }
                    self.notices.push(format!("Made {}; switched on", made.join(" and ")));
                }
                Err(e) => self.notices.push(format!("Couldn't put the edits in the game: {e:#}")),
            }
            close = true;
        }
        if restore {
            match crate::gameapply::restore(&paths.data_dir, &paths.plugins_txt, &dir) {
                Ok(n) => self.notices.push(format!("Removed the mod ({n} file{})", if n == 1 { "" } else { "s" })),
                Err(e) => self.notices.push(format!("Couldn't remove the mod: {e:#}")),
            }
            close = true;
        }
        if close {
            self.install = None;
        }
    }

    fn items_ui(&mut self, ui: &mut egui::Ui, paths: &GamePaths) {
        ui.add_space(4.0);
        let mut clear = false;
        // Edited items (ADR-0027): marked in the list, each with a Reset button, and one for all of them beside Clear.
        let edited = self.edited_items();
        let mut reset_all = false;
        let mut open_install = false;
        let mut open_group = false;
        let mut reset_one: Option<String> = None;
        let mut collide_toggle: Option<String> = None;
        let mut over_toggle: Option<String> = None;
        ui.horizontal(|ui| {
            ui.heading(format!("Items ({})", self.items.iter().map(|p| p.items(self.sex).len()).sum::<usize>()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                clear = ui.button("Clear").on_hover_text("Empty the list and start again by hand").clicked();
                if ui.add_enabled(!edited.is_empty(), egui::Button::new("Reset edits")).on_hover_text("Put every edited item back as it was loaded. It can be undone.").clicked() {
                    reset_all = true;
                }
                let pieces = self.group_candidates();
                if ui.add_enabled(!pieces.is_empty(), egui::Button::new("Group…")).on_hover_text("Make a new armour of the selected one and any ticked with Ctrl-click: worn as all of them together. Of one armour it is a copy to change: its stats, enchantment and recipes.").clicked() {
                    open_group = true;
                }
                if ui.button("Put in game…").on_hover_text("Make a mod of the saved edits: new meshes and a plugin you can untick in the Load Order. Asks first.").clicked() {
                    open_install = true;
                }
            });
        });
        if !self.clothes_on() {
            ui.horizontal(|ui| {
                ui.weak("The clothes are off, so no item is drawn.");
                if ui.small_button("Put them on").clicked() {
                    self.clothes = true;
                }
            });
        }
        if open_install {
            self.start_install_plan(paths, ui.ctx());
        }
        if open_group {
            self.open_group(paths);
        }
        let mut remove = None;
        let mut toggled = false;
        let (rows, conflicts) = self.rows();
        // What the list shows: the rows (already by slot) filtered by name, then in the order chosen.
        let query = self.item_filter.trim().to_lowercase();
        let mut order: Vec<usize> = (0..rows.len())
            .filter(|&k| {
                let (i, n) = rows[k];
                let item = &self.items[i].items(self.sex)[n];
                query.is_empty() || Self::label_of(item).to_lowercase().contains(&query) || item.label().to_lowercase().contains(&query)
            })
            .collect();
        let name_of = |k: usize| {
            let (i, n) = rows[k];
            Self::label_of(&self.items[i].items(self.sex)[n]).to_lowercase()
        };
        match self.item_sort {
            ItemSort::Slot => {}
            ItemSort::Name => order.sort_by_cached_key(|&k| name_of(k)),
            ItemSort::Edited => order.sort_by_key(|&k| {
                let (i, n) = rows[k];
                !edited.contains_key(&self.items[i].items(self.sex)[n].path)
            }),
        }
        ui.horizontal(|ui| {
            let on = ItemSort::ALL.iter().position(|s| *s == self.item_sort);
            if let Some(i) = Dropdown::new("item-sort", format!("Sort: {}", self.item_sort.label())).show(ui, on, || ItemSort::ALL.iter().map(|s| s.label().into()).collect()) {
                self.item_sort = ItemSort::ALL[i];
            }
            ui.add(egui::TextEdit::singleline(&mut self.item_filter).hint_text("Filter by name").desired_width(f32::INFINITY));
        });
        let (error, warn) = (ui.visuals().error_fg_color, ui.visuals().warn_fg_color);
        let mut select = None;
        let mut tick: Option<String> = None;
        let mut edit_group: Option<usize> = None;
        egui::ScrollArea::vertical().id_salt("preview-items").auto_shrink([false, false]).show(ui, |ui| {
            // Rows touch, so the stripes read as a table.
            ui.spacing_mut().item_spacing.y = 0.0;
            // The groups made so far (ADR-0051), above the items, so they are not lost below a long list.
            if !self.groups.is_empty() {
                ui.strong(format!("Groups ({})", self.groups.len()));
                for (gi, g) in self.groups.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(&g.name);
                        ui.weak(format!("{} pieces, slot {}, in {}", g.pieces.len(), crate::groups::slot_text(g.slots()), g.package));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Change").on_hover_text("Change this group or remove it").clicked() {
                                edit_group = Some(gi);
                            }
                        });
                    });
                }
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(2.0);
            }
            if order.is_empty() && !rows.is_empty() {
                ui.weak("No item matches the filter.");
            }
            for (stripe, &k) in order.iter().enumerate() {
                let ((i, n), conflict) = (rows[k], &conflicts[k]);
                let item = &self.items[i].items(self.sex)[n];
                let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y + 2.0);
                let rect = egui::Rect::from_min_size(ui.cursor().min, row);
                // Registered before the row's own widgets, so their clicks win over the row's.
                let response = ui.interact(rect, ui.id().with(("item", i, n)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                if response.clicked() {
                    // Ctrl-click ticks an item for a group; a plain click selects it alone.
                    if ui.input(|i| i.modifiers.command) && self.selected.is_some() {
                        tick = Some(item.path.clone());
                    } else {
                        select = Some(item.path.clone());
                    }
                }
                let selected = self.selected.as_deref() == Some(item.path.as_str()) || self.multi.contains(&item.path);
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
                    if let Some(&moved) = edited.get(&item.path) {
                        if n == 0 && ui.small_button("Reset").on_hover_text(format!("Put this item back as it was loaded ({moved} points moved or triangles cut). It can be undone.")).clicked() {
                            reset_one = Some(item.path.clone());
                        }
                        ui.colored_label(egui::Color32::from_rgb(80, 200, 255), "●").on_hover_text(format!("Edited: {moved} points moved or triangles cut"));
                    }
                    if self.wrap && n == 0 && self.selected.as_deref() != Some(item.path.as_str()) {
                        let mut collide = self.collide.contains(&item.path);
                        if ui.checkbox(&mut collide, "Collide").on_hover_text("The fit stops at this item instead of going through it. Off by default: items are often meant to overlap.").changed() {
                            collide_toggle = Some(item.path.clone());
                        }
                        let mut over = self.over.contains(&item.path);
                        if ui.checkbox(&mut over, "Over").on_hover_text("Fit over this item: it is treated like the body, so the selected item ends outside it and sits close to it, even if it started under it. Untick Body to fit over only the ticked items.").changed() {
                            over_toggle = Some(item.path.clone());
                        }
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
        if let Some(gi) = edit_group {
            self.group_draft = Some(crate::groups::Draft::of(gi, &self.groups[gi]));
        }
        if select.is_some() {
            self.selected = select;
            self.multi.clear();
        }
        if let Some(path) = tick {
            if !self.multi.remove(&path) && self.selected.as_deref() != Some(path.as_str()) {
                self.multi.insert(path);
            }
        }
        if clear {
            self.clear(paths);
            return;
        }
        if let Some(path) = collide_toggle {
            if !self.collide.remove(&path) {
                self.over.remove(&path);
                self.collide.insert(path);
            }
        }
        if let Some(path) = over_toggle {
            if !self.over.remove(&path) {
                self.collide.remove(&path);
                self.over.insert(path);
            }
        }
        if reset_all {
            self.reset_edits(None);
        } else if let Some(path) = reset_one {
            self.reset_edits(Some(&path));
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

    /// The armours the list has picked for a group: the selected item's and the ticked ones', each once, the selected one first (the
    /// group's record is copied from the first). Weapons and models added as files are not armours.
    fn group_candidates(&self) -> Vec<crate::groups::Piece> {
        let mut picked: HashSet<&str> = self.multi.iter().map(String::as_str).collect();
        picked.extend(self.selected.as_deref());
        let mut out: Vec<(crate::groups::Piece, bool)> = Vec::new();
        for item in self.items.iter().flat_map(|p| p.items(self.sex)) {
            let Some(origin) = item.origin.as_ref().filter(|o| o.weapon.is_none() && picked.contains(item.path.as_str())) else { continue };
            let first = self.selected.as_deref() == Some(item.path.as_str());
            match out.iter_mut().find(|(p, _)| p.plugin.eq_ignore_ascii_case(&origin.defined_in) && p.id == origin.form_id) {
                Some((p, f)) => {
                    p.slots |= item.slots;
                    *f |= first;
                }
                None => out.push((
                    crate::groups::Piece {
                        plugin: origin.defined_in.clone(),
                        id: origin.form_id,
                        name: item.name.clone().unwrap_or_else(|| origin.editor_id.clone()),
                        slots: item.slots,
                        value: origin.stats.value,
                        weight: origin.stats.weight,
                        rating: origin.stats.rating,
                    },
                    first,
                )),
            }
        }
        out.sort_by_key(|(_, first)| !*first);
        out.into_iter().map(|(p, _)| p).collect()
    }

    /// The enchantments of these pieces as a list of effects, in the order of the pieces.
    fn piece_effects(&self, pieces: &[crate::groups::Piece]) -> Vec<crate::groups::Effect> {
        let mut out = Vec::new();
        for piece in pieces {
            let mut seen = false;
            for item in self.items.iter().flat_map(|p| p.items(self.sex)) {
                let Some(origin) = item.origin.as_ref().filter(|o| o.weapon.is_none() && !seen && o.defined_in.eq_ignore_ascii_case(&piece.plugin) && o.form_id == piece.id) else { continue };
                seen = true; // one item of a piece stands for the armour: they share a record
                out.extend(origin.stats.enchantment.iter().flat_map(|e| &e.effects).map(|e| effect_of(e, Some(piece.name.clone()))));
            }
        }
        out
    }

    /// Every armour in the item list, as something to add to a group: the piece, and its effects and recipes.
    fn armour_candidates(&self) -> Vec<crate::groups::Candidate> {
        let mut out: Vec<crate::groups::Candidate> = Vec::new();
        for item in self.items.iter().flat_map(|p| p.items(self.sex)) {
            let Some(origin) = item.origin.as_ref().filter(|o| o.weapon.is_none()) else { continue };
            if let Some(known) = out.iter_mut().find(|c| c.piece.plugin.eq_ignore_ascii_case(&origin.defined_in) && c.piece.id == origin.form_id) {
                known.piece.slots |= item.slots;
                continue;
            }
            let piece = crate::groups::Piece {
                plugin: origin.defined_in.clone(),
                id: origin.form_id,
                name: item.name.clone().unwrap_or_else(|| origin.editor_id.clone()),
                slots: item.slots,
                value: origin.stats.value,
                weight: origin.stats.weight,
                rating: origin.stats.rating,
            };
            out.push(crate::groups::Candidate {
                effects: self.piece_effects(std::slice::from_ref(&piece)),
                ingredients: self.piece_ingredients(&piece, false),
                tempering: self.piece_ingredients(&piece, true),
                piece,
            });
        }
        out
    }

    /// The forge recipe of one piece as ingredients (or what improving it takes), empty when it has none.
    fn piece_ingredients(&self, piece: &crate::groups::Piece, tempering: bool) -> Vec<crate::groups::Ingredient> {
        let item = self.items.iter().flat_map(|p| p.items(self.sex)).find(|i| {
            i.origin.as_ref().is_some_and(|o| o.weapon.is_none() && o.defined_in.eq_ignore_ascii_case(&piece.plugin) && o.form_id == piece.id)
        });
        item.and_then(|i| i.origin.as_ref()).and_then(|o| if tempering { o.tempering.as_ref() } else { o.recipe.as_ref() }).map(ingredients_of).unwrap_or_default()
    }

    /// The ingredients in the recipes of every armour in the list, to add to a group by hand.
    fn available_ingredients(&self) -> Vec<crate::groups::Ingredient> {
        let mut out: Vec<crate::groups::Ingredient> = Vec::new();
        for item in self.items.iter().flat_map(|p| p.items(self.sex)) {
            let recipes = item.origin.as_ref().into_iter().flat_map(|o| [o.recipe.as_ref(), o.tempering.as_ref()]).flatten();
            for c in recipes.flat_map(|r| ingredients_of(r)) {
                if !out.iter().any(|o| o.id == c.id && o.plugin == c.plugin) {
                    out.push(c);
                }
            }
        }
        out
    }

    /// The effects of every armour in the list, to add to a group by hand (a weapon's are not for an armour).
    fn available_effects(&self) -> Vec<crate::groups::Effect> {
        let mut out: Vec<crate::groups::Effect> = Vec::new();
        for item in self.items.iter().flat_map(|p| p.items(self.sex)) {
            let Some(origin) = item.origin.as_ref().filter(|o| o.weapon.is_none()) else { continue };
            let from = item.name.clone().unwrap_or_else(|| origin.editor_id.clone());
            for e in origin.stats.enchantment.iter().flat_map(|e| &e.effects) {
                let effect = effect_of(e, Some(from.clone()));
                if !out.iter().any(|o| o.id == effect.id && o.plugin == effect.plugin && o.magnitude == effect.magnitude && o.duration == effect.duration) {
                    out.push(effect);
                }
            }
        }
        out
    }

    /// Ask the worker for the effects and items the group window can search, the first time.
    fn ask_choices(&mut self, paths: &GamePaths) {
        if !self.choices_asked {
            self.choices_asked = true;
            let _ = self.jobs.send(Job::Choices { paths: Box::new(paths.clone()) });
        }
    }

    /// Open the window for a group of the armours picked.
    fn open_group(&mut self, paths: &GamePaths) {
        self.ask_choices(paths);
        let pieces = self.group_candidates();
        let effects = self.piece_effects(&pieces);
        let recipes: Vec<(String, Vec<crate::groups::Ingredient>)> = pieces.iter().map(|p| (p.name.clone(), self.piece_ingredients(p, false))).collect();
        let tempering: Vec<(String, Vec<crate::groups::Ingredient>)> = pieces.iter().map(|p| (p.name.clone(), self.piece_ingredients(p, true))).collect();
        match crate::groups::Draft::new(pieces, &self.groups, effects, crate::groups::summed(&recipes), crate::groups::summed(&tempering)) {
            Ok(draft) => self.group_draft = Some(draft),
            Err(e) => self.notices.push(e),
        }
    }

    /// The group window, while it is open.
    fn group_ui(&mut self, ctx: &egui::Context) {
        if self.group_draft.is_none() {
            return;
        }
        let available = self.available_effects();
        let components = self.available_ingredients();
        let choices = self.choices.clone();
        let candidates = self.armour_candidates();
        let Some(draft) = &mut self.group_draft else { return };
        let offers = crate::groups::Offers { effects: &available, components: &components, choices: choices.as_deref(), candidates: &candidates };
        if let Some(outcome) = crate::groups::window(ctx, draft, &self.groups, offers) {
            self.apply_group_outcome(outcome);
        }
    }

    /// What the group window asked for: save the group (new or changed), remove one, or nothing.
    fn apply_group_outcome(&mut self, outcome: crate::groups::Outcome) {
        use crate::groups::Outcome;
        let index = self.group_draft.as_ref().and_then(|d| d.index);
        self.group_draft = None;
        match outcome {
            Outcome::Cancel => return,
            Outcome::Save(group) => match index {
                Some(i) if i < self.groups.len() => self.groups[i] = group,
                _ => self.groups.push(group),
            },
            Outcome::Remove(i) => {
                if i < self.groups.len() {
                    self.groups.remove(i);
                }
            }
        }
        if let Some(dir) = &self.edits_dir {
            if let Err(e) = crate::groups::write(dir, &self.groups) {
                self.notices.push(format!("The groups could not be saved: {e}"));
            }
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
        egui::ScrollArea::vertical().id_salt("preview-details").auto_shrink([false, false]).show(ui, |ui| {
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
                None if self.items.is_empty() => return,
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

    /// The camera's screen axes in game space (right, up), as the GPU view lays them out.
    fn camera_axes(camera: &Camera) -> ([f32; 3], [f32; 3]) {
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
        (right, up)
    }

    /// Look at the character's face, from the current angle.
    fn aim_at_head(&mut self, margin: f32) -> Result<(), String> {
        let Some(Ok(loaded)) = &self.loaded else { return Err("nothing is drawn yet".into()) };
        let groups = loaded.face_groups();
        self.aim_at(&groups, false, margin)
    }

    /// Centre the camera on the meshes of `groups` and zoom so they fill the picture, from the current angle. `garments` leaves out the
    /// skin an item brings along.
    fn aim_at(&mut self, groups: &[usize], garments: bool, margin: f32) -> Result<(), String> {
        let Some(Ok(loaded)) = &self.loaded else { return Err("nothing is drawn yet".into()) };
        let scene = loaded.scene.clone().ok_or("nothing is drawn yet")?;
        (self.pan, self.camera.zoom) = framing(&scene, &self.camera, groups, garments, margin).ok_or("that has no drawn meshes")?;
        Ok(())
    }

    /// Where the view is looking, in game units: the scene's middle moved by the pan along the screen's right and up.
    fn view_centre(&self, scene: &crate::gpu::Scene) -> [f32; 3] {
        let (centre, _) = scene.extent();
        let (right, up) = Self::camera_axes(&self.camera);
        [0, 1, 2].map(|k| centre[k] + right[k] * self.pan[0] + up[k] * self.pan[1])
    }

    /// Blender's axis gizmo, in the picture's bottom-left corner above the camera readout: a ball at the end of each of the game's axes
    /// as the camera sees them (X red, Y green, Z blue): a ball with its letter and a solid line at the positive end, a ring at the
    /// negative end with a faint dotted line to it, the nearer ones drawn over the farther. Clicking a ball looks along that axis (ADR-0040).
    fn axis_gizmo(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let (right, up) = Self::camera_axes(&self.camera);
        let (az, el) = (self.camera.azimuth.to_radians(), self.camera.elevation.to_radians());
        let toward = [az.sin() * el.cos(), az.cos() * el.cos(), el.sin()];
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let centre = egui::pos2(rect.min.x + 62.0, rect.max.y - 88.0);
        let reach = 38.0;
        // (axis, sign) with where it lands on screen and how near the camera it is.
        let mut ends: Vec<(usize, f32, egui::Pos2, f32)> = Vec::new();
        for k in 0..3 {
            for sign in [1.0f32, -1.0] {
                let mut d = [0.0; 3];
                d[k] = sign;
                ends.push((k, sign, centre + egui::vec2(dot(d, right), -dot(d, up)) * reach, dot(d, toward)));
            }
        }
        ends.sort_by(|a, b| a.3.total_cmp(&b.3));
        let painter = ui.painter().clone();
        painter.circle_filled(centre, reach + 16.0, egui::Color32::from_black_alpha(55));
        // The lines from the middle to the positive ends, under the balls.
        for &(k, sign, at, _) in &ends {
            if sign > 0.0 {
                painter.line_segment([centre, at], egui::Stroke::new(2.5, GIZMO_COLOURS[k]));
            } else {
                // The same axis towards its other end: a faint dotted line.
                let c = GIZMO_COLOURS[k];
                let faint = egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 110);
                painter.extend(egui::Shape::dashed_line(&[centre, at], egui::Stroke::new(1.5, faint), 3.0, 4.0));
            }
        }
        let mut look: Option<(usize, f32)> = None;
        for &(k, sign, at, depth) in &ends {
            let r = if sign > 0.0 { 9.5 } else { 7.5 };
            let hit = ui.interact(egui::Rect::from_center_size(at, egui::Vec2::splat(r * 2.0)), ui.id().with(("axis gizmo", k, sign as i32)), egui::Sense::click());
            let colour = GIZMO_COLOURS[k];
            // Farther balls are dimmer, as the depth cue.
            let fade = 0.65 + 0.35 * (depth * 0.5 + 0.5);
            let shade = |c: egui::Color32| egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (255.0 * fade) as u8);
            if sign > 0.0 {
                painter.circle_filled(at, r, shade(colour));
                if hit.hovered() {
                    painter.circle_stroke(at, r + 1.5, egui::Stroke::new(1.5, egui::Color32::WHITE));
                }
                painter.text(at, egui::Align2::CENTER_CENTER, ["X", "Y", "Z"][k], egui::FontId::proportional(12.0), egui::Color32::from_black_alpha(220));
            } else {
                painter.circle_filled(at, r, egui::Color32::from_rgba_unmultiplied(colour.r(), colour.g(), colour.b(), if hit.hovered() { 120 } else { 55 }));
                painter.circle_stroke(at, r, egui::Stroke::new(1.5, shade(colour)));
            }
            if hit.clicked() {
                look = Some((k, sign));
            }
        }
        if let Some((k, sign)) = look {
            // Looking along the axis from its end: where the camera sits is the axis's direction.
            match (k, sign > 0.0) {
                (0, true) => self.camera.azimuth = 90.0,
                (0, false) => self.camera.azimuth = 270.0,
                (1, true) => self.camera.azimuth = 0.0,
                (1, false) => self.camera.azimuth = 180.0,
                _ => {}
            }
            self.camera.elevation = match (k, sign > 0.0) {
                (2, true) => 85.0,
                (2, false) => -85.0,
                _ => 0.0,
            };
        }
    }

    /// The camera's numbers along the bottom of the picture, in the names the control socket's `camera` command takes, so a
    /// screenshot says exactly where the view was.
    fn camera_readout(&self, ui: &egui::Ui, rect: egui::Rect, scene: &crate::gpu::Scene) {
        let c = self.view_centre(scene);
        let text = format!(
            "azimuth {:.1}°  elevation {:.1}°  zoom {:.2}  pan_x {:.2}  pan_y {:.2}  ·  looking at x {:.1}  y {:.1}  z {:.1}",
            self.camera.azimuth, self.camera.elevation, self.camera.zoom, self.pan[0], self.pan[1], c[0], c[1], c[2]
        );
        let galley = ui.painter().layout_no_wrap(text, egui::FontId::monospace(11.0), egui::Color32::from_gray(225));
        let pos = egui::pos2(rect.min.x + 8.0, rect.max.y - galley.size().y - 6.0);
        let back = egui::Rect::from_min_size(pos - egui::vec2(4.0, 2.0), galley.size() + egui::vec2(8.0, 4.0));
        ui.painter().rect_filled(back, 3.0, egui::Color32::from_black_alpha(150));
        ui.painter().galley(pos, galley, egui::Color32::WHITE);
    }

    /// A tool's name and what it does: `None` is Orbit, the others are the brushes (ADR-0024).
    fn tool_text(tool: Option<BrushMode>) -> (&'static str, &'static str) {
        match tool {
            None => ("Orbit", "Turn the camera with the left button. Nothing on the garments changes. With any tool: right drag turns the view, middle drag pans it, the wheel zooms."),
            Some(BrushMode::Push) => ("Push", "Move points of the garment out along its normals. Left drag on a garment; the dots show what would move."),
            Some(BrushMode::Pull) => ("Pull", "Move points of the garment in along its normals. Left drag on a garment; the dots show what would move."),
            Some(BrushMode::Smooth) => ("Smooth", "Even out bumps: points move towards the average of their neighbours. Left drag on a garment."),
        }
    }

    /// The tools, floating over the picture's left edge: Orbit, then the brushes. Exactly one is active; a brush also turns on the
    /// Clearance overlay it works against (ADR-0024).
    fn tool_palette(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        egui::Area::new(ui.id().with("tool palette"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.left_top() + egui::vec2(8.0, 8.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    for tool in [None, Some(BrushMode::Push), Some(BrushMode::Pull), Some(BrushMode::Smooth)] {
                        let (name, tip) = Self::tool_text(tool);
                        let active = match tool {
                            None => !self.brush,
                            Some(mode) => self.brush && self.sculpt.settings.mode == mode,
                        };
                        let active = active && !self.wrap && !self.move_tool && !self.scale_tool && !self.cut_tool;
                        if ui.add_sized([76.0, 24.0], egui::Button::new(name).selected(active)).on_hover_text(tip).clicked() {
                            if self.wrap {
                                self.leave_wrap();
                            }
                            self.leave_move();
                            match tool {
                                None => self.brush = false,
                                Some(mode) => {
                                    self.brush = true;
                                    self.sculpt.settings.mode = mode;
                                    self.clearance = true;
                                }
                            }
                        }
                    }
                    ui.separator();
                    let tip = "Fit the selected item to the body and the other items: move and scale it as a whole so nothing is inside the body, then take away the standoff that is left while keeping its relief and shape. Pick how far with the sliders; nothing is kept until Apply, and Undo takes it back. Only the body collides; tick Collide on an item in the list to make the fit stop at it too.";
                    if ui.add_sized([76.0, 24.0], egui::Button::new("Move").selected(self.move_tool)).on_hover_text("Move the selected item as a whole: drag one of the three arrows (X red, Y green, Z blue); hold Shift to step by half a unit. One drag is one step to undo.").clicked() && !self.move_tool {
                        if self.wrap {
                            self.leave_wrap();
                        }
                        self.leave_move();
                        self.brush = false;
                        self.move_tool = true;
                        self.clearance = true;
                    }
                    if ui.add_sized([76.0, 24.0], egui::Button::new("Scale").selected(self.scale_tool)).on_hover_text("Grow or shrink the selected item as a whole, about its middle: drag a handle (X red, Y green, Z blue) to scale along that axis, or the white circle in the middle to scale all three together. Hold Shift to step by 5%. One drag is one step to undo.").clicked() && !self.scale_tool {
                        if self.wrap {
                            self.leave_wrap();
                        }
                        self.leave_move();
                        self.brush = false;
                        self.scale_tool = true;
                        self.clearance = true;
                    }
                    if ui.add_sized([76.0, 24.0], egui::Button::new("Cut").selected(self.cut_tool)).on_hover_text("Choose triangles of the selected item and delete them, as in Blender's edit mode. Only for the pieces of the groups you build (merged groups): an existing armour is never cut. Click a triangle, drag a box (Shift adds, Ctrl takes away), L takes the whole connected piece under the pointer, A all, I the inverse, Esc none; Delete or X cuts them away. One cut is one step to undo. They are left out of the group's merged model when you Put in game.").clicked() && !self.cut_tool {
                        if self.wrap {
                            self.leave_wrap();
                        }
                        self.leave_move();
                        self.brush = false;
                        self.cut_tool = true;
                    }
                    if ui.add_sized([76.0, 24.0], egui::Button::new("Fit").selected(self.wrap)).on_hover_text(tip).clicked() && !self.wrap {
                        self.leave_move();
                        self.brush = false;
                        self.wrap = true;
                        self.clearance = true;
                    }
                });
            });
    }

    /// The scene the sculpt's edits are on, if it is the one drawn now.
    fn sculpt_scene(&self) -> Option<std::sync::Arc<crate::gpu::Scene>> {
        let loaded = match &self.loaded {
            Some(Ok(loaded)) => loaded,
            _ => return None,
        };
        let scene = loaded.scene.clone()?;
        self.sculpt_for.as_ref().is_some_and(|s| std::sync::Arc::ptr_eq(s, &scene)).then_some(scene)
    }

    /// Items that have been edited (path -> points moved), for the list's marks and the Reset buttons (ADR-0027).
    fn edited_items(&self) -> HashMap<String, usize> {
        let (Some(scene), Some(Ok(loaded))) = (self.sculpt_scene(), &self.loaded) else { return HashMap::new() };
        let mut out: HashMap<String, usize> = HashMap::new();
        for (group, moved) in self.sculpt.moved_by_group(&scene).into_iter().chain(self.sculpt.removed_by_group(&scene)) {
            if let Some(path) = loaded.items.get(group) {
                *out.entry(path.clone()).or_default() += moved;
            }
        }
        out
    }

    /// Put an item (every drawn mesh with that path) back as it was loaded, or all edited items when `path` is `None`.
    fn reset_edits(&mut self, path: Option<&str>) {
        let (Some(scene), Some(Ok(loaded))) = (self.sculpt_scene(), &self.loaded) else { return };
        let groups: Option<Vec<usize>> = path.map(|path| loaded.items.iter().enumerate().filter(|(_, p)| p.as_str() == path).map(|(i, _)| i).collect());
        self.sculpt.reset(&scene, groups.as_deref());
    }

    /// Edits belong to one scene: when the models are read again, a fresh `Sculpt` starts (edits to the old scene stay in the file
    /// they were saved to, not here).
    fn sync_sculpt(&mut self, scene: &std::sync::Arc<crate::gpu::Scene>) {
        if self.sculpt_for.as_ref().is_some_and(|s| std::sync::Arc::ptr_eq(s, scene)) {
            return;
        }
        self.sculpt = Sculpt::new();
        self.sculpt_for = Some(scene.clone());
        self.stroking = false;
        self.cut_sel.clear();
        self.cut_drag = None;
        self.wrap_cache = None;
        self.saved_revision = 0;
        self.edit_conflicts.clear();
        // The edits made to these models before come back: they are the mesh now, and only Reset goes back to the game's own (ADR-0029).
        let (Some(dir), Some(Ok(loaded))) = (self.edits_dir.clone(), &self.loaded) else { return };
        let items = loaded.items.clone();
        let mut seen = HashSet::new();
        let mut problems = Vec::new();
        for model in &items {
            if !seen.insert(model.clone()) {
                continue;
            }
            if let Some(json) = crate::edits::read(&dir, model) {
                if let Err(e) = self.sculpt.load_saved(scene, &items, &json) {
                    self.edit_conflicts.insert(model.clone());
                    problems.push(e);
                }
            }
        }
        // The cuts of the groups these models are pieces of: seen only with the Cut tool (ADR-0054).
        let mut seen = HashSet::new();
        for model in &items {
            if !seen.insert(model.clone()) {
                continue;
            }
            let Some(group) = self.group_of_piece(model) else { continue };
            let garments: Vec<serde_json::Value> = crate::edits::read_cuts(&dir, &group).into_iter().filter(|g| g["model"].as_str() == Some(model.as_str())).collect();
            if let Err(e) = self.sculpt.load_cuts(scene, &items, &garments) {
                self.edit_conflicts.insert(model.clone());
                problems.push(e);
            }
        }
        self.notices.retain(|n| !n.starts_with("Saved edits"));
        if !problems.is_empty() {
            self.notices.push(format!("Saved edits that no longer fit were left alone: {}", problems.join("; ")));
        }
    }

    /// Save the edits whenever the history of kept edits has changed (ADR-0029): one file per model, removed when a model has none left.
    fn persist_edits(&mut self, scene: &std::sync::Arc<crate::gpu::Scene>) {
        let Some(dir) = self.edits_dir.clone() else { return };
        let current = self.sculpt_for.as_ref().is_some_and(|s| std::sync::Arc::ptr_eq(s, scene));
        let revision = self.sculpt.revision();
        if !current || revision == self.saved_revision || self.sculpt.has_preview() {
            return;
        }
        let Some(Ok(loaded)) = self.loaded.as_ref().filter(|l| !matches!(l, Ok(l) if l.scaled)) else { return };
        let items = loaded.items.clone();
        let mut seen = HashSet::new();
        let mut failed = Vec::new();
        for model in &items {
            if !seen.insert(model.clone()) || self.edit_conflicts.contains(model) {
                continue;
            }
            let json = self.sculpt.to_json_model(scene, &items, Some(model));
            if json["garments"].as_array().is_none_or(|g| g.is_empty()) {
                crate::edits::remove(&dir, model);
            } else if let Err(e) = crate::edits::write(&dir, model, &json) {
                failed.push(format!("{}: {e}", crate::edits::file_for(&dir, model).display()));
            }
        }
        // What is cut goes with the group the piece is in, not with the model (ADR-0054).
        let mut groups: std::collections::BTreeMap<String, (Vec<String>, Vec<serde_json::Value>)> = std::collections::BTreeMap::new();
        let mut seen = HashSet::new();
        for model in items.iter().filter(|m| seen.insert((*m).clone()) && !self.edit_conflicts.contains(*m)) {
            if let Some(group) = self.group_of_piece(model) {
                groups.entry(group).or_default().0.push(model.clone());
            }
        }
        for (model, garment) in self.sculpt.cut_garments(scene, &items) {
            if let Some(entry) = self.group_of_piece(&model).and_then(|g| groups.get_mut(&g)) {
                entry.1.push(garment);
            }
        }
        for (group, (models, garments)) in groups {
            if let Err(e) = crate::edits::write_cuts(&dir, &group, &models, garments) {
                failed.push(format!("{}: {e}", crate::edits::cuts_file(&dir, &group).display()));
            }
        }
        self.saved_revision = revision;
        self.notices.retain(|n| !n.starts_with("Edits could not be saved"));
        if !failed.is_empty() {
            self.notices.push(format!("Edits could not be saved to {}", failed.join("; ")));
        }
    }

    /// Leave the shrink wrap tool; a preview that was not applied is dropped.
    /// Leave the Move tool, keeping whatever drag was in progress.
    fn leave_move(&mut self) {
        if self.gizmo_drag.take().is_some() {
            self.sculpt.commit_preview();
        }
        self.move_tool = false;
        self.scale_tool = false;
        self.cut_tool = false;
        self.cut_sel.clear();
        self.cut_drag = None;
    }

    fn leave_wrap(&mut self) {
        if let Some(scene) = self.sculpt_scene() {
            self.sculpt.cancel_preview(&scene);
        }
        self.wrap_cache = None;
        self.wrap_set.amount = 0.0;
        self.wrap = false;
    }

    /// The Fit tool, every frame it is the tool (ADR-0028, ADR-0030, ADR-0031): ask the fit thread to measure what the selected item
    /// would move to when anything it depends on changed, ask it to put the sliders' amounts on that when they changed, and show what it
    /// has sent back. The window never waits for it.
    fn wrap_update(&mut self, scene: &std::sync::Arc<crate::gpu::Scene>) {
        self.sync_sculpt(scene);
        self.fit_poll(scene);
        let items: Vec<String> = match &self.loaded {
            Some(Ok(loaded)) => loaded.items.clone(),
            _ => return,
        };
        let groups = self.editable_groups();
        if groups.is_empty() {
            self.sculpt.cancel_preview(scene);
            self.wrap_cache = None;
            return;
        }
        let hidden = self.hidden_groups();
        let mut on: Vec<String> = self.collide.iter().cloned().collect();
        on.sort();
        let mut over: Vec<String> = self.over.iter().cloned().collect();
        over.sort();
        let set = self.wrap_set;
        let key = WrapKey {
            groups: groups.clone(),
            offset: set.offset.to_bits(),
            method: set.method,
            translate: set.translate,
            scale: set.scale,
            uniform: set.uniform,
            lock: set.lock,
            body: set.body,
            off: on,
            over,
            scene: std::sync::Arc::as_ptr(scene) as usize,
            hidden: hidden.clone(),
            revision: self.sculpt.revision(),
        };
        if self.wrap_cache.as_ref().is_none_or(|c| c.key != key) {
            // Back to as it was before measuring, so the snapshot has the item and the others as they are.
            self.sculpt.cancel_preview(scene);
            let (mut skin, mut cloth, mut parts) = (Vec::new(), Vec::new(), Vec::new());
            for i in 0..scene.part_count() {
                let (garment, group, _) = scene.part_info(i);
                if groups.contains(&group) {
                    if garment {
                        let neighbours = self.sculpt.neighbours_of(scene, i).clone();
                        parts.push(fitjob::PartData { part: i, positions: scene.positions(i), neighbours });
                    }
                    continue; // the item itself is not a collider
                }
                if !scene.is_drawn(i) {
                    continue; // the shape for the game's physics, not the surface that is seen
                }
                if matches!(&self.loaded, Some(Ok(l)) if l.is_loose_head_part(group)) {
                    continue; // hair, eyes and the like give way to clothes
                }
                if hidden.contains(&group) {
                    continue; // hidden items, and the body parts a worn item covers, are not colliders
                }
                if garment {
                    if items.get(group).is_some_and(|p| self.over.contains(p)) {
                        skin.push(fitjob::mesh_data(scene, i)); // an item to go over is the surface, as the body is
                    } else if items.get(group).is_some_and(|p| self.collide.contains(p)) {
                        cloth.push(fitjob::mesh_data(scene, i));
                    }
                } else if set.body {
                    skin.push(fitjob::mesh_data(scene, i));
                }
            }
            self.fit_id += 1;
            let _ = self.fit_jobs.send(fitjob::Job::Measure { id: self.fit_id, set, data: Box::new(fitjob::Measure { skin, cloth, parts }) });
            self.wrap_cache = Some(WrapView { key, id: self.fit_id, gen: 0, shown: None, pending: None, report: None, rigid: None });
        }
        let want = set.amounts();
        let Some(view) = self.wrap_cache.as_mut() else { return };
        if view.shown != Some(want) && view.pending != Some(want) {
            view.gen += 1;
            view.pending = Some(want);
            let _ = self.fit_jobs.send(fitjob::Job::Update { id: view.id, gen: view.gen, set });
        }
    }

    /// Show what the fit thread has sent back (the newest answer for the measuring that is current; older ones are dropped).
    fn fit_poll(&mut self, scene: &std::sync::Arc<crate::gpu::Scene>) {
        while let Ok(reply) = self.fit_replies.try_recv() {
            let Some(view) = self.wrap_cache.as_mut() else { continue };
            if view.id == reply.id && view.gen == reply.gen {
                self.sculpt.set_preview(scene, &reply.targets);
                view.shown = view.pending.take();
                view.report = reply.report;
                view.rigid = reply.rigid;
            }
        }
    }

    /// Whether the fit thread still owes the window an answer.
    fn fit_busy(&self) -> bool {
        fitjob::busy(&self.wrap_cache)
    }

    /// Keep what the fit shows, as one step to undo (the Apply button).
    fn fit_apply(&mut self) {
        self.sculpt.commit_preview();
        self.wrap_cache = None;
        self.wrap_set.amount = 0.0;
        self.wrap_set.rigid = 0.0;
        self.wrap_set.refit = 0.0;
    }

    /// Drop what the fit shows: the item goes back as it was (the Cancel button).
    fn fit_cancel(&mut self) {
        self.wrap_set.amount = 0.0;
        self.wrap_set.rigid = 0.0;
        self.wrap_set.refit = 0.0;
    }

    /// Nothing is loading, being read from a save, or being fitted: what is on screen is the answer to what was asked.
    pub fn idle(&self) -> bool {
        !self.loading && !self.stale && !self.painter.is_saving() && self.dressing.is_none() && self.in_flight.is_none() && !self.fit_busy() && !(self.tab == SideTab::Dialogue && self.dialogue.busy())
    }

    /// An item's name as the list shows it: its armour's name, else its file name.
    fn label_of(item: &Item) -> String {
        item.name.clone().unwrap_or_else(|| item.path.rsplit(['/', '\\']).next().unwrap_or(&item.path).to_string())
    }

    /// The path of the one item that `query` names (its name or part of its path, in any case).
    fn find_item(&self, query: &str) -> Result<String, String> {
        let q = query.to_lowercase();
        let mut found: Vec<(String, String)> = Vec::new();
        for item in self.items.iter().flat_map(|piece| piece.items(self.sex)) {
            let label = Self::label_of(item);
            if (label.to_lowercase().contains(&q) || item.path.to_lowercase().contains(&q)) && !found.iter().any(|(p, _)| p == &item.path) {
                found.push((item.path.clone(), label));
            }
        }
        match found.len() {
            1 => Ok(found.remove(0).0),
            0 => Err(format!("no item matches {query:?}; the items are {:?}", self.items.iter().flat_map(|p| p.items(self.sex)).map(Self::label_of).collect::<Vec<_>>())),
            _ => match found.iter().find(|(_, l)| l.to_lowercase() == q) {
                Some((p, _)) => Ok(p.clone()),
                None => Err(format!("{query:?} matches several items: {:?}", found.iter().map(|(_, l)| l).collect::<Vec<_>>())),
            },
        }
    }

    /// What a client of the control socket asks the preview to do, as the user would (ADR-0033). `args` is the whole request object.
    pub fn remote(&mut self, cmd: &str, args: &serde_json::Value, paths: &GamePaths) -> Result<serde_json::Value, String> {
        use serde_json::json;
        let num = |k: &str| args[k].as_f64();
        let flag = |k: &str| args[k].as_bool();
        let text = |k: &str| args[k].as_str();
        if matches!(cmd, "fit" | "apply" | "move" | "scale" | "cut" | "undo" | "redo") && (self.scaled || matches!(&self.loaded, Some(Ok(l)) if l.scaled)) {
            return Err("parts of the body are drawn at another size, which edits can't be made on: `ctl tab name=items` and `ctl wait` first".into());
        }
        match cmd {
            "groups" => {
                let list: Vec<serde_json::Value> = self.groups.iter().map(|g| json!({
                    "name": g.name, "package": g.package, "editor_id": g.editor_id, "id": format!("{:X}", g.object_id), "slots": crate::groups::slot_text(g.slots()),
                    "pieces": g.pieces.iter().map(|p| p.name.clone()).collect::<Vec<_>>(), "value": g.value(), "weight": g.weight(), "rating": g.rating(),
                })).collect();
                let choices = self.choices.as_ref().map(|c| json!({ "effects": c.effects.len(), "worn_effects": c.effects.iter().filter(|(_, w)| *w).count(), "enchantments": c.enchantments.len(), "items": c.items.len() }));
                // search=TEXT: what the group window's pickers would find for it (a way to look without clicking).
                let found = text("search").zip(self.choices.as_ref()).map(|(q, c)| {
                    let q = q.to_lowercase();
                    json!({
                        "effects": c.effects.iter().filter(|(e, _)| e.name.to_lowercase().contains(&q)).take(20).map(|(e, w)| format!("{}{}", e.name, if *w { "" } else { " (not while worn)" })).collect::<Vec<_>>(),
                        "enchantments": c.enchantments.iter().filter(|(n, es)| n.to_lowercase().contains(&q) || es.iter().any(|e| e.name.to_lowercase().contains(&q))).take(10).map(|(n, _)| n.clone()).collect::<Vec<_>>(),
                        "items": c.items.iter().filter(|(i, _)| i.name.to_lowercase().contains(&q)).take(20).map(|(i, k)| format!("{} ({})", i.name, if *k { "ingredient" } else { "misc" })).collect::<Vec<_>>(),
                    })
                });
                Ok(json!({ "ok": true, "groups": list, "window": self.group_draft.is_some(), "choices": choices, "found": found }))
            }
            "group" => {
                // items=a,b,c picks them as the list would (the first selected, the others ticked) and opens the window; name= names it;
                // save=true saves it as it stands, as the Save button would.
                let query = text("items").ok_or("group needs items=A,B,...")?;
                let mut picked = Vec::new();
                for q in query.split(',').map(str::trim).filter(|q| !q.is_empty()) {
                    picked.push(self.find_item(q)?);
                }
                let (first, rest) = picked.split_first().ok_or("group needs items=A,B,...")?;
                self.selected = Some(first.clone());
                self.multi = rest.iter().cloned().collect();
                self.open_group(paths);
                let draft = self.group_draft.as_mut().ok_or("the group window did not open (are the pieces armours?)")?;
                if let Some(name) = text("name") {
                    draft.group.name = name.to_string();
                    if !draft.editor_id_by_hand {
                        draft.group.editor_id = crate::groups::editor_id_for(name);
                    }
                }
                if let Some(package) = text("package") {
                    draft.package = package.to_string();
                }
                if flag("save").unwrap_or(false) {
                    let group = draft.finish(&self.groups)?;
                    self.apply_group_outcome(crate::groups::Outcome::Save(group));
                }
                Ok(json!({ "ok": true, "window": self.group_draft.is_some(), "groups": self.groups.len() }))
            }
            "group_add" => {
                // Open a saved group and add the armours of items=A,B to it, as "Add a piece…" does; save=true saves it.
                let name = text("name").ok_or("group_add needs name=GROUP and items=A,B")?;
                let i = self.groups.iter().position(|g| g.name.eq_ignore_ascii_case(name) || g.editor_id.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no group {name:?}"))?;
                let mut draft = crate::groups::Draft::of(i, &self.groups[i]);
                let candidates = self.armour_candidates();
                for q in text("items").ok_or("group_add needs items=A,B")?.split(',').map(str::trim).filter(|q| !q.is_empty()) {
                    let path = self.find_item(q)?;
                    let item = self.items.iter().flat_map(|p| p.items(self.sex)).find(|it| it.path == path).ok_or("no such item")?;
                    let origin = item.origin.as_ref().ok_or("that item is not an armour from the game")?;
                    let found = candidates.iter().find(|c| c.piece.id == origin.form_id && c.piece.plugin.eq_ignore_ascii_case(&origin.defined_in)).ok_or("that item can't be added to a group")?;
                    draft.add_piece(found);
                }
                let pieces: Vec<String> = draft.group.pieces.iter().map(|p| p.name.clone()).collect();
                self.group_draft = Some(draft);
                if flag("save").unwrap_or(false) {
                    let group = self.group_draft.as_ref().expect("set above").finish(&self.groups)?;
                    self.apply_group_outcome(crate::groups::Outcome::Save(group));
                }
                Ok(json!({ "ok": true, "pieces": pieces, "window": self.group_draft.is_some() }))
            }
            "group_set" => {
                // Change a saved group from the control socket: merged=true|false makes it one model or not; save=true saves it.
                let name = text("name").ok_or("group_set needs name=GROUP")?;
                let i = self.groups.iter().position(|g| g.name.eq_ignore_ascii_case(name) || g.editor_id.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no group {name:?}"))?;
                let mut draft = crate::groups::Draft::of(i, &self.groups[i]);
                if let Some(merged) = flag("merged") {
                    draft.group.merged = merged;
                }
                let group = draft.finish(&self.groups)?;
                if flag("save").unwrap_or(false) {
                    self.group_draft = Some(draft);
                    self.apply_group_outcome(crate::groups::Outcome::Save(group.clone()));
                }
                Ok(json!({ "ok": true, "name": group.name, "merged": group.merged, "saved": flag("save").unwrap_or(false) }))
            }
            "group_change" => {
                // Open a saved group in the window, as the Change button does.
                let name = text("name").ok_or("group_change needs name=NAME")?;
                let i = self.groups.iter().position(|g| g.name.eq_ignore_ascii_case(name) || g.editor_id.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no group {name:?}"))?;
                self.group_draft = Some(crate::groups::Draft::of(i, &self.groups[i]));
                self.ask_choices(paths);
                Ok(json!({ "ok": true, "window": true }))
            }
            "ungroup" => {
                let name = text("name").ok_or("ungroup needs name=NAME")?;
                let i = self.groups.iter().position(|g| g.name.eq_ignore_ascii_case(name) || g.editor_id.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no group {name:?}"))?;
                self.group_draft = None;
                self.apply_group_outcome(crate::groups::Outcome::Remove(i));
                Ok(json!({ "ok": true, "groups": self.groups.len() }))
            }
            "picker" => {
                // Show the left panel's Armour tab (Weapons with `what=weapons`) on a plugin; `filter=` fills its filter box, `close=true` hides the panel.
                if flag("close") == Some(true) {
                    self.browse = false;
                    return Ok(json!({ "ok": true, "open": false }));
                }
                let plugin = text("plugin").ok_or("picker needs plugin=NAME.esp (or close=true)")?;
                let what = if text("what").is_some_and(|w| w.eq_ignore_ascii_case("weapons")) { Pick::Weapons } else { Pick::Armour };
                self.show_picker(what, plugin, text("filter").unwrap_or(""), paths);
                Ok(json!({ "ok": true, "plugin": plugin }))
            }
            "pick" => {
                // Click an armour, or a weapon, in the open picker, by its editor ID (or its name): it is added to the list, as a click on its row does.
                let want = text("armour").or_else(|| text("weapon")).ok_or("pick needs armour=EDITOR_ID_OR_NAME, or weapon=")?.to_lowercase();
                let what = self.picking();
                let Some(Ok(rows)) = self.picker_of(what).armours.clone() else { return Err("the picker is not open on a plugin, or has not read its armours yet (see state.preview.picker)".into()) };
                let row = rows.iter().find(|r| r.editor_id.to_lowercase() == want).or_else(|| rows.iter().find(|r| r.label.to_lowercase() == want)).ok_or_else(|| format!("no {want:?} in that plugin"))?;
                if row.models(self.sex).is_empty() {
                    return Err("that has no models".into());
                }
                let piece = [row.piece()];
                if what == Pick::Weapons {
                    self.show_weapon(&piece);
                }
                self.add_all(&piece, paths);
                Ok(json!({ "ok": true, "items": self.items.len() }))
            }
            "select" => {
                let path = self.find_item(text("item").ok_or("select needs item=NAME")?)?;
                self.selected = Some(path.clone());
                Ok(json!({ "ok": true, "selected": path }))
            }
            "tool" => {
                let name = text("name").ok_or("tool needs name=orbit|move|scale|cut|push|pull|smooth|fit")?;
                self.leave_move();
                let brush = match name.to_lowercase().as_str() {
                    "orbit" => None,
                    "cut" => {
                        if self.wrap {
                            self.leave_wrap();
                        }
                        self.brush = false;
                        self.cut_tool = true;
                        return Ok(json!({ "ok": true, "tool": "cut" }));
                    }
                    "move" | "scale" => {
                        if self.wrap {
                            self.leave_wrap();
                        }
                        self.brush = false;
                        let scale = name.eq_ignore_ascii_case("scale");
                        self.move_tool = !scale;
                        self.scale_tool = scale;
                        self.clearance = true;
                        return Ok(json!({ "ok": true, "tool": if scale { "scale" } else { "move" } }));
                    }
                    "push" => Some(BrushMode::Push),
                    "pull" => Some(BrushMode::Pull),
                    "smooth" => Some(BrushMode::Smooth),
                    "fit" => {
                        if !self.wrap {
                            self.brush = false;
                            self.wrap = true;
                            self.clearance = true;
                        }
                        return Ok(json!({ "ok": true, "tool": "fit" }));
                    }
                    other => return Err(format!("no tool {other:?}; the tools are orbit, move, scale, cut, push, pull, smooth, fit")),
                };
                if self.wrap {
                    self.leave_wrap();
                }
                match brush {
                    None => self.brush = false,
                    Some(mode) => {
                        self.brush = true;
                        self.sculpt.settings.mode = mode;
                        self.clearance = true;
                    }
                }
                Ok(json!({ "ok": true, "tool": name.to_lowercase() }))
            }
            "fit" => {
                let w = &mut self.wrap_set;
                if let Some(m) = text("method") {
                    w.method = match m.to_lowercase().as_str() {
                        "fit" | "move" => FitMethod::Fit,
                        "around" => FitMethod::Around,
                        "nearest" => FitMethod::Nearest,
                        other => return Err(format!("no method {other:?}; the methods are fit, around, nearest")),
                    };
                }
                // Percentages are given as the window shows them (0 to 100), distances in game units.
                if let Some(v) = num("offset") { w.offset = v.clamp(0.0, 5.0) as f32; }
                if let Some(v) = num("rigid") { w.rigid = (v / 100.0).clamp(0.0, 1.0) as f32; }
                if let Some(v) = num("refit") { w.refit = (v / 100.0).clamp(0.0, 1.0) as f32; }
                if let Some(v) = num("amount") { w.amount = (v / 100.0).clamp(0.0, 1.0) as f32; }
                if let Some(v) = num("smooth") { w.smooth_strength = (v / 100.0).clamp(0.0, 1.0) as f32; }
                if let Some(v) = num("radius") { w.smooth = v.clamp(0.0, 60.0) as f32; }
                if let Some(v) = num("stiffness") { w.stiffness = v.clamp(0.0, 100.0) as f32; }
                if let Some(v) = num("stretch") { w.max_strain = (v / 100.0).clamp(0.0, 2.0) as f32; }
                if let Some(v) = flag("move") { w.translate = v; }
                if let Some(l) = text("lock") {
                    let l = l.to_lowercase();
                    w.lock = [l.contains('x'), l.contains('y'), l.contains('z')];
                }
                if let Some(v) = flag("scale") { w.scale = v; }
                if let Some(v) = flag("uniform") { w.uniform = v; }
                if let Some(v) = flag("body") { w.body = v; }
                if !self.wrap {
                    self.brush = false;
                    self.wrap = true;
                    self.clearance = true;
                }
                Ok(json!({ "ok": true, "fit": self.describe()["fit"] }))
            }
            "apply" => {
                if !self.sculpt.has_preview() {
                    return Err("nothing to apply: the fit is not showing a change (is the item selected, and a slider above 0? `ctl wait` first)".into());
                }
                self.fit_apply();
                Ok(json!({ "ok": true, "applied": true }))
            }
            "cancel" => {
                self.fit_cancel();
                Ok(json!({ "ok": true }))
            }
            "move" => {
                // The Move tool's drag, as one step: the selected item moves by dx, dy, dz game units.
                let scene = match &self.loaded {
                    Some(Ok(loaded)) => loaded.scene.clone(),
                    _ => None,
                }
                .ok_or("nothing is loaded")?;
                let parts = self.move_parts(&scene);
                if parts.is_empty() {
                    return Err("select a shown item to move".into());
                }
                let delta = [num("dx").unwrap_or(0.0) as f32, num("dy").unwrap_or(0.0) as f32, num("dz").unwrap_or(0.0) as f32];
                self.sync_sculpt(&scene);
                let start: Vec<(usize, Vec<[f32; 3]>)> = parts.iter().map(|&i| (i, scene.positions(i))).collect();
                self.translate_preview(&scene, &start, delta);
                self.sculpt.commit_preview();
                Ok(json!({ "ok": true, "moved": delta, "meshes": parts.len() }))
            }
            "scale" => {
                // The Scale tool's drag, as one step: the selected item grows or shrinks about the middle of its box (or about
                // `px=, py=, pz=`) by `s` on all three axes, or `sx, sy, sz` on each.
                let scene = match &self.loaded {
                    Some(Ok(loaded)) => loaded.scene.clone(),
                    _ => None,
                }
                .ok_or("nothing is loaded")?;
                let parts = self.move_parts(&scene);
                if parts.is_empty() {
                    return Err("select a shown item to scale".into());
                }
                let all = num("s").unwrap_or(1.0) as f32;
                let factors = [num("sx").map_or(all, |v| v as f32), num("sy").map_or(all, |v| v as f32), num("sz").map_or(all, |v| v as f32)];
                if factors.iter().any(|f| !(*f > 0.0 && f.is_finite())) {
                    return Err("a scale factor must be above 0".into());
                }
                self.sync_sculpt(&scene);
                let start: Vec<(usize, Vec<[f32; 3]>)> = parts.iter().map(|&i| (i, scene.positions(i))).collect();
                let middle = self.gizmo_origin(&scene, &parts).ok_or("nothing to scale")?;
                let pivot = [num("px").map_or(middle[0], |v| v as f32), num("py").map_or(middle[1], |v| v as f32), num("pz").map_or(middle[2], |v| v as f32)];
                self.scale_preview(&scene, &start, pivot, factors);
                self.sculpt.commit_preview();
                Ok(json!({ "ok": true, "scaled": factors, "about": pivot, "meshes": parts.len() }))
            }
            "install" => {
                // Plan, and with stage=DIR write to a folder instead, or with confirm=true make the mod in the game (ADR-0044).
                // Take a snapshot of the game first.
                let plan = Self::plan_install(paths, self.sex, self.pose)?;
                let dir = crate::edits::dir(&paths.data_dir);
                let files: Vec<serde_json::Value> = plan.files.iter().map(|f| json!({ "path": f.path, "from": f.from, "moved": f.moved, "shapes": f.shapes })).collect();
                let wrote = if let Some(folder) = text("stage") {
                    let w = crate::gameapply::stage(Path::new(folder), &plan).map_err(|e| format!("{e:#}"))?;
                    Some(w.files.len() + usize::from(w.plugin.is_some()) + w.group_plugins.len())
                } else if flag("confirm").unwrap_or(false) {
                    let w = crate::gameapply::write(&paths.data_dir, &paths.plugins_txt, &dir, &plan).map_err(|e| format!("{e:#}"))?;
                    Some(usize::from(w.archive.is_some()) + usize::from(w.plugin.is_some()) + w.group_plugins.len())
                } else {
                    None
                };
                Ok(json!({ "ok": true, "plugin": crate::gameapply::PLUGIN, "addons": plan.addons, "groups": plan.groups, "files": files, "warnings": plan.warnings, "wrote": wrote }))
            }
            "uninstall" => {
                let n = crate::gameapply::restore(&paths.data_dir, &paths.plugins_txt, &crate::edits::dir(&paths.data_dir)).map_err(|e| format!("{e:#}"))?;
                Ok(json!({ "ok": true, "removed": n }))
            }
            "over" => {
                let path = self.find_item(text("item").ok_or("over needs item=NAME on=true|false")?)?;
                let on = flag("on").ok_or("over needs on=true|false")?;
                if on {
                    self.collide.remove(&path);
                    self.over.insert(path.clone());
                } else {
                    self.over.remove(&path);
                }
                Ok(json!({ "ok": true, "item": path, "over": on }))
            }
            "collide" => {
                let path = self.find_item(text("item").ok_or("collide needs item=NAME on=true|false")?)?;
                let on = flag("on").ok_or("collide needs on=true|false")?;
                if on {
                    self.over.remove(&path);
                    self.collide.insert(path.clone());
                } else {
                    self.collide.remove(&path);
                }
                Ok(json!({ "ok": true, "item": path, "collides": on }))
            }
            "visibility" => {
                let path = self.find_item(text("item").ok_or("visibility needs item=NAME shown=true|false")?)?;
                let shown = flag("shown").ok_or("visibility needs shown=true|false")?;
                if shown { self.hidden.remove(&path); } else { self.hidden.insert(path.clone()); }
                Ok(json!({ "ok": true, "item": path, "shown": shown }))
            }
            "camera" => {
                if flag("reset") == Some(true) {
                    self.camera = Camera::default();
                    self.pan = [0.0, 0.0];
                }
                if let Some(v) = num("azimuth") { self.camera.azimuth = (v as f32).rem_euclid(360.0); }
                if let Some(v) = num("elevation") { self.camera.elevation = (v as f32).clamp(-85.0, 85.0); }
                if let Some(v) = num("zoom") { self.camera.zoom = (v as f32).clamp(0.3, 40.0); }
                if let Some(v) = num("pan_x") { self.pan[0] = v as f32; }
                if let Some(v) = num("pan_y") { self.pan[1] = v as f32; }
                Ok(json!({ "ok": true, "camera": { "azimuth": self.camera.azimuth, "elevation": self.camera.elevation, "zoom": self.camera.zoom, "pan": self.pan } }))
            }
            "focus" => {
                // Aim the camera at an item, or at the character's face: centre it and zoom so it fills the picture, from the current angle.
                let what = text("item").ok_or("focus needs item=NAME (or item=face)")?;
                let margin = num("margin").unwrap_or(1.6) as f32;
                match self.find_item(what) {
                    Ok(path) => {
                        let Some(Ok(loaded)) = &self.loaded else { return Err("nothing is drawn yet".into()) };
                        let groups: Vec<usize> = loaded.items.iter().enumerate().filter(|(_, p)| **p == path).map(|(i, _)| i).collect();
                        self.aim_at(&groups, true, margin)?;
                    }
                    Err(_) if what.eq_ignore_ascii_case("face") || what.eq_ignore_ascii_case("head") => self.aim_at_head(margin)?,
                    Err(e) => return Err(e),
                }
                Ok(json!({ "ok": true, "camera": { "azimuth": self.camera.azimuth, "elevation": self.camera.elevation, "zoom": self.camera.zoom, "pan": self.pan } }))
            }
            "reset" => {
                match text("item") {
                    Some(q) => {
                        let path = self.find_item(q)?;
                        self.reset_edits(Some(&path));
                    }
                    None => self.reset_edits(None),
                }
                Ok(json!({ "ok": true }))
            }
            "undo" | "redo" => {
                let scene = self.sculpt_scene().ok_or("nothing is drawn yet")?;
                if cmd == "undo" { self.sculpt.undo(&scene) } else { self.sculpt.redo(&scene) }
                Ok(json!({ "ok": true }))
            }
            "brush" => {
                let b = &mut self.sculpt.settings;
                if let Some(v) = num("radius") { b.radius = (v as f32).clamp(0.3, 15.0); }
                if let Some(v) = num("strength") { b.strength = (v as f32).clamp(0.05, 10.0); }
                if let Some(v) = flag("keep_clear") { b.lock = v; }
                Ok(json!({ "ok": true, "brush": { "radius": b.radius, "strength": b.strength, "keep_clear": b.lock } }))
            }
            "cut" => {
                // Drive the Cut tool like the user: `select=all|none|invert|linked`, `x= y=` (a click) or `x0= y0= x1= y1=` (a box), all
                // as fractions of the picture from its top-left, `add=true` / `remove=true` (Shift / Ctrl), `front=BOOL`, `delete=true`.
                let scene = self.sculpt_scene().ok_or("nothing is drawn yet")?;
                if !self.cut_tool {
                    return Err("the cut tool is not the tool: `ctl tool name=cut` first".into());
                }
                scene.set_cuts_shown(true);
                if self.cut_parts(&scene).is_empty() {
                    return Err("nothing to cut: the selected item must be shown and be a piece of a group worn as one merged model".into());
                }
                let mode = if flag("add") == Some(true) {
                    CutMode::Add
                } else if flag("remove") == Some(true) {
                    CutMode::Remove
                } else {
                    CutMode::Replace
                };
                if let Some(v) = flag("front") {
                    self.cut_front = v;
                }
                let (rect, ppp) = self.cut_view.ok_or("the picture has not been drawn yet")?;
                let size = [(rect.width() * ppp).round().max(1.0), (rect.height() * ppp).round().max(1.0)];
                let at = |x: f64, y: f64| egui::pos2(rect.min.x + rect.width() * x as f32, rect.min.y + rect.height() * y as f32);
                match text("select") {
                    Some("all") => self.cut_all(&scene),
                    Some("none") => self.cut_sel.clear(),
                    Some("invert") => self.cut_invert(&scene),
                    Some("linked") => self.cut_link(&scene),
                    Some(other) => return Err(format!("select is all, none, invert or linked, not {other:?}")),
                    None => {}
                }
                if let (Some(x), Some(y)) = (num("x"), num("y")) {
                    self.cut_click(&scene, ppp, rect, size, at(x, y), mode);
                }
                if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (num("x0"), num("y0"), num("x1"), num("y1")) {
                    self.cut_box(&scene, ppp, rect, size, at(x0, y0), at(x1, y1), mode);
                }
                let mut cut = 0;
                if flag("delete") == Some(true) {
                    cut = self.cut_delete(&scene);
                }
                Ok(json!({ "ok": true, "selected": crate::meshedit::count(&self.cut_sel), "cut": cut }))
            }
            "tab" => {
                let name = text("name").ok_or("tab needs name=items|character|stats|dialogue|armour|weapons|npcs")?;
                if let Some(tab) = BrowseTab::ALL.into_iter().find(|t| t.label().eq_ignore_ascii_case(name)) {
                    (self.browse, self.browse_tab) = (true, tab);
                    return Ok(json!({ "ok": true, "tab": tab.label().to_lowercase() }));
                }
                self.tab = SideTab::ALL.into_iter().find(|t| t.label().eq_ignore_ascii_case(name)).ok_or_else(|| format!("no tab {name:?}"))?;
                Ok(json!({ "ok": true, "tab": self.tab.label().to_lowercase() }))
            }
            // The load order's characters: name=TEXT finds them, open_npc opens the one that is exactly that, or the only one that has it.
            "npcs" | "open_npc" => {
                self.ask_npcs(paths);
                let want = text("name").or_else(|| text("search")).ok_or("needs name=TEXT")?.to_lowercase();
                let all = match &self.npcs {
                    None => return Err("the characters are still being read: try again".into()),
                    Some(Err(e)) => return Err(e.clone()),
                    Some(Ok(all)) => all,
                };
                let found: Vec<&NpcEntry> = all.iter().filter(|n| matches_npc(n, &want)).collect();
                if cmd == "npcs" {
                    let list: Vec<_> = found.iter().take(100).map(|n| json!({ "name": n.name, "editor_id": n.editor_id, "plugin": n.plugin, "id": format!("{:06X}", n.key.id) })).collect();
                    return Ok(json!({ "ok": true, "count": found.len(), "characters": list }));
                }
                let exact = |n: &&&NpcEntry| n.editor_id.to_lowercase() == want || n.name.as_ref().is_some_and(|t| t.to_lowercase() == want);
                let same: Vec<_> = found.iter().filter(exact).collect();
                let pick = match (&same[..], &found[..]) {
                    ([one], _) => (**one).clone(),
                    ([], [one]) => (*one).clone(),
                    _ => return Err(format!("{} characters match {want:?}: give the editor ID (npcs name=TEXT lists them)", found.len())),
                };
                self.show_npc(pick.key.clone(), paths);
                Ok(json!({ "ok": true, "name": pick.name, "editor_id": pick.editor_id, "plugin": pick.plugin }))
            }
            // The look of the open character: see LookEditor::remote; save=true, revert=true and reset=true as the buttons do.
            // What the character shown can do, at level=N.
            "stats" => {
                let stats = self.stats.as_mut().ok_or("no plugin's character is open: open_npc first")?;
                if let Some(level) = args.get("level").and_then(|v| v.as_f64()) {
                    stats.set_level(level as u16);
                }
                Ok(json!({ "ok": true, "stats": stats.describe() }))
            }
            // What the character shown has to say (ADR-0065): see DialogueView::remote.
            "dialogue" => {
                if self.look.is_none() {
                    return Err("no plugin's character is open: open_npc first".into());
                }
                self.tab = SideTab::Dialogue;
                self.open_dialogue(paths);
                let ctx = self.ctx.clone();
                Ok(json!({ "ok": true, "dialogue": self.dialogue.remote(args, &ctx)? }))
            }
            "look" => {
                let look = self.look.as_mut().ok_or("no plugin's character is open: open_npc first")?;
                if let Some(search) = text("find") {
                    return Ok(json!({ "ok": true, "found": look.find(search) }));
                }
                let mut asked = look.remote(args)?;
                (asked.save, asked.revert, asked.reset) = (flag("save") == Some(true), flag("revert") == Some(true), flag("reset") == Some(true));
                self.look_asked(asked, paths)?;
                Ok(json!({ "ok": true, "look": self.look.as_ref().map(|l| l.describe(worn_of(&self.items), self.painter.layers())) }))
            }
            // The body paint: search=TEXT lists designs; area= layer= with design=, color=, strength= or remove=true changes a layer;
            // save=true saves the painted copy, as the button does. With none of them, what is there.
            "paint" => {
                if self.drawn_character().is_none() {
                    return Err("no character is drawn: open_outfit first".into());
                }
                self.ask_paints(paths);
                if let Some(query) = text("search") {
                    let offer = self.painter.offer.as_ref().ok_or("the paint packs are still being read: try again")?;
                    let query = query.to_lowercase();
                    let found = offer.designs.iter().filter(|d| d.name.to_lowercase().contains(&query));
                    let found: Vec<_> = found.map(|d| json!({ "area": d.area.name().to_lowercase(), "design": d.name, "texture": d.texture })).collect();
                    return Ok(json!({ "ok": true, "found": found }));
                }
                if text("area").is_some() {
                    if self.painter.offer.is_none() {
                        return Err("the paint packs are still being read: try again".into());
                    }
                    self.painter.remote(args)?;
                    self.repaint();
                }
                if flag("save") == Some(true) {
                    if self.look.is_some() {
                        return Err("a plugin's character has no save: use look save=true".into());
                    }
                    if !self.painter.is_changed() {
                        return Err("the paint is as the save has it: nothing to save".into());
                    }
                    self.save_paint();
                }
                Ok(json!({ "ok": true, "body_paint": self.painter.describe() }))
            }
            "view" => {
                let mut reload = false;
                if let Some(v) = flag("body") { reload |= v != self.body; self.body = v; }
                if let Some(v) = flag("head") { reload |= v != self.head; self.head = v; }
                if let Some(v) = flag("paint") { reload |= v != self.paint; self.paint = v; }
                if let Some(v) = flag("clothes") {
                    if self.drawn_character().is_none() {
                        return Err("clothes needs a character: open_outfit first".into());
                    }
                    self.clothes = v;
                    reload |= self.show_body();
                }
                if let Some(v) = flag("pose") { reload |= v != self.pose; self.pose = v; }
                if let Some(v) = flag("clearance") { self.clearance = v; }
                if let Some(v) = flag("solo") { self.solo = v; }
                if let Some(v) = flag("wire") { self.wire = v; }
                if let Some(v) = num("margin") { self.clearance_margin = (v as f32).clamp(0.0, 2.0); }
                if let Some(v) = num("weight") {
                    let zero = v < 50.0;
                    reload |= zero != self.weight_zero;
                    self.weight_zero = zero;
                }
                if let Some(sex) = text("sex") {
                    let want = match sex.to_lowercase().as_str() { "male" => BodySex::Male, _ => BodySex::Female };
                    reload |= want != self.sex;
                    self.sex = want;
                }
                if reload {
                    self.load(paths, false);
                }
                Ok(json!({ "ok": true, "reloading": reload }))
            }
            other => Err(format!("unknown command {other:?} (ping state snapshot wait characters open_outfit select tool fit apply cancel move scale install uninstall collide over visibility camera focus reset undo redo brush view tab paint npcs open_npc look stats dialogue)")),
        }
    }

    /// The groups of the drawn scene that the brush may touch: the meshes of the selected item, if it is shown (ADR-0026).
    /// The meshes of the selected item that the Move tool moves: its garment meshes that are shown.
    fn move_parts(&self, scene: &crate::gpu::Scene) -> Vec<usize> {
        let groups = self.editable_groups();
        (0..scene.part_count()).filter(|&i| {
            let (garment, group, _) = scene.part_info(i);
            garment && groups.contains(&group)
        }).collect()
    }

    /// Where the Move tool's arrows start: the middle of the box round the item.
    fn gizmo_origin(&self, scene: &crate::gpu::Scene, parts: &[usize]) -> Option<[f32; 3]> {
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let mut any = false;
        for &i in parts {
            for p in scene.positions(i) {
                any = true;
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
        }
        any.then(|| [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0))
    }

    /// Show the item `delta` game units from where `start` has it (one step to undo once kept with `commit_preview`).
    fn translate_preview(&mut self, scene: &crate::gpu::Scene, start: &[(usize, Vec<[f32; 3]>)], delta: [f32; 3]) {
        let targets: Vec<(usize, Vec<[f32; 3]>)> = start
            .iter()
            .map(|(part, pos)| (*part, pos.iter().map(|p| [p[0] + delta[0], p[1] + delta[1], p[2] + delta[2]]).collect()))
            .collect();
        self.sculpt.set_preview(scene, &targets);
    }

    /// Show the item scaled by `factors` (x, y, z) about `pivot`, from where `start` has it.
    fn scale_preview(&mut self, scene: &crate::gpu::Scene, start: &[(usize, Vec<[f32; 3]>)], pivot: [f32; 3], factors: [f32; 3]) {
        let targets: Vec<(usize, Vec<[f32; 3]>)> = start
            .iter()
            .map(|(part, pos)| (*part, pos.iter().map(|p| [0, 1, 2].map(|k| pivot[k] + factors[k] * (p[k] - pivot[k]))).collect()))
            .collect();
        self.sculpt.set_preview(scene, &targets);
    }

    /// Each arrow as screen points: from the origin, its unit direction on screen and its points of screen per game unit; `None` for an
    /// arrow that points almost straight at the camera.
    fn gizmo_screen(&self, scene: &crate::gpu::Scene, rect: egui::Rect, ppp: f32, size: [f32; 2], origin: [f32; 3]) -> (egui::Pos2, [Option<(egui::Vec2, f32)>; 3]) {
        let to_screen = |p: [f32; 3]| {
            let q = scene.project(&self.camera, self.pan, size, p);
            egui::pos2(rect.min.x + q[0] / ppp, rect.min.y + q[1] / ppp)
        };
        let o = to_screen(origin);
        let arrows = [0, 1, 2].map(|k| {
            let mut e = origin;
            e[k] += 10.0;
            let d = to_screen(e) - o;
            (d.length() > 3.0).then(|| (d / d.length(), d.length() / 10.0))
        });
        (o, arrows)
    }

    /// Which arrow the point `at` is on, if any.
    fn gizmo_handle_at(&self, scene: &crate::gpu::Scene, rect: egui::Rect, ppp: f32, size: [f32; 2], at: egui::Pos2) -> Option<usize> {
        let origin = self.gizmo_origin(scene, &self.move_parts(scene))?;
        let (o, arrows) = self.gizmo_screen(scene, rect, ppp, size, origin);
        // The Scale tool's middle circle, which scales all three axes together, wins where it overlaps an axis.
        if self.scale_tool && (at - o).length() <= GIZMO_CENTRE {
            return Some(3);
        }
        let near = |a: egui::Pos2, b: egui::Pos2| {
            let ab = b - a;
            let t = ((at - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
            (at - (a + ab * t)).length()
        };
        (0..3)
            .filter_map(|k| arrows[k].map(|(u, _)| (k, near(o, o + u * GIZMO_LENGTH))))
            .filter(|&(_, d)| d <= GIZMO_GRAB)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(k, _)| k)
    }

    /// The Move tool, every frame it is the tool (ADR-0038): the arrows over the selected item, and the drag of one.
    fn move_ui(&mut self, ui: &mut egui::Ui, rect: egui::Rect, ppp: f32, scene: &std::sync::Arc<crate::gpu::Scene>, size: [f32; 2]) {
        self.sync_sculpt(scene);
        let parts = self.move_parts(scene);
        let Some(origin) = self.gizmo_origin(scene, &parts) else {
            self.gizmo_drag = None;
            let verb = if self.scale_tool { "scale" } else { "move" };
            let hint = if self.selected.is_some() { format!("The selected item is hidden: show it to {verb} it") } else { format!("Select an item in the list to {verb} it") };
            ui.painter().text(rect.center_top() + egui::vec2(0.0, 14.0), egui::Align2::CENTER_TOP, hint, egui::FontId::proportional(15.0), egui::Color32::from_rgb(255, 200, 90));
            return;
        };
        let down = ui.input(|i| i.pointer.primary_down());
        let pointer = ui.input(|i| i.pointer.hover_pos());
        if let Some(drag) = self.gizmo_drag.take() {
            if down {
                let mut drag = drag;
                if let Some(mouse) = pointer {
                    let shift = ui.input(|i| i.modifiers.shift);
                    if drag.scale {
                        // A factor: 1 where it began, more as the pointer goes out along the handle, never below 5%.
                        let mut factor = (1.0 + (mouse - drag.mouse0).dot(drag.dir) / drag.per_unit).max(0.05);
                        if shift {
                            factor = ((factor * 20.0).round() / 20.0).max(0.05);
                        }
                        drag.amount = factor;
                        let mut factors = [1.0; 3];
                        if drag.axis == 3 {
                            factors = [factor; 3];
                        } else {
                            factors[drag.axis] = factor;
                        }
                        self.scale_preview(scene, &drag.start, drag.pivot, factors);
                    } else {
                        let mut amount = (mouse - drag.mouse0).dot(drag.dir) / drag.per_unit;
                        if shift {
                            amount = (amount * 2.0).round() / 2.0;
                        }
                        drag.amount = amount;
                        let mut delta = [0.0; 3];
                        delta[drag.axis] = amount;
                        self.translate_preview(scene, &drag.start, delta);
                    }
                }
                self.gizmo_drag = Some(drag);
                ui.ctx().request_repaint();
            } else {
                self.sculpt.commit_preview();
            }
        }
        let (o, arrows) = self.gizmo_screen(scene, rect, ppp, size, origin);
        let hovered = match (&self.gizmo_drag, pointer) {
            (Some(d), _) => Some(d.axis),
            (None, Some(at)) => self.gizmo_handle_at(scene, rect, ppp, size, at),
            _ => None,
        };
        let painter = ui.painter();
        for (k, arrow) in arrows.iter().enumerate() {
            let Some((u, _)) = arrow else { continue };
            let colour = GIZMO_COLOURS[k];
            let lit = hovered == Some(k);
            let width = if lit { 4.5 } else { 3.0 };
            let tip = o + *u * GIZMO_LENGTH;
            let side = egui::vec2(-u.y, u.x);
            painter.line_segment([o, tip], egui::Stroke::new(width + 2.0, egui::Color32::from_black_alpha(140)));
            painter.line_segment([o, tip], egui::Stroke::new(width, colour));
            if self.scale_tool {
                // A square at the end of the line, as Blender's scale handles: and the line stretches with the factor while dragging.
                let r = 7.0;
                let square = vec![tip + *u * r + side * r, tip + *u * r - side * r, tip - *u * r - side * r, tip - *u * r + side * r];
                painter.add(egui::Shape::convex_polygon(square, colour, egui::Stroke::new(1.0, egui::Color32::from_black_alpha(160))));
            } else {
                let head = vec![tip + *u * 14.0, tip + side * 6.0, tip - side * 6.0];
                painter.add(egui::Shape::convex_polygon(head, colour, egui::Stroke::new(1.0, egui::Color32::from_black_alpha(160))));
            }
            painter.text(tip + *u * 24.0, egui::Align2::CENTER_CENTER, ["X", "Y", "Z"][k], egui::FontId::proportional(13.0), colour);
        }
        if self.scale_tool {
            let lit = hovered == Some(3);
            painter.circle_stroke(o, GIZMO_CENTRE, egui::Stroke::new(if lit { 4.0 } else { 2.5 }, egui::Color32::from_black_alpha(140)));
            painter.circle_stroke(o, GIZMO_CENTRE, egui::Stroke::new(if lit { 2.5 } else { 1.5 }, egui::Color32::WHITE));
        }
        painter.circle_filled(o, 4.0, egui::Color32::WHITE);
        if let Some(d) = &self.gizmo_drag {
            let what = if d.axis == 3 { "xyz" } else { ["x", "y", "z"][d.axis] };
            let text = if d.scale { format!("{what} ×{:.2}  ({:.0}%)", d.amount, d.amount * 100.0) } else { format!("{what} {:+.2} units", d.amount) };
            painter.text(o + egui::vec2(14.0, 14.0), egui::Align2::LEFT_TOP, text, egui::FontId::monospace(13.0), egui::Color32::WHITE);
        }
        let redo = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z));
        let undo = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z));
        if redo {
            self.sculpt.redo(scene);
        } else if undo {
            self.sculpt.undo(scene);
        }
    }

    fn editable_groups(&self) -> Vec<usize> {
        let hidden = self.hidden_groups();
        match (&self.selected, &self.loaded) {
            (Some(sel), Some(Ok(loaded))) => loaded.items.iter().enumerate().filter(|(i, p)| *p == sel && !hidden.contains(i)).map(|(i, _)| i).collect(),
            _ => Vec::new(),
        }
    }

    /// The groups of the selected item (shown or not), if there is one.
    fn selected_groups(&self) -> Option<Vec<usize>> {
        let sel = self.selected.as_ref()?;
        match &self.loaded {
            Some(Ok(loaded)) => Some(loaded.items.iter().enumerate().filter(|(_, p)| *p == sel).map(|(i, _)| i).collect()),
            _ => None,
        }
    }

    /// For the solo view: the groups of the selected item, if the solo view is on.
    fn solo_groups(&self) -> Option<Vec<usize>> {
        if self.solo { self.selected_groups() } else { None }
    }

    /// For the mesh view: the groups whose edges are drawn, the selected item's, if the mesh view is on.
    fn wire_groups(&self) -> Option<Vec<usize>> {
        if self.wire { self.selected_groups() } else { None }
    }

    /// The selected item as the list names it (its armour's name, else its file name).
    fn selected_label(&self) -> Option<String> {
        let sel = self.selected.as_ref()?;
        let item = self.items.iter().flat_map(|piece| piece.items(self.sex)).find(|item| &item.path == sel)?;
        Some(item.name.clone().unwrap_or_else(|| item.path.rsplit(['/', '\\']).next().unwrap_or(&item.path).to_string()))
    }

    /// The brush over the picture: a ring where it would act, a dab for every frame the left button is down on a garment, and Ctrl+Z.
    fn brush_ui(&mut self, ui: &mut egui::Ui, response: &egui::Response, rect: egui::Rect, ppp: f32, scene: &std::sync::Arc<crate::gpu::Scene>, size: [f32; 2]) {
        self.sync_sculpt(scene);
        self.sculpt.settings.margin = self.clearance_margin;
        let hidden = self.hidden_groups();
        // Only the selected item is edited, and the ray looks through everything else (ADR-0026).
        let editable = self.editable_groups();
        if editable.is_empty() {
            if self.stroking {
                self.sculpt.end_stroke(scene);
                self.stroking = false;
            }
            let hint = if self.selected.is_some() { "The selected item is hidden: show it to edit it" } else { "Select an item in the list to edit it" };
            let pos = rect.center_top() + egui::vec2(0.0, 14.0);
            ui.painter().text(pos, egui::Align2::CENTER_TOP, hint, egui::FontId::proportional(15.0), egui::Color32::from_rgb(255, 200, 90));
            return;
        }
        let down = ui.input(|i| i.pointer.primary_down());
        let probe = self.brush_probe.map(|f| egui::pos2(rect.min.x + rect.width() * f[0], rect.min.y + rect.height() * f[1]));
        if let Some(pos) = response.hover_pos().or_else(|| if self.stroking { response.interact_pointer_pos() } else { None }).or(probe) {
            let at = [(pos.x - rect.min.x) * ppp, (pos.y - rect.min.y) * ppp];
            let (origin, dir) = scene.pick_ray(&self.camera, self.pan, size, at);
            if let Some(hit) = scene.pick_only(origin, dir, &editable, &hidden).filter(|h| h.garment) {
                // The surface the brush would act on: the vertices it would move, drawn as dots (bigger where it acts harder), and
                // the picked point as a ring. Only what is visible is picked and only the connected, camera-facing surface is touched.
                let toward = [-dir[0], -dir[1], -dir[2]];
                let footprint = self.sculpt.footprint(scene, &hit, toward);
                let positions = scene.positions(hit.part);
                let to_screen = |p: [f32; 3]| {
                    let q = scene.project(&self.camera, self.pan, size, p);
                    egui::pos2(rect.min.x + q[0] / ppp, rect.min.y + q[1] / ppp)
                };
                for &(v, w) in &footprint {
                    ui.painter().circle_filled(to_screen(positions[v]), 1.5 + 2.5 * w, egui::Color32::from_rgba_unmultiplied(80, 220, 255, (70.0 + 150.0 * w) as u8));
                }
                ui.painter().circle_stroke(to_screen(hit.point), 5.0, egui::Stroke::new(1.5, egui::Color32::WHITE));
                if response.is_pointer_button_down_on() && down {
                    let dt = ui.input(|i| i.stable_dt).clamp(1.0 / 240.0, 1.0 / 20.0);
                    self.sculpt.dab(scene, &hit, toward, dt);
                    self.stroking = true;
                    ui.ctx().request_repaint();
                }
            }
        }
        if self.stroking && !down {
            self.sculpt.end_stroke(scene);
            self.stroking = false;
        }
        // Redo first: Ctrl+Shift+Z would also match Ctrl+Z.
        let redo = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z));
        let undo = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z));
        if redo {
            self.sculpt.redo(scene);
        } else if undo {
            self.sculpt.undo(scene);
        }
    }

    // ---------------------------------------------------------------- the Cut tool (ADR-0054)

    /// Whether the armour behind the model at `path` is a piece of a group worn as one merged model (ADR-0053): the new armours Arcanaeum
    /// builds. Only those can be cut (ADR-0054); an existing armour is never changed by a cut.
    fn in_merged_group(&self, path: &str) -> bool {
        self.group_of_piece(path).is_some()
    }

    /// The editor ID of the merged group the armour behind the model at `path` is a piece of (the first, if it is in several): what its cuts are
    /// saved under (ADR-0054), so they are that group's and not the model's.
    fn group_of_piece(&self, path: &str) -> Option<String> {
        let origin = self.items.iter().flat_map(|p| p.items(self.sex)).find(|i| i.path == path).and_then(|i| i.origin.as_ref())?;
        self.groups.iter().filter(|g| g.merged).find(|g| g.pieces.iter().any(|p| p.plugin.eq_ignore_ascii_case(&origin.defined_in) && p.id == origin.form_id)).map(|g| g.editor_id.clone())
    }

    /// The meshes of the selected item that can be cut: its garment meshes, when it is shown and is a piece of a merged group.
    fn cut_parts(&self, scene: &crate::gpu::Scene) -> Vec<usize> {
        if !self.selected.as_deref().is_some_and(|p| self.in_merged_group(p)) {
            return Vec::new();
        }
        let editable = self.editable_groups();
        (0..scene.part_count()).filter(|&i| {
            let (garment, group, _) = scene.part_info(i);
            garment && scene.is_drawn(i) && editable.contains(&group)
        })
        .collect()
    }

    /// Change what is chosen: replace it, add to it, or take from it.
    fn cut_choose(&mut self, mode: CutMode, picked: Vec<(usize, std::collections::BTreeSet<usize>)>) {
        if mode == CutMode::Replace {
            self.cut_sel.clear();
        }
        for (part, tris) in picked {
            let set = self.cut_sel.entry(part).or_default();
            match mode {
                CutMode::Remove => set.retain(|t| !tris.contains(t)),
                _ => set.extend(tris),
            }
        }
        self.cut_sel.retain(|_, s| !s.is_empty());
    }

    /// A click at `pos` (in points): the triangle of the item under it.
    fn cut_click(&mut self, scene: &crate::gpu::Scene, ppp: f32, rect: egui::Rect, size: [f32; 2], pos: egui::Pos2, mode: CutMode) {
        let at = [(pos.x - rect.min.x) * ppp, (pos.y - rect.min.y) * ppp];
        let (origin, dir) = scene.pick_ray(&self.camera, self.pan, size, at);
        let editable = self.editable_groups();
        let hit = scene.pick_only(origin, dir, &editable, &self.hidden_groups()).filter(|h| h.garment);
        let picked = hit.map(|h| vec![(h.part, std::iter::once(h.tri).collect())]).unwrap_or_default();
        if picked.is_empty() && mode != CutMode::Replace {
            return;
        }
        self.cut_choose(mode, picked);
    }

    /// A box from `a` to `b` (in points): the triangles of the item whose middle is in it.
    fn cut_box(&mut self, scene: &crate::gpu::Scene, ppp: f32, rect: egui::Rect, size: [f32; 2], a: egui::Pos2, b: egui::Pos2, mode: CutMode) {
        let (_, dir) = scene.pick_ray(&self.camera, self.pan, size, [size[0] / 2.0, size[1] / 2.0]);
        let toward = [-dir[0], -dir[1], -dir[2]];
        let project = |p: [f32; 3]| {
            let q = scene.project(&self.camera, self.pan, size, p);
            [rect.min.x + q[0] / ppp, rect.min.y + q[1] / ppp]
        };
        let (lo, hi) = ([a.x.min(b.x), a.y.min(b.y)], [a.x.max(b.x), a.y.max(b.y)]);
        let picked = self.cut_parts(scene).into_iter().map(|part| (part, crate::meshedit::in_box(scene, part, &project, toward, self.cut_front, lo, hi))).collect();
        self.cut_choose(mode, picked);
    }

    /// Every triangle of the item.
    fn cut_all(&mut self, scene: &crate::gpu::Scene) {
        let picked = self.cut_parts(scene).into_iter().map(|part| (part, crate::meshedit::all(scene, part))).collect();
        self.cut_choose(CutMode::Replace, picked);
    }

    /// What is not chosen, of the item.
    fn cut_invert(&mut self, scene: &crate::gpu::Scene) {
        let picked = self
            .cut_parts(scene)
            .into_iter()
            .map(|part| {
                let now = self.cut_sel.get(&part);
                (part, crate::meshedit::all(scene, part).into_iter().filter(|t| !now.is_some_and(|n| n.contains(t))).collect())
            })
            .collect();
        self.cut_choose(CutMode::Replace, picked);
    }

    /// Grow what is chosen to every piece it touches.
    fn cut_link(&mut self, scene: &crate::gpu::Scene) {
        let mut picked = Vec::new();
        for (&part, chosen) in &self.cut_sel {
            let mut left = chosen.clone();
            let mut all = std::collections::BTreeSet::new();
            while let Some(&t) = left.iter().next() {
                let piece = crate::meshedit::linked(scene, part, t);
                if piece.is_empty() {
                    left.remove(&t);
                }
                for p in &piece {
                    left.remove(p);
                }
                all.extend(piece);
            }
            picked.push((part, all));
        }
        self.cut_choose(CutMode::Add, picked);
    }

    /// Cut away what is chosen, as one step to undo each mesh. Returns how many triangles went.
    fn cut_delete(&mut self, scene: &crate::gpu::Scene) -> usize {
        let chosen = std::mem::take(&mut self.cut_sel);
        let mut parts: Vec<_> = chosen.into_iter().collect();
        parts.sort_by_key(|(p, _)| *p);
        let mut n = 0;
        for (part, tris) in parts {
            let tris: Vec<usize> = tris.into_iter().collect();
            n += self.sculpt.cut(scene, part, &tris);
        }
        n
    }

    /// The Cut tool, every frame it is the tool: the chosen triangles tinted, the one under the pointer outlined, a box being dragged,
    /// the keys and a small panel.
    fn cut_ui(&mut self, ui: &mut egui::Ui, response: &egui::Response, rect: egui::Rect, ppp: f32, scene: &std::sync::Arc<crate::gpu::Scene>, size: [f32; 2]) {
        self.sync_sculpt(scene);
        self.cut_view = Some((rect, ppp));
        let parts = self.cut_parts(scene);
        if parts.is_empty() {
            self.cut_sel.clear();
            self.cut_drag = None;
            let hint = match &self.selected {
                None => "Select an item in the list to cut it",
                Some(p) if !self.in_merged_group(p) => "Cut is for the pieces of the groups you build: this item is not in one",
                Some(_) => "The selected item is hidden: show it to cut it",
            };
            ui.painter().text(rect.center_top() + egui::vec2(0.0, 14.0), egui::Align2::CENTER_TOP, hint, egui::FontId::proportional(15.0), egui::Color32::from_rgb(255, 200, 90));
            return;
        }
        if let Some(b) = self.cut_demo.take() {
            let at = |x: f32, y: f32| egui::pos2(rect.min.x + rect.width() * x, rect.min.y + rect.height() * y);
            self.cut_box(scene, ppp, rect, size, at(b[0], b[1]), at(b[2], b[3]), CutMode::Replace);
        }
        // An undo or redo can bring back or take away triangles that were chosen.
        for (part, tris) in self.cut_sel.iter_mut() {
            tris.retain(|&t| !scene.is_removed(*part, t));
        }
        self.cut_sel.retain(|_, s| !s.is_empty());

        let mods = ui.input(|i| i.modifiers);
        let mode = if mods.shift {
            CutMode::Add
        } else if mods.command {
            CutMode::Remove
        } else {
            CutMode::Replace
        };
        let pointer = response.hover_pos().or_else(|| response.interact_pointer_pos());
        if response.drag_started_by(egui::PointerButton::Primary) {
            self.cut_drag = ui.input(|i| i.pointer.press_origin());
        }
        if response.clicked_by(egui::PointerButton::Primary) {
            if let Some(pos) = response.interact_pointer_pos() {
                self.cut_click(scene, ppp, rect, size, pos, mode);
            }
        }
        if response.drag_stopped_by(egui::PointerButton::Primary) {
            if let (Some(a), Some(b)) = (self.cut_drag.take(), response.interact_pointer_pos()) {
                self.cut_box(scene, ppp, rect, size, a, b, mode);
            }
        }
        if !response.dragged_by(egui::PointerButton::Primary) {
            self.cut_drag = None;
        }

        // What is chosen, over the picture.
        let painter = ui.painter_at(rect);
        let to_screen = |p: [f32; 3]| {
            let q = scene.project(&self.camera, self.pan, size, p);
            egui::pos2(rect.min.x + q[0] / ppp, rect.min.y + q[1] / ppp)
        };
        let tint = egui::Color32::from_rgba_unmultiplied(255, 140, 30, 120);
        for (&part, tris) in &self.cut_sel {
            let (positions, indices) = (scene.positions(part), scene.indices(part));
            let mut mesh = egui::Mesh::default();
            for &t in tris {
                let base = mesh.vertices.len() as u32;
                for k in 0..3 {
                    mesh.colored_vertex(to_screen(positions[indices[t * 3 + k] as usize]), tint);
                }
                mesh.add_triangle(base, base + 1, base + 2);
            }
            painter.add(egui::Shape::mesh(mesh));
        }
        // The triangle under the pointer, outlined.
        let mut hovered: Option<(usize, usize)> = None;
        if let Some(pos) = response.hover_pos().filter(|_| self.cut_drag.is_none()) {
            let at = [(pos.x - rect.min.x) * ppp, (pos.y - rect.min.y) * ppp];
            let (origin, dir) = scene.pick_ray(&self.camera, self.pan, size, at);
            if let Some(hit) = scene.pick_only(origin, dir, &self.editable_groups(), &self.hidden_groups()).filter(|h| h.garment) {
                hovered = Some((hit.part, hit.tri));
                let (positions, indices) = (scene.positions(hit.part), scene.indices(hit.part));
                let corners: Vec<egui::Pos2> = (0..3).map(|k| to_screen(positions[indices[hit.tri * 3 + k] as usize])).collect();
                painter.add(egui::Shape::closed_line(corners, egui::Stroke::new(1.5, egui::Color32::WHITE)));
            }
        }
        // A box being dragged.
        if let (Some(a), Some(b)) = (self.cut_drag, ui.input(|i| i.pointer.interact_pos())) {
            let r = egui::Rect::from_two_pos(a, b);
            painter.rect_filled(r, 0.0, egui::Color32::from_rgba_unmultiplied(255, 255, 255, 25));
            painter.rect_stroke(r, 0.0, egui::Stroke::new(1.0, egui::Color32::WHITE), egui::StrokeKind::Inside);
        }

        // Keys, when no text is being typed.
        if !ui.ctx().egui_wants_keyboard_input() && (response.hovered() || pointer.is_some()) {
            let key = |k: egui::Key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
            if key(egui::Key::Delete) || key(egui::Key::X) {
                self.cut_delete(scene);
            }
            if key(egui::Key::A) {
                self.cut_all(scene);
            }
            if key(egui::Key::Escape) {
                self.cut_sel.clear();
            }
            if key(egui::Key::I) {
                self.cut_invert(scene);
            }
            if key(egui::Key::L) {
                if let Some((part, tri)) = hovered {
                    let piece = crate::meshedit::linked(scene, part, tri);
                    self.cut_choose(CutMode::Add, vec![(part, piece)]);
                }
            }
        }
        let redo = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z));
        let undo = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z));
        if redo {
            self.sculpt.redo(scene);
        } else if undo {
            self.sculpt.undo(scene);
        }

        // The panel: how many are chosen and the same actions as the keys.
        let chosen = crate::meshedit::count(&self.cut_sel);
        egui::Area::new(ui.id().with("cut panel"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.left_top() + egui::vec2(100.0, 8.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(format!("{chosen} triangle{} chosen", if chosen == 1 { "" } else { "s" }));
                    ui.horizontal(|ui| {
                        if ui.add_enabled(chosen > 0, egui::Button::new("Delete")).on_hover_text("Cut the chosen triangles away (Delete or X). Ctrl+Z takes it back.").clicked() {
                            self.cut_delete(scene);
                        }
                        if ui.button("All").on_hover_text("A").clicked() {
                            self.cut_all(scene);
                        }
                        if ui.button("None").on_hover_text("Esc").clicked() {
                            self.cut_sel.clear();
                        }
                        if ui.button("Invert").on_hover_text("I").clicked() {
                            self.cut_invert(scene);
                        }
                        if ui.add_enabled(chosen > 0, egui::Button::new("Linked")).on_hover_text("Grow the choice to every connected piece it touches (L takes the piece under the pointer)").clicked() {
                            self.cut_link(scene);
                        }
                    });
                    ui.checkbox(&mut self.cut_front, "Box takes only what faces you").on_hover_text("Off: a box also takes the triangles on the far side");
                });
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
                self.pan = [0.0, 0.0];
            }
            ui.weak("Right drag: turn · middle drag: pan · scroll: zoom");
        });
        let size = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        let ppp = ui.pixels_per_point();
        self.tool_palette(ui, rect);

        let mut moving = false;
        // The Move tool's arrows take the left button when it goes down on one (ADR-0038); anywhere else it turns the view.
        if (self.move_tool || self.scale_tool) && self.gizmo_drag.is_none() && response.drag_started_by(egui::PointerButton::Primary) {
            let scene_now = match &self.loaded {
                Some(Ok(loaded)) => loaded.scene.clone(),
                _ => None,
            };
            let press = ui.input(|i| i.pointer.press_origin());
            if let (Some(scene), Some(press)) = (scene_now, press) {
                let size = [(rect.width() * ppp).round().max(1.0), (rect.height() * ppp).round().max(1.0)];
                if let Some(axis) = self.gizmo_handle_at(&scene, rect, ppp, size, press) {
                    let parts = self.move_parts(&scene);
                    if let Some(origin) = self.gizmo_origin(&scene, &parts) {
                        let (_, arrows) = self.gizmo_screen(&scene, rect, ppp, size, origin);
                        let start = || parts.iter().map(|&i| (i, scene.positions(i))).collect();
                        if self.scale_tool {
                            // Scaling: a handle's length on screen is one unit of factor (drag out to double); the middle circle
                            // grows the item as the pointer goes up and to the right.
                            let (dir, per_unit) = match axis {
                                3 => (egui::vec2(0.7071, -0.7071), GIZMO_LENGTH),
                                k => (arrows[k].map_or(egui::vec2(1.0, 0.0), |(u, _)| u), GIZMO_LENGTH),
                            };
                            self.gizmo_drag = Some(GizmoDrag { axis, scale: true, pivot: origin, start: start(), mouse0: press, dir, per_unit, amount: 1.0 });
                        } else if let Some((dir, per_unit)) = arrows[axis] {
                            self.gizmo_drag = Some(GizmoDrag { axis, scale: false, pivot: origin, start: start(), mouse0: press, dir, per_unit, amount: 0.0 });
                        }
                    }
                }
            }
        }
        // Right drag turns the view with any tool, middle drag pans it, the wheel zooms. With Orbit the left button turns it too;
        // with a brush tool the left button paints (ADR-0024).
        let orbit = if self.brush || self.cut_tool || self.gizmo_drag.is_some() {
            response.dragged_by(egui::PointerButton::Secondary)
        } else {
            response.dragged_by(egui::PointerButton::Primary) || response.dragged_by(egui::PointerButton::Secondary)
        };
        let panning = response.dragged_by(egui::PointerButton::Middle);
        if orbit {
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
            self.pan = [0.0, 0.0];
        }

        // Drawn live on the GPU: the scene, the camera and the size on screen go to a paint callback.
        let gpu_scene = match &self.loaded {
            // While the next load runs, the last scene stays on screen; the new one replaces it.
            Some(Ok(loaded)) => loaded.scene.clone(),
            _ => None,
        };
        if let Some(scene) = gpu_scene {
            let size_px = [(rect.width() * ppp).round().max(1.0) as u32, (rect.height() * ppp).round().max(1.0) as u32];
            if panning {
                // The picture follows the pointer: the view's centre moves the other way, by pixels over pixels per game unit.
                let per_unit = scene.pixels_per_unit(&self.camera, [size_px[0] as f32, size_px[1] as f32]).max(1e-3);
                let d = response.drag_delta() * ppp;
                self.pan[0] -= d.x / per_unit;
                self.pan[1] += d.y / per_unit;
            }

            self.sync_sculpt(&scene);
            // The cuts are seen only with the Cut tool: every other tool draws the model whole.
            scene.set_cuts_shown(self.cut_tool);
            if self.wrap {
                self.wrap_update(&scene);
            } else if self.wrap_cache.is_some() {
                self.wrap_cache = None;
            }
            ui.painter().add(egui_wgpu::Callback::new_paint_callback(rect, crate::gpu::Paint { scene: scene.clone(), camera: self.camera, pan: self.pan, hidden: self.hidden_groups(), solo: self.solo_groups(), wire: self.wire_groups(), clearance: if self.clearance { self.clearance_margin.max(0.001) } else { 0.0 }, size_px }));
            self.camera_readout(ui, rect, &scene);
            self.axis_gizmo(ui, rect);
            // After the picture, so the brush's dots and ring are drawn over it, not under.
            if self.move_tool || self.scale_tool {
                self.move_ui(ui, rect, ppp, &scene, [size_px[0] as f32, size_px[1] as f32]);
            }
            if self.cut_tool {
                self.cut_ui(ui, &response, rect, ppp, &scene, [size_px[0] as f32, size_px[1] as f32]);
            }
            if self.brush {
                self.brush_ui(ui, &response, rect, ppp, &scene, [size_px[0] as f32, size_px[1] as f32]);
            } else if self.stroking {
                self.stroking = false;
            }
            self.persist_edits(&scene);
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

/// What `arcanaeum shot` draws (the command line is in `shot.rs`).
/// How near the body, in game units, a garment may come before the clearance overlay tints it: the margin the install's
/// `tools/esp/verify_clearance.py` uses.
pub const CLEARANCE_MARGIN: f32 = 0.15;

pub struct ShotOptions {
    pub paths: GamePaths,
    /// A save whose character's outfit is drawn first: armour only, the weapons are left out.
    pub who: Option<Who>,
    /// Models drawn after the outfit's, as game paths.
    pub models: Vec<String>,
    /// `(old, new)`: every drawn model with the path `old` is drawn from `new` instead, without the swaps
    /// of the armour it came from. For seeing a change in the context of a whole outfit.
    pub replace: Vec<(String, String)>,
    /// Folders laid over `Data` when looking files up (`AssetResolver::with_overlays`): a build's staging folder.
    pub overlays: Vec<PathBuf>,
    pub body: bool,
    /// Draw the save's character's head (ADR-0056).
    pub head: bool,
    /// Draw what is painted on the character's skin (ADR-0058).
    pub paint: bool,
    /// Frame the face instead of the whole character.
    pub face: bool,
    /// The clearance overlay's margin in game units, or 0 for none.
    pub clearance: f32,
    /// Saved brush edits (`Sculpt::to_json`) to apply to the picture before drawing it.
    pub edits: Vec<PathBuf>,
    pub sex: BodySex,
    /// Camera azimuths in degrees, one picture each, side by side.
    pub views: Vec<f32>,
    /// Pixels a side of each picture.
    pub size: u32,
    pub zoom: f32,
    pub elevation: f32,
    pub out: PathBuf,
}

/// The pan and zoom that centre `camera` on the meshes of `groups` and fill the picture with them; `None` if they have none.
/// `garments` leaves out the skin among them.
fn framing(scene: &crate::gpu::Scene, camera: &Camera, groups: &[usize], garments: bool, margin: f32) -> Option<([f32; 2], f32)> {
    let (centre, radius) = scene.extent();
    let (right, up) = Preview::camera_axes(camera);
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for i in 0..scene.part_count() {
        let (garment, group, _) = scene.part_info(i);
        if (garments && !garment) || !groups.contains(&group) || !scene.is_drawn(i) {
            continue;
        }
        for p in scene.positions(i) {
            let q = [p[0] - centre[0], p[1] - centre[1], p[2] - centre[2]];
            let (x, y) = (q[0] * right[0] + q[1] * right[1] + q[2] * right[2], q[0] * up[0] + q[1] * up[1] + q[2] * up[2]);
            lo = [lo[0].min(x), lo[1].min(y)];
            hi = [hi[0].max(x), hi[1].max(y)];
        }
    }
    if lo[0] > hi[0] {
        return None;
    }
    let extent = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(0.5);
    Some(([(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0], (radius / (0.96 * 0.5 * extent * margin)).clamp(0.3, 40.0)))
}

/// A model's path for comparing two spellings of it: the game's normal form without the leading `meshes\`.
fn model_key(path: &str) -> String {
    let p = skyplug_core::assets::normalize(path);
    p.strip_prefix("meshes\\").unwrap_or(&p).to_string()
}

/// Draws `options` on the GPU, offscreen, and writes the pictures side by side to `options.out`. Reads only.
/// Returns what there is to tell: what an outfit leaves out, files that couldn't be read, a `replace` that
/// matched nothing. Needs a GPU adapter (a software Vulkan will do).
/// The GPU, without a window.
pub fn headless_gpu() -> Result<(wgpu::Device, wgpu::Queue), String> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).map_err(|e| format!("no GPU adapter: {e}"))?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).map_err(|e| format!("no GPU device: {e}"))
}

pub fn render_shot(o: &ShotOptions) -> Result<Vec<String>, String> {
    let mut worker = Worker::new(Duration::from_secs(60));
    worker.overlays = o.overlays.clone();
    let mut notes = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    let mut head = None;
    let (mut sex, mut weight_zero) = (o.sex, false);
    let mut scales = Vec::new();
    if let Some(who) = &o.who {
        let dressed = worker.outfit(who, &o.paths, o.sex)?;
        sex = dressed.sex;
        weight_zero = dressed.look.as_ref().is_some_and(|l| l.now.weight < 50.0);
        scales = dressed.look.as_ref().map_or(Vec::new(), |l| l.now.more.bones());
        head = dressed.head.map(std::sync::Arc::new);
        notes.extend(dressed.notes.iter().cloned());
        for piece in &dressed.pieces {
            items.extend(piece.items(sex).iter().filter(|i| !i.is_weapon()).cloned());
        }
    }
    items.extend(o.models.iter().map(|m| Item::from(m.as_str())));
    for (old, new) in &o.replace {
        let key = model_key(old);
        let mut hit = 0;
        for item in items.iter_mut().filter(|i| model_key(&i.path) == key) {
            item.path = new.clone();
            item.alts.clear();
            hit += 1;
        }
        if hit == 0 {
            let drawn: Vec<&str> = items.iter().map(|i| i.path.as_str()).collect();
            notes.push(format!("--replace {old}: no drawn model has that path; the drawn ones are {}", drawn.join(", ")));
        }
    }
    if items.is_empty() {
        return Err("nothing to draw: give a save or a model".into());
    }
    let request = Request { items, body: o.body, pose: true, sex, weight_zero, head, show_head: o.head, show_paint: o.paint, scales };
    let loaded = worker.load(1, &o.paths, &request, true)?;
    notes.extend(loaded.warnings.iter().cloned());
    let covered = loaded.covered_defaults(|_| false);
    let face = loaded.face_groups();
    let items = loaded.items.clone();
    let scene = loaded.scene.ok_or("nothing could be drawn")?;
    for file in &o.edits {
        let text = std::fs::read_to_string(file).map_err(|e| format!("reading {}: {e}", file.display()))?;
        let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
        match crate::sculpt::apply_saved(&scene, &items, &json) {
            Ok(n) => notes.push(format!("{}: {n} vertices moved", file.display())),
            Err(e) => notes.push(format!("{}: {e}", file.display())),
        }
    }
    let (device, queue) = headless_gpu()?;
    let mut offscreen = crate::gpu::Offscreen::new(&device, &queue);
    offscreen.hidden = covered;
    offscreen.clearance = o.clearance;
    let mut sheet = image::RgbaImage::new(o.size * o.views.len().max(1) as u32, o.size);
    for (i, az) in o.views.iter().enumerate() {
        let mut camera = Camera { azimuth: *az, elevation: o.elevation, zoom: o.zoom };
        if o.face {
            let (pan, zoom) = framing(&scene, &camera, &face, false, 1.3).ok_or("there is no head to look at")?;
            offscreen.pan = pan;
            camera.zoom = zoom * o.zoom;
        }
        let (w, h, pixels) = offscreen.image(&device, &queue, &scene, &camera, [o.size, o.size], [38, 41, 50]);
        let img = image::RgbaImage::from_raw(w, h, pixels).ok_or("the picture has the wrong size")?;
        image::imageops::replace(&mut sheet, &img, i as u32 * o.size, 0);
    }
    sheet.save(&o.out).map_err(|e| format!("writing {}: {e}", o.out.display()))?;
    Ok(notes)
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
        let request = Request { items: items.iter().map(|s| Item::from(*s)).collect(), body: false, pose: true, sex: BodySex::Female, weight_zero: false, head: None, show_head: false, show_paint: false, scales: Vec::new() };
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
    /// Let the fit thread answer: call the tool's update until it has nothing out.
    fn settle(preview: &mut Preview, scene: &std::sync::Arc<crate::gpu::Scene>) {
        for _ in 0..4000 {
            preview.wrap_update(scene);
            if !preview.fit_busy() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the fit thread did not answer");
    }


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
        let dressed = worker.outfit(&Who::Save(var("ARCANAEUM_TIME_SAVE").into()), &paths, BodySex::Female).expect("the outfit reads");
        let all: Vec<Item> = dressed.pieces.iter().flat_map(|p| p.female.clone()).collect();
        let request = |items: &[Item]| Request { items: items.to_vec(), body: true, pose: true, sex: BodySex::Female, weight_zero: false, head: None, show_head: false, show_paint: false, scales: Vec::new() };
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
            weight_zero: false,
            head: None,
            show_head: false,
            show_paint: false, scales: Vec::new(),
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
        jobs.send(Job::Plugins { what: Pick::Armour, paths: Box::new(paths.clone()), fresh: false }).unwrap();
        let _ = next(&replies);
        jobs.send(Job::Armours { what: Pick::Armour, plugin: "Fixture.esp".into(), sex: BodySex::Female }).unwrap();
        let Reply::Armours { result: Ok(rows), .. } = next(&replies) else { panic!() };
        let centre = |item: Item, id: u64| {
            let request = Request { items: vec![item], body: false, pose: false, sex: BodySex::Female, weight_zero: false, head: None, show_head: false, show_paint: false, scales: Vec::new() };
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
        let request = Request { items: vec![Item::from("meshes/fixture/quad.nif")], body: false, pose: false, sex: BodySex::Female, weight_zero: false, head: None, show_head: false, show_paint: false, scales: Vec::new() };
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
        jobs.send(Job::Outfit { who: Who::Save(save.clone()), paths: Box::new(paths), sex: BodySex::Female }).unwrap();
        let Reply::Outfit { who, result: Err(e) } = next(&replies) else { panic!() };
        assert_eq!(who, Who::Save(save));
        assert!(e.contains("not a Skyrim save") || e.contains("unexpected end"), "{e}");
    }

    #[test]
    fn a_hood_hides_the_hair_a_mask_the_face_and_only_the_face_is_skin_to_fit_to() {
        // One item worn on the hair slot, one on the head slot; then body, hands, feet (2 to 4), the face (5) and hair and eyes.
        let loaded = Loaded {
            items: vec!["meshes/hood.nif".into(), "meshes/mask.nif".into()],
            covers: vec![HAIR_SLOT, HEAD_SLOT],
            defaults: vec![(2, 1 << 2), (5, HEAD_SLOT), (6, HAIR_SLOT), (7, HEAD_SLOT)],
            meshes: 6, scaled: false,
            pose: None,
            textures: vec![],
            warnings: vec![],
            scene: None,
        };
        assert_eq!(loaded.covered_defaults(|p| p.ends_with("mask.nif")), [6], "a hood hides the hair and leaves the face");
        assert_eq!(loaded.covered_defaults(|p| p.ends_with("hood.nif")), [5, 7], "a mask hides the face and the eyes");
        assert_eq!(loaded.face_groups(), [5]);
        assert_eq!((0..8).filter(|g| loaded.is_loose_head_part(*g)).collect::<Vec<_>>(), [6, 7]);
        assert!(!loaded.is_loose_head_part(crate::gpu::NO_GROUP));
    }

    #[test]
    fn paint_picked_in_the_character_tab_is_drawn_and_a_newer_change_waits_for_the_load() {
        let paths = fixture_install("preview_paint_editor");
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        let head = Head { sex: BodySex::Female, parts: vec![], skin: [155, 139, 132], hair: None, race: "NordRace".into(), shapes: vec![], extra_shapes: vec![], makeup: vec![], overlays: vec![] };
        preview.items = vec![Piece::file(Item::from("meshes/fixture/quad.nif"))];
        preview.character = Some(std::sync::Arc::new(head));
        preview.painter.open(Some(Path::new("/saves/Save1_A.ess")), vec![]);
        let design = skyplug_core::paintpacks::Design { area: Area::Body, name: "Red".into(), texture: "fixture/red.dds".into(), script: "pack".into(), found: true };
        preview.painter.offer = Some(Offer { designs: vec![design], missing: 0, counts: Some([6, 3, 3, 3]) });
        preview.paints_asked = true;
        preview.paint = false;
        preview.load(&paths, false);
        let first = preview.id;

        let paint = |preview: &mut Preview, args: serde_json::Value| preview.remote("paint", &args, &paths);
        paint(&mut preview, serde_json::json!({ "area": "body", "layer": 1, "design": "Red" })).unwrap();
        paint(&mut preview, serde_json::json!({ "area": "body", "layer": 1, "strength": 50 })).unwrap();
        assert!(preview.paint && preview.stale && preview.id == first, "one load at a time");
        assert!(!preview.idle());
        for _ in 0..400 {
            preview.poll(&ctx, &paths);
            if preview.idle() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(preview.idle());
        assert_eq!(preview.id, first + 1, "both changes in one load");
        assert_eq!(preview.character.as_ref().unwrap().overlays[0].alpha, 0.5);
        // The save isn't there: it says so, and the paint is still to be saved.
        paint(&mut preview, serde_json::json!({ "save": true })).unwrap();
        for _ in 0..400 {
            preview.poll(&ctx, &paths);
            if preview.idle() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(preview.painter.is_changed() && !preview.take_save_made());
        assert!(preview.painter.describe()["error"].as_str().unwrap().contains("no .skse file"));
    }

    #[test]
    fn the_clothes_come_off_a_character_and_back_with_what_was_hidden() {
        let paths = fixture_install("preview_clothes");
        let mut preview = Preview::start(&egui::Context::default());
        preview.items = ["meshes/top.nif", "meshes/boots.nif"].map(|p| Piece::file(Item::from(p))).to_vec();
        preview.hidden.insert("meshes/boots.nif".into());
        // The body (2) is under the top, and the feet (4) under the boots.
        let defaults = vec![(2, BODY_SLOTS[0]), (4, BODY_SLOTS[2])];
        let items = vec!["meshes/top.nif".to_string(), "meshes/boots.nif".into()];
        preview.loaded = Some(Ok(Loaded { items, covers: vec![BODY_SLOTS[0], BODY_SLOTS[2]], defaults, meshes: 4, scaled: false, pose: None, textures: vec![], warnings: vec![], scene: None }));
        assert_eq!(preview.hidden_groups(), [1, 2]);
        let off = serde_json::json!({ "clothes": false });
        assert!(preview.remote("view", &off, &paths).is_err(), "a list of models has no one to undress");
        assert_eq!(preview.hidden_groups(), [1, 2]);

        let head = Head { sex: BodySex::Female, parts: vec![], skin: [1; 3], hair: None, race: String::new(), shapes: vec![], extra_shapes: vec![], makeup: vec![], overlays: vec![] };
        preview.character = Some(std::sync::Arc::new(head));
        preview.remote("view", &off, &paths).unwrap();
        assert_eq!(preview.hidden_groups(), [0, 1], "nothing worn, and all of the body");
        assert!(preview.body, "with a body to see");
        preview.remote("view", &serde_json::json!({ "clothes": true }), &paths).unwrap();
        assert_eq!(preview.hidden_groups(), [1, 2], "the boots are still hidden");
    }

    #[test]
    fn a_head_is_drawn_on_its_own_body_only_and_can_be_left_out() {
        let paths = fixture_install("preview_head");
        // A file with one shape that lifts every vertex of the quad by 3.
        let vertices = skyplug_core::nif::parse(QUAD).unwrap().meshes[0].positions.len();
        let mut tri = b"FRTRI003".to_vec();
        tri.extend([vertices as u32, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0].iter().flat_map(|n| n.to_le_bytes()));
        tri.extend(vec![0; vertices * 12]);
        tri.extend([7, 0, 0, 0]);
        tri.extend(b"NoseUp\0");
        tri.extend(1f32.to_le_bytes());
        tri.extend([0i16, 0, 3].repeat(vertices).iter().flat_map(|n| n.to_le_bytes()));
        std::fs::write(paths.data_dir.join("meshes/fixture/face.tri"), tri).unwrap();
        let part = |kind| HeadPart { path: "meshes/fixture/quad.nif".into(), kind, textures: vec!["textures/fixture/blue.dds".into()], files: ShapeFiles { sliders: "meshes/fixture/face.tri".into(), ..Default::default() }, extra_files: vec![] };
        let head = Head { sex: BodySex::Female, parts: vec![part(PartKind::Face), part(PartKind::Hair)], skin: [155, 139, 132], hair: Some([16, 18, 18]), race: "NordRace".into(), shapes: vec![("NoseUp".into(), 0.5)], extra_shapes: vec![], makeup: vec![], overlays: vec![] };
        let request = |sex, show_head| Request { items: vec![Item::from("meshes/fixture/quad.nif")], body: false, pose: false, sex, weight_zero: false, head: Some(std::sync::Arc::new(head.clone())), show_head, show_paint: true, scales: Vec::new() };
        let mut worker = Worker::new(Duration::from_secs(60));
        let loaded = worker.load(1, &paths, &request(BodySex::Female, true), false).unwrap();
        assert_eq!(loaded.defaults, [(4, HEAD_SLOT), (5, HAIR_SLOT)]);
        assert!(loaded.textures.iter().any(|t| t.path.ends_with("blue.dds")), "the part's texture set replaces the model's own");
        // The slider's shape moves the head's vertices and not the item, which is the same model.
        let scene = loaded.scene.unwrap();
        let (item, face) = (scene.positions(0), scene.positions(1));
        assert!(item.iter().zip(&face).all(|(a, b)| (b[2] - a[2] - 1.5).abs() < 1e-4 && a[..2] == b[..2]), "{item:?} {face:?}");
        // RaceMenu's shapes come from the part's own file and from files of its own.
        let mut more = request(BodySex::Female, true);
        let extra = Head { extra_shapes: vec![("NoseUp".into(), 1.0)], shapes: vec![], parts: head.parts.iter().map(|p| HeadPart { extra_files: vec!["meshes/fixture/face.tri".into(), "gone.tri".into()], ..p.clone() }).collect(), ..head.clone() };
        more.head = Some(std::sync::Arc::new(extra));
        let shaped = worker.load(4, &paths, &more, false).unwrap();
        assert!(item.iter().zip(shaped.scene.as_ref().unwrap().positions(1)).all(|(a, b)| (b[2] - a[2] - 6.0).abs() < 1e-4) && !shaped.scaled);
        more.scales = vec![("NPC Head [Head]".into(), 2.0)];
        let larger = worker.load(5, &paths, &more, false).unwrap();
        assert!(larger.scaled, "no edit is to be made on it");
        assert!(worker.load(2, &paths, &request(BodySex::Female, false), false).unwrap().defaults.is_empty());
        assert!(worker.load(3, &paths, &request(BodySex::Male, true), false).unwrap().defaults.is_empty());
    }

    #[test]
    fn paint_goes_on_the_skin_of_what_is_on_its_slot_and_makeup_on_the_face() {
        let paths = fixture_install("preview_paint");
        let resolver = AssetResolver::new(&paths.data_dir, []);
        let quad = skyplug_core::nif::parse(QUAD).unwrap().meshes[0].clone();
        let mesh = |shader| {
            let mut m = quad.clone();
            m.shader_type = Some(shader);
            (m, Some(render::Texture::solid([128, 128, 128, 255])))
        };
        let (skin, face, cloth) = (render::SHADER_SKIN_TINT, render::SHADER_FACE_TINT, 0);
        // An item on the body slot (cloth, then two skin meshes), a ring, then the default body, hands and feet and the face.
        let groups = [0, 0, 0, 1, 2, 3, 4, 5];
        let covers = [BODY_SLOTS[0], 1 << 6];
        let painted = |head: &Head| {
            let mut model = Model::from_meshes([cloth, skin, skin, skin, skin, skin, skin, face].map(mesh).into_iter().collect());
            model.tint(Some(Tint::skin(head.skin)), None);
            paint_skin(&resolver, &mut PaintCache::default(), &mut model, head, &groups, &covers);
            let changed: Vec<usize> = (0..groups.len()).filter(|i| model.parts()[*i].diffuse.as_ref().unwrap().pixels[..4] != [128, 128, 128, 255]).collect();
            (changed, model.textures.len())
        };
        let overlay = |area| Overlay { area, layer: 0, texture: "textures/fixture/blue.dds".into(), colour: None, alpha: 1.0 };
        let mut head = Head { sex: BodySex::Female, parts: vec![], skin: [155, 139, 132], hair: None, race: "NordRace".into(), shapes: vec![], extra_shapes: vec![], makeup: vec![], overlays: vec![] };
        assert!(!head.is_painted());
        head.overlays = vec![overlay(Area::Body)];
        assert_eq!(painted(&head), (vec![1, 4], 1), "the worn item's first skin and the default body");
        head.overlays = vec![overlay(Area::Hands), overlay(Area::Face)];
        assert_eq!(painted(&head), (vec![5, 7], 2));
        head.overlays.clear();
        head.makeup = vec![TintMask { path: "fixture/blue.dds".into(), colour: [255, 0, 0], strength: 1.0, skin: false }];
        assert!(head.is_painted());
        assert_eq!(painted(&head), (vec![7], 1));
    }

    #[test]
    fn worn_armour_hides_the_default_body_it_covers_and_hiding_it_brings_the_body_back() {
        // The game draws the default body, hands and feet (slots 32, 33, 37) only where nothing worn covers the slot.
        let loaded = Loaded {
            items: vec!["meshes/cuirass.nif".into(), "meshes/boots.nif".into()],
            covers: vec![1 << 2, 1 << 7],
            defaults: vec![(2, 1 << 2), (3, 1 << 3), (4, 1 << 7)],
            meshes: 5, scaled: false,
            pose: None,
            textures: Vec::new(),
            warnings: Vec::new(),
            scene: None,
        };
        assert_eq!(loaded.covered_defaults(|_| false), [2, 4], "body and feet are covered, the hands are bare");
        assert_eq!(loaded.covered_defaults(|p| p.ends_with("cuirass.nif")), [4], "with the cuirass hidden the body shows");
        assert_eq!(loaded.covered_defaults(|_| true), Vec::<usize>::new());
    }

    #[test]
    fn the_armours_of_a_plugin_are_listed_with_their_models() {
        let paths = fixture_install("preview_armours");
        let (jobs, replies) = start(10_000);
        // Asked before the catalog is read: an error, not a hang or a crash.
        jobs.send(Job::Armours { what: Pick::Armour, plugin: "Fixture.esp".into(), sex: BodySex::Female }).unwrap();
        let Reply::Armours { result: Err(e), .. } = next(&replies) else { panic!() };
        assert!(e.contains("haven't been read"), "{e}");

        jobs.send(Job::Plugins { what: Pick::Armour, paths: Box::new(paths.clone()), fresh: false }).unwrap();
        let Reply::Plugins { result: Ok((plugins, problems)), .. } = next(&replies) else { panic!() };
        assert_eq!(plugins, [("Fixture.esp".to_string(), 2)]);
        assert!(problems.is_empty(), "{problems:?}");

        jobs.send(Job::Armours { what: Pick::Armour, plugin: "Fixture.esp".into(), sex: BodySex::Female }).unwrap();
        let Reply::Armours { plugin, result: Ok(rows), .. } = next(&replies) else { panic!() };
        assert_eq!(plugin, "Fixture.esp");
        assert_eq!(rows.len(), 2);
        let origin = Origin { editor_id: "FixtureCuirass".into(), plugin: "Fixture.esp".into(), defined_in: "Fixture.esp".into(), form_id: 0x801, stats: armour::ArmourStats { kind: Some(armour::ArmourKind::Heavy), ..Default::default() }, survival: false, weapon: None, left_hand: false, recipe: None, tempering: None };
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
        jobs.send(Job::Armours { what: Pick::Armour, plugin: "Nope.esp".into(), sex: BodySex::Female }).unwrap();
        let Reply::Armours { result: Err(e), .. } = next(&replies) else { panic!() };
        assert!(e.contains("isn't in the load order"), "{e}");
    }

    #[test]
    fn coalescing_keeps_the_newest_render_and_everything_else_in_order() {
        let paths = fixture_install("preview_coalesce_unit");
        let req = || Request { items: vec![], body: false, pose: true, sex: BodySex::Female, weight_zero: false, head: None, show_head: false, show_paint: false, scales: Vec::new() };
        let load = |id| Job::Load { id, paths: Box::new(paths.clone()), request: req(), fresh: false };
        let render = |id, az| Job::Render { id, view: view(az) };
        let armours = || Job::Armours { what: Pick::Armour, plugin: "A.esp".into(), sex: BodySex::Female };
        let out = coalesce(vec![render(1, 1.0), load(2), render(2, 2.0), armours(), render(2, 3.0), load(3)]);
        let shape: Vec<_> = out
            .iter()
            .map(|j| match j {
                Job::Load { id, .. } => format!("load {id}"),
                Job::Render { view, .. } => format!("render {}", view.camera.azimuth),
                Job::Plugins { .. } => "plugins".to_string(),
                Job::Outfit { .. } => "outfit".to_string(),
                Job::Npcs { .. } => "npcs".to_string(),
                Job::Look { .. } => "look".to_string(),
                Job::Armours { plugin, .. } => format!("armours {plugin}"),
                Job::Choices { .. } => "choices".to_string(),
                Job::Paints { .. } => "choices".to_string(),
                Job::SavePaint { .. } => "choices".to_string(),
            })
            .collect();
        assert_eq!(shape, ["load 2", "armours A.esp", "render 3", "load 3"]);
    }

    /// A flat grid of `n` x `n` quads at height `z`, centred on the origin, normals up.
    fn flat(n: usize, z: f32, name: &str) -> skyplug_core::nif::Mesh {
        let mut m = skyplug_core::nif::Mesh { name: name.into(), ..Default::default() };
        for y in 0..=n {
            for x in 0..=n {
                m.positions.push([x as f32 - n as f32 / 2.0, y as f32 - n as f32 / 2.0, z]);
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

    #[test]
    fn the_wrap_takes_the_selected_item_onto_what_collides_and_apply_keeps_it() {
        // A belt 10 units up, pants 1 unit up, a body plate at 0 (bigger than both), as one scene.
        let mut model = render::Model::from_meshes(vec![(flat(6, 10.0, "Belt"), None), (flat(6, 1.0, "Pants"), None)]);
        model.merge_underlay(render::Model::from_meshes(vec![(flat(30, 0.0, "Body"), None)]));
        let scene = std::sync::Arc::new(crate::gpu::Scene::from_model_clearance(&model, &[0, 1], &[]));
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        preview.items = vec![Piece::file(Item::from("meshes/belt.nif")), Piece::file(Item::from("meshes/pants.nif"))];
        preview.loaded = Some(Ok(Loaded {
            items: vec!["meshes/belt.nif".into(), "meshes/pants.nif".into()],
            covers: vec![0, 0],
            defaults: vec![],
            meshes: 3, scaled: false,
            pose: None,
            textures: vec![],
            warnings: vec![],
            scene: Some(scene.clone()),
        }));
        preview.selected = Some("meshes/belt.nif".into());
        preview.wrap = true;
        preview.collide.insert("meshes/pants.nif".into()); // collision is opt-in
        preview.wrap_set = WrapSettings { offset: 0.5, method: FitMethod::Nearest, amount: 1.0, smooth: 0.0, ..WrapSettings::default() };
        let belt_z = |scene: &crate::gpu::Scene| scene.positions(0)[10][2];

        settle(&mut preview, &scene);
        assert!((belt_z(&scene) - 1.5).abs() < 1e-3, "it stops at the pants (1.0) plus the offset: {}", belt_z(&scene));
        assert!((scene.positions(1)[10][2] - 1.0).abs() < 1e-6, "only the selected item moves");
        assert!(preview.sculpt.has_preview() && !preview.sculpt.can_undo(), "a preview is not kept yet");

        // The pants no longer collide: it goes on to the body.
        preview.collide.remove("meshes/pants.nif");
        settle(&mut preview, &scene);
        assert!((belt_z(&scene) - 0.5).abs() < 1e-3, "{}", belt_z(&scene));

        // The amount scales it, from where the item was, not from the last preview.
        preview.wrap_set.amount = 0.5;
        settle(&mut preview, &scene);
        assert!((belt_z(&scene) - 5.25).abs() < 1e-3, "halfway from 10 to 0.5: {}", belt_z(&scene));
        preview.wrap_set.amount = 0.0;
        settle(&mut preview, &scene);
        assert!((belt_z(&scene) - 10.0).abs() < 1e-6, "an amount of 0 leaves it");

        // Apply keeps it as one step; Reset puts it back.
        preview.wrap_set.amount = 1.0;
        settle(&mut preview, &scene);
        preview.sculpt.commit_preview();
        preview.wrap_cache = None;
        assert!(preview.sculpt.can_undo() && (belt_z(&scene) - 0.5).abs() < 1e-3);
        assert_eq!(preview.edited_items().get("meshes/belt.nif").copied().unwrap_or(0) > 0, true, "it is marked as edited");
        preview.reset_edits(Some("meshes/belt.nif"));
        assert!((belt_z(&scene) - 10.0).abs() < 1e-6, "reset: back as loaded");

        // With nothing selected there is nothing to wrap.
        preview.selected = None;
        settle(&mut preview, &scene);
        assert!(!preview.sculpt.has_preview());
    }

    #[test]
    fn the_fit_moves_the_whole_item_then_refits_it_and_reports_what_it_did() {
        // A belt 10 units up, pants 1 unit up, a body plate at 0; the belt is a 7 x 7 grid with a ridge row on it.
        let mut belt = flat(6, 10.0, "Belt");
        for (i, p) in belt.positions.iter_mut().enumerate() {
            if (i / 7) == 3 {
                p[2] += 0.6; // the ridge
            }
        }
        let mut model = render::Model::from_meshes(vec![(belt, None), (flat(6, 1.0, "Pants"), None)]);
        model.merge_underlay(render::Model::from_meshes(vec![(flat(30, 0.0, "Body"), None)]));
        let scene = std::sync::Arc::new(crate::gpu::Scene::from_model_clearance(&model, &[0, 1], &[]));
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        preview.items = vec![Piece::file(Item::from("meshes/belt.nif")), Piece::file(Item::from("meshes/pants.nif"))];
        preview.loaded = Some(Ok(Loaded {
            items: vec!["meshes/belt.nif".into(), "meshes/pants.nif".into()],
            covers: vec![0, 0],
            defaults: vec![],
            meshes: 3, scaled: false,
            pose: None,
            textures: vec![],
            warnings: vec![],
            scene: Some(scene.clone()),
        }));
        preview.selected = Some("meshes/belt.nif".into());
        preview.wrap = true;
        preview.collide.insert("meshes/pants.nif".into()); // collision is opt-in
        preview.wrap_set = WrapSettings { offset: 0.5, ..WrapSettings::default() };
        let before = scene.positions(0);
        let row = |scene: &crate::gpu::Scene, r: usize| (0..7).map(|x| scene.positions(0)[r * 7 + x][2]).sum::<f32>() / 7.0;

        // Choosing the tool changes nothing: both sliders are at 0.
        settle(&mut preview, &scene);
        assert_eq!(scene.positions(0), before);
        assert!(!preview.sculpt.has_preview());

        // The rigid fit alone: the whole belt comes down as one piece, ridge and all, and stays on the pants.
        preview.wrap_set.rigid = 1.0;
        settle(&mut preview, &scene);
        let (ridge, flat_part) = (row(&scene, 3), row(&scene, 1));
        assert!(flat_part > 1.4 && flat_part < 1.7, "it came down onto the pants (1.0) plus the offset: {flat_part}");
        assert!((ridge - flat_part - 0.6).abs() < 0.05, "as one piece, so the ridge is as high above it as before: {}", ridge - flat_part);
        let report = preview.wrap_cache.as_ref().and_then(|c| c.report).expect("a report");
        assert_eq!(report.inside_after, 0);

        // The refit as well: the standoff goes, the ridge stays.
        preview.wrap_set.refit = 1.0;
        settle(&mut preview, &scene);
        let (ridge, flat_part) = (row(&scene, 3), row(&scene, 1));
        assert!(flat_part < 1.7 && ridge - flat_part > 0.2, "flat {flat_part}, ridge {ridge}");
        assert!(scene.positions(0).iter().all(|p| p[2] >= 1.5 - 1e-2), "never through the pants it was above");
        assert!(preview.sculpt.has_preview() && !preview.sculpt.can_undo(), "still only a preview");

        // The pants no longer collide: it goes on down to the body.
        preview.collide.remove("meshes/pants.nif");
        settle(&mut preview, &scene);
        assert!(row(&scene, 1) < 0.7, "{}", row(&scene, 1));
        // Apply keeps it as one step.
        preview.sculpt.commit_preview();
        preview.wrap_cache = None;
        assert!(preview.sculpt.can_undo() && preview.sculpt.dirty(&scene));
        preview.reset_edits(None);
        assert_eq!(scene.positions(0), before, "reset: back as loaded");
    }

    #[test]
    fn the_fit_can_be_driven_entirely_through_the_remote_commands() {
        use serde_json::json;
        let mut belt = flat(6, 10.0, "Belt");
        for (i, p) in belt.positions.iter_mut().enumerate() {
            if (i / 7) == 3 {
                p[2] += 0.6;
            }
        }
        let mut model = render::Model::from_meshes(vec![(belt, None), (flat(6, 1.0, "Pants"), None)]);
        model.merge_underlay(render::Model::from_meshes(vec![(flat(30, 0.0, "Body"), None)]));
        let scene = std::sync::Arc::new(crate::gpu::Scene::from_model_clearance(&model, &[0, 1], &[]));
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        let paths = fixture_install("remote-fit");
        let mut belt_item = Item::from("meshes/belt.nif");
        belt_item.name = Some("Casual Pirate Belt".into());
        preview.items = vec![Piece::file(belt_item), Piece::file(Item::from("meshes/pants.nif"))];
        preview.loaded = Some(Ok(Loaded {
            items: vec!["meshes/belt.nif".into(), "meshes/pants.nif".into()],
            covers: vec![0, 0],
            defaults: vec![],
            meshes: 3, scaled: false,
            pose: None,
            textures: vec![],
            warnings: vec![],
            scene: Some(scene.clone()),
        }));
        let mut run = |preview: &mut Preview, request: serde_json::Value| -> serde_json::Value {
            let cmd = request["cmd"].as_str().unwrap().to_string();
            match preview.remote(&cmd, &request, &paths) {
                Ok(v) => v,
                Err(e) => json!({ "ok": false, "error": e }),
            }
        };
        // Items are found by name or by part of the path, in any case; a bad name says what the names are.
        assert_eq!(run(&mut preview, json!({"cmd": "select", "item": "pirate"}))["selected"], "meshes/belt.nif");
        let bad = run(&mut preview, json!({"cmd": "select", "item": "zzz"}));
        assert_eq!(bad["ok"], false);
        assert!(bad["error"].as_str().unwrap().contains("Casual Pirate Belt"), "{bad}");
        assert_eq!(run(&mut preview, json!({"cmd": "tool", "name": "fit"}))["ok"], true);
        assert_eq!(run(&mut preview, json!({"cmd": "tool", "name": "chisel"}))["ok"], false);
        // Settings as the window shows them: percentages 0 to 100, distances in units.
        let set = run(&mut preview, json!({"cmd": "fit", "offset": 0.5, "rigid": 100, "refit": 100, "smooth": 80, "radius": 6, "stretch": 40, "scale": false}));
        assert_eq!(set["ok"], true);
        assert_eq!(preview.wrap_set.rigid, 1.0);
        assert_eq!(preview.wrap_set.smooth_strength, 0.8);
        assert_eq!(preview.wrap_set.smooth, 6.0);
        assert_eq!(preview.wrap_set.max_strain, 0.4);
        assert!(!preview.wrap_set.scale);
        // The fit thread answers; "idle" says when.
        assert!(!preview.idle() || preview.wrap_cache.is_none());
        settle(&mut preview, &scene);
        assert!(preview.idle());
        let state = preview.describe();
        assert_eq!(state["fit"]["busy"], false);
        assert_eq!(state["fit"]["report"]["inside_after"], 0);
        assert!(scene.positions(0).iter().all(|p| p[2] < 9.0), "the belt came down");
        // Apply keeps it; the item is marked as edited; reset takes it away.
        assert_eq!(run(&mut preview, json!({"cmd": "apply"}))["ok"], true);
        assert!(preview.describe()["items"][0]["edited"].as_u64().unwrap() > 0);
        assert_eq!(run(&mut preview, json!({"cmd": "apply"}))["ok"], false, "nothing left to apply");
        assert_eq!(run(&mut preview, json!({"cmd": "reset", "item": "belt"}))["ok"], true);
        assert!((scene.positions(0)[0][2] - 10.0).abs() < 1e-5, "back as loaded");
        // The camera, and aiming it at an item.
        let cam = run(&mut preview, json!({"cmd": "camera", "azimuth": 180, "elevation": 10, "zoom": 2}));
        assert_eq!(cam["camera"]["azimuth"], 180.0);
        let focus = run(&mut preview, json!({"cmd": "focus", "item": "belt"}));
        assert_eq!(focus["ok"], true, "{focus}");
        assert!(preview.camera.zoom > 2.0 && preview.camera.zoom <= 40.0, "zoomed in on the belt: {}", preview.camera.zoom);
        // Other items: collide and visibility.
        assert_eq!(run(&mut preview, json!({"cmd": "collide", "item": "pants", "on": false}))["collides"], false);
        assert!(!preview.collide.contains("meshes/pants.nif"));
        assert_eq!(run(&mut preview, json!({"cmd": "visibility", "item": "pants", "shown": false}))["shown"], false);
        assert!(preview.hidden.contains("meshes/pants.nif"));
        // The mesh and solo views: switches that only change what is drawn, for the selected item.
        assert_eq!(run(&mut preview, json!({"cmd": "view", "wire": true, "solo": true}))["ok"], true);
        assert_eq!(preview.describe()["wire"], true);
        assert_eq!(preview.wire_groups(), Some(vec![0]), "the mesh view is for the selected item's groups only");
        assert_eq!(preview.solo_groups(), Some(vec![0]));
        preview.selected = None;
        assert_eq!(preview.wire_groups(), None, "nothing selected, no edges");
        assert_eq!(run(&mut preview, json!({"cmd": "view", "wire": false}))["ok"], true);
        assert_eq!(run(&mut preview, json!({"cmd": "frobnicate"}))["ok"], false);
    }

    #[test]
    fn the_cut_tool_chooses_triangles_of_the_selected_item_and_cuts_them_in_one_step_to_undo() {
        let mut model = render::Model::from_meshes(vec![(flat(6, 10.0, "Belt"), None), (flat(6, 1.0, "Pants"), None)]);
        model.merge_underlay(render::Model::from_meshes(vec![(flat(30, 0.0, "Body"), None)]));
        let scene = std::sync::Arc::new(crate::gpu::Scene::from_model_clearance(&model, &[0, 1], &[]));
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        preview.items = vec![Piece::file(Item::from("meshes/belt.nif")), Piece::file(Item::from("meshes/pants.nif"))];
        preview.loaded = Some(Ok(Loaded {
            items: vec!["meshes/belt.nif".into(), "meshes/pants.nif".into()],
            covers: vec![0, 0],
            defaults: vec![],
            meshes: 3, scaled: false,
            pose: None,
            textures: vec![],
            warnings: vec![],
            scene: Some(scene.clone()),
        }));
        // The belt is a piece of a merged group; the pants are an existing armour on their own.
        let origin = |id: u32| Origin { editor_id: "Fixture".into(), plugin: "Fixture.esp".into(), defined_in: "Fixture.esp".into(), form_id: id, stats: armour::ArmourStats::default(), survival: false, weapon: None, left_hand: false, recipe: None, tempering: None };
        for (item, id) in preview.items.iter_mut().zip([0x801, 0x802]) {
            for i in item.female.iter_mut().chain(item.male.iter_mut()) {
                i.origin = Some(origin(id));
            }
        }
        let piece = |id: u32, merged: bool| crate::groups::Group {
            object_id: 0x800,
            editor_id: "Arc".into(),
            name: "Arc".into(),
            pieces: vec![crate::groups::Piece { plugin: "Fixture.esp".into(), id, name: "p".into(), slots: 0, value: 0, weight: 0.0, rating: 0.0 }],
            value: None,
            weight: None,
            rating: None,
            enchantment: None,
            recipe: None,
            tempering: None,
            slots: None,
            merged,
            package: "One".into(),
        };
        use serde_json::json;
        let paths = fixture_install("remote-cut");
        let run = |p: &mut Preview, request: serde_json::Value| -> serde_json::Value {
            let cmd = request["cmd"].as_str().unwrap().to_string();
            match p.remote(&cmd, &request, &paths) {
                Ok(v) => v,
                Err(e) => json!({ "ok": false, "error": e }),
            }
        };
        let live = |part: usize| scene.live_indices(part).len() / 3;
        let (belt, pants) = (live(0), live(1));
        assert_eq!(run(&mut preview, json!({"cmd": "cut", "select": "all"}))["ok"], false, "not the tool yet");
        // Not in any group: nothing can be cut. A group of the old kind (not merged) does not count either.
        preview.selected = Some("meshes/belt.nif".into());
        assert_eq!(run(&mut preview, json!({"cmd": "tool", "name": "cut"}))["tool"], "cut");
        preview.sync_sculpt(&scene);
        preview.cut_view = Some((egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0)), 1.0));
        assert_eq!(run(&mut preview, json!({"cmd": "cut", "select": "all"}))["ok"], false);
        preview.groups = vec![piece(0x801, false)];
        assert_eq!(run(&mut preview, json!({"cmd": "cut", "select": "all"}))["ok"], false);
        // The pants' own group is not the belt's.
        preview.groups = vec![piece(0x802, true)];
        assert_eq!(run(&mut preview, json!({"cmd": "cut", "select": "all"}))["ok"], false);
        preview.groups = vec![piece(0x801, true)];
        preview.selected = Some("meshes/pants.nif".into());
        assert_eq!(run(&mut preview, json!({"cmd": "cut", "select": "all"}))["ok"], false, "the selected item is the one that must be in a group");
        preview.selected = Some("meshes/belt.nif".into());
        // All of the item, and only the item.
        let r = run(&mut preview, json!({"cmd": "cut", "select": "all"}));
        assert_eq!(r["selected"], belt, "{r}");
        assert_eq!(run(&mut preview, json!({"cmd": "cut", "select": "none"}))["selected"], 0);
        // A box over the whole picture, through the item.
        let r = run(&mut preview, json!({"cmd": "cut", "x0": 0.0, "y0": 0.0, "x1": 1.0, "y1": 1.0, "front": false}));
        assert_eq!(r["selected"], belt, "{r}");
        assert_eq!(run(&mut preview, json!({"cmd": "cut", "select": "invert"}))["selected"], 0, "inverting all leaves none");
        run(&mut preview, json!({"cmd": "cut", "select": "all"}));
        // Cutting takes them out of the picture and the picking, and is one step to undo.
        let r = run(&mut preview, json!({"cmd": "cut", "delete": true}));
        assert_eq!(r["cut"], belt, "{r}");
        assert_eq!((live(0), live(1)), (0, pants), "only the selected item is cut");
        assert_eq!(preview.describe()["cut"]["removed"], belt);
        assert_eq!(preview.describe()["cut"]["selected"], 0);
        assert!(preview.edited_items().get("meshes/belt.nif").is_some_and(|&n| n == belt), "the list marks it as edited");
        preview.sculpt.undo(&scene);
        assert_eq!(live(0), belt, "one undo brings them all back");
        // Leaving the tool drops what was chosen.
        run(&mut preview, json!({"cmd": "cut", "select": "all"}));
        run(&mut preview, json!({"cmd": "tool", "name": "orbit"}));
        assert!(!preview.cut_tool && preview.cut_sel.is_empty());
    }

    #[test]
    fn the_move_tool_moves_the_selected_item_as_a_whole_in_one_step_to_undo() {
        let mut model = render::Model::from_meshes(vec![(flat(6, 10.0, "Belt"), None), (flat(6, 1.0, "Pants"), None)]);
        model.merge_underlay(render::Model::from_meshes(vec![(flat(30, 0.0, "Body"), None)]));
        let scene = std::sync::Arc::new(crate::gpu::Scene::from_model_clearance(&model, &[0, 1], &[]));
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        preview.items = vec![Piece::file(Item::from("meshes/belt.nif")), Piece::file(Item::from("meshes/pants.nif"))];
        preview.loaded = Some(Ok(Loaded {
            items: vec!["meshes/belt.nif".into(), "meshes/pants.nif".into()],
            covers: vec![0, 0],
            defaults: vec![],
            meshes: 3, scaled: false,
            pose: None,
            textures: vec![],
            warnings: vec![],
            scene: Some(scene.clone()),
        }));
        use serde_json::json;
        let paths = fixture_install("remote-move");
        let run = |p: &mut Preview, request: serde_json::Value| -> serde_json::Value {
            let cmd = request["cmd"].as_str().unwrap().to_string();
            match p.remote(&cmd, &request, &paths) {
                Ok(v) => v,
                Err(e) => json!({ "ok": false, "error": e }),
            }
        };
        let z = |scene: &crate::gpu::Scene, part: usize| scene.positions(part)[10][2];
        // Nothing selected: nothing to move.
        assert_eq!(run(&mut preview, json!({"cmd": "move", "dz": 1.0}))["ok"], false);
        preview.selected = Some("meshes/belt.nif".into());
        assert_eq!(run(&mut preview, json!({"cmd": "tool", "name": "move"}))["tool"], "move");
        assert_eq!(preview.describe()["tool"], "move");
        let (x0, y0) = (scene.positions(0)[10][0], scene.positions(0)[10][1]);
        let r = run(&mut preview, json!({"cmd": "move", "dx": 2.0, "dz": 3.0}));
        assert_eq!(r["ok"], true, "{r}");
        assert!((z(&scene, 0) - 13.0).abs() < 1e-5 && (scene.positions(0)[10][0] - x0 - 2.0).abs() < 1e-5, "the belt moved by (2, 0, 3)");
        assert!((scene.positions(0)[10][1] - y0).abs() < 1e-5);
        assert!((z(&scene, 1) - 1.0).abs() < 1e-6, "only the selected item moves");
        assert!(preview.sculpt.can_undo() && !preview.sculpt.has_preview(), "kept, as one step");
        assert_eq!(run(&mut preview, json!({"cmd": "move", "dz": 1.0}))["ok"], true);
        assert!((z(&scene, 0) - 14.0).abs() < 1e-5, "moves add up");
        preview.sculpt.undo(&scene);
        assert!((z(&scene, 0) - 13.0).abs() < 1e-5, "one move is one undo");
        // Another tool ends the Move tool.
        run(&mut preview, json!({"cmd": "tool", "name": "orbit"}));
        assert!(!preview.move_tool);

        // The arrows: Z points up the picture from the item's middle; grabbing near it finds it, far away finds nothing.
        preview.camera.azimuth = 0.0;
        preview.camera.elevation = 0.0;
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 300.0));
        let size = [400.0, 300.0];
        let parts = preview.move_parts(&scene);
        let origin = preview.gizmo_origin(&scene, &parts).unwrap();
        let (o, arrows) = preview.gizmo_screen(&scene, rect, 1.0, size, origin);
        let (up, per_unit) = arrows[2].expect("z is across the picture from the side");
        assert!(up.y < -0.99 && per_unit > 0.0, "z goes up the screen: {up:?}");
        assert_eq!(preview.gizmo_handle_at(&scene, rect, 1.0, size, o + up * 50.0), Some(2));
        assert_eq!(preview.gizmo_handle_at(&scene, rect, 1.0, size, o + up * 50.0 + egui::vec2(40.0, 0.0)), None);
        assert!(arrows[1].is_none(), "y points at the camera: no arrow to grab");
    }

    #[test]
    fn install_makes_a_mod_of_the_saved_edits_that_points_the_armour_at_them_and_uninstall_removes_it() {
        use serde_json::json;
        let paths = fixture_install("install-cmd");
        let dir = crate::edits::dir(&paths.data_dir);
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        let quad = paths.data_dir.join("meshes/fixture/quad.nif");
        let original = std::fs::read(&quad).unwrap();
        let shape = skyplug_core::nif::parse(&original).unwrap().meshes[0].name.clone();
        crate::edits::write(&dir, "meshes/fixture/quad.nif", &json!({ "format": "arcanaeum-edits", "version": 1, "garments": [{ "model": "meshes/fixture/quad.nif", "shape": shape, "vertices": 4, "offsets": [[0, 0.0, 0.0, 3.0]] }] })).unwrap();
        let new_mesh = paths.data_dir.join("meshes/arcanaeum/fixture/quad.nif");
        let archive = paths.data_dir.join(crate::gameapply::ARCHIVE);
        let in_archive = |path: &str| skyplug_core::bsa::Archive::open(&archive).unwrap().read_path(path).unwrap();
        let plugin = paths.data_dir.join(crate::gameapply::PLUGIN);
        // Asking changes nothing.
        let r = preview.remote("install", &json!({"cmd": "install"}), &paths).unwrap();
        let addons = r["addons"].as_u64().unwrap();
        assert!(addons >= 1, "{r}");
        assert_eq!(r["files"][0]["path"], "meshes/arcanaeum/fixture/quad.nif");
        assert!(!archive.exists() && !plugin.exists());
        // Confirming makes the mod: the archive with the new mesh, the plugin, and the plugin switched on last.
        let r = preview.remote("install", &json!({"cmd": "install", "confirm": true}), &paths).unwrap();
        assert_eq!(r["wrote"], 2, "{r}");
        assert!(archive.is_file() && plugin.is_file() && !new_mesh.exists(), "the mesh is in the archive, not loose");
        assert_eq!(std::fs::read(&quad).unwrap(), original, "the game's own mesh is not touched");
        let moved = skyplug_core::nif::parse(&in_archive("meshes/arcanaeum/fixture/quad.nif").expect("the mesh is in the archive")).unwrap().meshes[0].positions[0];
        let was = skyplug_core::nif::parse(&original).unwrap().meshes[0].positions[0];
        assert!((moved[2] - was[2] - 3.0).abs() < 1e-4, "the edited copy has the point moved: {moved:?} from {was:?}");
        let order = std::fs::read_to_string(&paths.plugins_txt).unwrap();
        assert_eq!(order.lines().last(), Some("*Arcanaeum Edits.esp"), "{order}");
        // The game's armours, with the plugin on, now use the edited mesh.
        let catalog = ArmourCatalog::for_game(&paths).unwrap();
        let models: Vec<String> = catalog.armours_in("Fixture.esp", None).unwrap().iter().flat_map(|a| a.female.models.clone()).collect();
        assert!(models.contains(&"meshes/arcanaeum/fixture/quad.nif".to_string()), "{models:?}");
        // The editor does not see the mod: it works from the game's own meshes, so edits are always against those (ADR-0048).
        let editor = crate::gameapply::armour_catalog(&paths).unwrap();
        let seen: Vec<String> = editor.armours_in("Fixture.esp", None).unwrap().iter().flat_map(|a| a.female.models.clone()).collect();
        assert!(seen.contains(&"meshes/fixture/quad.nif".to_string()) && !seen.iter().any(|m| m.contains("arcanaeum")), "{seen:?}");
        // Planning again, with the plugin on, finds the same addons (it reads the others, not itself).
        let again = preview.remote("install", &json!({"cmd": "install"}), &paths).unwrap();
        assert_eq!(again["addons"].as_u64().unwrap(), addons, "{again}");
        // Switching the plugin off in Plugins.txt is all it takes to get the original back.
        skyplug_core::plugins::set_plugin_enabled(&paths.plugins_txt, crate::gameapply::PLUGIN, false).unwrap();
        let off = ArmourCatalog::for_game(&paths).unwrap();
        let models: Vec<String> = off.armours_in("Fixture.esp", None).unwrap().iter().flat_map(|a| a.female.models.clone()).collect();
        assert!(!models.iter().any(|m| m.contains("arcanaeum")), "{models:?}");
        // Removing the mod deletes the plugin and the archive.
        let r = preview.remote("uninstall", &json!({"cmd": "uninstall"}), &paths).unwrap();
        assert_eq!(r["removed"], 2);
        assert!(!archive.exists() && !plugin.exists() && !paths.data_dir.join("meshes/arcanaeum").exists());
        assert!(paths.data_dir.join("meshes").is_dir() && quad.is_file());
    }

    /// With a real install: `DATA=<Data dir> PLUGINS=<Plugins.txt>`: what Put in game would do, by the code the button runs (the same plan, the posed
    /// skeleton and all). Prints the plan; writes it into the game only with `PUT=yes`. Never run it without the user's go-ahead and a snapshot.
    #[test]
    #[ignore = "needs a real install, and writes to it with PUT=yes"]
    fn put_in_game_on_a_real_install() {
        use skyplug_core::steam::Edition;
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} must be set"));
        let data = PathBuf::from(var("DATA"));
        let game = data.parent().unwrap().to_path_buf();
        let paths = GamePaths { data_dir: data.clone(), plugins_txt: PathBuf::from(var("PLUGINS")), ccc_path: game.join("Skyrim.ccc"), saves_dir: game.join("Saves"), edition: Edition::Gog, prefix: None };
        let started = std::time::Instant::now();
        let plan = Preview::plan_install(&paths, BodySex::Female, true).expect("the plan");
        println!("planned in {:?}: {} edited mesh files, {} addons, {} groups in {} package(s)", started.elapsed(), plan.files.len(), plan.addons, plan.groups, plan.packages().len());
        for f in plan.packages() {
            println!("  package {}: {} group(s), {} merged model file(s)", f.file, f.groups, f.meshes_len());
        }
        for w in &plan.warnings {
            println!("  warning: {w}");
        }
        if std::env::var("PUT").as_deref() != Ok("yes") {
            println!("dry run: nothing written (PUT=yes writes it)");
            return;
        }
        let dir = crate::edits::dir(&data);
        let done = crate::gameapply::write(&data, &paths.plugins_txt, &dir, &plan).expect("writing");
        println!("wrote: edits plugin {:?}, archive {:?}, {} mesh(es), packages {:?}", done.plugin, done.archive, done.meshes, done.group_plugins);
    }

    #[test]
    fn the_lightest_weight_model_is_the_zero_sibling_of_a_one_model() {
        assert_eq!(weight_zero_path("meshes/armor/iron/f/Cuirass_1.nif").as_deref(), Some("meshes/armor/iron/f/Cuirass_0.nif"));
        assert_eq!(weight_zero_path("meshes/x/BELT_1.NIF").as_deref(), Some("meshes/x/BELT_0.nif"), "any case; the new suffix is written lower case");
        assert_eq!(weight_zero_path("meshes/x/ring.nif"), None, "no weights in the name: nothing to swap");
        assert_eq!(weight_zero_path("meshes/x/belt_0.nif"), None, "already the light one");
    }

    #[test]
    fn the_weight_switch_is_a_view_setting_that_reloads() {
        use serde_json::json;
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        assert_eq!(preview.describe()["weight"], 100);
        let paths = fixture_install("weight-switch");
        let r = preview.remote("view", &json!({"cmd": "view", "weight": 0}), &paths).unwrap();
        assert_eq!(r["ok"], true);
        assert_eq!(preview.describe()["weight"], 0);
        preview.remote("view", &json!({"cmd": "view", "weight": 100}), &paths).unwrap();
        assert_eq!(preview.describe()["weight"], 100);
    }

    #[test]
    fn the_fit_measures_again_from_where_an_item_is_after_it_was_scaled_while_the_fit_was_open() {
        let mut model = render::Model::from_meshes(vec![(flat(6, 10.0, "Belt"), None)]);
        model.merge_underlay(render::Model::from_meshes(vec![(flat(30, 0.0, "Body"), None)]));
        let scene = std::sync::Arc::new(crate::gpu::Scene::from_model_clearance(&model, &[0], &[]));
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        preview.items = vec![Piece::file(Item::from("meshes/belt.nif"))];
        preview.loaded = Some(Ok(Loaded { items: vec!["meshes/belt.nif".into()], covers: vec![0], defaults: vec![], meshes: 2, scaled: false, pose: None, textures: vec![], warnings: vec![], scene: Some(scene.clone()) }));
        preview.selected = Some("meshes/belt.nif".into());
        preview.wrap = true;
        preview.wrap_set = WrapSettings { offset: 0.5, rigid: 1.0, refit: 0.0, ..WrapSettings::default() };
        settle(&mut preview, &scene);
        let first = preview.wrap_cache.as_ref().unwrap().id;
        let key = |p: &Preview| p.wrap_cache.as_ref().map(|c| c.key.clone());
        let before = key(&preview).unwrap();
        // A kept change of the item (a scale, an undo) makes the next frame measure again, from where the item now is.
        preview.sculpt.set_preview(&scene, &[(0, scene.positions(0).iter().map(|p| [p[0], p[1], p[2] + 1.0]).collect())]);
        preview.sculpt.commit_preview();
        settle(&mut preview, &scene);
        assert_ne!(key(&preview).unwrap(), before, "the key changes with the edits");
        assert!(preview.wrap_cache.as_ref().unwrap().id >= first);
    }

    #[test]
    fn an_item_ticked_over_is_treated_like_the_body_so_an_item_under_it_comes_out_over_it() {
        use serde_json::json;
        // A belt at height 1, under pants at height 3, with the body at 0: the belt starts under the pants.
        let mut model = render::Model::from_meshes(vec![(flat(6, 1.0, "Belt"), None), (flat(6, 3.0, "Pants"), None)]);
        model.merge_underlay(render::Model::from_meshes(vec![(flat(30, 0.0, "Body"), None)]));
        let scene = std::sync::Arc::new(crate::gpu::Scene::from_model_clearance(&model, &[0, 1], &[]));
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        preview.items = vec![Piece::file(Item::from("meshes/belt.nif")), Piece::file(Item::from("meshes/pants.nif"))];
        preview.loaded = Some(Ok(Loaded { items: vec!["meshes/belt.nif".into(), "meshes/pants.nif".into()], covers: vec![0, 0], defaults: vec![], meshes: 3, scaled: false, pose: None, textures: vec![], warnings: vec![], scene: Some(scene.clone()) }));
        preview.selected = Some("meshes/belt.nif".into());
        preview.wrap = true;
        preview.wrap_set = WrapSettings { offset: 0.5, rigid: 1.0, refit: 1.0, body: false, stiffness: 0.0, ..WrapSettings::default() };
        let paths = fixture_install("over");
        let run = |p: &mut Preview, request: serde_json::Value| -> serde_json::Value {
            let cmd = request["cmd"].as_str().unwrap().to_string();
            match p.remote(&cmd, &request, &paths) {
                Ok(v) => v,
                Err(e) => json!({ "ok": false, "error": e }),
            }
        };
        let belt_z = |scene: &crate::gpu::Scene| scene.positions(0).iter().map(|p| p[2]).fold(f32::INFINITY, f32::min);
        // Stopping at the pants keeps the belt on the side it began (under them): it does not come out.
        run(&mut preview, json!({"cmd": "collide", "item": "pants", "on": true}));
        settle(&mut preview, &scene);
        assert!(belt_z(&scene) < 3.0, "under the pants it stays: {}", belt_z(&scene));
        // Going over them treats them as the surface: the belt ends outside them, a standoff above.
        let r = run(&mut preview, json!({"cmd": "over", "item": "pants", "on": true}));
        assert_eq!(r["ok"], true);
        assert!(!preview.collide.contains("meshes/pants.nif") && preview.over.contains("meshes/pants.nif"), "over replaces collide");
        settle(&mut preview, &scene);
        assert!(belt_z(&scene) >= 3.0 + 0.5 - 1e-3, "over the pants plus the standoff: {}", belt_z(&scene));
        assert!(belt_z(&scene) < 4.5, "and not flung away: {}", belt_z(&scene));
        assert_eq!(preview.describe()["fit"]["over"][0], "meshes/pants.nif");
        // Ticking collide again takes it out of over.
        run(&mut preview, json!({"cmd": "collide", "item": "pants", "on": true}));
        assert!(!preview.over.contains("meshes/pants.nif"));
    }

    #[test]
    fn the_scale_tool_grows_and_shrinks_the_selected_item_about_its_middle_in_one_step_to_undo() {
        use serde_json::json;
        let mut model = render::Model::from_meshes(vec![(flat(6, 10.0, "Belt"), None), (flat(6, 1.0, "Pants"), None)]);
        model.merge_underlay(render::Model::from_meshes(vec![(flat(30, 0.0, "Body"), None)]));
        let scene = std::sync::Arc::new(crate::gpu::Scene::from_model_clearance(&model, &[0, 1], &[]));
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        preview.items = vec![Piece::file(Item::from("meshes/belt.nif")), Piece::file(Item::from("meshes/pants.nif"))];
        preview.loaded = Some(Ok(Loaded {
            items: vec!["meshes/belt.nif".into(), "meshes/pants.nif".into()],
            covers: vec![0, 0],
            defaults: vec![],
            meshes: 3, scaled: false,
            pose: None,
            textures: vec![],
            warnings: vec![],
            scene: Some(scene.clone()),
        }));
        let paths = fixture_install("scale-tool");
        let run = |p: &mut Preview, request: serde_json::Value| -> serde_json::Value {
            let cmd = request["cmd"].as_str().unwrap().to_string();
            match p.remote(&cmd, &request, &paths) {
                Ok(v) => v,
                Err(e) => json!({ "ok": false, "error": e }),
            }
        };
        assert_eq!(run(&mut preview, json!({"cmd": "scale", "s": 2.0}))["ok"], false, "nothing selected");
        preview.selected = Some("meshes/belt.nif".into());
        assert_eq!(run(&mut preview, json!({"cmd": "tool", "name": "scale"}))["tool"], "scale");
        assert_eq!(preview.describe()["tool"], "scale");
        assert!(preview.scale_tool && !preview.move_tool);
        let before = scene.positions(0);
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in &before {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let middle = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
        // All three by 2: every point is twice as far from the middle of the box.
        assert_eq!(run(&mut preview, json!({"cmd": "scale", "s": 2.0}))["ok"], true);
        let after = scene.positions(0);
        for (a, b) in before.iter().zip(&after) {
            for k in 0..3 {
                assert!(((b[k] - middle[k]) - 2.0 * (a[k] - middle[k])).abs() < 1e-4, "{a:?} -> {b:?} about {middle:?}");
            }
        }
        assert!((scene.positions(1)[10][2] - 1.0).abs() < 1e-6, "only the selected item changes");
        assert!(preview.sculpt.can_undo() && !preview.sculpt.has_preview(), "kept, as one step");
        // One axis only, from where it is now: x by 0.5 leaves y and z as they were.
        let mid_now = preview.gizmo_origin(&scene, &preview.move_parts(&scene)).unwrap();
        run(&mut preview, json!({"cmd": "scale", "sx": 0.5}));
        let then = scene.positions(0);
        for (a, b) in after.iter().zip(&then) {
            assert!(((b[0] - mid_now[0]) - 0.5 * (a[0] - mid_now[0])).abs() < 1e-4);
            assert!((b[1] - a[1]).abs() < 1e-4 && (b[2] - a[2]).abs() < 1e-4);
        }
        // A factor of zero or less is refused; a scale about another point works from that point.
        assert_eq!(run(&mut preview, json!({"cmd": "scale", "s": 0.0}))["ok"], false);
        preview.sculpt.undo(&scene);
        preview.sculpt.undo(&scene);
        assert_eq!(scene.positions(0), before, "two undos put it back");
        run(&mut preview, json!({"cmd": "scale", "s": 3.0, "px": 0.0, "py": 0.0, "pz": 10.0}));
        for (a, b) in before.iter().zip(&scene.positions(0)) {
            assert!((b[0] - 3.0 * a[0]).abs() < 1e-3 && (b[1] - 3.0 * a[1]).abs() < 1e-3, "{a:?} -> {b:?}");
        }
        // The middle circle is a handle of its own in the Scale tool, and not in the Move tool.
        preview.sculpt.undo(&scene);
        preview.camera.azimuth = 0.0;
        preview.camera.elevation = 0.0;
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 300.0));
        let size = [400.0, 300.0];
        let origin = preview.gizmo_origin(&scene, &preview.move_parts(&scene)).unwrap();
        let (o, _) = preview.gizmo_screen(&scene, rect, 1.0, size, origin);
        assert_eq!(preview.gizmo_handle_at(&scene, rect, 1.0, size, o + egui::vec2(5.0, 3.0)), Some(3));
        run(&mut preview, json!({"cmd": "tool", "name": "move"}));
        assert_ne!(preview.gizmo_handle_at(&scene, rect, 1.0, size, o + egui::vec2(5.0, 3.0)), Some(3));
    }

    #[test]
    fn the_camera_readout_says_where_the_view_is_looking() {
        let mut model = render::Model::from_meshes(vec![(flat(6, 10.0, "Belt"), None)]);
        model.merge_underlay(render::Model::from_meshes(vec![(flat(30, 0.0, "Body"), None)]));
        let scene = crate::gpu::Scene::from_model_clearance(&model, &[0], &[]);
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        let (middle, _) = scene.extent();
        assert_eq!(preview.view_centre(&scene), middle, "no pan: the middle of the scene");
        // A pan moves the centre along the screen's right and up, by that much.
        preview.camera.azimuth = 90.0;
        preview.camera.elevation = 0.0;
        preview.pan = [3.0, 2.0];
        let c = preview.view_centre(&scene);
        let moved = [c[0] - middle[0], c[1] - middle[1], c[2] - middle[2]];
        assert!((moved[2] - 2.0).abs() < 1e-4, "up is up at elevation 0: {moved:?}");
        assert!(((moved[0] * moved[0] + moved[1] * moved[1]).sqrt() - 3.0).abs() < 1e-4, "right is across: {moved:?}");
    }

    #[test]
    fn cuts_are_saved_with_the_group_of_the_piece_and_seen_only_with_the_cut_tool() {
        let build = || {
            let mut model = render::Model::from_meshes(vec![(flat(6, 4.0, "Belt"), None)]);
            model.merge_underlay(render::Model::from_meshes(vec![(flat(30, 0.0, "Body"), None)]));
            std::sync::Arc::new(crate::gpu::Scene::from_model_clearance(&model, &[0], &[]))
        };
        let loaded = |scene: &std::sync::Arc<crate::gpu::Scene>| {
            Some(Ok(Loaded { items: vec!["meshes/belt.nif".into()], covers: vec![0], defaults: vec![], meshes: 2, scaled: false, pose: None, textures: vec![], warnings: vec![], scene: Some(scene.clone()) }))
        };
        let dir = std::env::temp_dir().join(format!("arcanaeum-cuts-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ctx = egui::Context::default();
        let origin = Origin { editor_id: "Fixture".into(), plugin: "Fixture.esp".into(), defined_in: "Fixture.esp".into(), form_id: 0x801, stats: armour::ArmourStats::default(), survival: false, weapon: None, left_hand: false, recipe: None, tempering: None };
        let group = crate::groups::Group {
            object_id: 0x800,
            editor_id: "ArcGroupBelt".into(),
            name: "Belt group".into(),
            pieces: vec![crate::groups::Piece { plugin: "Fixture.esp".into(), id: 0x801, name: "p".into(), slots: 0, value: 0, weight: 0.0, rating: 0.0 }],
            value: None,
            weight: None,
            rating: None,
            enchantment: None,
            recipe: None,
            tempering: None,
            slots: None,
            merged: true,
            package: "One".into(),
        };
        let start = |scene: &std::sync::Arc<crate::gpu::Scene>| {
            let mut preview = Preview::start(&ctx);
            preview.edits_dir = Some(dir.clone());
            let mut item = Item::from("meshes/belt.nif");
            item.origin = Some(origin.clone());
            preview.items = vec![Piece::file(item)];
            preview.groups = vec![group.clone()];
            preview.loaded = loaded(scene);
            preview.sync_sculpt(scene);
            preview
        };
        let scene = build();
        let all = scene.triangle_count(0);
        let mut preview = start(&scene);
        preview.sculpt.cut(&scene, 0, &[0, 1, 2]);
        preview.persist_edits(&scene);
        assert!(!crate::edits::file_for(&dir, "meshes/belt.nif").exists(), "not with the model");
        let saved = crate::edits::read_cuts(&dir, "ArcGroupBelt");
        assert_eq!((saved.len(), saved[0]["removed"].as_array().map(Vec::len)), (1, Some(3)), "with the group");
        // Loaded again: the cuts are on the mesh, drawn only when the Cut tool shows them.
        let again = build();
        let mut preview = start(&again);
        assert_eq!(again.removed(0), [0, 1, 2]);
        assert_eq!(again.live_indices(0).len() / 3, all, "the model is whole for every other tool");
        again.set_cuts_shown(true);
        assert_eq!(again.live_indices(0).len() / 3, all - 3, "and cut for the Cut tool");
        // The same model with no group (the armour is not a piece of one) has no cuts.
        let alone = build();
        let mut other = Preview::start(&ctx);
        other.edits_dir = Some(dir.clone());
        other.items = vec![Piece::file(Item::from("meshes/belt.nif"))];
        other.loaded = loaded(&alone);
        other.sync_sculpt(&alone);
        assert!(alone.removed(0).is_empty(), "the model on its own is whole");
        // Reset takes the cuts away, from the file too.
        preview.reset_edits(Some("meshes/belt.nif"));
        preview.persist_edits(&again);
        assert!(!crate::edits::cuts_file(&dir, "ArcGroupBelt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edits_are_saved_as_they_are_made_and_come_back_when_the_models_load_again() {
        let build = || {
            let mut model = render::Model::from_meshes(vec![(flat(6, 4.0, "Belt"), None)]);
            model.merge_underlay(render::Model::from_meshes(vec![(flat(30, 0.0, "Body"), None)]));
            std::sync::Arc::new(crate::gpu::Scene::from_model_clearance(&model, &[0], &[]))
        };
        let loaded = |scene: &std::sync::Arc<crate::gpu::Scene>| {
            Some(Ok(Loaded { items: vec!["meshes/belt.nif".into()], covers: vec![0], defaults: vec![], meshes: 2, scaled: false, pose: None, textures: vec![], warnings: vec![], scene: Some(scene.clone()) }))
        };
        let dir = std::env::temp_dir().join(format!("arcanaeum-persist-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        preview.edits_dir = Some(dir.clone());
        preview.items = vec![Piece::file(Item::from("meshes/belt.nif"))];

        // The models are loaded, and an edit is made (here by an applied wrap).
        let scene = build();
        let original = scene.positions(0);
        preview.loaded = loaded(&scene);
        preview.sync_sculpt(&scene);
        let lowered: Vec<[f32; 3]> = original.iter().map(|p| [p[0], p[1], p[2] - 3.0]).collect();
        preview.sculpt.set_preview(&scene, &[(0, lowered.clone())]);
        preview.persist_edits(&scene);
        assert!(!crate::edits::file_for(&dir, "meshes/belt.nif").exists(), "a preview is not saved");
        preview.sculpt.commit_preview();
        preview.persist_edits(&scene);
        assert!(crate::edits::file_for(&dir, "meshes/belt.nif").exists(), "a kept edit is saved at once");

        // Exit, come back: the models are loaded again into a fresh scene and a fresh preview.
        let again = build();
        assert_eq!(again.positions(0), original);
        let mut preview = Preview::start(&ctx);
        preview.edits_dir = Some(dir.clone());
        preview.items = vec![Piece::file(Item::from("meshes/belt.nif"))];
        preview.loaded = loaded(&again);
        preview.sync_sculpt(&again);
        assert_eq!(again.positions(0), lowered, "the edits are on the mesh again");
        assert!(preview.edited_items().get("meshes/belt.nif").copied().unwrap_or(0) > 0, "and it shows as edited");

        // Only Reset goes back to the game's version, and it takes the saved edits away.
        preview.reset_edits(Some("meshes/belt.nif"));
        preview.persist_edits(&again);
        assert_eq!(again.positions(0), original);
        assert!(!crate::edits::file_for(&dir, "meshes/belt.nif").exists(), "reset removes the saved file");
        let fresh = build();
        let mut preview = Preview::start(&ctx);
        preview.edits_dir = Some(dir.clone());
        preview.items = vec![Piece::file(Item::from("meshes/belt.nif"))];
        preview.loaded = loaded(&fresh);
        preview.sync_sculpt(&fresh);
        assert_eq!(fresh.positions(0), original, "after a reset it loads as the game's mesh");

        // Edits that no longer fit the mesh are left alone, not applied and not deleted.
        let path = crate::edits::file_for(&dir, "meshes/belt.nif");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"{"format":"arcanaeum-edits","garments":[{"model":"meshes/belt.nif","shape":"Belt","vertices":3,"offsets":[[0,1,1,1]]}]}"#).unwrap();
        let odd = build();
        let mut preview = Preview::start(&ctx);
        preview.edits_dir = Some(dir.clone());
        preview.items = vec![Piece::file(Item::from("meshes/belt.nif"))];
        preview.loaded = loaded(&odd);
        preview.sync_sculpt(&odd);
        assert_eq!(odd.positions(0), original, "not applied");
        assert!(preview.notices.iter().any(|n| n.starts_with("Saved edits that no longer fit")));
        preview.sculpt.set_preview(&odd, &[(0, lowered)]);
        preview.sculpt.commit_preview();
        preview.persist_edits(&odd);
        assert!(std::fs::read_to_string(&path).unwrap().contains("\"vertices\":3"), "the file that did not fit is not overwritten");
        let _ = std::fs::remove_dir_all(&dir);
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
        let request = Request { items: vec![Item::from("meshes/fixture/quad.nif")], body: false, pose: false, sex: BodySex::Female, weight_zero: false, head: None, show_head: false, show_paint: false, scales: Vec::new() };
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
            covers: vec![0; 3],
            defaults: Vec::new(),
            meshes: 3, scaled: false,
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

        // The two side panels have their sizes after the first frame.
        frame(&mut preview, Vec::new());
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
            enchantment: Some(Enchantment { name: "Fortify Sneak".into(), effects: vec![EnchantEffect { name: "Fortify Sneak".into(), effect: armour::FormKey { plugin: "Skyrim.esm".into(), id: 1 }, magnitude: 15.0, area: 0, duration: 30 }] }),
        };
        let origin = Origin { editor_id: "ArmorIronCuirass".into(), plugin: "Skyrim.esm".into(), defined_in: "Skyrim.esm".into(), form_id: 0x12E49, stats, survival: false, weapon: None, left_hand: false, recipe: None, tempering: None };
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
                recipe: None,
                tempering: None,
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
            recipe: None,
            tempering: None,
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
    fn a_weapon_added_is_seen_and_the_others_kept_in_its_place_are_hidden() {
        let ctx = egui::Context::default();
        let mut preview = Preview::start(&ctx);
        let of = |file: &str, kind| {
            let mut i = Item { path: file.into(), ..dagger() };
            i.origin.as_mut().unwrap().weapon.as_mut().unwrap().kind = Some(kind);
            Piece::file(i)
        };
        use armour::WeaponKind::{Bow, Crossbow, OneHandDagger};
        preview.items = vec![of("bow.nif", Bow), of("dagger.nif", OneHandDagger), Piece::file("cuirass.nif".into())];
        let crossbow = [of("crossbow.nif", Crossbow)];
        preview.hidden.insert("crossbow.nif".into());
        preview.show_weapon(&crossbow);
        assert_eq!(preview.hidden.iter().collect::<Vec<_>>(), ["bow.nif"], "a crossbow goes where a bow does; the dagger is elsewhere");
    }

    #[test]
    fn the_weapons_of_a_plugin_are_listed_and_picked_ones_go_in_the_list() {
        let paths = fixture_install("preview_weapons");
        // A plugin with a bow, and a trap's weapon that has no model.
        let sub = |kind: &[u8; 4], data: &[u8]| [&kind[..], &(data.len() as u16).to_le_bytes(), data].concat();
        let record = |kind: &[u8; 4], form: u32, data: &[u8]| [&kind[..], &(data.len() as u32).to_le_bytes(), &[0; 4], &form.to_le_bytes(), &[0, 0, 0, 0, 44, 0, 0, 0], data].concat();
        let kind = |k: u8| sub(b"DNAM", &[&[k][..], &[0; 99]].concat());
        let bow = [sub(b"EDID", b"FixtureBow\0"), sub(b"FULL", b"Fixture Bow\0"), sub(b"MODL", b"fixture\\quad.nif\0"), sub(b"DATA", &[10, 0, 0, 0, 0, 0, 0, 0, 14, 0]), kind(7)].concat();
        let trap = [sub(b"EDID", b"FixtureTrap\0"), kind(0)].concat();
        let weapons = [record(b"WEAP", 0x801, &bow), record(b"WEAP", 0x802, &trap)].concat();
        let group = [&b"GRUP"[..], &(24 + weapons.len() as u32).to_le_bytes(), b"WEAP", &[0; 4], &[0, 0, 0, 0, 44, 0, 0, 0], &weapons].concat();
        let head = record(b"TES4", 0, &sub(b"HEDR", &[0, 0, 0xDA, 0x3F, 3, 0, 0, 0, 0, 8, 0, 0]));
        std::fs::write(paths.data_dir.join("Arms.esp"), [head, group].concat()).unwrap();
        std::fs::write(&paths.plugins_txt, "*Fixture.esp\n*Arms.esp\n").unwrap();

        let (jobs, replies) = start(10_000);
        jobs.send(Job::Plugins { what: Pick::Weapons, paths: Box::new(paths.clone()), fresh: false }).unwrap();
        let Reply::Plugins { what: Pick::Weapons, result: Ok((plugins, _)) } = next(&replies) else { panic!() };
        assert_eq!(plugins, [("Arms.esp".to_string(), 2)]);
        jobs.send(Job::Armours { what: Pick::Weapons, plugin: "Arms.esp".into(), sex: BodySex::Female }).unwrap();
        let Reply::Armours { what: Pick::Weapons, result: Ok(rows), .. } = next(&replies) else { panic!() };
        assert_eq!((rows[0].label.as_str(), rows[0].slots.as_str()), ("Fixture Bow", "Bow, 14 damage"));
        assert!(rows[1].models(BodySex::Female).is_empty(), "nothing to add");
        let worn = worn_of(&[rows[0].piece()]);
        assert_eq!(worn[0].key, FormKey { plugin: "arms.esp".into(), id: 0x801 }, "it is saved with a character's look by its record");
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
            let request = Request { items: vec![Item::from("meshes/fixture/quad.nif")], body: false, pose: true, sex, weight_zero: false, head: None, show_head: false, show_paint: false, scales: Vec::new() };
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
