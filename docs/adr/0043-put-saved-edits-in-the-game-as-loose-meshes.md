# 0043. Put saved edits in the game as loose meshes

Date: 2026-11-21

## Status

Accepted and built; **superseded in how it reaches the game by [ADR-0044](0044-put-the-edits-in-the-game-as-a-mod-you-can-untick.md)** (a mod you can untick, not overwritten files). The conversion of edits into mesh files and the writer described here are still what 0044 uses. It carries out ADR-0041 (overrides now; new and merged items later).

## Context

The saved edits (ADR-0029) are Arcanaeum's own notes: the game never read them. The goal for now is only that existing items fit each other better when playing, so the edited meshes must reach the game, in place of the originals.

## Decision

**Put in game** (a button over the item list, with a window that lists what it would do and asks; `ctl install` to plan, `ctl install confirm=true` to write, `ctl uninstall` to take it all back) writes each edited model into `Data` as a loose file at its own game path. A loose file beats the same path inside an archive, so no plugin and no record changes are needed. The `_0` (lightest weight) sibling of every model gets the same changes (ADR-0042) when the game has one.

- **The conversion is exact.** An edit is a change of what the preview draws, in the pose it is drawn; the file stores the vertices before posing. Drawing is linear in the stored vertex (the shape's transform, or the bones' weighted transforms), so each change is taken back with that map's inverse (`Mesh::moved_in_file` in skyplug-core), however far a vertex moved, and `replace_positions` overwrites only the position floats of the named shapes (in the shape or in its skin partition) and refits their bounding spheres. Every other byte, UVs, normals, bones, weights, triangles, is kept.
- **Checked on the real belt.** The belt's staged files, drawn with the edit not applied, are pixel for pixel the same picture (0 differing pixels from two angles) as the original files with the saved edit applied the way the preview does it, while the unedited belt differs by about 10,000 pixels. `ctl install stage=<folder>` writes the files to a staging folder laid out like `Data` instead of the game, to be drawn with `arcanaeum shot --overlay <folder>` first.
- **The original is always kept.** Before a file is written, the game's own bytes of it (from its archive or from the loose file it replaces) are copied to `arcanaeum-edits/originals/<game path>`, and `arcanaeum-edits/applied.json` records what was written and whether it replaced a loose file. `ctl uninstall` (the window's Restore button) gives a replaced file its original back and deletes a file that was added. Planning always starts from the kept original, so writing twice does not move a mesh twice.
- **Where it goes.** The file's own folders are reused whatever their case (a case-sensitive file system, Wine resolves only one of `Belt` and `belt`); a folder that is not there is made in lower case.
- **Nothing is written without being asked, and the game dataset is snapshotted first** (CLAUDE.md): the window says so, and the assistant takes `make snapshot` before `confirm=true`.

## Consequences

- An item's edit now reaches the game, for every item that uses the file, and for both weights where a `_0` exists. The window lists the files, so a shared mesh is not a surprise.
- Normals and tangents of moved points are not recomputed: a translation or a small refit does not need it, but a large reshaping lights slightly wrong until it is.
- Only SE shapes with positions in their vertex buffer can be written (a face or hair `BSDynamicTriShape`, and LE files, are refused with a reason, and nothing is written for them).
- A mesh that was edited and then the game's file changed (a mod updated the original) is detected only by its vertex count; Restore, then edit again.
- Merging several items into one (ADR-0041's goal) is not here; this writes only the position changes of existing shapes.
