//! Groups (ADR-0051): one new armour made of several armours, worn as all their addons together.
//!
//! A group is kept in `arcanaeum-edits/groups.json` beside the saved edits: its name and editor ID, the armours it combines, stats that
//! are the pieces' sums unless it sets its own, and the ID of its record in the plugin (given once and kept: a save that holds the
//! item refers to it). This module has what a group *is* (the data, the file, the checks) and the window that makes and edits one; the
//! list and the buttons that open the window are the preview's, and writing the plugin is `skyplug-core`'s `group_plugin`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The plugin the groups were all written to before they had packages (ADR-0052): taken away when the packages are written.
pub const LEGACY_PLUGIN: &str = "Arcanaeum Groups.esp";

/// The plugin of a package (ADR-0052): `Arcanaeum Group <name>.esp`.
pub fn plugin_name(package: &str) -> String {
    format!("Arcanaeum Group {package}.esp")
}

/// Whether `name` can be a package's: it becomes part of two file names, so no character a file name cannot have on Windows and no space
/// or dot at its ends.
pub fn check_package(name: &str) -> Result<(), String> {
    let bad = |c: char| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
    if name.is_empty() || name.chars().count() > 60 || name.chars().any(bad) || name.starts_with(['.', ' ']) || name.ends_with(['.', ' ']) {
        return Err("A package's name is up to 60 letters, digits and spaces (no / \\ : * ? \" < > |)".into());
    }
    Ok(())
}

/// The packages the groups are in, each once (the first spelling), in the order they first appear.
pub fn packages(groups: &[Group]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for g in groups {
        if !out.iter().any(|p| p.eq_ignore_ascii_case(&g.package)) {
            out.push(g.package.clone());
        }
    }
    out
}

/// A light plugin's own records have IDs in this range.
const FIRST_ID: u32 = 0x800;
const LAST_ID: u32 = 0xFFF;

/// One armour of a group, and what the window shows of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Piece {
    /// The plugin that first defines the armour, and its FormID without the plugin's index: how `skyplug-core` finds the record.
    pub plugin: String,
    pub id: u32,
    pub name: String,
    /// Its biped slots as a bit set (bit 0 is slot 30), for the window.
    pub slots: u32,
    /// What the record says; the sums of these are a group's stats unless it sets its own.
    pub value: u32,
    pub weight: f32,
    pub rating: f32,
}

/// One effect of a group's enchantment: a magic effect (by the plugin that defines it) with its strength.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    pub plugin: String,
    pub id: u32,
    /// "Fortify Archery", for the window.
    pub name: String,
    pub magnitude: f32,
    pub area: u32,
    /// In seconds; 0 for as long as the item is worn.
    pub duration: u32,
    /// The piece it came from, for the window; none for one added by hand.
    #[serde(default)]
    pub from: Option<String>,
}

impl Effect {
    /// The same magic effect, as the effect list of the window counts it.
    fn same_effect(&self, other: &Effect) -> bool {
        self.id == other.id && self.plugin.eq_ignore_ascii_case(&other.plugin)
    }

    /// "Fortify Archery 25", with how long it lasts when that is not as long as it is worn.
    pub fn text(&self) -> String {
        let strength = if self.magnitude.fract() == 0.0 { format!("{:.0}", self.magnitude) } else { format!("{:.1}", self.magnitude) };
        match self.duration {
            0 => format!("{} {strength}", self.name),
            d => format!("{} {strength} for {d} s", self.name),
        }
    }
}

/// A group's enchantment: what the game shows before the effects (may be empty) and the effects, which act while it is worn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Enchant {
    /// The record's ID in the plugin, kept like the group's.
    pub object_id: u32,
    pub name: String,
    pub effects: Vec<Effect>,
}

/// One component of a group's forge recipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ingredient {
    /// The item, by the plugin that defines it.
    pub plugin: String,
    pub id: u32,
    pub name: String,
    pub count: u32,
    /// The pieces whose recipes it came from, for the window; none for one added by hand.
    #[serde(default)]
    pub from: Option<String>,
}

/// How a group is made at the smithing forge, or (as a group's tempering) what improving it at the armour workbench takes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recipe {
    /// The record's ID in the plugin, kept like the group's.
    pub object_id: u32,
    pub ingredients: Vec<Ingredient>,
}

/// Everything the pickers can offer besides what the outfit has, read from the load order on another thread: every magic effect (the
/// flag: it works while worn), the enchantments armour can have (a name and its effects), and the items that can be ingredients (the
/// flag: an alchemy ingredient, not a miscellaneous item).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choices {
    pub effects: Vec<(Effect, bool)>,
    pub enchantments: Vec<(String, Vec<Effect>)>,
    pub items: Vec<(Ingredient, bool)>,
}

/// The ingredients of these pieces' recipes added up: an item two pieces both need is one entry with the counts added, in the order the
/// items first appear.
pub fn summed(recipes: &[(String, Vec<Ingredient>)]) -> Vec<Ingredient> {
    let mut out: Vec<Ingredient> = Vec::new();
    for (piece, ingredients) in recipes {
        for i in ingredients {
            match out.iter_mut().find(|o| o.id == i.id && o.plugin.eq_ignore_ascii_case(&i.plugin)) {
                Some(o) => {
                    o.count += i.count;
                    if let Some(from) = o.from.as_mut().filter(|f| !f.split(", ").any(|p| p == piece)) {
                        from.push_str(&format!(", {piece}"));
                    }
                }
                None => out.push(Ingredient { from: Some(piece.clone()), ..i.clone() }),
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    /// The record's ID in the plugin, 0x800..=0xFFF.
    pub object_id: u32,
    pub editor_id: String,
    pub name: String,
    pub pieces: Vec<Piece>,
    /// `None`: the sum of the pieces'.
    pub value: Option<u32>,
    pub weight: Option<f32>,
    pub rating: Option<f32>,
    /// `None`: the group has no enchantment.
    #[serde(default)]
    pub enchantment: Option<Enchant>,
    /// `None`: the group can't be made at the forge.
    #[serde(default)]
    pub recipe: Option<Recipe>,
    /// `None`: the group can't be improved at the armour workbench.
    #[serde(default)]
    pub tempering: Option<Recipe>,
    /// The slots the group takes (bit 0 is slot 30) when they are not the pieces' own: some left out, or others taken, so a piece does
    /// not clash with something worn in the slot it would have used. `None`: all the pieces'.
    #[serde(default)]
    pub slots: Option<u32>,
    /// Worn as one merged model with one addon (ADR-0053), not as the pieces' own models one each. Groups made before it was possible are
    /// not; new ones are.
    #[serde(default)]
    pub merged: bool,
    /// The package (plugin) the group is in (ADR-0052). Groups saved before packages are each put in one named like the group.
    #[serde(default)]
    pub package: String,
}

impl Group {
    /// The slots of all its pieces.
    pub fn piece_slots(&self) -> u32 {
        self.pieces.iter().fold(0, |all, p| all | p.slots)
    }

    /// The slots the group takes: the ones it was given, or all its pieces'.
    pub fn slots(&self) -> u32 {
        self.slots.unwrap_or_else(|| self.piece_slots())
    }

    /// The slots a piece takes in this group: its own, less the ones the group left, and, if it had one of those, the ones the group took
    /// instead (all the group took if no slot was left). Nothing means it would have no slot to be worn in.
    pub fn slots_of(&self, piece: &Piece) -> u32 {
        let Some(new) = self.slots else { return piece.slots };
        let before = self.piece_slots();
        let (left, taken) = (before & !new, new & !before);
        (piece.slots & !left) | if left == 0 || piece.slots & left != 0 { taken } else { 0 }
    }

    pub fn value(&self) -> u32 {
        self.value.unwrap_or_else(|| self.pieces.iter().map(|p| p.value).sum())
    }

    pub fn weight(&self) -> f32 {
        self.weight.unwrap_or_else(|| self.pieces.iter().map(|p| p.weight).sum())
    }

    pub fn rating(&self) -> f32 {
        self.rating.unwrap_or_else(|| self.pieces.iter().map(|p| p.rating).sum())
    }
}

/// An armour that can be added to a group: the piece, and what it brings with it (its enchantment's effects, its forge and tempering
/// recipes), as the preview has read them.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub piece: Piece,
    pub effects: Vec<Effect>,
    pub ingredients: Vec<Ingredient>,
    pub tempering: Vec<Ingredient>,
}

/// What the window can offer to add, from the outfit (shown first) and from the whole game.
#[derive(Clone, Copy)]
pub struct Offers<'a> {
    pub effects: &'a [Effect],
    pub components: &'a [Ingredient],
    pub choices: Option<&'a Choices>,
    pub candidates: &'a [Candidate],
}

/// What each biped slot is for, as the game's tools name them (slot 30 is the first).
pub const SLOT_NAMES: [&str; 32] = [
    "Head", "Hair", "Body", "Hands", "Forearms", "Amulet", "Ring", "Feet", "Calves", "Shield", "Tail", "Long hair", "Circlet", "Ears", "Face / mouth", "Neck",
    "Chest / cloak", "Back / backpack", "Misc / FX", "Pelvis (secondary)", "Decapitated head", "Decapitate", "Pelvis (primary)", "Right leg", "Left leg",
    "Face (alt)", "Chest (secondary)", "Shoulder", "Left arm", "Right arm", "Misc / FX", "FX 01",
];

/// The slot numbers of a bit set: "46, 47".
pub fn slot_text(slots: u32) -> String {
    (0..32).filter(|b| slots >> b & 1 == 1).map(|b| (30 + b).to_string()).collect::<Vec<_>>().join(", ")
}

/// Pairs of pieces that cover a slot in common in the group, as "A and B (slot 46)": the game wears one of them there.
pub fn overlaps(group: &Group) -> Vec<String> {
    if group.merged {
        return Vec::new(); // one model: nothing of it is in a slot that another piece of it is in
    }
    let pieces = &group.pieces;
    let mut out = Vec::new();
    for (i, a) in pieces.iter().enumerate() {
        for b in &pieces[i + 1..] {
            let shared = group.slots_of(a) & group.slots_of(b);
            if shared != 0 {
                out.push(format!("{} and {} (slot {})", a.name, b.name, slot_text(shared)));
            }
        }
    }
    out
}

/// An editor ID for a name: letters and digits, with a prefix so it can't be taken for the game's.
pub fn editor_id_for(name: &str) -> String {
    let body: String = name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(|w| {
        let mut chars = w.chars();
        chars.next().map(|c| c.to_ascii_uppercase().to_string() + chars.as_str()).unwrap_or_default()
    }).collect();
    format!("ArcGroup{body}")
}

fn valid_editor_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Every ID the groups use: their own and their enchantments'.
fn ids_used(groups: &[Group]) -> impl Iterator<Item = u32> + '_ {
    groups.iter().flat_map(|g| {
        std::iter::once(g.object_id).chain(g.enchantment.as_ref().map(|e| e.object_id)).chain(g.recipe.as_ref().map(|r| r.object_id)).chain(g.tempering.as_ref().map(|r| r.object_id))
    })
}

/// The first free ID of a light plugin's range, given the groups of one package, or `None` when all are used.
pub fn next_object_id(groups: &[Group]) -> Option<u32> {
    let used: std::collections::HashSet<u32> = ids_used(groups).collect();
    (FIRST_ID..=LAST_ID).find(|id| !used.contains(id))
}

fn file(dir: &Path) -> PathBuf {
    dir.join("groups.json")
}

/// The saved groups; none when there is no file or it can't be read.
pub fn read(dir: &Path) -> Vec<Group> {
    let json: Option<serde_json::Value> = std::fs::read_to_string(file(dir)).ok().and_then(|t| serde_json::from_str(&t).ok());
    let Some(json) = json.filter(|j| j["format"] == "arcanaeum-groups") else { return Vec::new() };
    let mut groups: Vec<Group> = serde_json::from_value(json["groups"].clone()).unwrap_or_default();
    for g in &mut groups {
        if g.package.is_empty() {
            g.package = g.name.clone();
        }
    }
    groups
}

/// Save the groups, or remove the file when there are none.
pub fn write(dir: &Path, groups: &[Group]) -> std::io::Result<()> {
    if groups.is_empty() {
        let _ = std::fs::remove_file(file(dir));
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    let json = serde_json::json!({ "format": "arcanaeum-groups", "version": 1, "groups": groups });
    std::fs::write(file(dir), serde_json::to_string_pretty(&json).unwrap_or_default())
}

/// What the window is editing: a group (new, or one being changed) with the numbers as text, until Save.
#[derive(Debug, Clone)]
pub struct Draft {
    /// The place of the group in the list when it is being changed; `None` for a new one.
    pub index: Option<usize>,
    pub group: Group,
    pub value: String,
    pub weight: String,
    pub rating: String,
    /// The enchantment as edited: its name and effects (none: no enchantment).
    pub ench_name: String,
    pub effects: Vec<Effect>,
    /// The ID the enchantment had when the group was saved, to keep.
    pub ench_id: Option<u32>,
    /// Made at the forge, and from what (as edited), with the ID the recipe had.
    pub recipe_on: bool,
    pub ingredients: Vec<Ingredient>,
    pub recipe_id: Option<u32>,
    /// Improved at the armour workbench, and with what (as edited), with the ID the recipe had.
    pub temper_on: bool,
    pub temper_ingredients: Vec<Ingredient>,
    pub temper_id: Option<u32>,
    /// The package the group goes to, as typed: an existing one's name, or a new one's. Empty: a new one named like the group.
    pub package: String,
    /// What the slots window did for the user when a piece was left with no slot: which piece moved, and where.
    pub slots_note: Option<String>,
    /// The editor ID follows the name until it is typed in.
    pub editor_id_by_hand: bool,
    pub error: Option<String>,
}

/// What the window asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Save(Group),
    /// Remove the group at this index.
    Remove(usize),
    Cancel,
}

impl Draft {
    /// A new group of these pieces: named for its first piece until the user says otherwise.
    /// `effects` are the enchantments of the pieces, the group's to start with.
    /// `ingredients` are the pieces' recipes added up: the group's recipe to start with.
    /// `tempering` are the pieces' tempering recipes added up.
    pub fn new(pieces: Vec<Piece>, groups: &[Group], effects: Vec<Effect>, ingredients: Vec<Ingredient>, tempering: Vec<Ingredient>) -> Result<Self, String> {
        // The ID is the package's own: it is settled when the group is saved, to the first free one in the package it goes to.
        let object_id = FIRST_ID;
        let first = pieces.first().map(|p| p.name.as_str()).unwrap_or("New");
        let name = if pieces.len() == 1 { format!("{first} copy") } else { format!("{first} set") };
        let group = Group { object_id, editor_id: editor_id_for(&name), name, pieces, value: None, weight: None, rating: None, enchantment: None, recipe: None, tempering: None, slots: None, merged: true, package: String::new() };
        let (recipe_on, temper_on) = (!ingredients.is_empty(), !tempering.is_empty());
        Ok(Self {
            index: None,
            group,
            value: String::new(),
            weight: String::new(),
            rating: String::new(),
            ench_name: String::new(),
            effects,
            ench_id: None,
            recipe_on,
            ingredients,
            recipe_id: None,
            temper_on,
            temper_ingredients: tempering,
            temper_id: None,
            package: String::new(),
            slots_note: None,
            editor_id_by_hand: false,
            error: None,
        })
    }

    /// An existing group, to change.
    pub fn of(index: usize, group: &Group) -> Self {
        let text = |v: Option<String>| v.unwrap_or_default();
        Self {
            index: Some(index),
            value: text(group.value.map(|v| v.to_string())),
            weight: text(group.weight.map(|v| v.to_string())),
            rating: text(group.rating.map(|v| v.to_string())),
            ench_name: group.enchantment.as_ref().map(|e| e.name.clone()).unwrap_or_default(),
            effects: group.enchantment.as_ref().map(|e| e.effects.clone()).unwrap_or_default(),
            ench_id: group.enchantment.as_ref().map(|e| e.object_id),
            recipe_on: group.recipe.is_some(),
            ingredients: group.recipe.as_ref().map(|r| r.ingredients.clone()).unwrap_or_default(),
            recipe_id: group.recipe.as_ref().map(|r| r.object_id),
            temper_on: group.tempering.is_some(),
            temper_ingredients: group.tempering.as_ref().map(|r| r.ingredients.clone()).unwrap_or_default(),
            temper_id: group.tempering.as_ref().map(|r| r.object_id),
            package: group.package.clone(),
            slots_note: None,
            editor_id_by_hand: true,
            group: group.clone(),
            error: None,
        }
    }

    /// Add an armour to the group: its piece, and its effects and ingredients to the lists. What the user has already changed stays: an
    /// effect is added only if the group does not have it as it came, and an ingredient the group has already is added to (the count).
    /// A recipe that had nothing in it, and so was off, comes on with the piece's.
    pub fn add_piece(&mut self, c: &Candidate) {
        let same = |p: &Piece| p.id == c.piece.id && p.plugin.eq_ignore_ascii_case(&c.piece.plugin);
        if self.group.pieces.iter().any(same) {
            return;
        }
        self.group.pieces.push(c.piece.clone());
        for e in &c.effects {
            if !self.effects.iter().any(|d| d.same_effect(e) && d.magnitude == e.magnitude && d.from == e.from) {
                self.effects.push(e.clone());
            }
        }
        let name = c.piece.name.clone();
        let merge = |list: &mut Vec<Ingredient>, on: &mut bool, added: &[Ingredient]| {
            let was_empty = list.is_empty();
            for i in added {
                match list.iter_mut().find(|o| o.id == i.id && o.plugin.eq_ignore_ascii_case(&i.plugin)) {
                    Some(o) => {
                        o.count += i.count;
                        o.from = Some(o.from.take().map(|f| format!("{f}, {name}")).unwrap_or_else(|| name.clone()));
                    }
                    None => list.push(Ingredient { from: Some(name.clone()), ..i.clone() }),
                }
            }
            if was_empty && !list.is_empty() {
                *on = true;
            }
        };
        merge(&mut self.ingredients, &mut self.recipe_on, &c.ingredients);
        merge(&mut self.temper_ingredients, &mut self.temper_on, &c.tempering);
    }

    /// Take a piece out. The last one stays (a group is of at least one). The effects and ingredients that came from it alone go with it;
    /// ones it shared with other pieces stay, for the user to change.
    pub fn remove_piece(&mut self, i: usize) {
        if self.group.pieces.len() < 2 || i >= self.group.pieces.len() {
            return;
        }
        let gone = self.group.pieces.remove(i).name;
        self.effects.retain(|e| e.from.as_deref() != Some(gone.as_str()));
        self.ingredients.retain(|c| c.from.as_deref() != Some(gone.as_str()));
        self.temper_ingredients.retain(|c| c.from.as_deref() != Some(gone.as_str()));
    }

    /// Tick or untick a slot (30 to 61) for the group. Unticking one a piece sits in would leave that piece with no slot, so it is moved to
    /// the first of the slots people leave free that nothing in the group uses, which is ticked; `slots_note` says so.
    pub fn set_slot(&mut self, slot: u32, on: bool) {
        let bit = 1u32 << (slot - 30);
        let pieces = self.group.piece_slots();
        let mut mask = self.group.slots();
        mask = if on { mask | bit } else { mask & !bit };
        self.group.slots = (mask != pieces).then_some(mask);
        self.slots_note = None;
        // One merged model sits in all the slots the group takes, so no piece can be left without one.
        let stranded: Vec<String> = if self.group.merged { Vec::new() } else { self.group.pieces.iter().filter(|p| self.group.slots_of(p) == 0).map(|p| p.name.clone()).collect() };
        if stranded.is_empty() {
            return;
        }
        // Slots that are usually free, most free first: the misc and effects ones, then the odd ones.
        const FREE: [u32; 8] = [60, 61, 48, 56, 57, 58, 59, 49];
        if let Some(&to) = FREE.iter().find(|&&n| (mask | pieces) >> (n - 30) & 1 == 0) {
            mask |= 1 << (to - 30);
            self.group.slots = (mask != pieces).then_some(mask);
            self.slots_note = Some(format!("{} moved to slot {to} ({}). Tick another slot to put it somewhere else.", stranded.join(" and "), SLOT_NAMES[(to - 30) as usize]));
        }
    }

    /// The group as typed, or what is wrong with it. `others` are the saved groups (to keep names and IDs apart).
    pub fn finish(&self, others: &[Group]) -> Result<Group, String> {
        let mut g = self.group.clone();
        g.name = g.name.trim().to_string();
        g.editor_id = g.editor_id.trim().to_string();
        if g.name.is_empty() || g.name.chars().any(char::is_control) {
            return Err("Give the group a name".into());
        }
        if !valid_editor_id(&g.editor_id) {
            return Err("The editor ID is letters, digits and _ only".into());
        }
        let taken = |i: usize| Some(i) != self.index;
        if others.iter().enumerate().any(|(i, o)| taken(i) && o.editor_id.eq_ignore_ascii_case(&g.editor_id)) {
            return Err("Another group has this editor ID".into());
        }
        let number = |what: &str, text: &str| -> Result<Option<f32>, String> {
            let t = text.trim();
            if t.is_empty() {
                return Ok(None);
            }
            t.parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.0).map(Some).ok_or_else(|| format!("{what} is a number, 0 or more (empty: the pieces' sum)"))
        };
        g.value = number("Value", &self.value)?.map(|v| v.round() as u32);
        g.weight = number("Weight", &self.weight)?;
        g.rating = number("Armour rating", &self.rating)?;
        let name = self.ench_name.trim().to_string();
        if name.chars().any(char::is_control) {
            return Err("The enchantment's name has a character the game cannot show".into());
        }
        // The slots: none left out or taken is the pieces' own; and every piece needs one to be worn in.
        if g.slots == Some(g.piece_slots()) {
            g.slots = None;
        }
        if g.slots == Some(0) {
            return Err("The group has to take a slot".into());
        }
        if let Some(piece) = g.pieces.iter().filter(|_| !g.merged).find(|p| g.slots_of(p) == 0) {
            return Err(format!("{} would have no slot to be worn in: tick another slot for it to take", piece.name));
        }
        // The package: the one typed, in the spelling an existing one has, or a new one named like the group.
        let typed = self.package.trim();
        let package = if typed.is_empty() { g.name.clone() } else { typed.to_string() };
        check_package(&package)?;
        g.package = others.iter().map(|o| &o.package).find(|p| p.eq_ignore_ascii_case(&package)).cloned().unwrap_or(package);
        // IDs are the package's own: those its other groups use are out. A group being changed keeps its own and its enchantment's and
        // recipes' when they are still free there (moving to another package may take them), and gets new ones when they are not.
        let mut used: std::collections::HashSet<u32> = others
            .iter()
            .enumerate()
            .filter(|(i, o)| Some(*i) != self.index && o.package.eq_ignore_ascii_case(&g.package))
            .flat_map(|(_, o)| ids_used(std::slice::from_ref(o)).collect::<Vec<_>>())
            .collect();
        let mut take = |keep: Option<u32>| -> Result<u32, String> {
            let id = keep.filter(|id| !used.contains(id)).or_else(|| (FIRST_ID..=LAST_ID).find(|id| !used.contains(id))).ok_or("The package has no room for another record")?;
            used.insert(id);
            Ok(id)
        };
        g.object_id = take(Some(self.group.object_id))?;
        g.enchantment = if self.effects.is_empty() { None } else { Some(Enchant { object_id: take(self.ench_id)?, name, effects: self.effects.clone() }) };
        if self.ingredients.iter().chain(&self.temper_ingredients).any(|i| i.count == 0 || i.count > 9999) {
            return Err("An ingredient's count is between 1 and 9999".into());
        }
        g.recipe = if self.recipe_on && !self.ingredients.is_empty() { Some(Recipe { object_id: take(self.recipe_id)?, ingredients: self.ingredients.clone() }) } else { None };
        g.tempering = if self.temper_on && !self.temper_ingredients.is_empty() { Some(Recipe { object_id: take(self.temper_id)?, ingredients: self.temper_ingredients.clone() }) } else { None };
        Ok(g)
    }
}

/// The search box of a picker: what is typed is kept between frames, and the box has the focus while the pop-up is open.
fn search_box(ui: &mut egui::Ui, id: egui::Id, hint: &str) -> String {
    let mut query: String = ui.data_mut(|d| d.get_temp(id).unwrap_or_default());
    let edit = ui.add(egui::TextEdit::singleline(&mut query).hint_text(hint).desired_width(300.0));
    edit.request_focus();
    ui.data_mut(|d| d.insert_temp(id, query.clone()));
    query.trim().to_lowercase()
}

/// Forget what was typed, for the next time the pop-up opens.
fn clear_search(ui: &egui::Ui, id: egui::Id) {
    ui.data_mut(|d| d.insert_temp(id, String::new()));
}

/// One line of a picker's list: a heading, or something to choose with the number it comes back as.
enum Row {
    Head(String),
    Entry(String, usize),
}

/// A scrolling list of rows, drawn only as far as they are in view (a list can have thousands). Gives the number of the one clicked.
fn row_list(ui: &mut egui::Ui, rows: &[Row]) -> Option<usize> {
    let mut chosen = None;
    let height = ui.spacing().interact_size.y;
    egui::ScrollArea::vertical().max_height(280.0).min_scrolled_height(280.0).auto_shrink([false, false]).show_rows(ui, height, rows.len(), |ui, range| {
        for row in &rows[range] {
            match row {
                Row::Head(text) => {
                    ui.weak(text);
                }
                Row::Entry(label, number) => {
                    if ui.selectable_label(false, label).clicked() {
                        chosen = Some(*number);
                    }
                }
            }
        }
    });
    chosen
}

/// Which list the effect picker shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EffectTab {
    Effects,
    Enchantments,
}

/// A drop-down with a search box to add effects: the outfit's own first, then every magic effect in the game (narrowed with a tick to the
/// ones that work while worn, which is on to begin with), or, on the other tab, every enchantment armour has in the game, which adds all
/// its effects at once. A found effect starts at a strength of 10.
fn pick_effect(ui: &mut egui::Ui, top: &[Effect], effects: &[(Effect, bool)], enchantments: &[(String, Vec<Effect>)]) -> Vec<Effect> {
    let id = ui.id().with("effect-search");
    let (tab_id, worn_id) = (id.with("tab"), id.with("worn"));
    let mut chosen: Vec<Effect> = Vec::new();
    egui::ComboBox::from_id_salt("group-add-effect")
        .selected_text("Add an effect…")
        .width(340.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            let query = search_box(ui, id, &format!("Search {} effects and {} enchantments", effects.len(), enchantments.len()));
            let mut tab: EffectTab = ui.data_mut(|d| d.get_temp(tab_id).unwrap_or(EffectTab::Effects));
            let mut worn_only: bool = ui.data_mut(|d| d.get_temp(worn_id).unwrap_or(true));
            ui.horizontal(|ui| {
                ui.selectable_value(&mut tab, EffectTab::Effects, "Effects");
                ui.selectable_value(&mut tab, EffectTab::Enchantments, "Enchantments");
                if tab == EffectTab::Effects {
                    ui.checkbox(&mut worn_only, "Only ones that work while worn").on_hover_text("Other effects can be added, but they do nothing, or something the game did not mean, on armour.");
                }
            });
            ui.data_mut(|d| {
                d.insert_temp(tab_id, tab);
                d.insert_temp(worn_id, worn_only);
            });
            let hit = |name: &str| query.is_empty() || name.to_lowercase().contains(&query);
            let mut rows: Vec<Row> = Vec::new();
            // What each row's number means: the outfit's effect, a game effect, or an enchantment.
            let mut effect_numbers: Vec<usize> = Vec::new();
            match tab {
                EffectTab::Effects => {
                    let tops: Vec<usize> = (0..top.len()).filter(|&i| hit(&top[i].name)).collect();
                    if !tops.is_empty() {
                        rows.push(Row::Head("In this outfit".into()));
                    }
                    for i in tops {
                        let from = top[i].from.as_deref().map(|f| format!("   (from {f})")).unwrap_or_default();
                        rows.push(Row::Entry(format!("{}{from}", top[i].text()), i));
                    }
                    effect_numbers = (0..effects.len()).filter(|&j| hit(&effects[j].0.name) && (!worn_only || effects[j].1) && !top.iter().any(|t| t.same_effect(&effects[j].0))).collect();
                    if effects.is_empty() {
                        rows.push(Row::Head("Reading the game's effects…".into()));
                    } else if effect_numbers.is_empty() {
                        rows.push(Row::Head("No other effect matches".into()));
                    } else {
                        rows.push(Row::Head(format!("In the game ({})", effect_numbers.len())));
                    }
                    for (n, &j) in effect_numbers.iter().enumerate() {
                        rows.push(Row::Entry(effects[j].0.name.clone(), top.len() + n));
                    }
                }
                EffectTab::Enchantments => {
                    let found: Vec<usize> = (0..enchantments.len()).filter(|&i| hit(&enchantments[i].0) || enchantments[i].1.iter().any(|e| hit(&e.name))).collect();
                    rows.push(Row::Head(if enchantments.is_empty() { "Reading the game's enchantments…".into() } else { format!("Enchantments ({}): adds all their effects", found.len()) }));
                    for i in found {
                        let effects: Vec<String> = enchantments[i].1.iter().map(Effect::text).collect();
                        rows.push(Row::Entry(format!("{}   —   {}", enchantments[i].0, effects.join(", ")), i));
                    }
                }
            }
            if let Some(number) = row_list(ui, &rows) {
                match tab {
                    EffectTab::Effects if number < top.len() => chosen.push(top[number].clone()),
                    EffectTab::Effects => chosen.push(effects[effect_numbers[number - top.len()]].0.clone()),
                    EffectTab::Enchantments => chosen.extend(enchantments[number].1.iter().map(|e| Effect { from: Some(enchantments[number].0.clone()), ..e.clone() })),
                }
                clear_search(ui, id);
                ui.close();
            }
        });
    chosen
}

/// Which kind of item the ingredient search shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    All,
    Misc,
    Ingredients,
}

/// A drop-down with a search box to add an ingredient: the ones in the outfit's recipes first, then every miscellaneous item and alchemy
/// ingredient of the game, narrowed as you type and with the buttons to either kind. A found item starts at a count of 1.
fn pick_ingredient(ui: &mut egui::Ui, salt: &str, top: &[Ingredient], all: &[(Ingredient, bool)]) -> Option<Ingredient> {
    let id = ui.id().with(("ingredient-search", salt));
    let kind_id = id.with("kind");
    let mut chosen = None;
    egui::ComboBox::from_id_salt(("group-add-ingredient", salt))
        .selected_text("Add an ingredient…")
        .width(340.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            let query = search_box(ui, id, &format!("Search {} items", all.len()));
            let mut kind: Kind = ui.data_mut(|d| d.get_temp(kind_id).unwrap_or(Kind::All));
            ui.horizontal(|ui| {
                ui.selectable_value(&mut kind, Kind::All, "All");
                ui.selectable_value(&mut kind, Kind::Misc, "Miscellaneous");
                ui.selectable_value(&mut kind, Kind::Ingredients, "Alchemy ingredients");
            });
            ui.data_mut(|d| d.insert_temp(kind_id, kind));
            let hit = |name: &str| query.is_empty() || name.to_lowercase().contains(&query);
            let right_kind = |alchemy: bool| kind == Kind::All || alchemy == (kind == Kind::Ingredients);
            let same = |a: &Ingredient, b: &Ingredient| a.id == b.id && a.plugin.eq_ignore_ascii_case(&b.plugin);
            let mut rows: Vec<Row> = Vec::new();
            // The outfit's own, unless the kind rules them out (the kind of one is what the game's list says it is).
            let tops: Vec<usize> =
                (0..top.len()).filter(|&i| hit(&top[i].name) && all.iter().find(|(a, _)| same(a, &top[i])).is_none_or(|(_, alchemy)| right_kind(*alchemy))).collect();
            if !tops.is_empty() {
                rows.push(Row::Head("In this outfit".into()));
            }
            for i in tops {
                rows.push(Row::Entry(format!("{} x{}", top[i].name, top[i].count), i));
            }
            let found: Vec<usize> = (0..all.len()).filter(|&j| hit(&all[j].0.name) && right_kind(all[j].1) && !top.iter().any(|t| same(t, &all[j].0))).collect();
            if all.is_empty() {
                rows.push(Row::Head("Reading the game's items…".into()));
            } else if found.is_empty() {
                rows.push(Row::Head("No other item matches".into()));
            } else {
                rows.push(Row::Head(format!("In the game ({})", found.len())));
            }
            for (n, &j) in found.iter().enumerate() {
                let alchemy = if all[j].1 { "   (alchemy)" } else { "" };
                rows.push(Row::Entry(format!("{}{alchemy}", all[j].0.name), top.len() + n));
            }
            if let Some(number) = row_list(ui, &rows) {
                chosen = Some(if number < top.len() { top[number].clone() } else { all[found[number - top.len()]].0.clone() });
                clear_search(ui, id);
                ui.close();
            }
        });
    chosen.map(|c| Ingredient { from: None, ..c })
}

/// A recipe's ingredients as a list to change (a count, a × to take one out) with the picker under it.
fn ingredient_list(ui: &mut egui::Ui, salt: &str, ingredients: &mut Vec<Ingredient>, top: &[Ingredient], choices: Option<&Choices>) {
    let mut remove = None;
    egui::Grid::new(("group-ingredients", salt)).num_columns(4).spacing([10.0, 3.0]).show(ui, |ui| {
        for (i, c) in ingredients.iter_mut().enumerate() {
            ui.label(&c.name);
            ui.add(egui::DragValue::new(&mut c.count).range(1..=9999).speed(0.2));
            ui.weak(c.from.as_deref().map(|f| format!("from {f}")).unwrap_or_else(|| "added".into()));
            if ui.small_button("×").on_hover_text("Take this ingredient out").clicked() {
                remove = Some(i);
            }
            ui.end_row();
        }
    });
    if let Some(i) = remove {
        ingredients.remove(i);
    }
    let present: Vec<(String, u32)> = ingredients.iter().map(|i| (i.plugin.to_ascii_lowercase(), i.id)).collect();
    let top: Vec<Ingredient> = top.iter().filter(|c| !present.contains(&(c.plugin.to_ascii_lowercase(), c.id))).cloned().collect();
    if let Some(c) = pick_ingredient(ui, salt, &top, choices.map(|c| c.items.as_slice()).unwrap_or(&[])) {
        if !present.contains(&(c.plugin.to_ascii_lowercase(), c.id)) {
            ingredients.push(c);
        }
    }
}

/// The window. Returns what the user chose this frame, if anything; the caller keeps the draft until then.
/// `offers` is what the user may add: effects and ingredients from the outfit (shown first), everything else in the game to search once it
/// has been read, and the armours of the outfit to add to the group.
pub fn window(ctx: &egui::Context, draft: &mut Draft, others: &[Group], offers: Offers) -> Option<Outcome> {
    let Offers { effects: available, components, choices, candidates } = offers;
    let mut outcome = None;
    let title = if draft.index.is_some() { "Change the group" } else { "New armour from a group" };
    // The body scrolls when the window is short; Save and Cancel stay under it.
    let body_height = (ctx.content_rect().height() - 170.0).max(160.0);
    egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).default_width(520.0).show(ctx, |ui| {
        egui::ScrollArea::vertical().max_height(body_height).auto_shrink([true, true]).show(ui, |ui| {
        if draft.group.pieces.len() == 1 {
            ui.label("A new armour made from this one, to change: its stats, enchantment and recipes. The original is not changed or removed.");
        } else {
            ui.label("One new armour that is worn as all of these together. The pieces are not changed or removed.");
        }
        ui.add_space(4.0);
        ui.checkbox(&mut draft.group.merged, "One model").on_hover_text(
            "The pieces' models are merged into one model with one list of slots (the ones ticked below). Without it the armour keeps one model per piece, each in its own slot, as groups made before this did.",
        );
        let mut take_out = None;
        let can_remove = draft.group.pieces.len() > 1;
        egui::Grid::new("group-pieces").num_columns(4).spacing([14.0, 3.0]).show(ui, |ui| {
            ui.weak("Piece");
            ui.weak("Slots");
            ui.weak("Rating / weight / value");
            ui.label("");
            ui.end_row();
            for (i, p) in draft.group.pieces.iter().enumerate() {
                ui.label(&p.name);
                ui.label(slot_text(p.slots));
                ui.label(format!("{:.0} / {:.1} / {}", p.rating, p.weight, p.value));
                if ui.add_enabled(can_remove, egui::Button::new("×").small()).on_hover_text("Take this piece out of the group").clicked() {
                    take_out = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = take_out {
            draft.remove_piece(i);
        }
        let addable: Vec<&Candidate> = candidates.iter().filter(|c| !draft.group.pieces.iter().any(|p| p.id == c.piece.id && p.plugin.eq_ignore_ascii_case(&c.piece.plugin))).collect();
        if !addable.is_empty() {
            let mut add = None;
            egui::ComboBox::from_id_salt("group-add-piece").selected_text("Add a piece…").width(300.0).show_ui(ui, |ui| {
                for (i, c) in addable.iter().enumerate() {
                    if ui.selectable_label(false, format!("{}   (slot {})", c.piece.name, slot_text(c.piece.slots))).clicked() {
                        add = Some(i);
                    }
                }
            });
            if let Some(i) = add {
                draft.add_piece(addable[i]);
            }
        } else {
            ui.weak("To add another armour, bring it into the item list first (the Armour tab on the left).");
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Wears in slots");
            ui.strong(slot_text(draft.group.slots()));
            if draft.group.slots.is_some() {
                ui.weak("(changed)");
            }
        });
        egui::CollapsingHeader::new("Change the slots").id_salt("group-slots").show(ui, |ui| {
            ui.weak("Untick a slot the group should not take, so something else can be worn there (47 is the back: backpacks, quivers, cloaks).");
            if draft.group.merged {
                ui.weak("The group is one model: it takes exactly the slots ticked here.");
            } else {
                ui.weak("A piece that was on it moves to a free slot (and says so); tick another slot to choose where it goes.");
            }
            let pieces = draft.group.piece_slots();
            let mask = draft.group.slots();
            let mut click = None;
            egui::Grid::new("group-slot-grid").num_columns(2).spacing([24.0, 2.0]).show(ui, |ui| {
                for n in 0..32u32 {
                    let mut on = mask >> n & 1 == 1;
                    let own = if pieces >> n & 1 == 1 { "" } else { "  (not one of the pieces')" };
                    if ui.checkbox(&mut on, format!("{}  {}{}", 30 + n, SLOT_NAMES[n as usize], own)).changed() {
                        click = Some((30 + n, on));
                    }
                    if n % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
            if let Some((slot, on)) = click {
                draft.set_slot(slot, on);
            }
            if let Some(note) = &draft.slots_note {
                ui.colored_label(ui.visuals().warn_fg_color, note);
            }
            if draft.group.slots.is_some() && ui.button("Use the pieces' slots").clicked() {
                draft.group.slots = None;
                draft.slots_note = None;
            }
        });
        for o in overlaps(&draft.group) {
            ui.colored_label(ui.visuals().warn_fg_color, format!("Same slot: {o}. The game wears one of them there."));
        }
        ui.add_space(6.0);
        egui::Grid::new("group-fields").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Name");
            if ui.add(egui::TextEdit::singleline(&mut draft.group.name).desired_width(300.0)).changed() && !draft.editor_id_by_hand {
                draft.group.editor_id = editor_id_for(&draft.group.name);
            }
            ui.end_row();
            ui.label("Editor ID");
            if ui.add(egui::TextEdit::singleline(&mut draft.group.editor_id).desired_width(300.0)).changed() {
                draft.editor_id_by_hand = true;
            }
            ui.end_row();
            let sums = (
                draft.group.pieces.iter().map(|p| p.value).sum::<u32>(),
                draft.group.pieces.iter().map(|p| p.weight).sum::<f32>(),
                draft.group.pieces.iter().map(|p| p.rating).sum::<f32>(),
            );
            for (label, text, sum) in [
                ("Armour rating", &mut draft.rating, format!("{:.0}", sums.2)),
                ("Weight", &mut draft.weight, format!("{:.1}", sums.1)),
                ("Value", &mut draft.value, sums.0.to_string()),
            ] {
                ui.label(label);
                ui.add(egui::TextEdit::singleline(text).hint_text(format!("{sum} (the pieces' sum)")).desired_width(140.0));
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        ui.strong("Enchantment");
        if draft.effects.is_empty() {
            ui.weak("None. The pieces' own enchantments are not kept unless their effects are here.");
        }
        let mut remove = None;
        egui::Grid::new("group-effects").num_columns(4).spacing([10.0, 3.0]).show(ui, |ui| {
            for (i, e) in draft.effects.iter_mut().enumerate() {
                ui.label(&e.name);
                ui.add(egui::DragValue::new(&mut e.magnitude).range(0.0..=10000.0).speed(0.5).max_decimals(1));
                match (&e.from, e.duration) {
                    (Some(from), 0) => ui.weak(format!("from {from}")),
                    (Some(from), d) => ui.weak(format!("from {from}, {d} s")),
                    (None, 0) => ui.weak("added"),
                    (None, d) => ui.weak(format!("added, {d} s")),
                };
                if ui.small_button("×").on_hover_text("Take this effect out").clicked() {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = remove {
            draft.effects.remove(i);
        }
        for mut e in pick_effect(ui, available, choices.map(|c| c.effects.as_slice()).unwrap_or(&[]), choices.map(|c| c.enchantments.as_slice()).unwrap_or(&[])) {
            e.from = Some(e.from.map(|f| format!("{f}, added")).unwrap_or_else(|| "added".into()));
            draft.effects.push(e);
        }
        if !draft.effects.is_empty() {
            egui::Grid::new("group-ench-name").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                ui.label("Enchantment name");
                ui.add(egui::TextEdit::singleline(&mut draft.ench_name).hint_text("Optional: shown before the effects").desired_width(300.0));
                ui.end_row();
            });
        }
        ui.add_space(6.0);
        ui.checkbox(&mut draft.recipe_on, "Can be made at the forge").on_hover_text("A crafting recipe at the smithing forge. It starts as the pieces' own recipes added up.");
        if draft.recipe_on {
            if draft.ingredients.is_empty() {
                ui.weak("None of the pieces has a forge recipe: add what it takes.");
            }
            ingredient_list(ui, "forge", &mut draft.ingredients, components, choices);
            ui.weak("No conditions: anyone at a forge can make it.");
        }
        ui.add_space(6.0);
        ui.checkbox(&mut draft.temper_on, "Can be improved at the armour workbench").on_hover_text("Without it, the armour is not in the list of what can be improved. It starts as the pieces' own tempering recipes added up.");
        if draft.temper_on {
            if draft.temper_ingredients.is_empty() {
                ui.weak("None of the pieces can be improved: add what it takes (one leather or one ingot is usual).");
            }
            ingredient_list(ui, "temper", &mut draft.temper_ingredients, components, choices);
            ui.weak("Like every armour, improving an enchanted one needs the Arcane Blacksmith perk.");
        }
        ui.add_space(4.0);
        ui.weak("Effects act while it is worn.");
        });
        // Where it goes: a package is a plugin, holding one or more groups.
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Package");
            let named_for_group = draft.group.name.trim().to_string();
            ui.add(egui::TextEdit::singleline(&mut draft.package).hint_text(format!("{named_for_group} (a new one)")).desired_width(220.0));
            let existing = packages(others);
            if !existing.is_empty() {
                egui::ComboBox::from_id_salt("group-package").selected_text("Existing…").show_ui(ui, |ui| {
                    for p in &existing {
                        if ui.selectable_label(draft.package.trim().eq_ignore_ascii_case(p), p).clicked() {
                            draft.package = p.clone();
                        }
                    }
                });
            }
        });
        let typed = draft.package.trim();
        let target = if typed.is_empty() { draft.group.name.trim() } else { typed };
        let others_there = others.iter().enumerate().filter(|(i, o)| Some(*i) != draft.index && o.package.eq_ignore_ascii_case(target)).count();
        let was = draft.index.and_then(|i| others.get(i)).map(|g| g.package.as_str());
        ui.weak(match others_there {
            0 => format!("Put in game writes it to a new plugin, {}.", plugin_name(target)),
            n => format!("Put in game writes it to {}, with {n} other group{}.", plugin_name(target), if n == 1 { "" } else { "s" }),
        });
        if was.is_some_and(|w| !w.eq_ignore_ascii_case(target)) {
            ui.colored_label(ui.visuals().warn_fg_color, "Moving a group to another package gives its armour a new FormID: a save that holds the old item loses it.");
        }
        if let Some(error) = &draft.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        ui.add_space(6.0);
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                match draft.finish(others) {
                    Ok(group) => outcome = Some(Outcome::Save(group)),
                    Err(e) => draft.error = Some(e),
                }
            }
            if ui.button("Cancel").clicked() {
                outcome = Some(Outcome::Cancel);
            }
            if let Some(i) = draft.index {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Remove the group").on_hover_text("The pieces stay; the new armour is no longer made").clicked() {
                        outcome = Some(Outcome::Remove(i));
                    }
                });
            }
        });
    });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        outcome = Some(Outcome::Cancel);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(name: &str, id: u32, slots: u32, value: u32, weight: f32, rating: f32) -> Piece {
        Piece { plugin: "DX Druid Armor.esp".into(), id, name: name.into(), slots, value, weight, rating }
    }

    fn cape_and_belt() -> Vec<Piece> {
        vec![piece("Druid Cape", 0x7d3f, 1 << 16, 36, 1.0, 0.0), piece("Druid Quiver Belt", 0xce22, 1 << 17, 92, 2.0, 6.0)]
    }

    #[test]
    fn a_group_wears_the_slots_of_its_pieces_and_adds_up_their_stats_unless_it_sets_its_own() {
        let mut d = Draft::new(cape_and_belt(), &[], Vec::new(), Vec::new(), Vec::new()).unwrap();
        let g = d.finish(&[]).unwrap();
        assert_eq!(slot_text(g.slots()), "46, 47");
        assert_eq!((g.value(), g.weight(), g.rating()), (128, 3.0, 6.0));
        d.value = "500".into();
        d.weight = "2.5".into();
        let g = d.finish(&[]).unwrap();
        assert_eq!((g.value(), g.weight(), g.rating()), (500, 2.5, 6.0), "a stat set by hand replaces its sum, the others stay sums");
        assert!(overlaps(&g).is_empty());
        let mut two_on_one = g.clone();
        two_on_one.merged = false;
        two_on_one.pieces[1].slots |= 1 << 16;
        assert_eq!(overlaps(&two_on_one), ["Druid Cape and Druid Quiver Belt (slot 46)"]);
    }

    #[test]
    fn a_new_group_is_named_for_its_first_piece_and_gets_the_first_free_id() {
        let d = Draft::new(cape_and_belt(), &[], Vec::new(), Vec::new(), Vec::new()).unwrap();
        assert_eq!(d.group.name, "Druid Cape set");
        assert_eq!(d.group.editor_id, "ArcGroupDruidCapeSet");
        assert_eq!(d.group.object_id, 0x800);
        let first = d.finish(&[]).unwrap();
        let mut second = Draft::new(cape_and_belt(), &[first.clone()], Vec::new(), Vec::new(), Vec::new()).unwrap();
        second.group.editor_id = "ArcGroupOther".into();
        let second = second.finish(&[first.clone()]).unwrap();
        assert_eq!(second.object_id, 0x801, "an ID in use in the package is not given again");
        let mut gone = vec![first.clone(), Group { object_id: 0x801, ..first.clone() }];
        gone.remove(0);
        assert_eq!(next_object_id(&gone), Some(0x800), "an ID freed by removing a group is free again");
        assert_eq!(next_object_id(&(0x800..=0xFFF).map(|id| Group { object_id: id, ..first.clone() }).collect::<Vec<_>>()), None);
    }

    #[test]
    fn mistakes_are_said_and_a_changed_group_may_keep_its_own_editor_id() {
        let mut d = Draft::new(cape_and_belt(), &[], Vec::new(), Vec::new(), Vec::new()).unwrap();
        d.group.name = "  ".into();
        assert!(d.finish(&[]).unwrap_err().contains("name"));
        d.group.name = "Cape and Belt".into();
        d.group.editor_id = "has space".into();
        assert!(d.finish(&[]).unwrap_err().contains("editor ID"));
        d.group.editor_id = "ArcGroupCapeAndBelt".into();
        d.weight = "heavy".into();
        assert!(d.finish(&[]).unwrap_err().contains("Weight"));
        d.weight.clear();
        let saved = d.finish(&[]).unwrap();
        // Another new group can't take its editor ID (in any case); the group itself, changed, can keep it.
        let mut other = Draft::new(cape_and_belt(), &[saved.clone()], Vec::new(), Vec::new(), Vec::new()).unwrap();
        other.group.editor_id = "arcgroupcapeandbelt".into();
        assert!(other.finish(&[saved.clone()]).unwrap_err().contains("Another group"));
        let again = Draft::of(0, &saved);
        assert_eq!(again.finish(&[saved.clone()]).unwrap(), saved);
    }

    fn effect(name: &str, id: u32, magnitude: f32) -> Effect {
        Effect { plugin: "Skyrim.esm".into(), id, name: name.into(), magnitude, area: 0, duration: 0, from: Some("Druid Cape".into()) }
    }

    #[test]
    fn a_group_starts_with_the_effects_of_its_pieces_which_can_be_changed_and_it_gets_an_id_of_its_own_for_them() {
        let effects = vec![effect("Fortify Archery", 0x10, 25.0), effect("Fortify One-Handed", 0x11, 10.0)];
        let mut d = Draft::new(cape_and_belt(), &[], effects.clone(), Vec::new(), Vec::new()).unwrap();
        let g = d.finish(&[]).unwrap();
        let e = g.enchantment.clone().expect("the effects make an enchantment");
        assert_eq!((e.object_id, e.effects.len()), (0x801, 2), "its ID is not the group's own (0x800)");
        // Taking an effect out and changing a strength is what is saved; the ID is kept when the group is changed.
        d.effects.remove(1);
        d.effects[0].magnitude = 40.0;
        d.ench_name = " Cape Enchant ".into();
        let g = d.finish(&[]).unwrap();
        let e = g.enchantment.clone().unwrap();
        assert_eq!((e.effects.len(), e.effects[0].magnitude, e.name.as_str()), (1, 40.0, "Cape Enchant"));
        let again = Draft::of(0, &g);
        assert_eq!(again.finish(&[g.clone()]).unwrap(), g);
        assert_eq!(again.ench_id, Some(e.object_id));
        // The IDs of enchantments are used up like the groups': the next group's is past both.
        assert_eq!(next_object_id(&[g.clone()]), Some(0x802));
        // No effects, no enchantment.
        d.effects.clear();
        assert_eq!(d.finish(&[]).unwrap().enchantment, None);
        assert_eq!(effect("Fortify Archery", 1, 25.0).text(), "Fortify Archery 25");
        assert_eq!(Effect { duration: 30, magnitude: 2.5, ..effect("Frenzy", 2, 0.0) }.text(), "Frenzy 2.5 for 30 s");
    }

    fn ingredient(name: &str, id: u32, count: u32) -> Ingredient {
        Ingredient { plugin: "Skyrim.esm".into(), id, name: name.into(), count, from: None }
    }

    #[test]
    fn the_recipes_of_the_pieces_add_up_item_by_item_and_the_result_can_be_changed_or_switched_off() {
        let cape = vec![ingredient("Leather", 1, 2), ingredient("Taproot", 2, 1)];
        let belt = vec![ingredient("Leather", 1, 2), ingredient("Leather Strips", 3, 2), ingredient("Taproot", 2, 1)];
        let sum = summed(&[("Druid Cape".into(), cape), ("Druid Quiver Belt".into(), belt)]);
        let parts: Vec<(&str, u32, &str)> = sum.iter().map(|i| (i.name.as_str(), i.count, i.from.as_deref().unwrap())).collect();
        assert_eq!(parts, [("Leather", 4, "Druid Cape, Druid Quiver Belt"), ("Taproot", 2, "Druid Cape, Druid Quiver Belt"), ("Leather Strips", 2, "Druid Quiver Belt")]);
        // The group starts with the sum, as a recipe with an ID of its own.
        let mut d = Draft::new(cape_and_belt(), &[], Vec::new(), sum.clone(), Vec::new()).unwrap();
        assert!(d.recipe_on);
        let g = d.finish(&[]).unwrap();
        let r = g.recipe.clone().expect("a recipe");
        assert_eq!((r.object_id, r.ingredients.len()), (0x801, 3), "the group has 0x800");
        // An enchantment and a recipe take an ID each, none the same.
        d.effects = vec![effect("Fortify Archery", 0x10, 25.0)];
        let g = d.finish(&[]).unwrap();
        let (e, r) = (g.enchantment.clone().unwrap(), g.recipe.clone().unwrap());
        let mut ids = vec![g.object_id, e.object_id, r.object_id];
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 3);
        assert_eq!(next_object_id(&[g.clone()]), Some(0x803), "all three are used up");
        // Changed: the count is the user's, and the IDs are kept.
        let mut again = Draft::of(0, &g);
        again.ingredients[0].count = 10;
        let changed = again.finish(&[g.clone()]).unwrap();
        assert_eq!(changed.recipe.as_ref().map(|r| (r.object_id, r.ingredients[0].count)), Some((r.object_id, 10)));
        assert_eq!(changed.enchantment.as_ref().map(|e| e.object_id), Some(e.object_id));
        // Switched off, or with nothing in it, there is no recipe; a count of nothing is refused.
        again.recipe_on = false;
        assert_eq!(again.finish(&[g.clone()]).unwrap().recipe, None);
        again.recipe_on = true;
        again.ingredients.clear();
        assert_eq!(again.finish(&[g.clone()]).unwrap().recipe, None);
        again.ingredients = vec![ingredient("Leather", 1, 0)];
        assert!(again.finish(&[g]).unwrap_err().contains("count"));
    }

    /// One frame of `add` in a headless window with these events.
    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, add: &mut dyn FnMut(&mut egui::Ui)) -> egui::FullOutput {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))), events, ..Default::default() };
        ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| add(ui));
        })
    }

    fn texts(output: &egui::FullOutput) -> String {
        fn walk(shape: &egui::Shape, out: &mut String) {
            match shape {
                egui::Shape::Text(t) => {
                    out.push_str(t.galley.text());
                    out.push('\n');
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = String::new();
        output.shapes.iter().for_each(|s| walk(&s.shape, &mut out));
        out
    }

    fn text_rect(output: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
        fn find(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(t) if t.galley.text().starts_with(text) => Some(t.galley.rect.translate(t.pos.to_vec2())),
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }
        output.shapes.iter().rev().find_map(|s| find(&s.shape, text))
    }

    #[test]
    fn the_effect_picker_lists_the_outfits_first_then_every_effect_and_can_add_a_whole_enchantment() {
        let ctx = egui::Context::default();
        let top = vec![Effect { from: Some("Druid Cape".into()), ..effect("Fortify Stamina", 0x20, 50.0) }];
        let effects: Vec<(Effect, bool)> =
            [("Fortify Archery", 0x10, true), ("Fortify Stamina", 0x20, true), ("Waterbreathing", 0x30, true), ("Resist Fire", 0x40, true), ("Fire Damage", 0x50, false)]
                .iter()
                .map(|(n, id, worn)| (effect(n, *id, 10.0), *worn))
                .collect();
        let enchantments = vec![("Archery and Breath".to_string(), vec![effect("Fortify Archery", 0x10, 25.0), effect("Waterbreathing", 0x30, 5.0)])];
        let mut chosen: Vec<Effect> = Vec::new();
        let mut run = |ctx: &egui::Context, events: Vec<egui::Event>, chosen: &mut Vec<Effect>| {
            frame(ctx, events, &mut |ui| {
                chosen.extend(pick_effect(ui, &top, &effects, &enchantments));
            })
        };
        let click = |ctx: &egui::Context, at: egui::Pos2, chosen: &mut Vec<Effect>, run: &mut dyn FnMut(&egui::Context, Vec<egui::Event>, &mut Vec<Effect>) -> egui::FullOutput| {
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            run(ctx, vec![egui::Event::PointerMoved(at)], chosen);
            run(ctx, vec![button(true)], chosen);
            run(ctx, vec![button(false)], chosen);
        };
        let settle = |ctx: &egui::Context, chosen: &mut Vec<Effect>, run: &mut dyn FnMut(&egui::Context, Vec<egui::Event>, &mut Vec<Effect>) -> egui::FullOutput| {
            run(ctx, vec![], chosen);
            run(ctx, vec![], chosen)
        };
        // Open: the outfit's effect first, with where it came from, and then every effect that works while worn, without typing anything.
        let closed = run(&ctx, vec![], &mut chosen);
        click(&ctx, text_rect(&closed, "Add an effect").expect("the button").center(), &mut chosen, &mut run);
        let open = texts(&settle(&ctx, &mut chosen, &mut run));
        assert!(open.contains("In this outfit") && open.contains("Fortify Stamina 50") && open.contains("Druid Cape"), "{open}");
        assert!(open.contains("Waterbreathing") && open.contains("Fortify Archery") && open.contains("Resist Fire"), "every effect is there to choose from:\n{open}");
        assert!(!open.contains("Fire Damage"), "one that does nothing on armour is not, to begin with:\n{open}");
        // Typing narrows the list, and the outfit's still come first.
        run(&ctx, vec![egui::Event::Text("fort".into())], &mut chosen);
        let typed = texts(&settle(&ctx, &mut chosen, &mut run));
        assert!(typed.contains("Fortify Archery") && !typed.contains("Waterbreathing") && !typed.contains("Resist Fire"), "{typed}");
        assert!(typed.find("Fortify Stamina").unwrap() < typed.find("Fortify Archery").unwrap(), "the outfit's first:\n{typed}");
        // The tick lets any effect through.
        let frame_out = run(&ctx, vec![], &mut chosen);
        click(&ctx, text_rect(&frame_out, "Only ones that work").expect("the tick").min + egui::vec2(-12.0, 6.0), &mut chosen, &mut run);
        for _ in 0..4 {
            run(&ctx, vec![egui::Event::Key { key: egui::Key::Backspace, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }], &mut chosen);
        }
        run(&ctx, vec![egui::Event::Text("fire".into())], &mut chosen);
        let any = texts(&settle(&ctx, &mut chosen, &mut run));
        assert!(any.contains("Fire Damage") && any.contains("Resist Fire"), "{any}");
        // Choosing one found in the list adds it at the default strength.
        let frame_out = run(&ctx, vec![], &mut chosen);
        click(&ctx, text_rect(&frame_out, "Resist Fire").expect("the found effect").center(), &mut chosen, &mut run);
        assert_eq!(chosen.iter().map(|e| (e.name.as_str(), e.magnitude)).collect::<Vec<_>>(), [("Resist Fire", 10.0)]);
    }

    #[test]
    fn an_existing_enchantment_can_be_added_as_all_its_effects() {
        let ctx = egui::Context::default();
        let enchantments = vec![("Archery and Breath".to_string(), vec![effect("Fortify Archery", 0x10, 25.0), effect("Waterbreathing", 0x30, 5.0)]), ("Frost Ward".to_string(), vec![effect("Resist Frost", 0x40, 30.0)])];
        let mut chosen: Vec<Effect> = Vec::new();
        let mut run = |ctx: &egui::Context, events: Vec<egui::Event>, chosen: &mut Vec<Effect>| {
            frame(ctx, events, &mut |ui| {
                chosen.extend(pick_effect(ui, &[], &[], &enchantments));
            })
        };
        let click = |ctx: &egui::Context, at: egui::Pos2, chosen: &mut Vec<Effect>, run: &mut dyn FnMut(&egui::Context, Vec<egui::Event>, &mut Vec<Effect>) -> egui::FullOutput| {
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            run(ctx, vec![egui::Event::PointerMoved(at)], chosen);
            run(ctx, vec![button(true)], chosen);
            run(ctx, vec![button(false)], chosen);
        };
        let closed = run(&ctx, vec![], &mut chosen);
        click(&ctx, text_rect(&closed, "Add an effect").unwrap().center(), &mut chosen, &mut run);
        run(&ctx, vec![], &mut chosen);
        let frame_out = run(&ctx, vec![], &mut chosen);
        click(&ctx, text_rect(&frame_out, "Enchantments").expect("the tab").center(), &mut chosen, &mut run);
        run(&ctx, vec![], &mut chosen);
        let listed = texts(&run(&ctx, vec![], &mut chosen));
        assert!(listed.contains("Archery and Breath") && listed.contains("Fortify Archery 25, Waterbreathing 5") && listed.contains("Frost Ward"), "{listed}");
        // Searching finds an enchantment by one of its effects.
        run(&ctx, vec![egui::Event::Text("breath".into())], &mut chosen);
        run(&ctx, vec![], &mut chosen);
        let found = texts(&run(&ctx, vec![], &mut chosen));
        assert!(found.contains("Archery and Breath") && !found.contains("Frost Ward"), "{found}");
        let frame_out = run(&ctx, vec![], &mut chosen);
        click(&ctx, text_rect(&frame_out, "Archery and Breath").unwrap().center(), &mut chosen, &mut run);
        let got: Vec<(&str, f32, Option<&str>)> = chosen.iter().map(|e| (e.name.as_str(), e.magnitude, e.from.as_deref())).collect();
        assert_eq!(got, [("Fortify Archery", 25.0, Some("Archery and Breath")), ("Waterbreathing", 5.0, Some("Archery and Breath"))], "all its effects, as they are in it");
    }

    #[test]
    fn the_ingredient_picker_can_be_narrowed_to_miscellaneous_items_or_alchemy_ingredients() {
        let ctx = egui::Context::default();
        let top = vec![ingredient("Leather", 1, 2)];
        let all = vec![(ingredient("Leather", 1, 1), false), (ingredient("Iron Ingot", 2, 1), false), (ingredient("Iron Bloom", 3, 1), true), (ingredient("Taproot", 4, 1), true)];
        let mut chosen: Option<Ingredient> = None;
        let mut run = |ctx: &egui::Context, events: Vec<egui::Event>, chosen: &mut Option<Ingredient>| {
            frame(ctx, events, &mut |ui| {
                if let Some(c) = pick_ingredient(ui, "test", &top, &all) {
                    *chosen = Some(c);
                }
            })
        };
        let click = |ctx: &egui::Context, at: egui::Pos2, chosen: &mut Option<Ingredient>, run: &mut dyn FnMut(&egui::Context, Vec<egui::Event>, &mut Option<Ingredient>) -> egui::FullOutput| {
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            run(ctx, vec![egui::Event::PointerMoved(at)], chosen);
            run(ctx, vec![button(true)], chosen);
            run(ctx, vec![button(false)], chosen);
        };
        let closed = run(&ctx, vec![], &mut chosen);
        click(&ctx, text_rect(&closed, "Add an ingredient").unwrap().center(), &mut chosen, &mut run);
        run(&ctx, vec![], &mut chosen);
        let open = texts(&run(&ctx, vec![], &mut chosen));
        assert!(open.contains("Leather x2") && open.contains("Taproot") && open.contains("Iron Ingot") && open.contains("Iron Bloom"), "every item is listed without typing:\n{open}");
        // Typing "o" finds the items with an o in them; the first button narrows to alchemy ingredients.
        run(&ctx, vec![egui::Event::Text("o".into())], &mut chosen);
        run(&ctx, vec![], &mut chosen);
        let all_kinds = texts(&run(&ctx, vec![], &mut chosen));
        assert!(all_kinds.contains("Iron Ingot") && all_kinds.contains("Iron Bloom") && all_kinds.contains("Taproot"), "{all_kinds}");
        let frame_out = run(&ctx, vec![], &mut chosen);
        click(&ctx, text_rect(&frame_out, "Alchemy ingredients").unwrap().center(), &mut chosen, &mut run);
        run(&ctx, vec![], &mut chosen);
        let alchemy = texts(&run(&ctx, vec![], &mut chosen));
        assert!(alchemy.contains("Iron Bloom") && alchemy.contains("Taproot") && !alchemy.contains("Iron Ingot"), "{alchemy}");
        let frame_out = run(&ctx, vec![], &mut chosen);
        click(&ctx, text_rect(&frame_out, "Miscellaneous").unwrap().center(), &mut chosen, &mut run);
        run(&ctx, vec![], &mut chosen);
        let misc = texts(&run(&ctx, vec![], &mut chosen));
        assert!(misc.contains("Iron Ingot") && !misc.contains("Iron Bloom") && !misc.contains("Taproot"), "{misc}");
        // Choosing one gives it at a count of 1.
        let frame_out = run(&ctx, vec![], &mut chosen);
        click(&ctx, text_rect(&frame_out, "Iron Ingot").unwrap().center(), &mut chosen, &mut run);
        let got = chosen.expect("an ingredient was chosen");
        assert_eq!((got.name.as_str(), got.id, got.count), ("Iron Ingot", 2, 1));
    }

    #[test]
    fn improving_the_armour_is_a_recipe_of_its_own_that_starts_as_the_pieces_and_can_be_switched_off() {
        let temper = vec![ingredient("Leather", 1, 2)];
        let forge = vec![ingredient("Leather", 1, 4), ingredient("Taproot", 2, 2)];
        let mut d = Draft::new(cape_and_belt(), &[], Vec::new(), forge, temper.clone()).unwrap();
        assert!(d.recipe_on && d.temper_on);
        let g = d.finish(&[]).unwrap();
        let (r, t) = (g.recipe.clone().unwrap(), g.tempering.clone().unwrap());
        assert_eq!(t.ingredients, temper);
        let mut ids = vec![g.object_id, r.object_id, t.object_id];
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 3, "the group, its recipe and its tempering recipe each have an ID");
        assert_eq!(next_object_id(&[g.clone()]), Some(0x803));
        // Changed: the ID is kept. Off, or empty: none.
        let mut again = Draft::of(0, &g);
        again.temper_ingredients[0].count = 3;
        assert_eq!(again.finish(&[g.clone()]).unwrap().tempering.map(|t| (t.object_id, t.ingredients[0].count)), Some((t.object_id, 3)));
        again.temper_on = false;
        assert_eq!(again.finish(&[g.clone()]).unwrap().tempering, None);
        again.temper_on = true;
        again.temper_ingredients.clear();
        assert_eq!(again.finish(&[g.clone()]).unwrap().tempering, None);
        // None of the pieces can be improved: it starts off, and a group saved before this had none.
        let none = Draft::new(cape_and_belt(), &[], Vec::new(), Vec::new(), Vec::new()).unwrap();
        assert!(!none.temper_on);
    }

    #[test]
    fn a_package_is_a_plugin_of_its_own_and_the_ids_of_its_groups_are_its_own_too() {
        // Names: the plugin has the package's name, which can't be one that is not a file name.
        assert_eq!(plugin_name("Druid Assassin"), "Arcanaeum Group Druid Assassin.esp");
        assert!(check_package("Druid Assassin").is_ok() && check_package("Boots & Gloves").is_ok());
        for bad in ["", " lead", "trail ", ".dot", "a/b", "a\\b", "what?", "a:b", "x".repeat(61).as_str()] {
            assert!(check_package(bad).is_err(), "{bad:?}");
        }
        // A group with no package typed goes in a new one named like it; typed, in that one, in the spelling it already has.
        let mut d = Draft::new(cape_and_belt(), &[], Vec::new(), Vec::new(), Vec::new()).unwrap();
        d.group.name = "Cape and Belt".into();
        d.group.editor_id = "ArcGroupCapeAndBelt".into();
        let first = d.finish(&[]).unwrap();
        assert_eq!((first.package.as_str(), first.object_id), ("Cape and Belt", 0x800));
        let mut second = Draft::new(cape_and_belt(), &[first.clone()], Vec::new(), Vec::new(), Vec::new()).unwrap();
        second.group.editor_id = "ArcGroupSecond".into();
        second.package = "cape and belt".into();
        let g2 = second.finish(&[first.clone()]).unwrap();
        assert_eq!((g2.package.as_str(), g2.object_id), ("Cape and Belt", 0x801), "the same package: the next ID is free after the first group's");
        // Another package starts at 0x800 again.
        let mut third = Draft::new(cape_and_belt(), &[first.clone(), g2.clone()], Vec::new(), Vec::new(), Vec::new()).unwrap();
        third.group.editor_id = "ArcGroupThird".into();
        third.package = "Boots".into();
        let g3 = third.finish(&[first.clone(), g2.clone()]).unwrap();
        assert_eq!((g3.package.as_str(), g3.object_id), ("Boots", 0x800), "a package has IDs of its own");
        assert_eq!(packages(&[first.clone(), g2.clone(), g3.clone()]), ["Cape and Belt", "Boots"]);
        // Moving a group takes it from a package, and an ID the new one already uses is replaced.
        let all = vec![first.clone(), g2.clone(), g3.clone()];
        let mut moved = Draft::of(1, &g2);
        moved.package = "Boots".into();
        let m = moved.finish(&all).unwrap();
        assert_eq!((m.package.as_str(), m.object_id), ("Boots", 0x801), "0x801 was free in Boots: kept");
        let mut clash = Draft::of(0, &first);
        clash.package = "Boots".into();
        let c = clash.finish(&all).unwrap();
        assert_eq!((c.package.as_str(), c.object_id), ("Boots", 0x801), "0x800 is used there, so the next free one");
        // An invalid package name is said.
        let mut bad = Draft::of(0, &first);
        bad.package = "a/b".into();
        assert!(bad.finish(&all).unwrap_err().contains("package"));
    }

    #[test]
    fn groups_saved_before_packages_are_each_in_a_package_named_like_them() {
        let dir = std::env::temp_dir().join(format!("arcanaeum-groups-pkg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("groups.json"), r#"{"format":"arcanaeum-groups","version":1,"groups":[{"object_id":2048,"editor_id":"ArcGroupOld","name":"Old Armour","pieces":[],"value":null,"weight":null,"rating":null}]}"#).unwrap();
        assert_eq!(read(&dir)[0].package, "Old Armour");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_group_of_one_armour_is_a_copy_to_change() {
        let one = vec![cape_and_belt().remove(0)];
        let mut d = Draft::new(one, &[], vec![effect("Fortify Stamina", 0x20, 50.0)], vec![ingredient("Leather", 1, 2)], Vec::new()).unwrap();
        assert_eq!((d.group.name.as_str(), d.group.editor_id.as_str()), ("Druid Cape copy", "ArcGroupDruidCapeCopy"));
        // Its stats start as the piece's, and what is changed is the copy's.
        d.value = "500".into();
        d.effects[0].magnitude = 80.0;
        let g = d.finish(&[]).unwrap();
        assert_eq!((g.pieces.len(), g.value(), g.weight(), g.rating()), (1, 500, 1.0, 0.0));
        assert_eq!(g.enchantment.unwrap().effects[0].magnitude, 80.0);
        assert!(g.recipe.is_some());
    }

    fn candidate(name: &str, id: u32, slots: u32, effects: Vec<Effect>, forge: Vec<Ingredient>, temper: Vec<Ingredient>) -> Candidate {
        Candidate { piece: Piece { plugin: "DX Druid Armor.esp".into(), id, name: name.into(), slots, value: 10, weight: 1.0, rating: 2.0 }, effects, ingredients: forge, tempering: temper }
    }

    #[test]
    fn an_armour_can_be_added_to_a_group_and_taken_out_again() {
        let belt = candidate(
            "Quiver Belt",
            0x30,
            1 << 17,
            vec![Effect { from: Some("Quiver Belt".into()), ..effect("Fortify Archery", 0x10, 25.0) }],
            vec![ingredient("Leather", 1, 2), ingredient("Strips", 3, 2)],
            vec![ingredient("Leather", 1, 1)],
        );
        // A group of the cape, with a recipe (leather 2) and no tempering, is added the belt.
        let mut d = Draft::new(vec![cape_and_belt().remove(0)], &[], Vec::new(), vec![ingredient("Leather", 1, 2)], Vec::new()).unwrap();
        d.ingredients[0].from = Some("Druid Cape".into());
        d.value = "500".into();
        d.add_piece(&belt);
        assert_eq!(d.group.pieces.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Druid Cape", "Quiver Belt"]);
        assert_eq!(slot_text(d.group.slots()), "46, 47");
        assert_eq!(d.effects.len(), 1, "its effect comes with it");
        let parts: Vec<(&str, u32, &str)> = d.ingredients.iter().map(|i| (i.name.as_str(), i.count, i.from.as_deref().unwrap())).collect();
        assert_eq!(parts, [("Leather", 4, "Druid Cape, Quiver Belt"), ("Strips", 2, "Quiver Belt")], "what it needs is added to what the group needs");
        assert!(d.temper_on && d.temper_ingredients.len() == 1, "a recipe with nothing in it comes on with the piece's");
        assert_eq!(d.value, "500", "a stat set by hand is left alone");
        // Adding it again does nothing.
        d.add_piece(&belt);
        assert_eq!((d.group.pieces.len(), d.effects.len(), d.ingredients[0].count), (2, 1, 4));
        // Taking it out takes what came from it alone; what it shared stays for the user to change.
        d.remove_piece(1);
        assert_eq!(d.group.pieces.len(), 1);
        assert!(d.effects.is_empty() && d.temper_ingredients.is_empty());
        assert_eq!(d.ingredients.iter().map(|i| (i.name.as_str(), i.count)).collect::<Vec<_>>(), [("Leather", 4)]);
        // The last piece stays.
        d.remove_piece(0);
        assert_eq!(d.group.pieces.len(), 1);
    }

    #[test]
    fn a_group_can_leave_a_slot_so_something_else_can_be_worn_there() {
        // The cape is on slot 46 and the belt on 47 (the back, where backpacks go). A group of one model per piece, as before merging.
        let mut d = Draft::new(cape_and_belt(), &[], Vec::new(), Vec::new(), Vec::new()).unwrap();
        d.group.merged = false;
        let slot = |n: u32| 1u32 << (n - 30);
        assert_eq!(d.finish(&[]).unwrap().slots, None, "as the pieces are: nothing is changed");
        // Leaving 47 with nothing to take instead would leave the belt with no slot: said, and not saved.
        d.group.slots = Some(slot(46));
        let err = d.finish(&[]).unwrap_err();
        assert!(err.contains("Druid Quiver Belt") && err.contains("no slot"), "{err}");
        // Taking slot 60 instead gives the belt somewhere to go; the cape is left as it was.
        d.group.slots = Some(slot(46) | slot(60));
        let g = d.finish(&[]).unwrap();
        assert_eq!(slot_text(g.slots()), "46, 60");
        let [cape, belt] = [&g.pieces[0], &g.pieces[1]];
        assert_eq!((slot_text(g.slots_of(cape)), slot_text(g.slots_of(belt))), ("46".to_string(), "60".to_string()));
        assert!(overlaps(&g).is_empty());
        // Ticking back what the pieces take is the pieces' own again, and a group with no slot at all is refused.
        d.group.slots = Some(slot(46) | slot(47));
        assert_eq!(d.finish(&[]).unwrap().slots, None);
        d.group.slots = Some(0);
        assert!(d.finish(&[]).unwrap_err().contains("slot"));
        // Only taking a slot more gives it to every piece, and the two now share it: said.
        d.group.slots = Some(slot(46) | slot(47) | slot(60));
        let g = d.finish(&[]).unwrap();
        assert_eq!(overlaps(&g), ["Druid Cape and Druid Quiver Belt (slot 60)"]);
        // A group saved before slots could be changed has none changed.
        assert_eq!(serde_json::from_str::<Group>(r#"{"object_id":2048,"editor_id":"X","name":"X","pieces":[],"value":null,"weight":null,"rating":null}"#).unwrap().slots, None);
    }

    #[test]
    fn unticking_a_slot_moves_the_piece_that_was_on_it_to_a_free_one() {
        let slot = |n: u32| 1u32 << (n - 30);
        let mut d = Draft::new(cape_and_belt(), &[], Vec::new(), Vec::new(), Vec::new()).unwrap();
        d.group.merged = false;
        // The belt is on 47, the back. Unticking it moves the belt to a free slot, and says so; the cape is left alone.
        d.set_slot(47, false);
        let g = d.finish(&[]).unwrap();
        assert_eq!(slot_text(g.slots()), "46, 60");
        assert_eq!((slot_text(g.slots_of(&g.pieces[0])), slot_text(g.slots_of(&g.pieces[1]))), ("46".into(), "60".into()));
        assert!(d.slots_note.as_deref().unwrap().contains("Druid Quiver Belt moved to slot 60"), "{:?}", d.slots_note);
        // Ticking another slot puts it there instead (60 is given back by ticking it off: the belt then goes to the next free one).
        d.set_slot(48, true);
        d.set_slot(60, false);
        let g = d.finish(&[]).unwrap();
        assert_eq!(slot_text(g.slots()), "46, 48");
        // Ticking 47 again, and everything is as the pieces are.
        d.set_slot(47, true);
        d.set_slot(48, false);
        assert_eq!(d.finish(&[]).unwrap().slots, None);
        // A piece already on 60 does not get it twice: the next free slot is used.
        let mut with_60 = cape_and_belt();
        with_60.push(Piece { slots: slot(60), name: "Pirate Belt".into(), id: 9, ..with_60[0].clone() });
        let mut d = Draft::new(with_60, &[], Vec::new(), Vec::new(), Vec::new()).unwrap();
        d.group.merged = false;
        d.set_slot(47, false);
        assert!(d.slots_note.as_deref().unwrap().contains("slot 61"), "{:?}", d.slots_note);
        // No slot left to give: nothing is ticked, and saving says so.
        let mut full = Draft::new(cape_and_belt(), &[], Vec::new(), Vec::new(), Vec::new()).unwrap();
        full.group.merged = false;
        full.group.pieces[0].slots = [60u32, 61, 48, 56, 57, 58, 59, 49].iter().fold(slot(46), |m, n| m | slot(*n));
        full.set_slot(47, false);
        assert_eq!(full.slots_note, None);
        assert!(full.finish(&[]).unwrap_err().contains("no slot"));
    }

    #[test]
    fn a_merged_group_takes_exactly_the_slots_that_are_ticked() {
        // One model: unticking 47 just removes it, nothing moves, and the pieces do not clash with each other.
        let slot = |n: u32| 1u32 << (n - 30);
        let mut d = Draft::new(cape_and_belt(), &[], Vec::new(), Vec::new(), Vec::new()).unwrap();
        assert!(d.group.merged, "new groups are one model");
        d.set_slot(47, false);
        assert_eq!(d.slots_note, None);
        let g = d.finish(&[]).unwrap();
        assert_eq!(g.slots(), slot(46), "just what is ticked");
        // Two pieces on one slot are no clash when they are one model.
        let mut shared = cape_and_belt();
        shared[1].slots = shared[0].slots;
        let g = Draft::new(shared, &[], Vec::new(), Vec::new(), Vec::new()).unwrap().finish(&[]).unwrap();
        assert!(overlaps(&g).is_empty());
        // A group saved before merging stays as it was.
        assert!(!serde_json::from_str::<Group>(r#"{"object_id":2048,"editor_id":"X","name":"X","pieces":[],"value":null,"weight":null,"rating":null}"#).unwrap().merged);
    }

    #[test]
    fn groups_saved_before_enchantments_still_load() {
        let dir = std::env::temp_dir().join(format!("arcanaeum-groups-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("groups.json"), r#"{"format":"arcanaeum-groups","version":1,"groups":[{"object_id":2048,"editor_id":"ArcGroupOld","name":"Old","pieces":[],"value":null,"weight":null,"rating":null}]}"#).unwrap();
        let groups = read(&dir);
        assert_eq!((groups.len(), groups[0].enchantment.clone()), (1, None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn groups_are_kept_in_a_file_beside_the_edits_and_the_file_goes_when_there_are_none() {
        let dir = std::env::temp_dir().join(format!("arcanaeum-groups-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(read(&dir).is_empty());
        let mut d = Draft::new(cape_and_belt(), &[], Vec::new(), Vec::new(), Vec::new()).unwrap();
        d.weight = "2.5".into();
        let g = d.finish(&[]).unwrap();
        write(&dir, &[g.clone()]).unwrap();
        assert_eq!(read(&dir), vec![g]);
        write(&dir, &[]).unwrap();
        assert!(!dir.join("groups.json").exists());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("groups.json"), "not json").unwrap();
        assert!(read(&dir).is_empty(), "a damaged file is no groups, not a crash");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
