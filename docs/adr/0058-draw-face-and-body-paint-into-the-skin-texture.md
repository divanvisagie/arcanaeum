# 0058. Draw face and body paint into the skin's texture

Date: 2026-12-28

## Status

Accepted

## Context

ADR-0056 left body paint for later, "drawn as the skin again with the overlay's texture", and hadn't found where the save keeps makeup
and warpaint. The user asked for both. There are two kinds, kept in two places:

- **Face paint** is the game's own. It is in the save, in the player's `ACHR` change form: a list of layers, each a mask number, a colour
  and a strength. The race record lists the masks (`TINI`, `TINT`) by sex. Found by looking for the skin tone, which is one of the layers.
- **Body paint** is RaceMenu's overlays, in the `.skse` file beside the save. RaceMenu's source (`expired6978/SKSE64Plugins`,
  `OverrideInterface.cpp`, `OverlayInterface.cpp`) gives the layout, and shows an overlay is a second copy of the skin mesh, with the
  skin's own normals and texture coordinates.

## Decision

- **Paint goes into the skin's texture when the model loads**, not as more meshes. An overlay has the skin's shape and is lit as the skin
  is, so blending the textures first gives nearly the same picture. Drawing the skin again for each layer, as the game does, would need
  sorting and depth offsets, and every tool that picks or measures meshes would have to skip the copies.
- **Face paint is mixed as the game does it**: from the skin tone, each layer's colour is mixed in by its mask's red times its strength, in
  the save's order. The result takes the flat skin tone's place in ADR-0056's formula. Compared with 41 of the game's own finished face
  textures, half were within 1.7 of 255 on average.
- **RaceMenu's script names a mask it swapped.** Its list of textures is in the save's script data, in the same order as the layers, and
  is used before the race's.
- **An overlay goes on the first skin mesh of what is on its slot** (32 body, 33 hands, 37 feet): the worn item, or the bare body. That is
  RaceMenu's own rule. Its tint colour works as the skin tone does; without one the texture is drawn as it is.
- **A Paint switch** beside Head, `ctl view paint=` and `shot --no-paint`. The masks and overlays are in the texture report.
- **skyplug-core reads and blends it** (`paint`, `ArmourCatalog::tint_masks`, `Model::paint`).

## Consequences

- Warpaint, makeup and body paint show, and a missing paint texture is reported like any other.
- No current character has body paint, so it was checked with a copy of a save whose `.skse` file was changed to give the player another
  character's overlays, and not against the game's picture.
- An overlay's own shine, glow and normal map aren't drawn, nor are its layers for magic effects (`[SOvl#]`).
- Paint is as fine as the textures are read (1024 pixels a side), so thin lines are softer than in the game.
- The skin's paint is worked out again each time the models load.
- Some of the game's faces (Dremora, a Khajiit) differ by 20 or more where a dark skin layer is stored at part strength. A player's skin
  layer was at full strength in all three saves looked at.
- Face paint is found by its shape and the skin tone in it. If a save has none that can be found, the face has the plain tone.
- Overlays saved by an old RaceMenu (before its version 3 format) are refused with a note.
