//! The Stats tab: what a plugin's character can do (ADR-0062). Reads only; the numbers are skyplug-core's `npcstats`.

use skyplug_core::npcstats::{Ability, Level, NpcStats, SKILLS};

/// Which skills are of which kind, as the game's own skill screen has them.
const KINDS: [(&str, [usize; 6]); 3] = [("Combat", [0, 1, 2, 3, 4, 5]), ("Stealth", [6, 9, 8, 7, 11, 10]), ("Magic", [12, 13, 14, 15, 16, 17])];

/// The stats of the character shown, and the level to show them at.
#[derive(Debug, Clone)]
pub struct StatsView {
    pub stats: NpcStats,
    level: u16,
}

impl StatsView {
    pub fn new(stats: NpcStats) -> Self {
        let level = stats.level_for(1);
        StatsView { stats, level }
    }

    /// Show another level; one the character can't have becomes the nearest they can.
    pub fn set_level(&mut self, level: u16) {
        self.level = match self.stats.level {
            Level::Fixed(n) => n.max(1),
            Level::Player { least, most, .. } => level.min(if most == 0 { u16::MAX } else { most }).max(least).max(1),
        };
    }

    fn level_text(&self) -> String {
        match self.stats.level {
            Level::Fixed(n) => format!("Always level {}", n.max(1)),
            Level::Player { times, least, most } => {
                let yours = if (times - 1.0).abs() < 0.001 { "Your level".to_string() } else { format!("{times} times your level") };
                match (least, most) {
                    (0 | 1, 0) => yours,
                    (_, 0) => format!("{yours}, at least {least}"),
                    (0 | 1, _) => format!("{yours}, up to {most}"),
                    _ => format!("{yours}, from {least} to {most}"),
                }
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().id_salt("npc-stats").auto_shrink(false).show(ui, |ui| {
            let s = &self.stats;
            let who = [s.class.as_str(), s.race.as_str(), if s.essential { "essential" } else { "" }, if s.protected { "protected" } else { "" }];
            ui.label(who.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · "))
                .on_hover_text("Essential: can't be killed. Protected: only the player can kill them.");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(self.level_text());
                if matches!(self.stats.level, Level::Player { .. }) {
                    let mut level = self.level;
                    if ui.add(egui::DragValue::new(&mut level).range(1..=300).prefix("shown at ")).on_hover_text("The level to work the numbers out for").changed() {
                        self.set_level(level);
                    }
                }
            });
            let s = &self.stats;
            let n = s.at(self.level);
            ui.add_space(6.0);
            egui::Grid::new("npc-attributes").num_columns(3).spacing([28.0, 2.0]).show(ui, |ui| {
                for name in ["Health", "Magicka", "Stamina"] {
                    ui.weak(name);
                }
                ui.end_row();
                for v in [n.health, n.magicka, n.stamina] {
                    ui.heading(v.to_string());
                }
            });
            for (kind, skills) in KINDS {
                ui.add_space(8.0);
                ui.strong(kind);
                egui::Grid::new(("npc-skills", kind)).num_columns(3).spacing([12.0, 4.0]).show(ui, |ui| {
                    for i in skills {
                        ui.label(SKILLS[i]);
                        ui.label(n.skills[i].to_string());
                        ui.add(egui::ProgressBar::new(n.skills[i] as f32 / 100.0).desired_width(180.0).desired_height(8.0));
                        ui.end_row();
                    }
                });
            }
            ui.add_space(4.0);
            ui.add(egui::Label::new(egui::RichText::new(if !s.auto {
                "These skills are set in the character's record; they don't change with the level."
            } else if n.capped {
                "Worked out from the class, race and level, as the game does. A skill has reached 100, and how the game shares out what is left over isn't known, so the others are approximate."
            } else {
                "Worked out from the class, race and level, as the game does; a skill can be one point off."
            }).weak()).wrap());
            for (title, list) in [("Spells and Abilities", &s.abilities), ("Perks", &s.perks)] {
                ui.add_space(10.0);
                ui.strong(title);
                if list.is_empty() {
                    ui.weak("None");
                }
                for a in list {
                    ui.horizontal(|ui| {
                        ui.label(&a.name).on_hover_text(&a.editor_id);
                        ui.weak(Self::about(a));
                    });
                }
            }
            ui.add_space(6.0);
            for note in &s.notes {
                ui.add(egui::Label::new(egui::RichText::new(note).weak()).wrap());
            }
        });
    }

    fn about(a: &Ability) -> String {
        let mut t = if a.kind == "Perk" { if a.rank > 1 { format!("rank {}", a.rank) } else { String::new() } } else { a.kind.to_string() };
        if a.racial {
            t.push_str(", from the race");
        }
        t
    }

    pub fn describe(&self) -> serde_json::Value {
        let (s, n) = (&self.stats, self.stats.at(self.level));
        let list = |l: &[Ability]| l.iter().map(|a| serde_json::json!({ "name": a.name, "editor_id": a.editor_id, "kind": a.kind, "rank": a.rank, "racial": a.racial })).collect::<Vec<_>>();
        let skills: serde_json::Map<_, _> = SKILLS.iter().zip(n.skills).map(|(k, v)| (k.to_string(), v.into())).collect();
        serde_json::json!({
            "class": s.class, "race": s.race, "level_rule": self.level_text(), "level": n.level, "auto": s.auto, "essential": s.essential, "protected": s.protected,
            "health": n.health, "magicka": n.magicka, "stamina": n.stamina, "skills": skills, "approximate": n.capped,
            "abilities": list(&s.abilities), "perks": list(&s.perks), "notes": s.notes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_outside_the_characters_own_becomes_the_nearest() {
        let mut v = StatsView::new(NpcStats { level: Level::Player { times: 1.0, least: 10, most: 80 }, ..Default::default() });
        assert_eq!((v.level, v.level_text().as_str()), (10, "Your level, from 10 to 80"));
        for (asked, got) in [(5, 10), (35, 35), (200, 80)] {
            v.set_level(asked);
            assert_eq!(v.level, got);
        }
        let mut v = StatsView::new(NpcStats { level: Level::Fixed(6), ..Default::default() });
        v.set_level(50);
        assert_eq!((v.level, v.level_text().as_str()), (6, "Always level 6"));
    }

    #[test]
    fn every_skill_is_shown_once() {
        let mut all: Vec<usize> = KINDS.iter().flat_map(|(_, s)| *s).collect();
        all.sort();
        assert_eq!(all, (0..18).collect::<Vec<_>>());
    }
}
