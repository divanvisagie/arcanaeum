# 0048. The editor ignores its own mod

Date: 2026-11-21

## Status

Accepted. The user, with the mod in the game (ADR-0044), saw the editor working on top of its own result and asked that it ignore the plugin and work from the raw game.

## Context

`Arcanaeum Edits.esp` points the armour addons at the edited meshes. The editor built its list of armours from the game's enabled plugins, the mod's included, so with the mod on it loaded the edited copies (`meshes/arcanaeum/…`): every new edit sat on the last one and was saved against the copy's path, Reset went back to the copy and not to the game, and "Update the mod" could not use such an edit, since no original addon names the copy. On the user's install this had already happened once (a 67-point touch-up of the Casual Pirate Belt was saved against the belt's copy).

## Decision

**The editor reads the armours of the load order without `Arcanaeum Edits.esp`** (`gameapply::armour_catalog`, used by the armour picker, by "what a save's character wears" and by planning the mod). Items are the game's own models, edits are always against those, **Reset edits goes back to the game as it was** and the saved edits are a complete description of the difference. The mod is only ever made from them. Switching the plugin on or off in the Load Order changes the game, not what the editor shows.

Updating the mod now also takes away the meshes of the last version that this one does not have (an edit was reset), so a mesh cannot be left behind that "Remove the mod" would not know about. If every edit is reset, Update is not offered and **Remove the mod** is the way to clear it.

The one edit saved against a copy was folded into its original's edit: both are changes of what is drawn, the copy already contains the first, so the total against the game's mesh is their sum per vertex (the belt: the fit and the 67-point touch-up, 3684 points). The old file was kept as `*.folded`.

## Consequences

- Putting edits in the game has one direction: raw game → edits → mod. There is nothing to reload or untangle after "Put in game".
- What the editor shows is not what the game now shows for those items (the game uses the mod). To see the game's version, look in the game, or hide the editor's item and add the mod's file by path.
- The Load Order lists the plugin like any other: unticking it there is the off switch; the editor does not mind.
