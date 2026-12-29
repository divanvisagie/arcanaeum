//! The look editor in the preview's Character tab (ADR-0060): the head parts, colours, sliders and presets of a plugin's character, and
//! what RaceMenu can change besides: its own sliders, make-up, complexion and the size of parts of the body (ADR-0064). It holds and shows
//! them; the preview draws them, and saving keeps them in a file beside the edited meshes. It never writes to a plugin.

use crate::dropdown::{Dropdown, Row};
use std::collections::BTreeMap;
use std::path::Path;

use skyplug_core::armour::{BodySex, FaceChoices, FaceMask, FormKey};
use skyplug_core::face::{Face, SLIDER_SHAPES, UNSET};
use skyplug_core::hair::{HairCatalog, PartKind};
use skyplug_core::outfit::WornItem;
use skyplug_core::paint::{Area, Overlay, TintLayer, TintMask};
use skyplug_core::racemenu::{self, Category, Slider};

const FORMAT: &str = "arcanaeum-look";
/// The parts that can be chosen, with what they are called.
const KINDS: [(PartKind, &str); 5] =
    [(PartKind::Hair, "Hair"), (PartKind::Eyes, "Eyes"), (PartKind::Eyebrows, "Brows"), (PartKind::FacialHair, "Beard"), (PartKind::Scar, "Scar")];
/// The presets that do something, and the shape they pick from (`face::PRESET_SHAPES`).
const PRESETS: [(usize, &str); 3] = [(0, "Nose"), (2, "Eyes"), (3, "Mouth")];
/// The parts of the body RaceMenu can make larger or smaller, with their bones and the least and most it allows. A pair is one control.
const SCALES: [(&str, &[&str], f32, f32); 6] = [
    ("Head Size", &["NPC Head [Head]"], 0.1, 3.0),
    ("Breasts", &["NPC L Breast", "NPC R Breast"], 0.1, 3.0),
    ("Breast Curve", &["NPC L Breast01", "NPC R Breast01"], 0.1, 3.0),
    ("Glutes", &["NPC L Butt", "NPC R Butt"], 0.1, 3.0),
    ("Biceps", &["NPC L UpperarmTwist1 [LUt1]", "NPC R UpperarmTwist1 [RUt1]"], 0.1, 2.0),
    ("Biceps 2", &["NPC L UpperarmTwist2 [LUt2]", "NPC R UpperarmTwist2 [RUt2]"], 0.1, 2.0),
];
/// The same for what is carried.
const CARRIED: [(&str, &[&str], f32, f32); 8] = [
    ("Bow", &["WeaponBow"], 0.1, 3.0),
    ("Quiver", &["QUIVER"], 0.1, 3.0),
    ("Sword", &["WeaponSword"], 0.1, 3.0),
    ("Axe", &["WeaponAxe"], 0.1, 3.0),
    ("Mace", &["WeaponMace"], 0.1, 3.0),
    ("Weapon on the Back", &["WeaponBack"], 0.1, 3.0),
    ("Shield", &["SHIELD"], 0.1, 3.0),
    ("Weapon in Hand", &["WEAPON"], 0.1, 3.0),
];
/// The bone everything hangs under: a character's height.
const WHOLE: &str = "NPC";

/// What RaceMenu can change besides what a [`Face`] has.
#[derive(Debug, Clone, PartialEq)]
pub struct More {
    /// Next to their race; 1 is as tall.
    pub height: f32,
    /// The face's paint: make-up, warpaint, dirt, and often the skin tone itself.
    pub tints: Vec<TintLayer>,
    /// RaceMenu's own face sliders, by name; one that isn't there is 0.
    pub sliders: BTreeMap<String, f32>,
    /// The size of parts of the body, by bone; one that isn't there is 1.
    pub scales: BTreeMap<String, f32>,
    /// A hair colour of their own in place of the record.
    pub hair: Option<[u8; 3]>,
}

impl Default for More {
    fn default() -> Self {
        More { height: 1.0, tints: Vec::new(), sliders: BTreeMap::new(), scales: BTreeMap::new(), hair: None }
    }
}

/// As it is saved: without what does nothing, so that a slider moved there and back is no change, and with the skin tone's own layer in the
/// tone.
fn settled(more: &More, skin: [u8; 3], paint: &FaceChoices) -> More {
    let mut more = more.clone();
    more.tints.retain(|t| t.strength > 0.0);
    more.sliders.retain(|_, v| *v != 0.0);
    more.scales.retain(|_, v| *v != 1.0);
    for t in more.tints.iter_mut().filter(|t| paint.mask(t.index).is_some_and(|m| m.kind == Some(FaceMask::SKIN_TONE))) {
        t.colour = skin;
    }
    more
}

impl More {
    /// The bones to draw larger or smaller.
    pub fn bones(&self) -> Vec<(String, f32)> {
        std::iter::once((WHOLE.to_string(), self.height)).chain(self.scales.iter().map(|(b, v)| (b.clone(), *v))).filter(|(_, v)| *v != 1.0).collect()
    }
}

/// Everything about a character that can be adjusted.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Adjusted {
    pub face: Face,
    pub weight: f32,
    pub more: More,
    pub worn: Vec<WornItem>,
    pub overlays: Vec<Overlay>,
}

/// A head part to choose.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub kind: PartKind,
    pub key: FormKey,
    pub name: String,
    /// The plugin that adds it, as its file is spelled.
    pub plugin: String,
}

impl Part {
    /// The name with the plugin: packs name their hairs "11H" and the like.
    fn label(&self) -> String {
        format!("{}   {}", self.name, self.plugin)
    }

    /// Every word of `search` (lower case) is in the name or the plugin's.
    fn matches(&self, search: &str) -> bool {
        let text = self.label().to_lowercase();
        search.split_whitespace().all(|w| text.contains(w))
    }
}

/// What the load order has to choose from, for one sex.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choices {
    pub parts: Vec<Part>,
    pub colours: Vec<(FormKey, String, [u8; 3])>,
    /// RaceMenu's sliders for the character's race.
    pub sliders: Vec<Slider>,
    /// The race's masks and complexions, and the colours it offers for each mask, by the mask's number.
    pub paint: FaceChoices,
    pub swatches: BTreeMap<u16, Vec<[u8; 3]>>,
}

impl Choices {
    pub fn read(heads: &HairCatalog, sex: BodySex, sliders: &[Slider], paint: FaceChoices) -> Self {
        let female = sex == BodySex::Female;
        let fits = |p: &&skyplug_core::hair::Hair| !p.extra_part && (if female { p.female } else { p.male }) && KINDS.iter().any(|(k, _)| *k == p.kind);
        let parts = heads.all().iter().filter(fits).map(|p| Part { kind: p.kind, key: p.key.clone(), name: p.label().to_string(), plugin: p.defined_in.clone() }).collect();
        // The colour records are for feathers and the like too: the ones that say hair come first.
        let mut colours = heads.colours();
        colours.sort_by_key(|(_, name, _)| !name.to_lowercase().contains("hair"));
        let swatches = paint.masks.iter().map(|m| (m.index, m.colours.iter().filter_map(|k| heads.colour(k)).collect())).collect();
        Choices { parts, colours, sliders: sliders.to_vec(), paint, swatches }
    }
}

/// The parts of the editor, in the order shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    Body,
    Hair,
    Head,
    Face,
    Nose,
    Jaw,
    Eyes,
    Brows,
    Mouth,
    MakeUp,
    WarPaint,
    Marks,
    Races,
    Expression,
}

impl Group {
    const ALL: [Group; 14] = [
        Group::Body, Group::Hair, Group::Head, Group::Face, Group::Nose, Group::Jaw, Group::Eyes, Group::Brows, Group::Mouth, Group::MakeUp, Group::WarPaint, Group::Marks,
        Group::Races, Group::Expression,
    ];

    fn title(self) -> &'static str {
        match self {
            Group::Body => "Body",
            Group::Hair => "Hair",
            Group::Head => "Head and Ears",
            Group::Face => "Face",
            Group::Nose => "Nose",
            Group::Jaw => "Cheeks, Jaw and Chin",
            Group::Eyes => "Eyes",
            Group::Brows => "Brows",
            Group::Mouth => "Mouth",
            Group::MakeUp => "Make-up",
            Group::WarPaint => "Warpaint",
            Group::Marks => "Tattoos and Dirt",
            Group::Races => "Other Races' Features",
            Group::Expression => "Expression",
        }
    }

    /// The parts chosen in it.
    fn parts(self) -> &'static [PartKind] {
        match self {
            Group::Hair => &[PartKind::Hair, PartKind::FacialHair],
            Group::Head => &[PartKind::Scar],
            Group::Eyes => &[PartKind::Eyes],
            Group::Brows => &[PartKind::Eyebrows],
            _ => &[],
        }
    }

    /// Where a face slider goes: by what it moves, as RaceMenu has half of them under "Face".
    fn of(category: Category, name: &str) -> Self {
        let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
        match category {
            Category::Expression => Group::Expression,
            Category::Extra => Group::Races,
            _ if has(&["Nose", "Sellion"]) => Group::Nose,
            _ if has(&["Cheek", "Jaw", "Chin", "bite"]) => Group::Jaw,
            _ if has(&["Lip", "Mouth", "Teeth"]) => Group::Mouth,
            _ if has(&["Eye"]) => Group::Eyes,
            _ if has(&["Brow"]) => Group::Brows,
            _ if has(&["Ear", "Head", "Neck"]) => Group::Head,
            Category::Eyes => Group::Eyes,
            Category::Brow => Group::Brows,
            Category::Mouth => Group::Mouth,
            Category::Hair => Group::Hair,
            Category::Head => Group::Head,
            _ => Group::Face,
        }
    }

    fn of_mask(mask: &FaceMask) -> Option<Self> {
        match mask.kind {
            Some(FaceMask::SKIN_TONE) => None, // it is the Skin control
            Some(7) => Some(Group::WarPaint),
            Some(14) | None => Some(Group::Marks),
            _ => Some(Group::MakeUp),
        }
    }
}

/// What the game's own sliders are called, in the order of [`SLIDER_SHAPES`]. RaceMenu's have a 2 after the same name.
const GAME_SLIDERS: [&str; 18] = [
    "Nose Length", "Nose Height", "Jaw Height", "Jaw Width", "Jaw Forward", "Cheekbone Height", "Cheekbone Width", "Eye Height", "Eye Width", "Brow Height", "Brow Width", "Brow Forward",
    "Mouth Height", "Mouth Forward", "Chin Width", "Chin Length", "Chin Forward", "Eye Depth",
];

/// A slider of the face, whoever it is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    /// The game's sliders and presets, by their place in the record.
    Game(usize),
    Preset(usize),
    /// RaceMenu's, by its place in the list.
    More(usize),
}

/// What a mask is called: what it is for, or its file's name for those there are several of.
fn mask_label(mask: &FaceMask) -> String {
    let label = match mask.kind {
        Some(1) => "Lips",
        Some(2) => "Cheeks",
        Some(3) => "Eyeliner",
        Some(4) => "Upper Eyelids",
        Some(5) => "Under the Eyes",
        Some(8) => "Laugh Lines",
        Some(9) => "Lower Cheeks",
        Some(10) => "Nose",
        Some(11) => "Chin",
        Some(12) => "Neck",
        Some(13) => "Forehead",
        _ => {
            let file = mask.path.rsplit(['\\', '/']).next().unwrap_or_default();
            return file_words(file.rsplit_once('.').map_or(file, |(stem, _)| stem));
        }
    };
    label.to_string()
}

/// A complexion's or a mask's file or record name without what they all start with: "SkinHeadFemaleBretonComplexion_Rough01" as "Breton
/// Complexion Rough01".
fn file_words(name: &str) -> String {
    let short = ["SkinHeadFemale", "SkinHeadMale", "FemaleHead", "MaleHead", "Female", "Male"].iter().find_map(|p| name.strip_prefix(p)).unwrap_or(name);
    let text = words(&short.replace("WarPaint", "Warpaint").replace('_', " "));
    if text.trim().is_empty() { name.to_string() } else { text.split_whitespace().collect::<Vec<_>>().join(" ") }
}

/// What the worker found out about the character, for the editor.
#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    pub now: Adjusted,
    pub choices: Choices,
}

/// What the user asked for in a frame.
#[derive(Debug, Default, PartialEq)]
pub struct Asked {
    /// The shapes or colours are others: draw them.
    pub shapes: bool,
    /// Other head parts: their models have to be found first.
    pub parts: bool,
    pub weight: bool,
    /// Bones have another size.
    pub scales: bool,
    pub save: bool,
    /// Go back to what is saved, or to what the plugin says.
    pub revert: bool,
    pub reset: bool,
}

pub struct LookEditor {
    pub key: FormKey,
    pub name: String,
    before: Adjusted,
    pub face: Face,
    pub weight: f32,
    pub more: More,
    choices: Choices,
    /// What the sliders are searched for.
    search: String,
    /// Left and right have a control each.
    sides: bool,
    outcome: Option<Result<String, String>>,
}

impl LookEditor {
    pub fn new(key: FormKey, name: String, opened: Opened) -> Self {
        let Opened { now, choices } = opened;
        let more = now.more.clone();
        let before = Adjusted { more: settled(&more, now.face.skin_tone, &choices.paint), ..now };
        LookEditor { key, name, face: before.face.clone(), weight: before.weight, more, before, choices, search: String::new(), sides: false, outcome: None }
    }

    fn now(&self, worn: Vec<WornItem>, overlays: &[Overlay]) -> Adjusted {
        Adjusted { face: self.face.clone(), weight: self.weight, more: settled(&self.more, self.face.skin_tone, &self.choices.paint), worn, overlays: overlays.to_vec() }
    }

    pub fn is_changed(&self, worn: Vec<WornItem>, overlays: &[Overlay]) -> bool {
        self.now(worn, overlays) != self.before
    }

    /// Write the adjustments to `file`.
    pub fn save(&mut self, file: &Path, worn: Vec<WornItem>, overlays: &[Overlay]) -> Result<(), String> {
        let now = self.now(worn, overlays);
        let text = serde_json::to_string_pretty(&to_json(&self.key, &self.name, &now)).unwrap_or_default();
        let result = std::fs::create_dir_all(file.parent().unwrap_or(file)).and_then(|()| std::fs::write(file, text)).map_err(|e| format!("{}: {e}", file.display()));
        if result.is_ok() {
            self.before = now;
        }
        self.outcome = Some(result.clone().map(|()| "Saved. Arcanaeum shows them like this from now on; the game doesn't have it yet.".to_string()));
        result
    }

    /// The colour of a hair colour record.
    pub fn colour(&self, key: &FormKey) -> Option<[u8; 3]> {
        self.choices.colours.iter().find(|(k, ..)| k == key).map(|(.., c)| *c)
    }

    /// The colour the hair is drawn in.
    pub fn hair(&self) -> Option<[u8; 3]> {
        self.more.hair.or_else(|| self.colour(self.face.hair_colour.as_ref()?))
    }

    /// RaceMenu's shapes the face is pulled into.
    pub fn extra_shapes(&self) -> Vec<(String, f32)> {
        racemenu::shapes(&self.choices.sliders, &self.more.sliders)
    }

    /// The face's paint, ready to mix.
    pub fn make_up(&self) -> Vec<TintMask> {
        self.choices.paint.make_up(&self.more.tints).0
    }

    fn part(&self, kind: PartKind) -> Option<&Part> {
        self.choices.parts.iter().find(|p| p.kind == kind && self.face.parts.contains(&p.key))
    }

    /// Put a part in place of the one of its kind, or take that one away.
    fn set_part(&mut self, kind: PartKind, part: Option<FormKey>) {
        let choices = &self.choices.parts;
        self.face.parts.retain(|p| !choices.iter().any(|c| c.kind == kind && c.key == *p));
        self.face.parts.extend(part);
    }

    pub fn describe(&self, worn: Vec<WornItem>, overlays: &[Overlay]) -> serde_json::Value {
        let parts: serde_json::Map<_, _> = KINDS.iter().filter_map(|(k, name)| Some((name.to_lowercase(), self.part(*k)?.name.clone().into()))).collect();
        serde_json::json!({
            "plugin": self.key.plugin, "id": format!("{:06X}", self.key.id), "name": self.name, "race": self.face.race, "weight": self.weight,
            "parts": parts, "sliders": self.face.sliders.iter().zip(SLIDER_SHAPES).map(|(v, (up, _))| (up.to_string(), serde_json::json!(v))).collect::<serde_json::Map<_, _>>(),
            "presets": self.face.presets, "skin": hex(self.face.skin_tone), "height": self.more.height, "more_sliders": self.more.sliders, "scales": self.more.scales,
            "complexion": self.face.skin_texture.as_ref().and_then(|k| self.choices.paint.complexions.iter().find(|(c, _)| c == k)).map(|(_, n)| n),
            "hair_color": self.hair().map(hex),
            "tints": self.more.tints.iter().map(|t| serde_json::json!({ "index": t.index, "name": self.choices.paint.mask(t.index).map(mask_label), "color": hex(t.colour), "strength": t.strength })).collect::<Vec<_>>(),
            "changed": self.is_changed(worn, overlays), "saved": self.outcome.as_ref().map(|o| o.is_ok()),
        })
    }

    /// Change something as the control socket asks: `slider=NAME value=`, `preset=nose|eyes|mouth value=`, `part=hair|… name=TEXT`,
    /// `hair_color=TEXT` or `=RRGGBB`, `skin=RRGGBB`, `weight=`, `height=`, `complexion=TEXT` (empty for the race's own), `scale=NAME value=`,
    /// `tint=NAME|NUMBER` with `color=RRGGBB` and `strength=`. A slider is one of the game's or RaceMenu's, by name or label; `find=TEXT` in
    /// place of all this lists the sliders, scales and tints that match, and `search=TEXT` puts it in the window's search box.
    pub fn remote(&mut self, args: &serde_json::Value) -> Result<Asked, String> {
        let text = |k: &str| args[k].as_str();
        let num = |k: &str| args[k].as_f64().or_else(|| args[k].as_str()?.parse().ok());
        let mut asked = Asked::default();
        if let Some(name) = text("slider") {
            let value = num("value").ok_or("slider needs value=")? as f32;
            let game = SLIDER_SHAPES.iter().zip(GAME_SLIDERS).position(|((a, b), l)| [a, b, l].iter().any(|n| n.eq_ignore_ascii_case(name)));
            let of_more = |s: &Slider| s.name.eq_ignore_ascii_case(name) || s.label.eq_ignore_ascii_case(name);
            if let Some(i) = game {
                let v = value.clamp(-1.0, 1.0);
                *self.face.sliders.get_mut(i).ok_or("this character has no sliders")? = if SLIDER_SHAPES[i].1.eq_ignore_ascii_case(name) { -v } else { v };
            } else {
                let i = self.choices.sliders.iter().position(of_more).ok_or_else(|| format!("no slider {name:?}"))?;
                self.set(Control::More(i), value);
            }
            asked.shapes = true;
        }
        if let Some(name) = text("preset") {
            let (i, _) = PRESETS.iter().find(|(_, n)| n.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no preset {name:?}"))?;
            *self.face.presets.get_mut(*i).ok_or("this character has no presets")? = num("value").ok_or("preset needs value=")? as i32;
            asked.shapes = true;
        }
        if let Some(name) = text("part") {
            let (kind, _) = KINDS.iter().find(|(_, n)| n.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no part {name:?}"))?;
            let want = text("name").ok_or("part needs name=")?.to_lowercase();
            let of_kind = || self.choices.parts.iter().filter(|p| p.kind == *kind);
            let found = of_kind().find(|p| p.name.to_lowercase() == want).or_else(|| of_kind().find(|p| p.matches(&want)));
            let key = found.ok_or_else(|| format!("no {name} called {want:?}"))?.key.clone();
            self.set_part(*kind, Some(key));
            asked.parts = true;
        }
        if let Some(want) = text("hair_color") {
            if let Some(colour) = from_hex(want) {
                self.more.hair = Some(colour);
            } else {
                let found = self.choices.colours.iter().find(|(_, n, _)| n.to_lowercase().contains(&want.to_lowercase()));
                self.face.hair_colour = Some(found.ok_or_else(|| format!("no colour {want:?}"))?.0.clone());
                self.more.hair = None;
            }
            asked.shapes = true;
        }
        if let Some(hex) = text("skin") {
            self.face.skin_tone = from_hex(hex).ok_or("skin is RRGGBB")?;
            asked.shapes = true;
        }
        if let Some(want) = text("complexion") {
            let of = |(_, n): &&(FormKey, String)| n.to_lowercase().contains(&want.to_lowercase());
            let found = self.choices.paint.complexions.iter().find(of).map(|(k, _)| k.clone());
            if !want.is_empty() && found.is_none() {
                return Err(format!("no complexion {want:?}"));
            }
            self.face.skin_texture = found.filter(|_| !want.is_empty());
            asked.parts = true;
        }
        if let Some(name) = text("scale") {
            let (_, bones, least, most) = SCALES.iter().chain(&CARRIED).find(|(n, ..)| n.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no scale {name:?}"))?;
            let v = (num("value").ok_or("scale needs value=")? as f32).clamp(*least, *most);
            self.more.scales.extend(bones.iter().map(|b| (b.to_string(), v)));
            asked.scales = true;
        }
        if let Some(name) = text("tint").map(String::from).or_else(|| args["tint"].as_u64().map(|n| n.to_string())) {
            let masks = &self.choices.paint.masks;
            let found = masks.iter().find(|m| m.index.to_string() == name || mask_label(m).eq_ignore_ascii_case(&name)).ok_or_else(|| format!("no tint {name:?}"))?;
            let index = found.index;
            let (mut colour, mut strength) = self.tint(index);
            if let Some(hex) = text("color") {
                colour = from_hex(hex).ok_or("color is RRGGBB")?;
            }
            if let Some(v) = num("strength") {
                strength = v.clamp(0.0, 1.0) as f32;
            }
            self.set_tint(index, colour, strength);
            asked.shapes = true;
        }
        if let Some(search) = text("search") {
            self.search = search.to_string();
        }
        if let Some(v) = num("height") {
            self.more.height = v.clamp(0.25, 2.0) as f32;
            asked.scales = true;
        }
        if let Some(v) = num("weight") {
            self.weight = v.clamp(0.0, 100.0) as f32;
            asked.weight = true;
        }
        Ok(asked)
    }

    /// The names of the sliders, scales and tints that match `search`, with what they are set to.
    pub fn find(&self, search: &str) -> serde_json::Value {
        let sliders = self.controls().filter(|(_, c)| self.matches(&self.label(*c), search)).map(|(g, c)| serde_json::json!({ "slider": self.label(c), "group": g.title(), "value": self.get(c), "range": self.range(c) }));
        let scales = SCALES.iter().chain(&CARRIED).filter(|(n, ..)| self.matches(n, search)).map(|(n, bones, a, b)| serde_json::json!({ "scale": n, "value": self.scale(bones[0]), "range": [a, b] }));
        let tints = self.choices.paint.masks.iter().filter(|m| Group::of_mask(m).is_some() && self.matches(&mask_label(m), search));
        sliders.chain(scales).chain(tints.map(|m| serde_json::json!({ "tint": mask_label(m), "index": m.index, "strength": self.tint(m.index).1 }))).collect()
    }

    fn matches(&self, label: &str, search: &str) -> bool {
        let label = label.to_lowercase();
        search.to_lowercase().split_whitespace().all(|w| label.contains(w))
    }

    /// Every slider of the face this character can have, with where it goes: the game's, then RaceMenu's.
    fn controls(&self) -> impl Iterator<Item = (Group, Control)> + '_ {
        let presets = PRESETS.iter().filter(|(i, _)| *i < self.face.presets.len()).map(|(i, name)| (Group::of(Category::Face, name), Control::Preset(*i)));
        let game = SLIDER_SHAPES.iter().enumerate().filter(|(i, _)| self.face.sliders.get(*i).is_some_and(|v| v.abs() < UNSET)).map(|(i, (up, _))| (Group::of(Category::Face, up), Control::Game(i)));
        let more = self.choices.sliders.iter().enumerate().map(|(i, s)| (Group::of(s.category, &s.name), Control::More(i)));
        presets.chain(game).chain(more)
    }

    fn label(&self, c: Control) -> String {
        match c {
            Control::Game(i) => GAME_SLIDERS[i].to_string(),
            Control::Preset(i) => PRESETS.iter().find(|(p, _)| *p == i).map_or(String::new(), |(_, n)| format!("{} Shape", n.trim_end_matches('s'))),
            Control::More(i) => self.choices.sliders[i].label.clone(),
        }
    }

    fn range(&self, c: Control) -> (f32, f32) {
        match c {
            Control::Game(_) => (-1.0, 1.0),
            Control::Preset(_) => (0.0, 40.0),
            Control::More(i) => self.choices.sliders[i].range(),
        }
    }

    /// Whether it picks one of several shapes by number.
    fn is_preset(&self, c: Control) -> bool {
        match c {
            Control::Game(_) => false,
            Control::Preset(_) => true,
            Control::More(i) => matches!(self.choices.sliders[i].kind, racemenu::Kind::Preset { .. }),
        }
    }

    fn get(&self, c: Control) -> f32 {
        match c {
            Control::Game(i) => self.face.sliders[i],
            Control::Preset(i) => self.face.presets[i].max(0) as f32, // none is 0 or -1
            Control::More(i) => self.more.sliders.get(&self.choices.sliders[i].name).copied().unwrap_or(0.0),
        }
    }

    fn set(&mut self, c: Control, value: f32) {
        let (least, most) = self.range(c);
        let value = value.clamp(least, most);
        match c {
            Control::Game(i) => self.face.sliders[i] = value,
            Control::Preset(i) => self.face.presets[i] = value as i32,
            Control::More(i) => drop(self.more.sliders.insert(self.choices.sliders[i].name.clone(), value)),
        }
    }

    fn scale(&self, bone: &str) -> f32 {
        self.more.scales.get(bone).copied().unwrap_or(1.0)
    }

    /// A mask's colour and strength; one not used has the first colour the game offers for it, and no strength.
    fn tint(&self, index: u16) -> ([u8; 3], f32) {
        let own = self.more.tints.iter().find(|t| t.index == index).map(|t| (t.colour, t.strength));
        own.unwrap_or_else(|| (self.choices.swatches.get(&index).and_then(|c| c.first().copied()).unwrap_or([0; 3]), 0.0))
    }

    fn set_tint(&mut self, index: u16, colour: [u8; 3], strength: f32) {
        if let Some(t) = self.more.tints.iter_mut().find(|t| t.index == index) {
            (t.colour, t.strength) = (colour, strength);
            return;
        }
        // The layers are mixed in turn, in the race's order.
        let place = |i: u16| self.choices.paint.masks.iter().position(|m| m.index == i);
        let at = self.more.tints.iter().position(|t| place(t.index) > place(index)).unwrap_or(self.more.tints.len());
        self.more.tints.insert(at, TintLayer { index, colour, strength, texture: None });
    }

    /// `changed` says whether anything, clothes and paint too, differs from what is saved. `body_paint` draws the controls of that among
    /// the others.
    pub fn ui(&mut self, ui: &mut egui::Ui, changed: bool, body_paint: impl FnOnce(&mut egui::Ui)) -> Asked {
        let mut asked = Asked::default();
        ui.horizontal_wrapped(|ui| {
            asked.save = ui.add_enabled(changed, egui::Button::new("Save Adjustments")).on_hover_text("Keep this look, these clothes and this paint. They are kept by Arcanaeum, not put in the game.").clicked();
            asked.revert = ui.add_enabled(changed, egui::Button::new("Revert")).on_hover_text("Go back to what was last saved").clicked();
            asked.reset = ui.button("Reset").on_hover_text("Delete the saved adjustments and show the character as the plugin has them").clicked();
        });
        match &self.outcome {
            Some(Ok(text)) => drop(ui.add(egui::Label::new(egui::RichText::new(text).weak()).wrap())),
            Some(Err(e)) => drop(ui.add(egui::Label::new(egui::RichText::new(format!("Not saved: {e}")).color(ui.visuals().error_fg_color)).wrap())),
            None => {}
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let clear = !self.search.is_empty() && ui.button("Clear").clicked();
            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Find a slider, like \u{201c}nose width\u{201d}").desired_width(f32::INFINITY));
            if clear {
                self.search.clear();
            }
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical().id_salt("look").auto_shrink(false).show(ui, |ui| self.groups_ui(ui, &mut asked, body_paint));
        asked
    }

    fn groups_ui(&mut self, ui: &mut egui::Ui, asked: &mut Asked, body_paint: impl FnOnce(&mut egui::Ui)) {
        ui.spacing_mut().slider_width = 150.0;
        let search = self.search.trim().to_string();
        let mut body_paint = Some(body_paint).filter(|_| search.is_empty());
        for group in Group::ALL {
            if let Some(paint) = body_paint.take_if(|_| group == Group::Races) {
                egui::CollapsingHeader::new("Body Paint").id_salt("look-body-paint").show(ui, paint);
            }
            let sliders: Vec<Control> = self.controls().filter(|(g, c)| *g == group && self.matches(&self.label(*c), &search)).map(|(_, c)| c).collect();
            let masks: Vec<(u16, String)> = self.choices.paint.masks.iter().filter(|m| Group::of_mask(m) == Some(group)).map(|m| (m.index, mask_label(m))).filter(|(_, l)| self.matches(l, &search)).collect();
            if !search.is_empty() {
                let scales = if group == Group::Body { SCALES.iter().chain(&CARRIED).filter(|(n, ..)| self.matches(n, &search)).collect() } else { Vec::new() };
                if sliders.is_empty() && masks.is_empty() && scales.is_empty() {
                    continue;
                }
                ui.strong(group.title());
                Self::grid(ui, group, |ui| {
                    scales.iter().for_each(|s| asked.scales |= self.scale_ui(ui, s));
                    sliders.iter().for_each(|c| asked.shapes |= self.control_ui(ui, *c));
                    masks.iter().for_each(|(i, label)| asked.shapes |= self.tint_ui(ui, *i, label));
                });
                ui.add_space(6.0);
                continue;
            }
            let own = matches!(group, Group::Body | Group::Hair) || group.parts().iter().any(|k| self.choices.parts.iter().any(|p| p.kind == *k)) || group == Group::Head && !self.choices.paint.complexions.is_empty();
            if !own && sliders.is_empty() && masks.is_empty() {
                continue;
            }
            // How many of its sliders do something, to find them again in closed groups.
            let used = sliders.iter().filter(|c| self.get(**c) != 0.0).count() + masks.iter().filter(|(i, _)| self.tint(*i).1 > 0.0).count();
            let title = if used > 0 { format!("{}  ({used})", group.title()) } else { group.title().to_string() };
            egui::CollapsingHeader::new(title).id_salt(("look-group", group.title())).default_open(matches!(group, Group::Body | Group::Hair)).show(ui, |ui| {
                Self::grid(ui, group, |ui| {
                    for kind in group.parts().iter().filter(|k| self.choices.parts.iter().any(|p| p.kind == **k)).collect::<Vec<_>>() {
                        ui.label(kind_name(*kind));
                        asked.parts |= self.part_ui(ui, *kind);
                        ui.end_row();
                    }
                    match group {
                        Group::Body => self.body_ui(ui, asked),
                        Group::Hair => asked.shapes |= self.hair_colour_ui(ui),
                        Group::Head => asked.parts |= self.complexion_ui(ui),
                        _ => {}
                    }
                    sliders.iter().for_each(|c| asked.shapes |= self.control_ui(ui, *c));
                    masks.iter().for_each(|(i, label)| asked.shapes |= self.tint_ui(ui, *i, label));
                });
                match group {
                    Group::Body => {
                        egui::CollapsingHeader::new("Size of What They Carry").id_salt("look-carried").show(ui, |ui| {
                            Self::grid(ui, group, |ui| CARRIED.iter().for_each(|s| asked.scales |= self.scale_ui(ui, s)));
                        });
                    }
                    Group::Expression => drop(ui.weak("These stay on the face all the time.")),
                    _ => {}
                }
            });
        }
    }

    fn grid(ui: &mut egui::Ui, group: Group, rows: impl FnOnce(&mut egui::Ui)) {
        egui::Grid::new(("look-grid", group.title())).num_columns(2).show(ui, rows);
    }

    /// Skin, weight, height and the body's scales.
    fn body_ui(&mut self, ui: &mut egui::Ui, asked: &mut Asked) {
        ui.label("Skin");
        asked.shapes |= ui.color_edit_button_srgb(&mut self.face.skin_tone).on_hover_text("The colour of the face and the body").changed();
        ui.end_row();
        ui.label("Weight");
        asked.weight = ui.add(egui::Slider::new(&mut self.weight, 0.0..=100.0).fixed_decimals(0)).on_hover_text("The preview draws the lightest body below 50 and the fullest from 50 up; the game draws what is between").changed();
        ui.end_row();
        ui.label("Height");
        ui.horizontal(|ui| {
            asked.scales |= ui.add(egui::Slider::new(&mut self.more.height, 0.25..=2.0).fixed_decimals(2)).on_hover_text("Next to others of their race").changed();
            asked.scales |= back(ui, &mut self.more.height, 1.0);
        });
        ui.end_row();
        for s in &SCALES {
            asked.scales |= self.scale_ui(ui, s);
        }
        ui.label("");
        ui.checkbox(&mut self.sides, "Left and right apart");
        ui.end_row();
    }

    /// The size of a part of the body: one control for both sides, or one each.
    fn scale_ui(&mut self, ui: &mut egui::Ui, (name, bones, least, most): &(&str, &[&str], f32, f32)) -> bool {
        let apart = bones.len() > 1 && (self.sides || self.scale(bones[0]) != self.scale(bones[1]));
        let rows: Vec<(String, &[&str])> = if apart { vec![(format!("{name}, Left"), &bones[..1]), (format!("{name}, Right"), &bones[1..])] } else { vec![(name.to_string(), bones)] };
        let mut changed = false;
        for (label, bones) in rows {
            ui.label(label);
            let mut v = self.scale(bones[0]);
            ui.horizontal(|ui| {
                let slider = egui::Slider::new(&mut v, *least..=*most).fixed_decimals(2);
                let moved = ui.add(slider).on_hover_text("Drawn while this tab is open and no editing tool is on").changed();
                if back(ui, &mut v, 1.0) || moved {
                    self.more.scales.extend(bones.iter().map(|b| (b.to_string(), v)));
                    changed = true;
                }
            });
            ui.end_row();
        }
        changed
    }

    fn control_ui(&mut self, ui: &mut egui::Ui, c: Control) -> bool {
        ui.label(self.label(c));
        let (least, most) = self.range(c);
        let mut v = self.get(c);
        let preset = self.is_preset(c);
        let mut changed = false;
        ui.horizontal(|ui| {
            changed = if preset {
                ui.add(egui::Slider::new(&mut v, least..=most).integer()).on_hover_text("One of several ready-made shapes, by number; 0 is none. A number the race hasn't got changes nothing.").changed()
            } else {
                ui.add(egui::Slider::new(&mut v, least..=most).fixed_decimals(2)).changed()
            };
            changed |= back(ui, &mut v, 0.0);
        });
        ui.end_row();
        if changed {
            self.set(c, v);
        }
        changed
    }

    /// A mask of the face's paint: its colour, the colours the game offers for it, and how strong it is.
    fn tint_ui(&mut self, ui: &mut egui::Ui, index: u16, label: &str) -> bool {
        ui.label(label);
        let (mut colour, mut strength) = self.tint(index);
        let mut changed = false;
        ui.horizontal(|ui| {
            changed |= ui.color_edit_button_srgb(&mut colour).changed();
            let swatches = self.choices.swatches.get(&index).map_or(&[][..], Vec::as_slice);
            ui.add_enabled_ui(!swatches.is_empty(), |ui| {
                let menu = ui.menu_button("Colours", |ui| {
                    egui::Grid::new("look-swatches").spacing([4.0, 4.0]).show(ui, |ui| {
                        for (i, c) in swatches.iter().enumerate() {
                            if i > 0 && i % 6 == 0 {
                                ui.end_row();
                            }
                            let button = egui::Button::new("").fill(egui::Color32::from_rgb(c[0], c[1], c[2])).min_size(egui::vec2(26.0, 20.0));
                            if ui.add(button).clicked() {
                                colour = *c;
                                changed = true;
                                ui.close();
                            }
                        }
                    });
                });
                menu.response.on_hover_text("The colours the character creation screen offers");
            });
            // A colour chosen for paint that isn't on puts it on.
            if changed && strength == 0.0 {
                strength = 1.0;
            }
            changed |= ui.add(egui::Slider::new(&mut strength, 0.0..=1.0).fixed_decimals(2)).on_hover_text("0 is none").changed();
            changed |= back(ui, &mut strength, 0.0);
        });
        ui.end_row();
        if changed {
            self.set_tint(index, colour, strength);
        }
        changed
    }

    fn hair_colour_ui(&mut self, ui: &mut egui::Ui) -> bool {
        ui.label("Hair Colour");
        let current = self.face.hair_colour.as_ref().and_then(|k| self.choices.colours.iter().find(|(c, ..)| c == k));
        let own = self.more.hair.is_some();
        let mut chosen = None;
        let mut colour = self.hair().unwrap_or([0; 3]);
        let mut mixed = false;
        ui.horizontal(|ui| {
            let on = self.choices.colours.iter().position(|(k, ..)| !own && self.face.hair_colour.as_ref() == Some(k));
            let rows = || self.choices.colours.iter().map(|(_, name, colour)| Row { label: name.clone(), swatch: Some(*colour), ..Row::default() }).collect();
            let text = if own { "Your Own" } else { current.map_or("None", |(_, n, _)| n) };
            chosen = Dropdown::new("look-hair-colour", text).stays().show(ui, on, rows).map(|i| self.choices.colours[i].0.clone());
            mixed = ui.color_edit_button_srgb(&mut colour).on_hover_text("Mix a colour of your own").changed();
        });
        ui.end_row();
        if mixed {
            self.more.hair = Some(colour);
        }
        let picked = chosen.is_some();
        if picked {
            self.face.hair_colour = chosen;
            self.more.hair = None;
        }
        picked || mixed
    }

    /// The face's texture: the race's own, or one with freckles, age or rough skin.
    fn complexion_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let all = &self.choices.paint.complexions;
        if all.is_empty() {
            return false;
        }
        ui.label("Complexion");
        let on = self.face.skin_texture.clone();
        let label = on.as_ref().map_or_else(|| "The Race's Own".to_string(), |k| all.iter().find(|(c, _)| c == k).map_or_else(|| format!("{:06X} of {}", k.id, k.plugin), |(_, n)| file_words(n)));
        let rows = || std::iter::once("The Race's Own".into()).chain(all.iter().map(|(_, n)| file_words(n).into())).collect();
        let at = match &on {
            None => Some(0),
            Some(k) => all.iter().position(|(c, _)| c == k).map(|i| i + 1),
        };
        let chosen = Dropdown::new("look-complexion", label).width(220.0).stays().show(ui, at, rows).map(|i| i.checked_sub(1).map(|i| all[i].0.clone()));
        ui.end_row();
        chosen.map(|c| self.face.skin_texture = c).is_some()
    }

    /// The dropdown for a kind of part.
    fn part_ui(&mut self, ui: &mut egui::Ui, kind: PartKind) -> bool {
        let label = self.part(kind).map_or_else(|| "None".to_string(), Part::label);
        let parts: Vec<&Part> = self.choices.parts.iter().filter(|p| p.kind == kind).collect();
        let on = self.part(kind).map_or(Some(0), |on| parts.iter().position(|p| p.key == on.key).map(|i| i + 1));
        let width = ui.available_width().clamp(160.0, 420.0);
        let rows = || std::iter::once("None".into()).chain(parts.iter().map(|p| p.label().into())).collect();
        let chosen = Dropdown::new(("look-part", kind_name(kind)), label).hint("Search by name or plugin").width(width).stays().show(ui, on, rows);
        let chosen = chosen.map(|i| i.checked_sub(1).map(|i| parts[i].key.clone()));
        let picked = chosen.is_some();
        if let Some(part) = chosen {
            self.set_part(kind, part);
        }
        picked
    }
}

fn kind_name(kind: PartKind) -> &'static str {
    KINDS.iter().find(|(k, _)| *k == kind).map_or("", |(_, n)| n)
}

/// A button that sets a value back, there while it isn't. True if it was pressed.
fn back(ui: &mut egui::Ui, value: &mut f32, to: f32) -> bool {
    let pressed = *value != to && ui.small_button("\u{d7}").on_hover_text("Set it back").clicked();
    if pressed {
        *value = to;
    }
    pressed
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("{r:02X}{g:02X}{b:02X}")
}

fn from_hex(text: &str) -> Option<[u8; 3]> {
    let text = text.trim_start_matches('#');
    let n = u32::from_str_radix(text, 16).ok().filter(|_| text.len() == 6)?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

/// "JawForward" as "Jaw Forward".
fn words(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_uppercase() && !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

fn key_json(k: &FormKey) -> serde_json::Value {
    serde_json::json!({ "plugin": k.plugin, "id": format!("{:06X}", k.id) })
}

fn key_from(v: &serde_json::Value) -> Option<FormKey> {
    Some(FormKey { plugin: v["plugin"].as_str()?.to_lowercase(), id: u32::from_str_radix(v["id"].as_str()?, 16).ok()? })
}

fn to_json(key: &FormKey, name: &str, a: &Adjusted) -> serde_json::Value {
    let sliders: Vec<_> = a.face.sliders.iter().map(|v| (v.abs() < UNSET).then_some(*v)).collect(); // an unset one is null
    serde_json::json!({
        "format": FORMAT, "npc": key_json(key), "name": name, "race": a.face.race, "weight": a.weight,
        "parts": a.face.parts.iter().map(key_json).collect::<Vec<_>>(), "hair_colour": a.face.hair_colour.as_ref().map(key_json),
        "skin": a.face.skin_tone, "sliders": sliders, "presets": a.face.presets,
        "complexion": a.face.skin_texture.as_ref().map(key_json), "height": a.more.height, "hair_own_colour": a.more.hair, "racemenu_sliders": a.more.sliders, "scales": a.more.scales,
        "tints": a.more.tints.iter().map(|t| serde_json::json!({ "index": t.index, "colour": t.colour, "strength": t.strength, "texture": t.texture })).collect::<Vec<_>>(),
        "worn": a.worn.iter().map(|w| key_json(&w.key)).collect::<Vec<_>>(),
        "paint": a.overlays.iter().map(|o| serde_json::json!({ "area": o.area.name(), "layer": o.layer, "texture": o.texture, "colour": o.colour, "strength": o.alpha })).collect::<Vec<_>>(),
    })
}

/// What a file has, or `None` if it isn't one of ours or a part of it is damaged. `plugin` is the character as the plugin has them: a file
/// from before something could be adjusted says nothing of it.
pub fn from_json(j: &serde_json::Value, plugin: &Adjusted) -> Option<Adjusted> {
    if j["format"] != FORMAT {
        return None;
    }
    let colour = |v: &serde_json::Value| -> Option<[u8; 3]> { serde_json::from_value(v.clone()).ok() };
    let keys = |v: &serde_json::Value| v.as_array()?.iter().map(key_from).collect::<Option<Vec<_>>>();
    let overlay = |o: &serde_json::Value| {
        Some(Overlay {
            area: Area::ALL.into_iter().find(|a| o["area"] == a.name())?,
            layer: o["layer"].as_u64()? as u32,
            texture: o["texture"].as_str()?.to_string(),
            colour: colour(&o["colour"]),
            alpha: o["strength"].as_f64()? as f32,
        })
    };
    let tint = |t: &serde_json::Value| {
        Some(TintLayer { index: t["index"].as_u64()?.try_into().ok()?, colour: colour(&t["colour"])?, strength: t["strength"].as_f64()? as f32, texture: t["texture"].as_str().map(String::from) })
    };
    let numbers = |v: &serde_json::Value| -> Option<BTreeMap<String, f32>> { if v.is_null() { Some(BTreeMap::new()) } else { serde_json::from_value(v.clone()).ok() } };
    Some(Adjusted {
        more: More {
            height: j["height"].as_f64().map_or(plugin.more.height, |v| v as f32),
            tints: j["tints"].as_array().map_or_else(|| Some(plugin.more.tints.clone()), |t| t.iter().map(tint).collect())?,
            sliders: numbers(&j["racemenu_sliders"])?,
            scales: numbers(&j["scales"])?,
            hair: colour(&j["hair_own_colour"]),
        },
        face: Face {
            race: plugin.face.race.clone(),
            hair_colour: key_from(&j["hair_colour"]),
            skin_tone: colour(&j["skin"])?,
            skin_texture: j.get("complexion").map_or_else(|| plugin.face.skin_texture.clone(), key_from),
            parts: keys(&j["parts"])?,
            sliders: j["sliders"].as_array()?.iter().map(|v| v.as_f64().map_or(f32::MAX, |v| v as f32)).collect(),
            presets: serde_json::from_value(j["presets"].clone()).ok()?,
        },
        weight: j["weight"].as_f64()? as f32,
        worn: keys(&j["worn"])?.into_iter().map(|key| WornItem { key, left: false }).collect(),
        overlays: j["paint"].as_array()?.iter().map(overlay).collect::<Option<_>>()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: u32) -> FormKey {
        FormKey { plugin: "a.esp".into(), id }
    }

    fn layer(index: u16, colour: [u8; 3], strength: f32) -> TintLayer {
        TintLayer { index, colour, strength, texture: None }
    }

    fn editor() -> LookEditor {
        let part = |kind, id, name: &str| Part { kind, key: key(id), name: name.into(), plugin: "[Dint999] HairPack02.esp".into() };
        let slider = |name: &str, label: &str, category, kind| Slider { name: name.into(), label: label.into(), category, kind };
        let both = |a: &str, b: &str| racemenu::Kind::Slider { low: Some(a.into()), high: Some(b.into()) };
        let sliders = vec![
            slider("CME_JawWidth", "Jaw Width 2", Category::Face, both("RM_JawNarrow", "RM_JawWide")),
            slider("CME_EyesType", "Eye Shape 2", Category::Eyes, racemenu::Kind::Preset { family: "ece_HumEyesType".into(), count: 25 }),
        ];
        let mask = |index, path: &str, kind| FaceMask { index, path: path.into(), kind, colours: vec![] };
        let masks = vec![mask(16, "SkinTone.dds", Some(6)), mask(23, "x\\FemaleHeadBreton_Lips.dds", Some(1)), mask(40, "x\\FemaleHeadWarPaint_01.dds", Some(7)), mask(69, "x\\FemaleHeadForswornTattoo_01.dds", None)];
        let paint = FaceChoices { masks, complexions: vec![(key(20), "SkinHeadFemaleBretonComplexion_Rough01".into())] };
        let choices = Choices { parts: vec![part(PartKind::Hair, 1, "Braids"), part(PartKind::Hair, 2, "Short"), part(PartKind::Eyes, 3, "Hazel")], colours: vec![(key(9), "HairRed".into(), [90, 20, 10])], sliders, paint, swatches: BTreeMap::from([(23, vec![[80, 9, 1], [1, 1, 1]])]) };
        let face = Face { race: "BretonRace".into(), parts: vec![key(1), key(3), key(7)], sliders: [vec![0.1; 18], vec![f32::MAX]].concat(), presets: vec![1, -1, 15, 15], skin_tone: [185, 179, 170], ..Face::default() };
        LookEditor::new(key(0x860), "Maerin".into(), Opened { now: Adjusted { face, weight: 50.0, more: More { tints: vec![layer(16, [185, 179, 170], 1.0)], ..More::default() }, ..Adjusted::default() }, choices })
    }

    #[test]
    fn a_part_takes_the_place_of_the_one_of_its_kind_and_a_slider_goes_by_either_name() {
        let mut e = editor();
        assert!(!e.is_changed(vec![], &[]));
        assert!(e.remote(&serde_json::json!({ "part": "hair", "name": "short" })).unwrap().parts);
        assert_eq!(e.face.parts, [key(3), key(7), key(2)], "the head, which can't be chosen, stays");
        e.remote(&serde_json::json!({ "slider": "NoseShort", "value": 0.5 })).unwrap();
        assert_eq!(e.face.sliders[0], -0.5);
        assert!(e.is_changed(vec![], &[]));
        for bad in [serde_json::json!({ "part": "hair", "name": "zzz" }), serde_json::json!({ "slider": "Nope", "value": 1 }), serde_json::json!({ "skin": "red" })] {
            assert!(e.remote(&bad).is_err());
        }
    }

    #[test]
    fn racemenus_sliders_pull_into_its_shapes_and_one_moved_back_is_no_change() {
        let mut e = editor();
        e.remote(&serde_json::json!({ "slider": "CME_JawWidth", "value": -0.5 })).unwrap();
        e.remote(&serde_json::json!({ "slider": "eye shape 2", "value": 99 })).unwrap();
        assert_eq!(e.extra_shapes(), [("ece_HumEyesType25".to_string(), 1.0), ("RM_JawNarrow".to_string(), 0.5)]);
        assert!(e.is_changed(vec![], &[]));
        for name in ["CME_JawWidth", "CME_EyesType"] {
            e.remote(&serde_json::json!({ "slider": name, "value": 0 })).unwrap();
        }
        e.remote(&serde_json::json!({ "scale": "breasts", "value": 1.5 })).unwrap();
        assert_eq!(e.more.bones(), [("NPC L Breast".to_string(), 1.5), ("NPC R Breast".to_string(), 1.5)]);
        e.remote(&serde_json::json!({ "scale": "breasts", "value": 1 })).unwrap();
        e.remote(&serde_json::json!({ "tint": 40, "strength": 0 })).unwrap();
        assert!(!e.is_changed(vec![], &[]));
        let found = e.find("jaw wid");
        assert_eq!(found.as_array().unwrap().iter().map(|f| (&f["slider"], &f["group"])).collect::<Vec<_>>(), [(&"Jaw Width".into(), &"Cheeks, Jaw and Chin".into()), (&"Jaw Width 2".into(), &"Cheeks, Jaw and Chin".into())]);
    }

    #[test]
    fn paint_is_mixed_in_the_races_order_and_the_skins_own_layer_follows_the_skin() {
        let mut e = editor();
        e.remote(&serde_json::json!({ "tint": "Warpaint 01", "strength": 1, "color": "0000FF" })).unwrap();
        e.remote(&serde_json::json!({ "tint": "lips", "strength": 0.5 })).unwrap();
        e.remote(&serde_json::json!({ "skin": "010203" })).unwrap();
        assert_eq!(e.more.tints, [layer(16, [185, 179, 170], 1.0), layer(23, [80, 9, 1], 0.5), layer(40, [0, 0, 255], 1.0)], "lips in the first colour offered");
        assert_eq!(e.now(vec![], &[]).more.tints[0].colour, [1, 2, 3], "and is saved in it");
        assert_eq!(e.make_up().iter().map(|m| m.skin).collect::<Vec<_>>(), [true, false, false]);
        assert_eq!([Some(3), None].map(|kind| mask_label(&FaceMask { index: 0, path: "a\\FemaleHeadForswornTattoo_01.dds".into(), kind, colours: vec![] })), ["Eyeliner", "Forsworn Tattoo 01"]);
        assert_eq!(file_words("SkinHeadFemaleBretonComplexion_Rough01"), "Breton Complexion Rough01");
    }

    #[test]
    fn a_part_is_found_by_words_of_its_name_and_its_plugin() {
        let part = Part { kind: PartKind::Hair, key: key(1), name: "11H".into(), plugin: "[Dint999] HairPack02.esp".into() };
        assert_eq!(part.label(), "11H   [Dint999] HairPack02.esp");
        for (search, found) in [("", true), ("11", true), ("dint 11", true), ("11 hairpack", true), ("dint 12", false)] {
            assert_eq!(part.matches(search), found, "{search:?}");
        }
    }

    #[test]
    fn the_dropdown_searches_and_stays_open_when_a_part_is_chosen() {
        let ctx = egui::Context::default();
        let mut e = editor();
        let frame = |e: &mut LookEditor, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 900.0))), events, ..Default::default() };
            let mut asked = Asked::default();
            let out = ctx.run_ui(input, |ui| asked = e.ui(ui, false, |_| {}));
            (out, asked)
        };
        fn find(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.galley.rect.translate(t.pos.to_vec2()).center()),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }
        let at = |out: &egui::FullOutput, text: &str| out.shapes.iter().rev().find_map(|s| find(&s.shape, text));
        let click = |e: &mut LookEditor, pos: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            frame(e, vec![egui::Event::PointerMoved(pos)]);
            frame(e, vec![button(true)]);
            frame(e, vec![button(false)]).1
        };
        frame(&mut e, vec![]);
        let hair = at(&frame(&mut e, vec![]).0, "Braids   [Dint999] HairPack02.esp").expect("the hair worn, with its plugin");
        click(&mut e, hair);
        frame(&mut e, vec![]);
        frame(&mut e, vec![egui::Event::Text("dint sho".into())]);
        let out = frame(&mut e, vec![]).0;
        assert!(at(&out, "1 found").is_some());
        let short = at(&out, "Short   [Dint999] HairPack02.esp").expect("the one found");
        assert!(click(&mut e, short).parts);
        assert!(e.face.parts.contains(&key(2)) && !e.face.parts.contains(&key(1)));
        assert!(at(&frame(&mut e, vec![]).0, "1 found").is_some(), "still open");
    }

    #[test]
    fn a_saved_look_reads_back_the_same_and_other_files_dont() {
        let mut e = editor();
        for change in [serde_json::json!({ "slider": "jaw width 2", "value": -0.5 }), serde_json::json!({ "scale": "biceps", "value": 1.2, "height": 1.05 }), serde_json::json!({ "tint": "lips", "strength": 0.4 }), serde_json::json!({ "complexion": "rough", "hair_color": "102030" })] {
            e.remote(&change).unwrap();
        }
        let paint = [Overlay { area: Area::Body, layer: 1, texture: "a\\b.dds".into(), colour: Some([1, 2, 3]), alpha: 0.5 }];
        let worn = vec![WornItem { key: key(5), left: false }];
        let dir = std::env::temp_dir().join(format!("arcanaeum-look-{}", std::process::id()));
        let file = crate::character::look_file(&dir, &e.key);
        e.save(&file, worn.clone(), &paint).unwrap();
        assert!(!e.is_changed(worn.clone(), &paint) && e.is_changed(vec![], &paint));
        let plugin = Adjusted { face: Face { race: "BretonRace".into(), skin_texture: Some(key(21)), ..Face::default() }, more: More { height: 1.1, tints: vec![layer(40, [1; 3], 1.0)], ..More::default() }, ..Adjusted::default() };
        let mut json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(from_json(&json, &plugin).unwrap(), e.now(worn, &paint));
        // A file from before these could be adjusted leaves them as the plugin has them.
        for gone in ["complexion", "height", "hair_own_colour", "racemenu_sliders", "scales", "tints"] {
            json.as_object_mut().unwrap().remove(gone).expect(gone);
        }
        let old = from_json(&json, &plugin).unwrap();
        assert_eq!((old.more, old.face.skin_texture), (plugin.more.clone(), Some(key(21))));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(from_json(&serde_json::json!({ "format": "arcanaeum-edits" }), &plugin), None);
    }
}
