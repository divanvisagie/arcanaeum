# 0029. Edits are saved as they are made and come back when the mesh loads

Date: 2026-11-21

## Status

Accepted. The user asked for it: an edited mesh must show as edited when the character is loaded again, even after exiting and coming back, and only Reset may take it back to the game's version.

## Context

Until now edits lived in memory. A "Save edits" button wrote a file for the install's script, nothing read it back, and any reload of the models (another list, the other sex, a restart) started again from the game's own meshes. Edits looked like something that happened to a picture, not to the mesh.

## Decision

We will keep edits as a saved layer over the game's meshes, and apply it whenever a mesh is loaded (`src/edits.rs`):

- **One file per model**, `arcanaeum-edits/<model path>.edits.json` beside the game's `Data` folder: the format of ADR-0023 (for each shape its vertex count and `[vertex, dx, dy, dz]` for each vertex that moved from the game's mesh). The game's own files are never changed.
- **Saved as they are made.** Whenever the history of kept edits changes (a stroke, an applied wrap, an undo, a redo, a reset) the files of the models in the picture are written, and a model with no edits left has its file removed. A preview that has not been applied (the wrap's) is never saved. The Save edits button is gone.
- **Applied when a scene is built.** The saved edits of every model in it are applied, whichever tool is active, before the first draw. The sculpt remembers the game's own positions as the ones edits are measured from (`Sculpt::load_saved`), so the marks (ADR-0027), Reset and the next save all work from the original mesh. Loading them is not a step in the undo history.
- **Only Reset goes back to the game's version.** It removes the item's saved edits, and after it the model loads as the game's own.
- **Edits that no longer fit** (the shape is gone, or its vertex count changed) are not applied and are reported in a notice; their file is left alone, never overwritten or deleted, until the user resets that model.
- Edits belong to the mesh, not the character or outfit: any outfit that uses the model shows them.

## Consequences

- Closing and reopening, switching body, or building another list, all show the edits and mark the items as edited.
- The edit files are the source of truth for what the game-facing output (a patch plugin and meshes, to come) is built from.
- Edits made by hand are kept whether or not anything has been applied to the game: they change what Arcanaeum draws, not the install.
- A model's edits file can be kept, copied or deleted by hand; the same file feeds `tools/esp/apply_edits.py` and `arcanaeum shot --edits`.
- Edits are written on the window's thread at the end of each stroke; they are small (only the points that moved).
- Files in the old naming (by the first mesh's file name, from the Save edits button) are not read.
- Amends [ADR-0023](0023-move-points-of-a-garment-by-hand-with-a-brush.md) (Save edits, edits dropped on reload) and [ADR-0027](0027-edited-items-are-marked-and-can-be-reset.md) (reload drops the marks).
