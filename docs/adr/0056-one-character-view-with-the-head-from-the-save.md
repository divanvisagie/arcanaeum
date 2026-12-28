# 0056. One character view, with the head drawn from the save

Date: 2026-12-28

## Status

Accepted

## Context

The preview drew a save's outfit on a headless body (ADR-0010 left out "face, hair or skin tint"). The user asked to see the
character's own face and features, and whether that should be a different kind of preview, also with body paint from overlay
mods in mind. A separate character preview was weighed: it would need the same body, skeleton, pose, skin and renderer, and the
outfit and the person could not be seen together.

The save has what is needed. The change form of the player's base record (`NPC_` `0x7`) holds a face block: hair colour, skin
tone, complexion texture set, head parts, 19 sliders and 4 presets. Decoded from a real save, every head part and colour in it
named a record of the right kind.

## Decision

- **One character view with switches**, not separate outfit and character previews. "Preview Outfit" becomes "Preview Character":
  the whole person in their gear. The Head switch sits beside Body, and Face frames the face. The editing tools stay on the clothes.
- **skyplug-core reads the looks** (`face`), finding the block by its shape as `outfit` finds the inventory. `HairCatalog` finds any
  head part and colour by its record, and `Model::tint` marks which meshes take the character's colours, by shader type.
- **The colours are worked out as the game does**: skin is `base² + 2 tone base (1 - base)` in gamma space, from the game's lighting
  shader as Community Shaders has it (`GetFacegenRGBTintBaseColor` in `Lighting.hlsl`); hair is multiplied by the hair colour
  divided by 127.5, measured on the game's own face models. They go on every skin and hair mesh, bundled bodies too.
- **A head part is hidden as the default body is** (ADR-0021): a shown item on slot 31 hides the hair, one on slot 30 the rest.
- **Only the face counts as skin** for the clearance overlay and the fit. Hair, eyes, brows and mouth are drawn and nothing else.
- **In steps.** This is the first: head parts and colours. Next are the sliders (the `.tri` files), then body paint, drawn as the
  skin again with the overlay's texture. RaceMenu keeps overlays in the `.skse` file beside the save, by body layer.

## Consequences

- The character is recognisable by hair, eyes, brows and colours, but has the race's stock face until the sliders are applied.
- Makeup and warpaint aren't drawn: where the save keeps them hasn't been found. RaceMenu's sculpting and overlays aren't read.
- The face gets the skin tone the way the body does. The game uses a tint texture and a detail map there, so it can differ a little.
- Argonians and Khajiit are still drawn on the human body (ADR-0011), so their head is left out.
- The head belongs to the save's sex: switching to the other body leaves the head and the colours out.
- Hair is hidden whole by slot 31. The game hides it by partition, so long hair under some hoods may differ.
- The face block is found by its shape. If a save has one it can't find, the outfit is drawn without a head and a note says why.
- `skyplug-core` gains fields on public types (`Hair::extras`, `Part::tint`), a breaking change for its next release.
