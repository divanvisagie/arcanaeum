# 0041. Edits reach the game as overrides; new and merged items come later

Date: 2026-11-21

## Status

Accepted as the plan. Nothing here is built yet: today the edits (ADR-0029) are Arcanaeum's own notes in `arcanaeum-edits/` and the game never reads them.

## Context

The user fits pieces of an outfit (a belt, pants) so they sit better together in play. The edits have to get into the game. Two ways were open: override the item's mesh where it is, or write a new item with its own mesh and records. The user's decision: **overrides now**, because the goal for now is only to make the existing separate pieces fit each other better when playing.

The longer goal, which is not for now: in the editor take several pieces (for instance the druid cuirass, bracers, panties, shoulders, skirt) and make them **one new armour**, so the outfit is not a pile of separate items, each in its own slot. That is much more work, and the design should not make it harder.

## Decision

**Now: an edited item is overridden in place.**

- Applying writes the edited mesh as a loose file at the original mesh's own path under Data (a loose file wins over the same path inside a BSA, so no plugin is needed for this and no record changes). The original is kept: the game dataset is snapshotted first (CLAUDE.md), and the unedited NIF stays recoverable from the snapshot or the BSA.
- The mesh is written by taking the original NIF and replacing only its vertex positions with the edited ones (and the normals that follow), nothing else, in Rust in skyplug-core beside the NIF reader. It is tested by writing and reading back.
- Both weight files of an armour (`_0` and `_1`) get the same offsets unless the user fits them separately.
- An item that shares its mesh with others (the same NIF used by several armours or races) is changed for all of them: the Apply step says which items share the file before writing it.
- The JSON in `arcanaeum-edits/` stays the editable source. Reset removes the notes, and removes the written file if Apply put it there, restoring the original.

**Kept open for later (do not close these doors).**

- An edit is stored per **mesh shape of a model file**, not per item, and Apply is "write these files". A new item reuses this: it writes the same kind of file under a new path and adds records that point at it.
- The editor will later take two or more meshes and join them into one: a merged mesh is a list of shapes from several files plus the skinning they need to share one skeleton, and a merged item is one armour record covering the union of their slots. That needs a new item (it cannot override any of the sources), a mesh builder rather than a position-only writer, and the choice of what the old pieces become (removed from the outfit, or left alone). It is the reason overrides are not the end: nothing in the override path may assume that a mesh file has exactly one source item, or that an edited file keeps its path.
- A new item also brings a generated plugin loaded last, a forge recipe, and Plugins.txt handling, as the hair-picks patch (ADR-0012) already does for hair.

## Consequences

- Fitting outfits to work together is possible as soon as the mesh writer and the Apply step exist, without touching plugins or records.
- An override affects every place the file is used, so Apply must say so; and an override changes the game dataset, so it is always preceded by a snapshot.
- The unedited original must stay recoverable: never overwrite the only copy.
- The merged-outfit goal is recorded here so that the mesh writer, the edit format and Apply are built to grow into it.
