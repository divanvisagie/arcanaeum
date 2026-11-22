# 0050. Put the edited meshes in an archive named like the plugin

Date: 2026-11-22

## Status

Accepted. The user asked for it: loose meshes were the messiest part of the mod, and the later goal (new, merged armours, ADR-0041) will add many more files.

## Context

ADR-0044 wrote each edited mesh as a loose file under `Data/meshes/Arcanaeum/…` and a plugin that points the armour addons at them. It said an archive could not be the on/off switch by itself, because a loose file beats the same path inside an archive and many items are installed loose. But the mod's paths are all new ones (`meshes/arcanaeum/…`), so no loose file competes with them; that objection does not apply to them. Loose files leave folders and many small files in `Data`, and a mod made of new armours would leave more.

## Decision

- **The edited meshes are written into one archive, `Arcanaeum Edits.bsa`**, beside `Arcanaeum Edits.esp`. The game loads an archive named like a plugin when the plugin is on, so unticking the plugin in the Load Order also takes the archive out.
- The archive is a Skyrim SE archive (version 105), written by `skyplug_core::bsa::write_archive`: uncompressed (the meshes are small), names kept, and folder and file records sorted by the game's name hashes. The hash and the folder-offset rule were checked against 19,443 files of a vanilla archive before the writer was written, and the writer's output was checked with an independent reader.
- It is written whole on every Put in game, so a mesh of an edit that was reset is not left in it.
- The record of what was put in game (`applied.json`) is version 3. A mod made by the first version (version 2, loose meshes) is taken away when the mod is next updated, and by Remove the mod.
- Staging a folder (`ctl install stage=DIR`) still writes loose files, since the headless renderer's overlay reads a folder laid out like `Data`.

## Consequences

- `Data` gets two files from the mod, not a tree.
- The same archive can hold the meshes of new armours later (ADR-0041).
- Whether the game loads the archive with the plugin has not been tried in the game yet; the first test is Put in game, then look at the item.
- The archive has to be written whole, so a big mod rewrites it every time; and a mesh cannot be looked at as a file in `Data` any more.
- Archives are not compressed, so a mod with many meshes is larger than a compressed one.
