//! The app's dropdown: a list with a search box over it. Every dropdown is one of these, so that they all work alike (ADR-0064).
use eframe::egui;

/// One line of the list.
#[derive(Default)]
pub struct Row {
    pub label: String,
    /// Shown when the pointer is on it.
    pub hint: &'static str,
    /// A colour to show before the label.
    pub swatch: Option<[u8; 3]>,
}

impl<T: Into<String>> From<T> for Row {
    fn from(label: T) -> Self {
        Row { label: label.into(), ..Row::default() }
    }
}

pub struct Dropdown {
    id: egui::Id,
    text: String,
    hint: &'static str,
    width: Option<f32>,
    stays: bool,
}

impl Dropdown {
    /// `text` is what it shows closed.
    pub fn new(id: impl std::hash::Hash + std::fmt::Debug, text: impl Into<String>) -> Self {
        Dropdown { id: egui::Id::new(("dropdown", id)), text: text.into(), hint: "Search", width: None, stays: false }
    }

    pub fn hint(mut self, hint: &'static str) -> Self {
        self.hint = hint;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// It stays open when something is chosen, to go through a list with the picture beside it.
    pub fn stays(mut self) -> Self {
        self.stays = true;
        self
    }

    /// The row chosen, if another than `on` was. `rows` is only asked for while it is open.
    pub fn show(self, ui: &mut egui::Ui, on: Option<usize>, rows: impl FnOnce() -> Vec<Row>) -> Option<usize> {
        self.show_with(ui, on, rows, |_| {}).0
    }

    /// The same with more under the list, and the button's response.
    pub fn show_with(self, ui: &mut egui::Ui, on: Option<usize>, rows: impl FnOnce() -> Vec<Row>, under: impl FnOnce(&mut egui::Ui)) -> (Option<usize>, egui::Response) {
        let mut combo = egui::ComboBox::from_id_salt(self.id).height(420.0).truncate().selected_text(self.text).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        if let Some(width) = self.width {
            combo = combo.width(width);
        }
        let mut chosen = None;
        let shown = combo.show_ui(ui, |ui| {
            ui.set_min_width(200.0);
            // What is typed is kept while the list is open, and gone the next time.
            let kept: Option<String> = ui.data(|d| d.get_temp(self.id));
            let opened = kept.is_none();
            let mut search = kept.unwrap_or_default();
            let edit = ui.add(egui::TextEdit::singleline(&mut search).hint_text(self.hint).desired_width(f32::INFINITY));
            if opened {
                edit.request_focus();
            }
            let rows = rows();
            let needle = search.to_lowercase();
            let found: Vec<usize> = (0..rows.len()).filter(|&i| matches(&rows[i].label, &needle)).collect();
            ui.weak(format!("{} found", found.len()));
            if edit.lost_focus() && !needle.trim().is_empty() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                chosen = found.first().copied();
            }
            ui.data_mut(|d| d.insert_temp(self.id, search));
            let height = ui.spacing().interact_size.y;
            // As high for one found as for all: the popup keeps its last size, and would cut a list that grows again.
            let high = (rows.len() as f32 * (height + ui.spacing().item_spacing.y)).min(340.0);
            let mut list = egui::ScrollArea::vertical().id_salt("dropdown-list").max_height(high).min_scrolled_height(high).auto_shrink(false);
            // It opens at the one chosen; a search starts at the top.
            if opened {
                let at = found.iter().position(|i| Some(*i) == on).unwrap_or(0);
                list = list.vertical_scroll_offset((at as f32 - 4.0).max(0.0) * (height + ui.spacing().item_spacing.y));
            } else if edit.changed() {
                list = list.vertical_scroll_offset(0.0);
            }
            list.show_rows(ui, height, found.len(), |ui, range| {
                for &i in &found[range] {
                    let row = &rows[i];
                    ui.horizontal(|ui| {
                        if let Some([r, g, b]) = row.swatch {
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                            ui.painter().rect_filled(rect, 2.0, egui::Color32::from_rgb(r, g, b));
                        }
                        let mut line = ui.add(egui::Button::selectable(on == Some(i), &row.label).truncate());
                        if !row.hint.is_empty() {
                            line = line.on_hover_text(row.hint);
                        }
                        if line.clicked() {
                            chosen = Some(i);
                        }
                    });
                }
            });
            if chosen.is_some() && !self.stays {
                ui.close();
            }
            under(ui);
        });
        if shown.inner.is_none() {
            ui.data_mut(|d| d.remove::<String>(self.id));
        }
        (chosen.filter(|_| chosen != on), shown.response)
    }
}

/// Every word of `needle` (in small letters) is somewhere in the label.
pub fn matches(label: &str, needle: &str) -> bool {
    let label = label.to_lowercase();
    needle.split_whitespace().all(|word| label.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_narrows_the_list_enter_takes_the_first_and_it_opens_empty_the_next_time() {
        let ctx = egui::Context::default();
        let frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 600.0))), events, ..Default::default() };
            let mut chosen = None;
            let out = ctx.run_ui(input, |ui| chosen = Dropdown::new("test", "Closed").show(ui, Some(0), || ["Nut Brown", "Dark Brown", "Red"].map(Row::from).into()));
            fn texts(shape: &egui::Shape, all: &mut Vec<(String, egui::Pos2)>) {
                match shape {
                    egui::Shape::Text(t) => all.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()).center())),
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| texts(s, all)),
                    _ => {}
                }
            }
            let mut all = vec![];
            out.shapes.iter().for_each(|s| texts(&s.shape, &mut all));
            (all, chosen)
        };
        let has = |all: &[(String, egui::Pos2)], text: &str| all.iter().any(|(t, _)| t == text);
        let click = |text: &str| {
            frame(vec![]);
            let pos = frame(vec![]).0.into_iter().find(|(t, _)| t == text).unwrap().1;
            let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            frame(vec![egui::Event::PointerMoved(pos)]);
            frame(vec![button(true)]);
            let chosen = frame(vec![button(false)]).1;
            frame(vec![]);
            chosen
        };
        click("Closed");
        assert!(has(&frame(vec![]).0, "Red"));
        frame(vec![egui::Event::Text("brown dark".into())]);
        let (all, _) = frame(vec![]);
        assert!(has(&all, "Dark Brown") && has(&all, "1 found") && !has(&all, "Red") && !has(&all, "Nut Brown"), "{all:?}");
        let enter = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        assert_eq!(frame(vec![enter]).1, Some(1));
        frame(vec![]);
        assert!(!has(&frame(vec![]).0, "Dark Brown"), "closed");
        click("Closed");
        let (all, _) = frame(vec![]);
        assert!(has(&all, "Red") && has(&all, "3 found"), "open, with nothing typed: {all:?}");
        assert_eq!(click("Nut Brown"), None, "the one that is on already");
        click("Closed");
        assert_eq!(click("Red"), Some(2));
    }
}
