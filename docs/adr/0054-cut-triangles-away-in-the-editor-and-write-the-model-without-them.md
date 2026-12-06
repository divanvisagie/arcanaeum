# 0054. Cut triangles away in the editor, and write the model without them

Date: 2026-12-06

## Status

Accepted. The user asked for "mesh editing like the edit mode in blender so we can actually remove nodes, especially in new armours created through groups", and agreed to start with removing faces and not vertices.

## Context

Every edit so far moves points: the brush, Move, Scale and the fit (ADR-0023, 0030, 0038, 0045) change positions and never a count, so a saved edit is `[vertex, dx, dy, dz]` against a mesh whose vertex numbering cannot change, and `skyplug_core::nif::replace_positions` overwrites bytes in place. A merged group (ADR-0053) puts pieces from different armours in one model, and parts of those pieces (a cape's hem, a belt's buckle, a layer of a boot that another piece covers) are wanted gone, not pushed under something. Pushing a point inside the body leaves the triangle, which the game still draws and which z-fights.

"Edit mode like Blender" has three parts: choose elements, delete them, and change topology further (extrude, merge, subdivide). Only the first two are asked for.

Two ways to delete:

- **Vertices** (and the triangles that use them). The file's vertex buffer, every skin weight and bone index, the skin partitions' vertex maps and the saved move offsets would all be renumbered. A wrong number stretches a mesh across the screen or crashes the game.
- **Triangles** only. The vertex buffer, weights and numbering stay as they are; only the triangle lists change. Points left that no triangle uses cost a few bytes and draw nothing.

## Decision

We will add a **Cut** tool to the model preview that chooses triangles and deletes them, and write the model without them. Vertices are not removed.

- **Only for the armours we build.** The tool works on an item only when its armour is a piece of a group worn as one merged model (ADR-0053), and says so on the picture when it is not. The user asked for this: existing armours are not to be cut. A group's cuts are applied only where that group's merged model is made from its pieces' models. The plain edits mod (ADR-0044), which points an existing armour's addon at an edited copy of the model, has no cuts, so an armour outside the group keeps every triangle even when it uses the same model file.
- **Choosing** (`src/meshedit.rs`, the tool in `src/preview.rs`): click a triangle, drag a box (a box takes only what faces the viewer unless that is switched off), Shift adds, Ctrl takes away, `L` takes the whole connected piece under the pointer (vertices at one spot count as one, as in ADR-0047), `A` all, `I` invert, `Esc` none, `Delete` or `X` cuts. The same actions are buttons in a small panel. The choice is drawn over the picture as tinted triangles. It applies to the selected item only, as the other tools do (ADR-0026).
- **In the scene** (`gpu.rs`): a mesh keeps every triangle it was loaded with, in the file's order, and a flag for each that says it is cut. A triangle's number is the number the saved edit uses. The picture, the mesh view, picking, shading normals and the fit use only what is not cut; the index and edge buffers are rebuilt when a cut or an undo changes them.
- **History** (`sculpt.rs`): a cut is a step to undo, beside strokes and fits; a Reset brings cut triangles back together with moved points, as one step.
- **Cuts belong to a group's piece, not to the model.** They are saved in `arcanaeum-edits/<group editor ID>.cuts.json` (`{model, shape, triangles, removed}` per shape; the triangle count is checked, as the vertex count is for moved points), found through the armour's origin (plugin and form ID) matching a piece of a merged group (the first, if it is in several). The model's own `.edits.json` holds only moved points. This was the first version's mistake: cuts saved with the model showed on the model wherever it was loaded, including the standalone armour. Now a model loaded on its own is whole; the Cut tool is the only thing that draws the cuts (`Scene::set_cuts_shown`), and they are kept either way.
- **In the game** (`gameapply.rs`, skyplug-core `nif::remove_triangles`): moved points are written first, then the triangles are cut from the file. A `BSTriShape`'s own list is cut, or for a skinned shape each skin partition's list and its copy; the counts, the data size, the block sizes and the header's size table follow. The numbers are those of `Mesh::triangles`, which are the file's order. Groups apply edits to the pieces before merging them (ADR-0053), so cuts are in the merged model too.

## Consequences

- Cut parts of an armour are really gone in a group's merged model, and in the preview while the Cut tool is on. A cut does not leak to the same model used elsewhere, nor to another group that has the same piece.
- Checked with the reader against every loose model in the GOG install: for 22,847 shapes, cutting a triangle left every other triangle, the positions, the skin and the slots as they were, and the shape one triangle short, the right one. The cut of a file from an archive (the boots of a DX armour) was checked the same way through the asset resolver. Not yet tried in the game.
- Refused, with the reason as a warning in Put in game: a shape that would be left with no triangles (remove the shape instead, which there is no way to do yet), a shape made of triangle strips, a Skyrim LE shape, a shape whose name another shape in the file shares (a cut would have to guess which), and a shape whose skin partition another shape shares.
- The vertices of a cut part stay in the file. The file is a little larger than it need be, and a fit or brush still sees them where they are, which is harmless but not what a Blender user expects.
- Nothing here creates geometry. Merging vertices, splitting an edge, filling a hole and separating a piece into its own shape are the rest of edit mode and are not done; removing vertices (renumbering the buffer, weights and partitions) is the next step if the leftover points matter.
- A box selects by the middle of each triangle, and "faces you" is the shading normal, not whether something stands in front: a layer hidden behind another is chosen if it faces the viewer. Choose it from the side, or solo the item (ADR-0034).
- Edits saved before this have no cuts and are read as before. Cuts a first version saved in a model's `.edits.json` are ignored now; the one there was moved by hand into the circlet group's cuts file. A group's cuts stay in its cuts file when the piece is not loaded (writing only replaces the models that are), and do nothing if the piece leaves the group.
