# 0044. Put the edits in the game as a mod you can untick

Date: 2026-11-21

## Status

Accepted. The loose meshes are replaced by an archive in [ADR-0050](0050-put-the-edited-meshes-in-an-archive.md); the plugin and the rest stand. Built; it replaces ADR-0043's way of overwriting the game's mesh files; the conversion of an edit into a mesh file (ADR-0043) is unchanged.

## Context

ADR-0043 wrote the edited meshes over the originals, with backups, and left the safety to a snapshot of the game. The user asked for the other kind of safety: a mod, switched on and off by a checkbox in the Load Order, like every other plugin.

An archive (BSA) cannot be that switch by itself. The game loads a BSA only while its plugin is on, but a loose file in `Data` beats the same path inside any archive, and many items are installed loose (the Casual Pirate Belt is): an edited copy in a BSA at the same path would silently lose to the original.

## Decision

The edits become a **mod** that adds files and overrides records, and changes nothing the game already has:

- The edited meshes are written as new files under `Data/meshes/Arcanaeum/…` (the original path with that folder in front; `_0` siblings too, ADR-0042). They are never used unless a record points at them, so they can stay when the plugin is off.
- A plugin, **`Arcanaeum Edits.esp`** (light), overrides each armour addon (`ARMA`) whose male, female or first-person model is an edited one, copying the addon's last version in the load order with the model path swapped for the new one (`ArmourCatalog::model_patch` in skyplug-core; the hair picks plugin, ADR-0012, is the same kind of patch). It is switched on last in `Plugins.txt`, so it wins.
- **Untick it in the Load Order and the game uses the originals again.** Nothing was overwritten, so there is nothing to restore. **Remove the mod** (`ctl uninstall`) deletes the plugin, switches it off and deletes the meshes it made and the folders that leaves empty.
- The addon patch refuses an addon with a subrecord it does not know instead of guessing, and renumbers the FormIDs it copies by the patch's masters. It was checked on all 1201 armour addons of the real load order (every model swapped: no refusal, 54 masters, no errors) and on a synthetic load order (masters, load order and FormIDs read back).
- Planning reads the armours of the load order **without** this plugin, so that updating the mod finds the addons as the other plugins leave them; it runs on its own thread (it reads every plugin) and the window opens when it is ready.
- The window, its button (**Put in game…**, then **Make the mod** / **Update the mod** / **Remove the mod**), and the commands (`ctl install`, `install stage=DIR` to write to a staging folder to look at first, `install confirm=true`, `ctl uninstall`) say what will be written first. Adding files to the game folder is still a game-dataset change, so the snapshot is still taken first (CLAUDE.md); but nothing existing is changed, so it is a precaution and not the only safety.

## Consequences

- Putting an edit in the game can be undone in one click without a snapshot, and tried in game without commitment.
- An item that uses an edited model but is not reached by any `ARMA` (a model typed in by hand) cannot be pointed at: the window says "no armour addon uses it".
- Every item whose addon uses an edited model changes, at both weights; the window lists the files and the number of addons.
- Verified on the real belt and the Druid Cuirass: the staged copies, drawn in place of the originals (what the plugin does), against the originals with the saved edits applied: 0 and 11 differing pixels of 640,000 from two angles, where the unedited picture differs by about 10,000. The small difference is normals: the editor recalculates them around an edit and the written file keeps the old ones.
- The mod overrides records and so depends on what the other plugins leave; if a plugin that loads after it changes the same addon, that plugin wins. The plugin is added last; keep it last.
