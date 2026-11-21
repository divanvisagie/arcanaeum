# 0020. Draw models and outfits from the command line, over a staging folder

Date: 2026-11-15

## Status

Accepted

## Context

The model preview ([ADR-0009](0009-preview-models-with-the-renderer-in-skyplug-core.md),
[ADR-0015](0015-draw-the-model-preview-on-the-gpu.md)) is how a mod being built is looked at without launching the
game, but only through the window, or through the ignored `gpu_shot` test driven by environment variables. Both
have the same two limits for someone (or something, such as a coding assistant building a mod's meshes) working on
a model in a scratch folder: it can only show files that are already installed, so every try has to be copied
into `Data` first; and it shows one model or a typed list, not what a character wears, so a changed piece is never
seen among the clothes it will be worn with, which is where most problems (a piece inside another, a colour that
doesn't go) show.

Seriously considered: copying the staging files into `Data` for each look (what was done; it dirties the install
and needs a snapshot each time, which the install's own rules require); a second renderer for the command line (the
GPU path already runs offscreen and reads only, so there is nothing to add); putting the options on the GUI binary
as flags for the window (the window isn't wanted).

## Decision

We will add a command, `arcanaeum shot`, that draws on the GPU without a window and writes a PNG of several camera
angles side by side (`src/shot.rs`; the drawing is `preview::render_shot`, which uses the worker and the offscreen
renderer of the ignored test). What it draws is given by `--outfit`, `--character` or `--save` (what that save's
character wears, armour only, on the save's body) and `--model` (more models); `--replace OLD=NEW` swaps one of the
drawn models for another and drops the texture swaps of the armour it came from. `--overlay DIR` puts a folder laid out
like `Data` in front of the install when looking files up: skyplug-core's `AssetResolver::with_overlays` searches the
overlays, first listed first, before `Data` and the archives. The install is the config's (`--install` picks a tab).
Nothing is written to the install or the config.

## Consequences

- A model, or a whole outfit with one piece replaced, can be looked at from a build script before anything is
  installed, with the real textures and the real body, in a few seconds on a GPU (a software Vulkan will do).
- The overlay lives in skyplug-core, as file finding does ([ADR-0005](0005-read-the-game-through-skyplug-core.md));
  Arcanaeum only sets it. The window does not use it.
- `pollster` moves from dev-dependencies to dependencies, for the blocking wgpu set-up.
- Weapons are left out of an outfit's picture (the sheath poses are for the window). Two pieces on the same slot
  are both drawn, as in the window's list; the game would show one.
- The `gpu_shot` test stays, for timing; it and the command now share the worker but not the option parsing.
