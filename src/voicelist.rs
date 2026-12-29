//! The list under the Dialogue tab's details: everything recorded in the character's voice, whoever says it, with a filter and a play
//! button each (ADR-0066). skyplug-core's `DialogueCatalog::recorded` makes the list.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use eframe::egui::{self, FontId, Rect, Sense, Stroke, pos2, vec2};
use skyplug_core::assets::AssetResolver;
use skyplug_core::dialogue::Recorded;

use crate::dialogue::wrap;
use crate::voice::{Playing, VoicePlayer};

const TEXT: f32 = 12.5;
const ROW: f32 = 16.0;
/// Around a line's text: above and below, and to its left, where the play button is.
const GAP: f32 = 4.0;
const LEFT: f32 = 24.0;
/// The most that are told over the control socket.
const TOLD: usize = 50;

#[derive(Default)]
pub struct VoiceList {
    search: String,
    /// The recordings that have every word of the search, or one that starts with it, by position.
    found: Vec<usize>,
    /// The rows of text of all of them, for a width.
    rows: Option<(f32, Vec<Vec<String>>)>,
    /// Where each of the found begins, and where the last ends.
    tops: Vec<f32>,
    /// Back to the top: the list isn't the one it was.
    rewind: bool,
}

pub fn id_of(r: &Recorded) -> Playing {
    (r.line.clone(), Some(r.number))
}

/// The words; for a recording the load order has none for, its file's name.
fn text_of(r: &Recorded) -> &str {
    r.says.as_deref().unwrap_or_else(|| r.file.path.rsplit('\\').next().unwrap_or(&r.file.path))
}

/// The words of a text, without the marks around them.
fn words(text: &str) -> Vec<String> {
    let text = text.to_lowercase().replace('’', "'");
    text.split(|c: char| !c.is_alphanumeric() && c != '\'').map(|w| w.trim_matches('\'').to_string()).filter(|w| !w.is_empty()).collect()
}

fn toggle(r: &Recorded, player: &VoicePlayer, resolver: &Arc<AssetResolver>) {
    if player.playing().as_ref() == Some(&id_of(r)) {
        player.stop();
    } else {
        player.play(id_of(r), vec![r.file.path.clone()], resolver.clone());
    }
}

impl VoiceList {
    /// Another voice's recordings. The search stays, to look for the same in the next one.
    pub fn take(&mut self, all: &[Recorded]) {
        self.rows = None;
        self.find(all);
    }

    fn find(&mut self, all: &[Recorded]) {
        let wanted = words(&self.search);
        let has = |r: &Recorded| {
            let said = words(text_of(r));
            wanted.iter().all(|w| said.iter().any(|s| s.starts_with(w.as_str())))
        };
        self.found = all.iter().enumerate().filter(|(_, r)| has(r)).map(|(i, _)| i).collect();
        self.tops.clear();
        self.rewind = true;
    }

    fn arrange(&mut self, ctx: &egui::Context, all: &[Recorded], width: f32) {
        if self.rows.as_ref().is_none_or(|(w, _)| *w != width) {
            let font = FontId::proportional(TEXT);
            let mut widths: HashMap<char, f32> = HashMap::new();
            let rows = ctx.fonts_mut(|fonts| all.iter().map(|r| wrap(text_of(r), width, |c| *widths.entry(c).or_insert_with(|| fonts.glyph_width(&font, c)))).collect());
            self.rows = Some((width, rows));
            self.tops.clear();
        }
        if let Some((_, rows)) = self.rows.as_ref().filter(|_| self.tops.is_empty()) {
            let mut y = 0.0;
            self.tops.push(y);
            for i in &self.found {
                y += rows[*i].len() as f32 * ROW + 2.0 * GAP;
                self.tops.push(y);
            }
        }
    }

    /// Which of the found are at these heights.
    fn seen(&self, from: f32, to: f32) -> Range<usize> {
        let first = self.tops.partition_point(|t| *t <= from).saturating_sub(1);
        first..self.tops.partition_point(|t| *t < to).min(self.found.len()).max(first)
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, voice: &str, all: &[Recorded], player: &VoicePlayer, resolver: &Arc<AssetResolver>) {
        ui.add_space(4.0);
        ui.strong(format!("Everything recorded in {voice}")).on_hover_text("Whoever says it, from the game and your mods. This character may never say it");
        if all.is_empty() {
            ui.weak("Nothing is.");
            return;
        }
        ui.horizontal(|ui| {
            let edit = egui::TextEdit::singleline(&mut self.search).id_salt("voice-search").hint_text("Filter by words").desired_width((ui.available_width() - 110.0).max(80.0));
            if ui.add(edit).changed() {
                self.find(all);
            }
            ui.weak(if self.found.len() == all.len() { format!("{}", all.len()) } else { format!("{} of {}", self.found.len(), all.len()) });
        });
        if let Some(e) = player.error() {
            ui.colored_label(ui.visuals().error_fg_color, format!("Not played: {e}"));
        }
        ui.add_space(2.0);
        let mut area = egui::ScrollArea::vertical().id_salt("voice-list").auto_shrink(false);
        if std::mem::take(&mut self.rewind) {
            area = area.vertical_scroll_offset(0.0);
        }
        let width = (ui.available_width() - LEFT - ui.spacing().scroll.allocated_width() - 4.0).max(60.0).round();
        self.arrange(ui.ctx(), all, width);
        area.show_viewport(ui, |ui, view| {
            let whole = vec2(ui.available_width(), self.tops.last().copied().unwrap_or(0.0));
            let (space, _) = ui.allocate_exact_size(whole, Sense::hover());
            let playing = player.playing();
            for n in self.seen(view.top(), view.bottom()) {
                let r = &all[self.found[n]];
                let rect = Rect::from_min_max(pos2(space.left(), space.top() + self.tops[n]), pos2(space.right(), space.top() + self.tops[n + 1]));
                let row = ui.interact(rect, ui.id().with((self.found[n], "recording")), Sense::click());
                self.paint(ui, rect, self.found[n], r, playing.as_ref() == Some(&id_of(r)), row.hovered());
                if row.clicked() {
                    toggle(r, player, resolver);
                }
                row.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_ui(|ui| about(ui, r));
            }
        });
    }

    fn paint(&self, ui: &egui::Ui, rect: Rect, i: usize, r: &Recorded, on: bool, hovered: bool) {
        let visuals = ui.visuals();
        let accent = visuals.selection.bg_fill;
        if hovered || on {
            ui.painter().rect_filled(rect, 4.0, visuals.faint_bg_color);
        }
        let colour = if on || hovered { accent } else { visuals.text_color() };
        let button = Rect::from_center_size(pos2(rect.left() + LEFT / 2.0, rect.top() + GAP + ROW / 2.0), vec2(10.0, 10.0));
        if on {
            ui.painter().rect_filled(button, 1.0, colour);
        } else {
            ui.painter().add(egui::Shape::convex_polygon(vec![button.left_top(), button.right_center(), button.left_bottom()], colour, Stroke::NONE));
        }
        let ink = if r.says.is_some() { visuals.text_color() } else { visuals.weak_text_color() };
        for (n, row) in self.rows.iter().flat_map(|(_, rows)| &rows[i]).enumerate() {
            let at = pos2(rect.left() + LEFT, rect.top() + GAP + (n as f32 + 0.5) * ROW);
            ui.painter().text(at, egui::Align2::LEFT_CENTER, row, FontId::proportional(TEXT), ink);
        }
    }

    /// Over the control socket: `voice=TEXT` filters, and `play` plays the first that is left.
    pub fn remote(&mut self, search: Option<&str>, play: bool, all: &[Recorded], player: &VoicePlayer, resolver: &Arc<AssetResolver>) -> Result<(), String> {
        if let Some(search) = search {
            self.search = search.to_string();
            self.find(all);
        }
        if play {
            let first = self.found.first().ok_or("nothing recorded in the voice has that")?;
            player.play(id_of(&all[*first]), vec![all[*first].file.path.clone()], resolver.clone());
        }
        Ok(())
    }

    pub fn describe(&self, all: &[Recorded]) -> serde_json::Value {
        use serde_json::json;
        let told = if self.search.trim().is_empty() { 0 } else { TOLD };
        let line = |i: &usize| {
            let r = &all[*i];
            json!({ "says": r.says, "id": format!("{:06X}", r.line.id), "plugin": r.line.plugin, "response": r.number, "prompt": r.prompt, "topic": r.topic, "quest": r.quest, "file": r.file.path })
        };
        json!({ "search": self.search, "recorded": all.len(), "found": self.found.len(), "first": self.found.iter().take(told).map(line).collect::<Vec<_>>() })
    }
}

/// Where a recording is from.
fn about(ui: &mut egui::Ui, r: &Recorded) {
    ui.set_max_width(360.0);
    if r.says.is_none() {
        ui.label("None of your plugins has words for this recording.");
    }
    if let Some(p) = &r.prompt {
        ui.label(format!("After: {p}"));
    }
    for (what, name) in [("Quest", &r.quest), ("Topic", &r.topic)] {
        if !name.is_empty() {
            ui.weak(format!("{what} {name}"));
        }
    }
    ui.weak(format!("Line {:06X} of {}, response {}", r.line.id, r.line.plugin, r.number));
}

#[cfg(test)]
mod tests {
    use super::*;
    use skyplug_core::armour::FormKey;
    use skyplug_core::voice::Recording;

    pub(crate) fn recorded(id: u32, number: u8, says: Option<&str>) -> Recorded {
        Recorded {
            line: FormKey { plugin: "a.esp".into(), id },
            number,
            says: says.map(str::to_string),
            prompt: None,
            topic: "T".into(),
            quest: "Q".into(),
            file: Recording { path: format!("sound\\voice\\a.esp\\sultry\\q_t_{id:08x}_{number}.fuz"), named_right: true },
        }
    }

    fn some() -> Vec<Recorded> {
        let mut all: Vec<Recorded> = (0..400).map(|i| recorded(i, 1, Some(&format!("Line {i} of the many there are in this voice, some of them long")))).collect();
        all.extend([recorded(0x900, 1, Some("Oh, yes please!")), recorded(0x900, 2, Some("Please, not yes.")), recorded(0x901, 1, None)]);
        all
    }

    fn frame(l: &mut VoiceList, ctx: &egui::Context, all: &[Recorded], player: &VoicePlayer, data: &Arc<AssetResolver>, events: Vec<egui::Event>) {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(300.0, 400.0))), events, ..Default::default() };
        let _ = ctx.run_ui(input, |ui| l.ui(ui, "Sultry", all, player, data));
    }

    #[test]
    fn the_filter_wants_every_word_in_any_order_and_finds_a_file_without_words_by_its_name() {
        let all = some();
        let mut l = VoiceList::default();
        let mut found = |s: &str| {
            l.search = s.into();
            l.find(&all);
            l.found.clone()
        };
        assert_eq!(found("").len(), 403);
        assert_eq!(found(" PLEASE yes "), [400, 401]);
        assert_eq!(found("plea"), [400, 401], "still being typed");
        assert!(found("lease").is_empty(), "a word is matched from its start");
        assert_eq!(found("...").len(), 403, "no words in it");
        assert_eq!(found("00000901"), [402]);
        assert!(found("nobody says this").is_empty());
    }

    #[test]
    fn only_what_is_in_view_is_painted_and_a_click_plays_that_one() {
        let (ctx, all) = (egui::Context::default(), some());
        let (player, data) = (VoicePlayer::start(&ctx), Arc::new(AssetResolver::new(std::env::temp_dir(), [])));
        let mut l = VoiceList::default();
        l.take(&all);
        frame(&mut l, &ctx, &all, &player, &data, Vec::new());
        assert_eq!(l.tops.len(), 404);
        assert!(l.tops.windows(2).all(|w| w[1] - w[0] >= ROW));
        assert_eq!(l.seen(0.0, 1.0), 0..1);
        assert_eq!(l.seen(l.tops[5], l.tops[7]), 5..7);
        assert_eq!(l.seen(l.tops[402] + 1.0, l.tops[403] + 500.0), 402..403);

        l.search = "yes".into();
        l.find(&all);
        frame(&mut l, &ctx, &all, &player, &data, Vec::new());
        // Down the list until something is asked for: the first of the two, by its own number.
        let mut asked = None;
        for y in (40..200).step_by(6) {
            let p = pos2(60.0, y as f32);
            let press = |pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            for events in [vec![egui::Event::PointerMoved(p)], vec![press(true)], vec![press(false)]] {
                frame(&mut l, &ctx, &all, &player, &data, events);
            }
            for _ in 0..10 {
                asked = asked.or_else(|| player.error());
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            if asked.is_some() {
                break;
            }
        }
        assert!(asked.as_ref().is_some_and(|e| e.contains("q_t_00000900_1.fuz")), "{asked:?}");
    }

    #[test]
    fn nothing_recorded_and_nothing_found_are_fine() {
        let ctx = egui::Context::default();
        let (player, data) = (VoicePlayer::start(&ctx), Arc::new(AssetResolver::new(std::env::temp_dir(), [])));
        let mut l = VoiceList::default();
        l.take(&[]);
        frame(&mut l, &ctx, &[], &player, &data, Vec::new());
        let all = some();
        l.take(&all);
        assert!(l.remote(Some("nobody says this"), true, &all, &player, &data).is_err());
        frame(&mut l, &ctx, &all, &player, &data, Vec::new());
        l.remote(Some("yes"), false, &all, &player, &data).unwrap();
        let told = l.describe(&all);
        assert_eq!((told["found"].as_u64(), told["first"][1]["response"].as_u64()), (Some(2), Some(2)));
    }
}
