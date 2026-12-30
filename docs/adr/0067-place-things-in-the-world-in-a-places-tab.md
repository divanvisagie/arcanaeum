# 0067. Place things in the world in a Places tab

Date: 2026-12-30

## Status

Accepted. The user asked for a tab that draws the places a mod could put something, to place it by eye; then to move what already stands
there, to have it stand on the floor, and to pick new things and put them down.

## Context

A mod that puts a ring of stones or a place to sit in the world needs coordinates. Guessing them from the records and looking in the game
takes minutes a try, and the Creation Kit isn't at hand on Linux. Arcanaeum could already read models and draw them.

## Decision

- **One area is drawn at a time, as the load order has it**: the land, and what the last plugin to change each thing says. skyplug-core's
  `world` reads it; `src/places.rs` is the tab and its worker, `src/gpu/field.rs` the picture, with one buffer for each model's copies.
- **It writes no plugin.** What is put down, moved or added is saved as JSON in `arcanaeum-edits/places/`, for whatever builds the mod to
  read: `sets/` (what belongs together and is put down as one, such as the teleport ring), a file for each place it is put,
  `moved/things.json` (moved and added things) and `shelves/` (what the Add tab offers).
- **A height is kept as the distance from the ground there**, and "To Floor" measures from the model's lowest points. A thing that stood
  partly sunk in the game stays as deep.
- **An added thing is a moved thing with a base.** Its key is a number under the plugin `+`, so moving, turning, saving and undoing are the
  same code. Things added as one arrangement carry its name and move together, each settling on its own ground.
- **Whatever builds the mod writes `built.json`**: which of its things are which of these files'. They are left out of the area, or everything
  would stand there twice once the mod is installed.
- **What the game doesn't show has a mark**: an arrow for a seat, pointing the way the sitter faces, and a diamond for a light. A mark is
  never a floor.
- **The shelves are files**, not a list in the code, so a mod can have its own. The search field finds everything in the load order.

## Consequences

- Trees hide everything from most sides, so they can be cut to their trunks or left out.
- The paths that characters walk (the navmesh) aren't drawn and don't follow what is moved or added: something big in a path is walked into.
- No grass, no ground textures, and no particles, so a fire has no flames.
- Interiors can't be opened.
- A thing from a mod makes that mod a requirement of the one that is built. Its plugin shows when the pointer rests on its name.
