# 0060. A character comes from a source, a save or a plugin

Date: 2026-12-29

## Status

Accepted. The user asked to see and adjust characters who aren't the player, and proposed an adapter so a character can come from a
save or from somewhere else.

## Context

The preview could draw a whole character (ADR-0010, 0056 to 0059), but only the player's, read from a save. An `NPC_` record says the same
things: head parts, sliders, presets, colours, tint layers and an outfit. What draws them takes plain data and doesn't care where it was.

## Decision

- **`character::Source` is what the preview reads a character through**, with one implementation for a save and one for a plugin's
  character. `character::Who` names one, and is what the worker's messages carry.
- **skyplug-core's new `npc` module reads the load order's characters.** Head parts a record doesn't name are the race's; looks and clothes
  follow the template when the record says so.
- **Open NPC… in the Character tab lists everyone**, last loaded first. Their weapon starts hidden: a bow has no place on the back here.
- **The look can be changed**: hair, eyes, brows, beard, scar, hair colour, skin, weight, the 18 sliders and 3 presets, besides the clothes
  (the Items tab) and body paint that were there already.
- **Save Adjustments keeps all of it in one file**, `arcanaeum-edits/characters/<plugin>-<id>.look.json`, laid over the record whenever that
  character is opened. Reset deletes it. No plugin is written.
- The look editor is for plugins' characters only. A save's face can't be written back, so it isn't offered there.

## Consequences

- **Adjustments aren't in the game yet.** That needs the record overridden and the character's finished face made again: the game draws an
  NPC from `facegendata/facegeom/<plugin>/<id>.nif` and `facetint/<plugin>/<id>.dds`, and a record that doesn't match them gives a dark face.
- RaceMenu's body paint is only the player's in a save; an NPC's needs another way in (Overlay Distribution Framework's rules, for one).
- What is drawn is made from the record, not from the finished face. A mod whose face was sculpted differs from its record, so it is
  drawn without the sculpting.
- Weights between 0 and 100 are drawn as the nearest end. Outfits with levelled lists show the first of each list.
- The makeup in the record is drawn but not edited.
