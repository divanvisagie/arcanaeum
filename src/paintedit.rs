//! The body paint editor in the preview's Character tab (ADR-0059): RaceMenu's layers on the character's body, hands, feet and face,
//! each with a design from the installed paint packs, a colour and a strength. It only holds and shows them: the preview draws them on
//! the model, and its worker reads the packs and saves the painted copy.

use std::path::{Path, PathBuf};

use skyplug_core::assets::normalize;
use skyplug_core::paint::{Area, Overlay};
use skyplug_core::paintpacks::Design;

/// The colour that leaves a design as its texture has it. It is always written, so the game has no colour of its own to put there.
const PLAIN: [u8; 3] = [128, 128, 128];

/// What the install offers: the designs whose texture is there, how many aren't, and how many layers each area has (`None`: no RaceMenu).
#[derive(Debug, Clone, Default)]
pub struct Offer {
    pub designs: Vec<Design>,
    pub missing: usize,
    pub counts: Option<[u32; 4]>,
}

/// What the user asked for in a frame.
#[derive(Debug, Default, PartialEq)]
pub struct Asked {
    /// The layers are others now: draw them.
    pub changed: bool,
    /// Save the painted copy.
    pub save: bool,
}

#[derive(Default)]
pub struct PaintEditor {
    /// The save the character is from, and its layers as it has them.
    save: Option<PathBuf>,
    before: Vec<Overlay>,
    layers: Vec<Overlay>,
    /// `None` until read.
    pub offer: Option<Offer>,
    /// The layer whose design is being chosen.
    picking: Option<(Area, u32)>,
    filter: String,
    saving: bool,
    /// How the last save went.
    outcome: Option<Result<String, String>>,
}

impl PaintEditor {
    /// Start on a character: the save it is from and the paint it has.
    /// Without a save (a plugin's character) the paint is kept with the rest of the look, not by a button here.
    pub fn open(&mut self, save: Option<&Path>, layers: Vec<Overlay>) {
        *self = PaintEditor { save: save.map(Path::to_path_buf), before: layers.clone(), layers, offer: self.offer.take(), ..Self::default() };
    }

    /// No character.
    pub fn close(&mut self) {
        *self = PaintEditor { offer: self.offer.take(), ..Self::default() };
    }

    pub fn layers(&self) -> &[Overlay] {
        &self.layers
    }

    pub fn is_changed(&self) -> bool {
        self.layers != self.before
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    /// The save to paint a copy of and the layers to put on it; from here it is being saved.
    pub fn start_save(&mut self) -> Option<(PathBuf, Vec<Overlay>)> {
        if self.saving || !self.is_changed() {
            return None;
        }
        let save = self.save.clone()?;
        self.saving = true;
        self.outcome = None;
        Some((save, self.layers.clone()))
    }

    /// The copy was saved, or not. What is edited from here on is the copy.
    pub fn saved(&mut self, from: &Path, layers: Vec<Overlay>, result: Result<PathBuf, String>) {
        if self.save.as_deref() != Some(from) {
            return; // another character was opened meanwhile
        }
        self.saving = false;
        self.outcome = Some(result.map(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            self.before = layers;
            self.save = Some(path);
            format!("Saved as {}, a new save. Load it in the game to see the paint; the save it was made from is unchanged.", name.split('_').next().unwrap_or(&name))
        }));
    }

    fn count(&self, area: Area) -> u32 {
        self.offer.as_ref().and_then(|o| o.counts).map_or(0, |c| c[area as usize])
    }

    /// The lowest layer of an area with nothing on it.
    fn free(&self, area: Area) -> Option<u32> {
        (0..self.count(area)).find(|n| !self.layers.iter().any(|l| (l.area, l.layer) == (area, *n)))
    }

    /// Put a texture on a layer; one that is there keeps its colour and strength.
    fn put(&mut self, area: Area, layer: u32, texture: &str) {
        match self.layers.iter_mut().find(|l| (l.area, l.layer) == (area, layer)) {
            Some(l) => l.texture = texture.to_string(),
            None => {
                self.layers.push(Overlay { area, layer, texture: texture.to_string(), colour: Some(PLAIN), alpha: 1.0 });
                self.layers.sort_by_key(|l| (l.area, l.layer));
            }
        }
    }

    /// The design's name, or the texture's file name if no pack offers it.
    fn name_of(&self, layer: &Overlay) -> String {
        let same = |a: &str, b: &str| {
            let plain = |p: &str| normalize(p).trim_start_matches("textures\\").to_string();
            plain(a) == plain(b)
        };
        let designs = self.offer.iter().flat_map(|o| &o.designs);
        match designs.filter(|d| same(&d.texture, &layer.texture)).max_by_key(|d| d.area == layer.area) {
            Some(d) => d.name.clone(),
            None => layer.texture.rsplit(['/', '\\']).next().unwrap_or(&layer.texture).to_string(),
        }
    }

    pub fn describe(&self) -> serde_json::Value {
        let layers: Vec<_> = self.layers.iter().map(|l| serde_json::json!({
            "area": l.area.name().to_lowercase(), "layer": l.layer + 1, "design": self.name_of(l), "texture": l.texture,
            "color": l.colour.map(|[r, g, b]| format!("{r:02X}{g:02X}{b:02X}")), "strength": (l.alpha * 100.0).round(),
        })).collect();
        serde_json::json!({
            "save": self.save, "layers": layers, "changed": self.is_changed(), "saving": self.saving,
            "designs": self.offer.as_ref().map(|o| o.designs.len()), "counts": self.offer.as_ref().and_then(|o| o.counts),
            "saved": self.outcome.as_ref().and_then(|o| o.as_ref().ok()), "error": self.outcome.as_ref().and_then(|o| o.as_ref().err()),
        })
    }

    /// Change a layer as the control socket asks: `area=`, `layer=` (from 1), and `remove=true`, or any of `design=`, `color=`,
    /// `strength=`; `open=true` shows its designs to choose from.
    pub fn remote(&mut self, args: &serde_json::Value) -> Result<(), String> {
        let area = args["area"].as_str().ok_or("paint needs area=body|hands|feet|face")?;
        let area = Area::ALL.into_iter().find(|a| a.name().eq_ignore_ascii_case(area)).ok_or_else(|| format!("no area {area:?}"))?;
        let layer = args["layer"].as_u64().ok_or("paint needs layer=1, 2, ...")?;
        let layer = u32::try_from(layer).ok().and_then(|n| n.checked_sub(1)).ok_or("layers are numbered from 1")?;
        let there = |l: &Overlay| (l.area, l.layer) == (area, layer);
        if args["remove"].as_bool() == Some(true) {
            self.layers.retain(|l| !there(l));
            return Ok(());
        }
        if args["open"].as_bool() == Some(true) {
            self.pick((layer < self.count(area)).then_some((area, layer)));
            return Ok(());
        }
        // Everything is checked before anything changes.
        // A colour of digits alone comes as a number.
        let text = args["color"].as_str().map(str::to_string).or_else(|| args["color"].as_u64().map(|n| format!("{n:06}")));
        let colour = match text {
            Some(t) => {
                let t = t.trim_start_matches('#');
                let n = u32::from_str_radix(t, 16).ok().filter(|_| t.len() == 6).ok_or("color is RRGGBB")?;
                let [_, r, g, b] = n.to_be_bytes();
                Some([r, g, b])
            }
            None => None,
        };
        if let Some(name) = args["design"].as_str() {
            if layer >= self.count(area) {
                return Err(format!("RaceMenu has {} layers for the {}", self.count(area), area.name().to_lowercase()));
            }
            let designs = self.offer.as_ref().map(|o| o.designs.as_slice()).unwrap_or_default();
            let of = || designs.iter().filter(|d| d.area == area);
            let query = name.to_lowercase();
            let design = of().find(|d| d.name.eq_ignore_ascii_case(name)).or_else(|| of().find(|d| d.name.to_lowercase().contains(&query)));
            let texture = design.ok_or_else(|| format!("no design {name:?} for the {}", area.name().to_lowercase()))?.texture.clone();
            self.put(area, layer, &texture);
        }
        let l = self.layers.iter_mut().find(|l| there(l)).ok_or("that layer has nothing on it: give design=NAME")?;
        if colour.is_some() {
            l.colour = colour;
        }
        if let Some(percent) = args["strength"].as_f64() {
            l.alpha = (percent as f32 / 100.0).clamp(0.01, 1.0);
        }
        Ok(())
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) -> Asked {
        let mut asked = Asked::default();
        let Some(offer) = &self.offer else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Reading the paint packs…");
            });
            return asked;
        };
        if offer.counts.is_none() {
            ui.weak("Body paint needs RaceMenu, which this game doesn't have (no SKSE/Plugins/skee64.ini).");
            return asked;
        }
        egui::Panel::bottom("paint-save").frame(egui::Frame::NONE).show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let on = self.is_changed() && !self.saving;
                asked.save = self.save.is_some() && ui.add_enabled(on, egui::Button::new("Save as New Save")).on_hover_text("Write a copy of this save with the paint on it, numbered after the character's last save. This save isn't changed.").clicked();
                if ui.add_enabled(on, egui::Button::new("Revert")).on_hover_text("Go back to the paint the character had when opened").clicked() {
                    self.layers = self.before.clone();
                    self.picking = None;
                    asked.changed = true;
                }
                if self.saving {
                    ui.spinner();
                }
            });
            match &self.outcome {
                Some(Ok(text)) => drop(ui.add(egui::Label::new(egui::RichText::new(text).weak()).wrap())),
                Some(Err(e)) => drop(ui.add(egui::Label::new(egui::RichText::new(format!("Not saved: {e}")).color(ui.visuals().error_fg_color)).wrap())),
                None => {}
            }
            ui.add_space(4.0);
        });
        if self.picking.is_some() {
            let height = ui.available_height();
            egui::Panel::bottom("paint-designs").frame(egui::Frame::NONE).resizable(true).default_size(height * 0.5).min_size(100.0).max_size((height - 80.0).max(100.0)).show(ui, |ui| asked.changed |= self.designs_ui(ui));
        }
        egui::ScrollArea::vertical().id_salt("paint-layers").auto_shrink([false, false]).show(ui, |ui| {
            for area in Area::ALL {
                asked.changed |= self.area_ui(ui, area);
            }
        });
        asked
    }

    /// The layers and designs alone, to stand among a plugin's character's other controls, which have their own Save and Revert.
    /// True if the paint changed.
    pub fn layers_ui(&mut self, ui: &mut egui::Ui) -> bool {
        match &self.offer {
            None => drop(ui.weak("Reading the paint packs…")),
            Some(o) if o.counts.is_none() => drop(ui.weak("Body paint needs RaceMenu, which this game doesn't have (no SKSE/Plugins/skee64.ini).")),
            Some(_) => {
                let picking = self.picking;
                let mut changed = false;
                for area in Area::ALL {
                    changed |= self.area_ui(ui, area);
                    if picking.is_some_and(|(a, _)| a == area) {
                        ui.scope(|ui| {
                            ui.set_max_height(300.0);
                            changed |= self.designs_ui(ui);
                        });
                        ui.separator();
                    }
                }
                return changed;
            }
        }
        false
    }

    /// One area's layers, the top one last, as they are painted.
    fn area_ui(&mut self, ui: &mut egui::Ui, area: Area) -> bool {
        let mut changed = false;
        let used = self.layers.iter().filter(|l| l.area == area).count();
        let free = self.free(area);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.set_min_height(patina::dialog::BUTTON_HEIGHT);
            ui.strong(area.name());
            ui.weak(format!("{used} of {}", self.count(area)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let add = ui.push_id(("paint-add", area.name()), |ui| ui.add_enabled(free.is_some(), egui::Button::new("Add"))).inner;
                if add.on_hover_text("Choose a design for a new layer").on_disabled_hover_text("Every layer is in use. RaceMenu's settings (skee64.ini) say how many there are.").clicked() {
                    self.pick(free.map(|n| (area, n)));
                }
            });
        });
        let names: Vec<String> = self.layers.iter().map(|l| self.name_of(l)).collect();
        let (mut remove, mut pick) = (None, None);
        for (i, l) in self.layers.iter_mut().enumerate().filter(|(_, l)| l.area == area) {
            ui.push_id((area.name(), l.layer), |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_height(patina::dialog::BUTTON_HEIGHT);
                    ui.weak(format!("{}", l.layer + 1));
                    let [r, g, b] = l.colour.unwrap_or(PLAIN);
                    let mut colour = egui::Color32::from_rgb(r, g, b);
                    if patina::color::button(ui, &mut colour).changed() {
                        l.colour = Some([colour.r(), colour.g(), colour.b()]);
                        changed = true;
                    }
                    let mut percent = l.alpha * 100.0;
                    if ui.add(egui::DragValue::new(&mut percent).range(1.0..=100.0).speed(0.5).fixed_decimals(0).suffix(" %")).on_hover_text("How strongly it shows").changed() {
                        l.alpha = percent / 100.0;
                        changed = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Remove").clicked() {
                            remove = Some(i);
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let on = self.picking == Some((area, l.layer));
                            if ui.add(egui::Button::selectable(on, &names[i]).truncate()).on_hover_text(format!("{}\nClick to choose another design", l.texture)).clicked() {
                                pick = Some((!on).then_some((area, l.layer)));
                            }
                        });
                    });
                });
            });
        }
        if let Some(pick) = pick {
            self.pick(pick);
        }
        if let Some(i) = remove {
            self.layers.remove(i);
            self.picking = None;
            changed = true;
        }
        changed
    }

    fn pick(&mut self, layer: Option<(Area, u32)>) {
        self.picking = layer;
        self.filter.clear();
    }

    /// The designs for the layer being chosen for: a click puts one on, and the list stays open to try another.
    fn designs_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let Some((area, layer)) = self.picking else { return false };
        let mut close = false;
        ui.separator();
        ui.horizontal(|ui| {
            ui.set_min_height(patina::dialog::BUTTON_HEIGHT);
            ui.strong(format!("Designs for {} {}", area.name().to_lowercase(), layer + 1));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui.button("Done").clicked();
                ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter by name").desired_width(f32::INFINITY));
            });
        });
        let current = self.layers.iter().find(|l| (l.area, l.layer) == (area, layer)).map(|l| normalize(&l.texture));
        let offer = self.offer.clone().unwrap_or_default();
        let query = self.filter.trim().to_lowercase();
        let shown: Vec<&Design> = offer.designs.iter().filter(|d| d.area == area && (query.is_empty() || d.name.to_lowercase().contains(&query))).collect();
        let mut chosen = None;
        if shown.is_empty() {
            ui.weak(if query.is_empty() { "No installed paint pack has designs for this." } else { "No design has that in its name." });
        }
        let missing = (offer.missing > 0).then(|| format!("{} more are named by the packs, but their textures aren't installed.", offer.missing));
        egui::ScrollArea::vertical().id_salt("paint-designs").auto_shrink([false, false]).show(ui, |ui| {
            for d in shown {
                let on = current.as_deref() == Some(normalize(&d.texture).as_str());
                if ui.add(egui::Button::selectable(on, &d.name).truncate()).on_hover_text(format!("{}\nfrom {}.pex", d.texture, d.script)).clicked() && !on {
                    chosen = Some(d.texture.clone());
                }
            }
            if let Some(text) = missing {
                ui.weak(text);
            }
        });
        if close {
            self.picking = None;
        }
        if let Some(texture) = &chosen {
            self.put(area, layer, texture);
        }
        chosen.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> PaintEditor {
        let design = |area, name: &str, texture: &str| Design { area, name: name.into(), texture: texture.into(), script: "pack".into(), found: true };
        let designs = vec![design(Area::Body, "Stripes", "Overlays\\stripes.dds"), design(Area::Body, "Dots", "Overlays\\dots.dds"), design(Area::Hands, "Dots", "Overlays\\hands.dds")];
        let mut e = PaintEditor { offer: Some(Offer { designs, missing: 0, counts: Some([2, 1, 1, 1]) }), ..Default::default() };
        let has = Overlay { area: Area::Body, layer: 1, texture: "textures/overlays/STRIPES.dds".into(), colour: None, alpha: 0.5 };
        e.open(Some(Path::new("/saves/Save1_A.ess")), vec![has]);
        e
    }

    #[test]
    fn a_new_layer_goes_on_the_lowest_free_one_and_a_full_area_has_none() {
        let mut e = editor();
        assert_eq!(e.free(Area::Body), Some(0));
        e.put(Area::Body, 0, "Overlays\\dots.dds");
        assert_eq!(e.free(Area::Body), None);
        assert_eq!(e.layers()[0].colour, Some(PLAIN), "plain, and said so");
        e.put(Area::Body, 1, "Overlays\\dots.dds");
        assert_eq!((e.layers()[1].colour, e.layers()[1].alpha), (None, 0.5), "another design keeps the rest");
        assert_eq!(e.name_of(&e.before[0]), "Stripes", "however the path is written");
    }

    #[test]
    fn the_control_socket_changes_layers_or_says_why_not() {
        let mut e = editor();
        let mut ask = |v: serde_json::Value| e.remote(&v);
        ask(serde_json::json!({ "area": "hands", "layer": 1, "design": "dot", "color": "#102030", "strength": 40 })).unwrap();
        ask(serde_json::json!({ "area": "body", "layer": 2, "color": 102030 })).unwrap();
        assert!(ask(serde_json::json!({ "area": "hands", "layer": 2, "design": "dots" })).unwrap_err().contains("1 layers"));
        assert!(ask(serde_json::json!({ "area": "feet", "layer": 1, "strength": 5 })).is_err());
        assert!(ask(serde_json::json!({ "area": "body", "layer": 0, "design": "dots" })).is_err());
        assert_eq!(e.layers()[0].colour, Some([0x10, 0x20, 0x30]));
        assert_eq!(e.layers()[1], Overlay { area: Area::Hands, layer: 0, texture: "Overlays\\hands.dds".into(), colour: Some([0x10, 0x20, 0x30]), alpha: 0.4 });
        e.remote(&serde_json::json!({ "area": "body", "layer": 2, "remove": true })).unwrap();
        assert_eq!(e.layers().len(), 1);
    }

    #[test]
    fn after_saving_the_copy_is_what_is_edited() {
        let mut e = editor();
        assert!(e.start_save().is_none(), "nothing changed");
        e.put(Area::Hands, 0, "Overlays\\hands.dds");
        let (from, layers) = e.start_save().unwrap();
        assert!(e.start_save().is_none(), "once at a time");
        e.saved(&from, layers.clone(), Err("disk full".into()));
        assert!(e.is_changed(), "a failed save can be tried again");
        let _ = e.start_save().unwrap();
        // A change made while it was being saved is still to be saved.
        e.put(Area::Feet, 0, "x.dds");
        e.saved(&from, layers, Ok("/saves/Save2_A.ess".into()));
        assert!(e.is_changed());
        assert_eq!(e.start_save().unwrap().0, Path::new("/saves/Save2_A.ess"));
        e.open(Some(Path::new("/saves/other.ess")), Vec::new());
        e.saved(Path::new("/saves/Save2_A.ess"), Vec::new(), Ok("/saves/Save3_A.ess".into()));
        assert_eq!(e.save.as_deref(), Some(Path::new("/saves/other.ess")), "another character's result is not this one's");
    }

    #[test]
    fn a_design_is_added_with_the_mouse_and_the_copy_is_asked_for_with_the_button() {
        let ctx = egui::Context::default();
        let mut e = editor();
        let frame = |e: &mut PaintEditor, events: Vec<egui::Event>| {
            let mut asked = Asked::default();
            let size = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(460.0, 700.0));
            let input = egui::RawInput { screen_rect: Some(size), events, ..Default::default() };
            let output = ctx.run_ui(input, |ui| {
                let now = e.ui(ui);
                asked.changed |= now.changed;
                asked.save |= now.save;
            });
            let texts: Vec<(String, egui::Pos2)> = output.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.visual_bounding_rect().center())),
                _ => None,
            }).collect();
            (texts, asked)
        };
        let click = |e: &mut PaintEditor, text: &str, nth: usize| {
            // Twice, for panels that take a frame to find their size.
            frame(e, vec![]);
            let (texts, _) = frame(e, vec![]);
            let at = texts.iter().filter(|(t, _)| t == text).nth(nth).unwrap_or_else(|| panic!("no {text:?} in {texts:?}")).1;
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            let a = frame(e, vec![egui::Event::PointerMoved(at), button(true)]).1;
            let b = frame(e, vec![button(false)]).1;
            Asked { changed: a.changed || b.changed, save: a.save || b.save }
        };
        assert!(!click(&mut e, "Save as New Save", 0).save, "nothing to save yet");
        assert_eq!(click(&mut e, "Add", 0), Asked::default(), "opens the designs");
        assert_eq!(e.picking, Some((Area::Body, 0)));
        assert!(click(&mut e, "Dots", 0).changed);
        assert_eq!((e.layers().len(), e.layers()[0].texture.as_str()), (2, "Overlays\\dots.dds"));
        assert!(click(&mut e, "Save as New Save", 0).save);
        assert!(click(&mut e, "Remove", 0).changed);
        assert!(!e.is_changed(), "as it was");
    }
}
