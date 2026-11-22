//! Groups (ADR-0051): one new armour made of several armours, worn as all their addons together.
//!
//! A group is kept in `arcanaeum-edits/groups.json` beside the saved edits: its name and editor ID, the armours it combines, stats that
//! are the pieces' sums unless it sets its own, and the ID of its record in the plugin (given once and kept: a save that holds the
//! item refers to it). This module has what a group *is* (the data, the file, the checks) and the window that makes and edits one; the
//! list and the buttons that open the window are the preview's, and writing the plugin is `skyplug-core`'s `group_plugin`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The plugin the groups are written to.
pub const PLUGIN: &str = "Arcanaeum Groups.esp";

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
}

impl Group {
    /// The slots of all its pieces.
    pub fn slots(&self) -> u32 {
        self.pieces.iter().fold(0, |all, p| all | p.slots)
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

/// The slot numbers of a bit set: "46, 47".
pub fn slot_text(slots: u32) -> String {
    (0..32).filter(|b| slots >> b & 1 == 1).map(|b| (30 + b).to_string()).collect::<Vec<_>>().join(", ")
}

/// Pairs of pieces that cover a slot in common, as "A and B (slot 46)": the game wears one of them there.
pub fn overlaps(pieces: &[Piece]) -> Vec<String> {
    let mut out = Vec::new();
    for (i, a) in pieces.iter().enumerate() {
        for b in &pieces[i + 1..] {
            let shared = a.slots & b.slots;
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
    groups.iter().flat_map(|g| std::iter::once(g.object_id).chain(g.enchantment.as_ref().map(|e| e.object_id)))
}

/// The first free ID of a light plugin's range, or `None` when all are used.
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
    serde_json::from_value(json["groups"].clone()).unwrap_or_default()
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
    pub fn new(pieces: Vec<Piece>, groups: &[Group], effects: Vec<Effect>) -> Result<Self, String> {
        let object_id = next_object_id(groups).ok_or("The plugin has no room for another group")?;
        let name = format!("{} set", pieces.first().map(|p| p.name.as_str()).unwrap_or("New"));
        let group = Group { object_id, editor_id: editor_id_for(&name), name, pieces, value: None, weight: None, rating: None, enchantment: None };
        Ok(Self { index: None, group, value: String::new(), weight: String::new(), rating: String::new(), ench_name: String::new(), effects, ench_id: None, editor_id_by_hand: false, error: None })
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
            editor_id_by_hand: true,
            group: group.clone(),
            error: None,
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
        g.enchantment = if self.effects.is_empty() {
            None
        } else {
            // Its ID is the one it had, or the first free one that is not the group's own.
            let mut used: std::collections::HashSet<u32> = others.iter().enumerate().filter(|(i, _)| Some(*i) != self.index).flat_map(|(_, o)| ids_used(std::slice::from_ref(o)).collect::<Vec<_>>()).collect();
            used.insert(g.object_id);
            let object_id = self.ench_id.filter(|id| !used.contains(id)).or_else(|| (FIRST_ID..=LAST_ID).find(|id| !used.contains(id))).ok_or("The plugin has no room for the enchantment")?;
            Some(Enchant { object_id, name, effects: self.effects.clone() })
        };
        Ok(g)
    }
}

/// The window. Returns what the user chose this frame, if anything; the caller keeps the draft until then.
/// `available` are effects the user may add (those of the other items in the list).
pub fn window(ctx: &egui::Context, draft: &mut Draft, others: &[Group], available: &[Effect]) -> Option<Outcome> {
    let mut outcome = None;
    let title = if draft.index.is_some() { "Change the group" } else { "New armour from a group" };
    egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).default_width(520.0).show(ctx, |ui| {
        ui.label("One new armour that is worn as all of these together. The pieces are not changed or removed.");
        ui.add_space(4.0);
        egui::Grid::new("group-pieces").num_columns(3).spacing([14.0, 3.0]).show(ui, |ui| {
            ui.weak("Piece");
            ui.weak("Slots");
            ui.weak("Rating / weight / value");
            ui.end_row();
            for p in &draft.group.pieces {
                ui.label(&p.name);
                ui.label(slot_text(p.slots));
                ui.label(format!("{:.0} / {:.1} / {}", p.rating, p.weight, p.value));
                ui.end_row();
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Wears in slots");
            ui.strong(slot_text(draft.group.slots()));
        });
        for o in overlaps(&draft.group.pieces) {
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
        let addable: Vec<&Effect> = available.iter().filter(|a| !draft.effects.iter().any(|e| e.same_effect(a) && e.magnitude == a.magnitude)).collect();
        if !addable.is_empty() {
            let mut add = None;
            egui::ComboBox::from_id_salt("group-add-effect").selected_text("Add an effect…").width(260.0).show_ui(ui, |ui| {
                for (i, a) in addable.iter().enumerate() {
                    let from = a.from.as_deref().map(|f| format!("  (from {f})")).unwrap_or_default();
                    if ui.selectable_label(false, format!("{}{from}", a.text())).clicked() {
                        add = Some(i);
                    }
                }
            });
            if let Some(i) = add {
                let mut e = addable[i].clone();
                e.from = Some(e.from.map(|f| format!("{f}, added")).unwrap_or_else(|| "added".into()));
                draft.effects.push(e);
            }
        }
        if !draft.effects.is_empty() {
            egui::Grid::new("group-ench-name").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                ui.label("Enchantment name");
                ui.add(egui::TextEdit::singleline(&mut draft.ench_name).hint_text("Optional: shown before the effects").desired_width(300.0));
                ui.end_row();
            });
        }
        ui.add_space(4.0);
        ui.weak(format!("Put in game writes it to {PLUGIN}. Effects act while it is worn."));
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
        let mut d = Draft::new(cape_and_belt(), &[], Vec::new()).unwrap();
        let g = d.finish(&[]).unwrap();
        assert_eq!(slot_text(g.slots()), "46, 47");
        assert_eq!((g.value(), g.weight(), g.rating()), (128, 3.0, 6.0));
        d.value = "500".into();
        d.weight = "2.5".into();
        let g = d.finish(&[]).unwrap();
        assert_eq!((g.value(), g.weight(), g.rating()), (500, 2.5, 6.0), "a stat set by hand replaces its sum, the others stay sums");
        assert!(overlaps(&g.pieces).is_empty());
        let mut two_on_one = cape_and_belt();
        two_on_one[1].slots |= 1 << 16;
        assert_eq!(overlaps(&two_on_one), ["Druid Cape and Druid Quiver Belt (slot 46)"]);
    }

    #[test]
    fn a_new_group_is_named_for_its_first_piece_and_gets_the_first_free_id() {
        let d = Draft::new(cape_and_belt(), &[], Vec::new()).unwrap();
        assert_eq!(d.group.name, "Druid Cape set");
        assert_eq!(d.group.editor_id, "ArcGroupDruidCapeSet");
        assert_eq!(d.group.object_id, 0x800);
        let first = d.finish(&[]).unwrap();
        let second = Draft::new(cape_and_belt(), &[first.clone()], Vec::new()).unwrap();
        assert_eq!(second.group.object_id, 0x801, "an ID in use is not given again");
        let mut gone = vec![first.clone(), Group { object_id: 0x801, ..first.clone() }];
        gone.remove(0);
        assert_eq!(next_object_id(&gone), Some(0x800), "an ID freed by removing a group is free again");
        assert_eq!(next_object_id(&(0x800..=0xFFF).map(|id| Group { object_id: id, ..first.clone() }).collect::<Vec<_>>()), None);
    }

    #[test]
    fn mistakes_are_said_and_a_changed_group_may_keep_its_own_editor_id() {
        let mut d = Draft::new(cape_and_belt(), &[], Vec::new()).unwrap();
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
        let mut other = Draft::new(cape_and_belt(), &[saved.clone()], Vec::new()).unwrap();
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
        let mut d = Draft::new(cape_and_belt(), &[], effects.clone()).unwrap();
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
        let mut d = Draft::new(cape_and_belt(), &[], Vec::new()).unwrap();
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
