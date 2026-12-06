# 0055. Swap a group's textures in its own copy of the model

Date: 2026-12-06

## Status

Accepted

## Context

The user wanted a Druid Assassin Short Boots armour from the Gorm boots, with the Gorm fur changed to the brown bear fur of the Bear Fur Shawl, and the boots' HDT physics kept. Nothing could change a model's textures: the editor moves points (ADR-0023) and cuts triangles (ADR-0054), and the plain edits mod (ADR-0044) points an existing armour at an edited copy of its model. A texture change written that way would also change the original Gorm Boots armour, which the user does not want (ADR-0054: only the armours we build).

HDT physics is a reference inside the model (an extra-data string naming an XML file that names shapes and bones). Both a copy of the model and a merged model (ADR-0053) keep it, and keep the shape names it relies on; this was checked on the Gorm boots.

## Decision

- **A texture swap belongs to a group's piece**, like a cut (ADR-0054): `{model, shape, slot, path}` entries in a `"textures"` list in the group's `<editor ID>.cuts.json`. `edits::write_cuts` keeps the list when it rewrites the file.
- **It is written into the group's own copy of the model** when the group is put in game (a merged group, so the copy is the group's), after moved points and cuts. The plain edits mod never applies it.
- **`skyplug_core::nif::replace_textures(bytes, [(shape, slot, path)])`** changes the path in the shape's `BSShaderTextureSet` and fixes the block size and header; an empty path empties the slot. A texture set shared by several shapes, an unknown shape and a slot the set doesn't have are errors.
- **The paths name textures the game already has** (here `textures\keung\furset\fur5.dds`); no texture files are copied.
- **There is no editor for it yet.** The entries are written into the file by hand. The preview does not show them; `arcanaeum shot --overlay` over `ctl install stage=DIR` does.

## Consequences

- The Short Boots group has the bear fur and the Gorm physics; the Gorm Boots armour is untouched.
- The fur's UVs are Gorm's and the texture is the shawl's: the result looks close but a little coarse at the cuff edge. The normal map slot is emptied so Gorm's does not light the other texture.
- Swapping is by shape and slot, per model path, so the male and weight-0 models each need their entries.
- A hand-edited list is easy to get wrong and is not checked until Put in game. A texture picker in the editor, and showing the swap in the preview, are the next step if it is wanted again.
- The "cuts" file now holds more than cuts; the name stays so existing files keep working.
