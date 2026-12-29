//! Where a character comes from (ADR-0060). The preview draws a head, an outfit and paint; a [`Source`] is what says how they are, and
//! nothing past it knows whether that was read from a save or from a plugin. Another place to read characters from is one more
//! implementation and one more [`Who`].

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use skyplug_core::armour::{BodySex, FormKey};
use skyplug_core::face::Face;
use skyplug_core::hair::HairCatalog;
use skyplug_core::assets::AssetResolver;
use skyplug_core::npc::{NpcCatalog, NpcLook};
use skyplug_core::npcstats::NpcStats;
use skyplug_core::outfit::Outfit;
use skyplug_core::paint::{self, Overlay};
use skyplug_core::GamePaths;

use crate::lookedit::{Adjusted, More};

/// Which character: the player's own of a save, or one a plugin has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Who {
    Save(PathBuf),
    Npc(FormKey),
}

/// How a character looks above the clothes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Looks {
    pub face: Face,
    /// The face's paint, and what else RaceMenu can change.
    pub more: More,
    pub overlays: Vec<Overlay>,
    /// What couldn't be read and why.
    pub notes: Vec<String>,
}

pub trait Source {
    /// The character's sex, if it says; a save's is known before it is opened.
    fn sex(&self) -> Option<BodySex>;
    fn outfit(&self) -> Result<Outfit>;
    /// `None` if it doesn't say how the character looks.
    fn looks(&self, sex: BodySex) -> Result<Option<Looks>>;
    /// The body weight, 0 to 100, if it says.
    fn weight(&self) -> Option<f32> {
        None
    }
    /// Their level, skills, spells and perks, if it says (ADR-0062).
    fn stats(&self) -> Option<NpcStats> {
        None
    }
    /// What there is to know about what it read.
    fn notes(&self) -> Vec<String> {
        Vec::new()
    }
}

impl Who {
    /// Read the character; names kept in the game's string tables are read through `resolver`.
    pub fn source(&self, paths: &GamePaths, resolver: Option<&AssetResolver>) -> Result<Box<dyn Source>> {
        Ok(match self {
            Who::Save(path) => Box::new(SaveSource(path.clone())),
            Who::Npc(key) => Box::new(NpcSource::read(key, paths, resolver)?),
        })
    }
}

/// The player, as a save and RaceMenu's file beside it have them.
struct SaveSource(PathBuf);

impl Source for SaveSource {
    fn sex(&self) -> Option<BodySex> {
        None
    }

    fn outfit(&self) -> Result<Outfit> {
        skyplug_core::outfit::read_outfit_from_file(&self.0)
    }

    fn looks(&self, sex: BodySex) -> Result<Option<Looks>> {
        let Some(face) = skyplug_core::face::read_face_from_file(&self.0)? else { return Ok(None) };
        let mut notes = Vec::new();
        // Paint that can't be read leaves the rest of the character to be drawn.
        let tints = paint::read_tints_from_file(&self.0, face.skin_tone).unwrap_or_else(|e| {
            notes.push(format!("The face paint isn't drawn: {e:#}"));
            Vec::new()
        });
        let overlays = paint::read_overlays_from_file(&self.0, sex == BodySex::Female).unwrap_or_else(|e| {
            notes.push(format!("RaceMenu's body paint isn't drawn: {e:#}"));
            Vec::new()
        });
        Ok(Some(Looks { face, more: More { tints, ..More::default() }, overlays, notes }))
    }
}

/// A character of the load order, with the adjustments saved for them ([`crate::lookedit`]) on top.
struct NpcSource {
    look: NpcLook,
    more: More,
    overlays: Vec<Overlay>,
    stats: Option<NpcStats>,
}

impl NpcSource {
    fn read(key: &FormKey, paths: &GamePaths, resolver: Option<&AssetResolver>) -> Result<Self> {
        let heads = HairCatalog::for_game(paths)?;
        let npcs = NpcCatalog::for_game(paths)?;
        let mut look = npcs.look(key, &heads)?;
        let mut more = More { height: look.height, tints: std::mem::take(&mut look.tints), ..More::default() };
        let mut overlays = Vec::new();
        let file = look_file(&crate::edits::dir(&paths.data_dir), key);
        if file.is_file() {
            let text = std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
            let plugin = Adjusted { face: look.face.clone(), more: more.clone(), ..Adjusted::default() };
            let saved = crate::lookedit::from_json(&serde_json::from_str(&text)?, &plugin).with_context(|| format!("{} isn't a saved look", file.display()))?;
            look.face = saved.face;
            more = saved.more;
            look.weight = saved.weight;
            look.outfit.worn = saved.worn;
            overlays = saved.overlays;
            look.notes = vec!["Shown with your saved adjustments".to_string()];
        }
        // Stats that can't be read leave the character to be drawn.
        let stats = npcs.stats(key, resolver).inspect_err(|e| look.notes.push(format!("The level and skills aren't shown: {e:#}"))).ok();
        Ok(NpcSource { look, more, overlays, stats })
    }
}

impl Source for NpcSource {
    fn sex(&self) -> Option<BodySex> {
        Some(if self.look.female { BodySex::Female } else { BodySex::Male })
    }

    fn outfit(&self) -> Result<Outfit> {
        Ok(self.look.outfit.clone())
    }

    fn looks(&self, _: BodySex) -> Result<Option<Looks>> {
        Ok(Some(Looks { face: self.look.face.clone(), more: self.more.clone(), overlays: self.overlays.clone(), notes: Vec::new() }))
    }

    fn weight(&self) -> Option<f32> {
        Some(self.look.weight)
    }

    fn stats(&self) -> Option<NpcStats> {
        self.stats.clone()
    }

    fn notes(&self) -> Vec<String> {
        self.look.notes.clone()
    }
}

/// The file a character's adjustments are kept in: `characters/<plugin>-<id>.look.json` in the edits folder.
pub fn look_file(edits: &Path, key: &FormKey) -> PathBuf {
    let plugin: String = key.plugin.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') { c } else { '_' }).collect();
    edits.join("characters").join(format!("{plugin}-{:06x}.look.json", key.id))
}

/// A race drawn with the human models, which their heads don't fit.
pub fn is_beast_race(race: &str) -> bool {
    race.starts_with("Argonian") || race.starts_with("Khajiit")
}
