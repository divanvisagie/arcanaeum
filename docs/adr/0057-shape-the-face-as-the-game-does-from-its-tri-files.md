# 0057. Shape the face as the game does, from its .tri files

Date: 2026-12-28

## Status

Accepted

## Context

ADR-0056 drew a save's character with their own head parts and colours, but every face had the stock shape of its model. The save
has 19 slider values and 4 presets. Each head part names up to three `.tri` files (FaceGen's format) of named shapes: one per
race, expressions, and the character creation screen's sliders and presets. Which slider moves which shape, which way, and what
the preset numbers mean isn't fully documented: xEdit's definitions name the sliders, but not the shapes they use.

The game ships a finished face model for its own characters, with the sliders baked in, beside records that give the sliders.
That made it possible to measure the mapping instead of guessing it.

## Decision

- **skyplug-core reads `.tri` files** (`tri`), and `Mesh::shift` moves a model's vertices by them before it is posed.
- **The mapping is the measured one** (`face::shapes`): each slider applies one named shape at its own value, one for positive and
  another for negative; each preset applies `NoseType`, `EyesType` or `LipType` with its number at full strength; a name a file
  doesn't have does nothing, and the first of a doubled name counts, as in the game.
- **The race's shape goes on at full strength**, and a vampire's race also gets `VampireMorph`.
- **`SkinnyMorph` narrows the neck for the lightest body**, so it is applied with Weight 0 and not with Weight 100 (ADR-0042).
- **`examples/faces.rs` in skyplug-core is the check**: it builds every `Skyrim.esm` character's head and compares it with the
  finished one the game ships. On 2026-12-28, 95% of the faces of about 2,100 characters were within 0.06 game units at their worst
  vertex, and hair, eyes and brows within about 0.01.

## Consequences

- The face, brows, beard, eyes and scars take the character's own shape together, and hair where it has shapes.
- The normals aren't recomputed. Faces are shaded by a model-space normal map, so it shows little.
- RaceMenu's extra sliders and sculpting live in the `.skse` file and aren't read, so a face made with them looks different.
- Some of the game's `.tri` files (children's, Khajiit beards) aren't laid out as the reader expects. Such a part is drawn unshaped, with
  a warning. None of them belongs to a character the preview draws a head for.
- Vampires' brows and a few special races (the Afflicted, Dremora) are off by up to a few units in the check.
- The preview has only the lightest and the full body weight, so a neck in between is drawn at one of them.
