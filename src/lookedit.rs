//! The look editor in the preview's Character tab (ADR-0060): the head parts, colours, sliders and presets of a plugin's character. It
//! holds and shows them; the preview draws them, and saving keeps them in a file beside the edited meshes. It never writes to a plugin.

use std::path::Path;

use skyplug_core::armour::FormKey;
use skyplug_core::face::{Face, SLIDER_SHAPES, UNSET};
use skyplug_core::hair::{HairCatalog, PartKind};
use skyplug_core::outfit::WornItem;
use skyplug_core::paint::{Area, Overlay, TintLayer};

const FORMAT: &str = "arcanaeum-look";
/// The parts that can be chosen, with what they are called.
const KINDS: [(PartKind, &str); 5] =
    [(PartKind::Hair, "Hair"), (PartKind::Eyes, "Eyes"), (PartKind::Eyebrows, "Brows"), (PartKind::FacialHair, "Beard"), (PartKind::Scar, "Scar")];
/// The presets that do something, and the shape they pick from (`face::PRESET_SHAPES`).
const PRESETS: [(usize, &str); 3] = [(0, "Nose"), (2, "Eyes"), (3, "Mouth")];

/// Everything about a character that can be adjusted.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Adjusted {
    pub face: Face,
    pub weight: f32,
    pub worn: Vec<WornItem>,
    pub overlays: Vec<Overlay>,
}

/// What the load order has to choose from, for one sex.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choices {
    pub parts: Vec<(PartKind, FormKey, String)>,
    pub colours: Vec<(FormKey, String, [u8; 3])>,
}

impl Choices {
    pub fn read(heads: &HairCatalog, female: bool) -> Self {
        let fits = |p: &&skyplug_core::hair::Hair| !p.extra_part && (if female { p.female } else { p.male }) && KINDS.iter().any(|(k, _)| *k == p.kind);
        let parts = heads.all().iter().filter(fits).map(|p| (p.kind, p.key.clone(), p.label().to_string())).collect();
        // The colour records are for feathers and the like too: the ones that say hair come first.
        let mut colours = heads.colours();
        colours.sort_by_key(|(_, name, _)| !name.to_lowercase().contains("hair"));
        Choices { parts, colours }
    }
}

/// What the worker found out about the character, for the editor.
#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    pub now: Adjusted,
    pub tints: Vec<TintLayer>,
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
    pub tints: Vec<TintLayer>,
    choices: Choices,
    picking: Option<PartKind>,
    filter: String,
    outcome: Option<Result<String, String>>,
}

impl LookEditor {
    pub fn new(key: FormKey, name: String, opened: Opened) -> Self {
        let Opened { now, tints, choices } = opened;
        LookEditor { key, name, face: now.face.clone(), weight: now.weight, before: now, tints, choices, picking: None, filter: String::new(), outcome: None }
    }

    fn now(&self, worn: Vec<WornItem>, overlays: &[Overlay]) -> Adjusted {
        Adjusted { face: self.face.clone(), weight: self.weight, worn, overlays: overlays.to_vec() }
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

    fn part(&self, kind: PartKind) -> Option<&(PartKind, FormKey, String)> {
        self.choices.parts.iter().find(|(k, key, _)| *k == kind && self.face.parts.contains(key))
    }

    /// Put a part in place of the one of its kind, or take that one away.
    fn set_part(&mut self, kind: PartKind, part: Option<FormKey>) {
        let choices = &self.choices.parts;
        self.face.parts.retain(|p| !choices.iter().any(|(k, key, _)| *k == kind && key == p));
        self.face.parts.extend(part);
    }

    pub fn describe(&self, worn: Vec<WornItem>, overlays: &[Overlay]) -> serde_json::Value {
        let parts: serde_json::Map<_, _> = KINDS.iter().filter_map(|(k, name)| Some((name.to_lowercase(), self.part(*k)?.2.clone().into()))).collect();
        serde_json::json!({
            "plugin": self.key.plugin, "id": format!("{:06X}", self.key.id), "name": self.name, "race": self.face.race, "weight": self.weight,
            "parts": parts, "sliders": self.face.sliders.iter().zip(SLIDER_SHAPES).map(|(v, (up, _))| (up.to_string(), serde_json::json!(v))).collect::<serde_json::Map<_, _>>(),
            "presets": self.face.presets, "changed": self.is_changed(worn, overlays), "saved": self.outcome.as_ref().map(|o| o.is_ok()),
        })
    }

    /// Change something as the control socket asks: `slider=NAME value=`, `preset=nose|eyes|mouth value=`, `part=hair|… name=TEXT`,
    /// `hair_color=TEXT`, `skin=RRGGBB`, `weight=`.
    pub fn remote(&mut self, args: &serde_json::Value) -> Result<Asked, String> {
        let text = |k: &str| args[k].as_str();
        let num = |k: &str| args[k].as_f64().or_else(|| args[k].as_str()?.parse().ok());
        let mut asked = Asked::default();
        if let Some(name) = text("slider") {
            let i = SLIDER_SHAPES.iter().position(|(a, b)| a.eq_ignore_ascii_case(name) || b.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no slider {name:?}"))?;
            let v = num("value").ok_or("slider needs value=")?.clamp(-1.0, 1.0) as f32;
            *self.face.sliders.get_mut(i).ok_or("this character has no sliders")? = if SLIDER_SHAPES[i].1.eq_ignore_ascii_case(name) { -v } else { v };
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
            let of_kind = || self.choices.parts.iter().filter(|(k, ..)| k == kind);
            let found = of_kind().find(|(.., n)| n.to_lowercase() == want).or_else(|| of_kind().find(|(.., n)| n.to_lowercase().contains(&want)));
            let key = found.ok_or_else(|| format!("no {name} called {want:?}"))?.1.clone();
            self.set_part(*kind, Some(key));
            asked.parts = true;
        }
        if let Some(want) = text("hair_color") {
            let found = self.choices.colours.iter().find(|(_, n, _)| n.to_lowercase().contains(&want.to_lowercase()));
            self.face.hair_colour = Some(found.ok_or_else(|| format!("no colour {want:?}"))?.0.clone());
            asked.shapes = true;
        }
        if let Some(hex) = text("skin") {
            let n = u32::from_str_radix(hex.trim_start_matches('#'), 16).map_err(|_| "skin is RRGGBB")?;
            self.face.skin_tone = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
            asked.shapes = true;
        }
        if let Some(v) = num("weight") {
            self.weight = v.clamp(0.0, 100.0) as f32;
            asked.weight = true;
        }
        Ok(asked)
    }

    /// `changed` says whether anything, clothes and paint too, differs from what is saved.
    pub fn ui(&mut self, ui: &mut egui::Ui, changed: bool) -> Asked {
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
        egui::Grid::new("look-parts").num_columns(2).show(ui, |ui| {
            for (kind, name) in KINDS {
                if !self.choices.parts.iter().any(|(k, ..)| *k == kind) {
                    continue;
                }
                ui.label(name);
                let label = self.part(kind).map_or("None", |(.., n)| n);
                if ui.add(egui::Button::selectable(self.picking == Some(kind), label).truncate()).clicked() {
                    self.picking = if self.picking == Some(kind) { None } else { Some(kind) };
                    self.filter.clear();
                }
                ui.end_row();
            }
            ui.label("Hair Colour");
            let current = self.face.hair_colour.as_ref().and_then(|k| self.choices.colours.iter().find(|(c, ..)| c == k));
            let mut chosen = None;
            egui::ComboBox::from_id_salt("look-hair-colour").selected_text(current.map_or("None", |(_, n, _)| n)).show_ui(ui, |ui| {
                for (key, name, [r, g, b]) in &self.choices.colours {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 2.0, egui::Color32::from_rgb(*r, *g, *b));
                        if ui.selectable_label(self.face.hair_colour.as_ref() == Some(key), name).clicked() {
                            chosen = Some(key.clone());
                        }
                    });
                }
            });
            if chosen.is_some() {
                self.face.hair_colour = chosen;
                asked.shapes = true;
            }
            ui.end_row();
            ui.label("Skin");
            asked.shapes |= ui.color_edit_button_srgb(&mut self.face.skin_tone).changed();
            ui.end_row();
            ui.label("Weight");
            asked.weight = ui.add(egui::Slider::new(&mut self.weight, 0.0..=100.0).fixed_decimals(0)).on_hover_text("The preview draws the lightest body below 50 and the fullest from 50 up; the game draws what is between").changed();
            ui.end_row();
        });
        if let Some(kind) = self.picking {
            asked.parts |= self.list_ui(ui, kind);
        }
        egui::CollapsingHeader::new("Face Shape").default_open(true).show(ui, |ui| {
            egui::Grid::new("look-shape").num_columns(2).show(ui, |ui| {
                for (i, name) in PRESETS {
                    let Some(v) = self.face.presets.get_mut(i) else { continue };
                    ui.label(format!("{name} Type"));
                    asked.shapes |= ui.add(egui::DragValue::new(v).range(-1..=40).speed(0.1)).on_hover_text("One of the race's ready-made shapes, by number. A number the race hasn't got changes nothing.").changed();
                    ui.end_row();
                }
                for (v, (up, _)) in self.face.sliders.iter_mut().zip(SLIDER_SHAPES).filter(|(v, _)| v.abs() < UNSET) {
                    ui.label(words(up));
                    asked.shapes |= ui.add(egui::Slider::new(v, -1.0..=1.0).fixed_decimals(2)).changed();
                    ui.end_row();
                }
            });
        });
        asked
    }

    /// The parts of a kind to choose from.
    fn list_ui(&mut self, ui: &mut egui::Ui, kind: PartKind) -> bool {
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter by name or plugin"));
        let needle = self.filter.to_lowercase();
        let rows: Vec<_> = self.choices.parts.iter().filter(|(k, key, n)| *k == kind && (n.to_lowercase().contains(&needle) || key.plugin.contains(&needle))).collect();
        let on = self.part(kind).map(|(_, key, _)| key.clone());
        let mut chosen = None;
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().id_salt("look-part-list").max_height(200.0).auto_shrink([false, true]).show_rows(ui, height, rows.len() + 1, |ui, range| {
            for i in range {
                let row = i.checked_sub(1).map(|i| rows[i]);
                let is_on = row.map(|(_, key, _)| key) == on.as_ref();
                let label = row.map_or("None", |(.., n)| n);
                let button = ui.add(egui::Button::selectable(is_on, label).truncate());
                if button.on_hover_text(row.map_or("", |(_, key, _)| &key.plugin)).clicked() && !is_on {
                    chosen = Some(row.map(|(_, key, _)| key.clone()));
                }
            }
        });
        let picked = chosen.is_some();
        if let Some(part) = chosen {
            self.set_part(kind, part);
        }
        picked
    }
}

/// "JawForward" as "Jaw Forward".
fn words(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_uppercase() && !out.is_empty() {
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
        "worn": a.worn.iter().map(|w| key_json(&w.key)).collect::<Vec<_>>(),
        "paint": a.overlays.iter().map(|o| serde_json::json!({ "area": o.area.name(), "layer": o.layer, "texture": o.texture, "colour": o.colour, "strength": o.alpha })).collect::<Vec<_>>(),
    })
}

/// What a file has, or `None` if it isn't one of ours or a part of it is damaged.
pub fn from_json(j: &serde_json::Value) -> Option<Adjusted> {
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
    Some(Adjusted {
        face: Face {
            race: j["race"].as_str()?.to_string(),
            hair_colour: key_from(&j["hair_colour"]),
            skin_tone: colour(&j["skin"])?,
            skin_texture: None,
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

    fn editor() -> LookEditor {
        let part = |kind, id, name: &str| (kind, key(id), name.to_string());
        let choices = Choices { parts: vec![part(PartKind::Hair, 1, "Braids"), part(PartKind::Hair, 2, "Short"), part(PartKind::Eyes, 3, "Hazel")], colours: vec![(key(9), "HairRed".into(), [90, 20, 10])] };
        let face = Face { race: "BretonRace".into(), parts: vec![key(1), key(3), key(7)], sliders: [vec![0.1; 18], vec![f32::MAX]].concat(), presets: vec![1, -1, 15, 15], skin_tone: [185, 179, 170], ..Face::default() };
        LookEditor::new(key(0x860), "Maerin".into(), Opened { now: Adjusted { face, weight: 50.0, ..Adjusted::default() }, tints: vec![], choices })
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
    fn a_saved_look_reads_back_the_same_and_other_files_dont() {
        let mut e = editor();
        let paint = [Overlay { area: Area::Body, layer: 1, texture: "a\\b.dds".into(), colour: Some([1, 2, 3]), alpha: 0.5 }];
        let worn = vec![WornItem { key: key(5), left: false }];
        let dir = std::env::temp_dir().join(format!("arcanaeum-look-{}", std::process::id()));
        let file = crate::character::look_file(&dir, &e.key);
        e.save(&file, worn.clone(), &paint).unwrap();
        assert!(!e.is_changed(worn.clone(), &paint) && e.is_changed(vec![], &paint));
        let read = from_json(&serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap()).unwrap();
        assert_eq!(read, e.now(worn, &paint));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(from_json(&serde_json::json!({ "format": "arcanaeum-edits" })), None);
    }
}
