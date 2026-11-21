# 0042. Draw the lightest body weight to check a fit there too

Date: 2026-11-21

## Status

Accepted. The user asked to see which body weight (the `_0` or `_1` meshes) their characters use, and to switch between them in the editor to see whether a fit works for both. The switch is built; finding which weight a character uses is not (see Consequences).

## Context

Armour and body meshes come in two weights. A record names the full-weight file (`belt_1.nif`); the game finds the `_0` sibling by the name and blends the two, vertex by vertex, by the character's weight. The editor only ever drew the `_1` files, so a fit made on them could not be checked against the lightest body, and a fit that suits one end can clip or float at the other.

## Decision

We will add **Weight 100 / Weight 0** next to Female / Male (`ctl view weight=0|100`; `weight` in the state):

- At weight 0 the worker reads each item's `_0` sibling in place of its `_1` model, and the body, hands and feet too, where the game has one. An item with no `_0` file (a ring, a model not named that way) is drawn as it is; a `_1` model with no `_0` sibling is drawn at full weight and the notices say so.
- An item keeps its own (`_1`) name everywhere else, so selection, the list, collision settings and **saved edits** still belong to it. A saved edit is a list of vertex offsets by index, and the two weights have the same vertices in the same order, so the offsets are applied to the `_0` mesh as they are to the `_1` one. That is the point: the fit made at full weight can be judged on the light body. An edit whose vertex count does not match is left alone, as always.
- The switch reloads the models (as Female/Male does); the fit tools then work on what is drawn, so the Fit tool can fit at either weight.

## Consequences

- On Votuz's Casual Pirate Belt, with the fit the user applied at full weight: about 10 points slightly inside the body at weight 100 (least gap -0.06) and none at weight 0 (least gap +0.21): it works at both ends, a little looser at the light one.
- A fit made at one weight is stored once, on the `_1` name, and applied at both. Fitting separately for the two weights (storing `_0` edits of their own) is not built; it is what to add if one set of offsets cannot serve both.
- Between 0 and 100 the game blends the two meshes; the editor only shows the ends. A character at weight 30 sees a mix of both.
- **Which weight a character uses is not known yet.** A save's header holds the name, race and sex only. The player's base record (an NPC_ change form) is reachable in the save (`find_change_form` in skyplug-core's `outfit.rs`), but where its weight is stored was not found: UESP, the format's reference, refuses automated fetches, and its documented NPC_ change form does not list a weight field (weight is a field of the NPC_ record in a plugin). The probe `dump_the_players_base_record` (an ignored test) prints that form from a save.
