# 0053. A group is one merged model

Date: 2026-11-22

## Status

Accepted. The user asked for this from the start ("merge two pieces of armour into a single piece"); ADR-0051 took a shortcut and this undoes it.

## In plain words

- An **armour** is the item: its name, stats, enchantment, recipe.
- An **armour addon** is a small record that says "draw this 3D model, on this body, in these slots". An armour points at one or more of them.
- A **plugin** is a `.esp` file. Nothing in this ADR changes plugins or packages.

## Context

ADR-0051 made a group by giving one armour a list of addons, one per piece. That works in the game, but it is not one model: every piece's model keeps its own slot, so the group's slots turned into a per-piece problem (a belt that sat on the "back" slot kept clashing with backpacks). It was chosen because merging model files is harder. That was a cheaper route than what was asked for, and it was not clearly put as such.

## Decision

- **A group is one model.** The pieces' mesh files are merged into one new mesh file, one per body weight, in the package's archive. The group has **one addon**, pointing at that file, and **one list of slots**: exactly the ones ticked in the window.
- **The merge is done on the file's blocks.** The pieces' meshes are the same Skyrim SE format and use a small set of block kinds (nodes, triangle shapes, lighting and texture properties, alpha properties, skin and partition data). Blocks are copied into one file, every reference between them is renumbered, the string table is merged, bones with the same name are shared, and shape names that clash are renamed. A block kind the merge does not know is an error that names it, not a guess.
- **Alternate textures** (the per-shape texture swaps some addons carry) are merged into the one addon, with renamed shapes followed.
- **Edits** are applied to the pieces' meshes before they are merged, and belong to the group.
- **Groups made the old way** (one addon per piece) keep working until they are rebuilt. The code for moving a piece to another slot goes when merged groups replace them.
- Packages, plugins, recipes, enchantments, stats, adding and removing pieces and the edits mod are unchanged.

## Consequences

- The group's slots mean what they say. There is nothing per piece to explain.
- A merged mesh is new code. A wrong reference could crash the game or stretch a mesh. It is checked against real files first (every shape and vertex count, and a picture next to the originals), and the first merged armour is for the user to try in the game.
- The merged file is bigger than the originals' sum only by a little; it replaces several files in the archive with one.
- Replaces the "list of the pieces' addons" part of ADR-0051 and the copied-addon plan in ADR-0052.
