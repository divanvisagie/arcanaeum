# 0052. A package is a standalone mod of groups, with its own meshes

Date: 2026-11-22

## Status

Accepted. The user, after trying groups in the game (ADR-0051): editing items already in the game and making a new armour are different jobs and should not share files. Built in stages: packages first (this ADR's plugin per package), cloned meshes and per-group editing after.

## Context

ADR-0051 put every group in one plugin, `Arcanaeum Groups.esp`, whose armours list the *original* pieces' addons. So a group has no meshes of its own: it draws whatever the addons resolve to, which includes any edit made for the shared edits mod (ADR-0044), and an edit changes the original item too. A group cannot be fitted differently from the item it came from; unticking or updating a source mod changes the group; and nothing in it can be given to anyone as a unit.

The user wants to make "Druid Assassin Armor", later another mashup, edit one and not the other, and, if they ever ask an author's leave, hand a package over. The tool should not stand in the way of that; rules about redistribution are the user's.

## Decision

- **A package is a mod: one plugin (and its archive) holding one or more groups.** `Arcanaeum Group <name>.esp` and, when it has meshes, `Arcanaeum Group <name>.bsa`, named alike so the game loads the archive with the plugin. A package can be ticked, unticked or removed on its own. Its record IDs are its own (a light plugin's `800..FFF`), not a pool shared with other packages. `Arcanaeum Edits.esp` and its archive (ADR-0044, ADR-0050) stay as they are: that is for changing items already in the game, and groups are not part of it.
- **The Change group window has a Package control** by Save: the name of the package the group goes to, typed (a new one) or chosen from the existing ones. Moving a group to another package gives its armour a new FormID, so the window says so; a save that held the old item would lose it. A package with no groups left is taken away on the next Put in game.
- **A group always has its own meshes (the next stage).** Each of its pieces' models, at both body weights, is copied into the package's archive under a path of its own, with new addon records pointing at the copies, so the package depends on no other mod's mesh files and fitting a piece for a group changes only the copy. The edits a group's pieces get are the group's, kept with it. Selecting a group in the editor will make the item list show its pieces and send edits to its copies.
- **Textures are not copied by default**: a package still draws with the source mod's textures, and keeps that mod, and Skyrim.esm, as masters (the alternate-texture sets and keywords its addons and armour refer to are records there). An option to put the textures in the package's archive too will make it fully standalone. Whether a package may be given to someone is the user's to settle with the authors; the tool does not forbid it.
- **The editor sees packages** (unlike the edits plugin, ADR-0048): a package adds armours and changes none, so its plugin is in the editor's load order and its armours can be picked from "From a Plugin…" and looked at, with their enchantments and stats, like any other plugin's. The edits plugin stays out, because it changes the game's own items.
- The one group made before this (in `Arcanaeum Groups.esp`) is moved to a package of its own; `Arcanaeum Groups.esp` is taken away on the next Put in game. The user had no saves with it.

## Consequences

- Groups no longer inherit edits made for the shared edits mod, and stop changing when a source mod's meshes change (once the meshes are cloned). A fix in a source mod's mesh does not reach a package.
- More plugins in the load order, one per package.
- Archives are bigger: every piece's meshes are copied (a few megabytes for an outfit of ten meshes).
- Until the cloning stage is built, a package's armours still list the originals' addons, as in ADR-0051.
- Supersedes ADR-0051's single groups plugin and, once built, its listing of the originals' addons; the rest of ADR-0051 (what a group is, the enchantment, the recipes) stands.
