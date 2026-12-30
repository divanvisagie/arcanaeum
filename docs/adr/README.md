# Architecture Decision Records

This directory holds ADRs for Arcanaeum — short records of significant architecture decisions,
written at the time they're made, following Michael Nygard's format as popularized by Martin
Fowler: <https://martinfowler.com/bliki/ArchitectureDecisionRecord.html>.

## When to write one

Write an ADR when a decision is:

- Hard, or expensive, to reverse once other code depends on it.
- Not obvious from reading the code — a "why", not a "what".
- The kind of thing that'll get re-litigated later without a record ("didn't we already decide
  this?").

Small, reversible choices don't need one. Rule of thumb: if you'd want to explain the choice to a
new contributor in a paragraph beyond what the code itself shows, it's ADR-sized.

An ADR is a point-in-time record of *a decision as it was made*, including the options considered
and rejected. It does not get rewritten later — a decision that reverses or replaces an earlier one
gets its own new ADR that supersedes the old one, which stays in place with its status updated.

## Convention

- One file per decision: `NNNN-short-kebab-title.md`, numbered sequentially, zero-padded to 4
  digits. Numbers are never reused, even for a decision that gets reversed.
- Start from [`0000-template.md`](0000-template.md) — copy it, don't write from scratch.
- `Status` is one of: `Proposed`, `Accepted`, `Rejected`, `Deprecated`, or `Superseded by
  ADR-NNNN` (linked to the superseding record).
- Every new ADR gets a row in the index below.
- Keep records short — a paragraph or two per section is normal. An ADR documents a decision and
  its reasoning, not a design document.

Arcanaeum is a [Patina](https://github.com/Sector-F-Labs/patina) app. Decisions about the shared
frame, skins and components are recorded in Patina's own ADRs; record here only what this app
decides.

If you're working with Claude Code in this repo, `.claude/skills/adr/SKILL.md` automates the
mechanics of adding one.

## Index

| # | Title | Status |
|---|-------|--------|
| [0001](0001-build-on-patina.md) | Rebuild Arcanaeum's window on Patina | Accepted |
| [0002](0002-read-saves-off-the-ui-thread.md) | Read saves on a worker thread | Proposed |
| [0003](0003-copy-report-is-the-output-action.md) | Copy Report is the title bar's output action | Proposed |
| [0004](0004-relicense-as-bsd-3-clause.md) | Relicense from MIT to BSD 3-Clause | Accepted |
| [0005](0005-read-the-game-through-skyplug-core.md) | Read and write the game's files through skyplug-core | Accepted |
| [0006](0006-switch-plugins-then-apply.md) | Switch plugins in memory, write Plugins.txt on Apply | Proposed |
| [0007](0007-find-a-game-outside-steam-through-settings.md) | Find a game outside Steam through a game folder and Wine prefix set in Settings | Accepted |
| [0008](0008-a-tab-for-each-copy-of-the-game.md) | A tab for each copy of the game | Superseded by [0049](0049-views-are-the-tabs-and-installs-a-drop-down.md) |
| [0009](0009-preview-models-with-the-renderer-in-skyplug-core.md) | Preview models with the renderer in skyplug-core, on a worker of their own | Proposed |
| [0010](0010-preview-a-characters-outfit-from-the-save.md) | Preview a character's outfit by reading what the save says is worn | Proposed |
| [0011](0011-draw-either-body-and-let-a-save-choose-it.md) | Draw either body, and let a save's character choose it | Proposed |
| [0012](0012-hide-hairs-with-a-patch-plugin.md) | Choose hair by picture, and hide the rest with a generated patch plugin | Proposed |
| [0013](0013-start-the-game-through-the-installs-launch-command.md) | Start the game through the install's launch command, with an FPS counter flag (Linux) | Accepted |
| [0014](0014-show-the-shine-in-the-model-preview.md) | Show a material's shine in the model preview | Proposed |
| [0015](0015-draw-the-model-preview-on-the-gpu.md) | Draw the model preview on the GPU, the way the game shades it | Proposed |
| [0016](0016-read-skyrim-le-models-in-the-preview.md) | Read Skyrim LE models in the preview | Proposed |
| [0017](0017-an-outfit-from-a-save-is-where-the-list-starts.md) | An outfit read from a save is where the preview's list starts, not a lock | Accepted |
| [0018](0018-describe-an-item-by-what-the-game-says-about-it.md) | Describe an item by what the game says about it, and list weapons without drawing them | Accepted (weapons not drawn: superseded by ADR-0019) |
| [0019](0019-draw-a-weapon-sheathed-on-its-skeleton-node.md) | Draw a weapon sheathed on its skeleton node | Accepted |
| [0020](0020-draw-an-outfit-from-the-command-line-over-a-staging-folder.md) | Draw models and outfits from the command line, over a staging folder | Accepted |
| [0049](0049-views-are-the-tabs-and-installs-a-drop-down.md) | The views are the tabs, and the installs are a drop-down | Accepted |
| [0050](0050-put-the-edited-meshes-in-an-archive.md) | Put the edited meshes in an archive named like the plugin | Accepted |
| [0051](0051-a-group-is-one-new-armour-listing-the-pieces-addons.md) | A group is one new armour that lists its pieces' addons | Accepted (partly superseded by [0052](0052-a-package-is-a-standalone-mod-of-groups-with-its-own-meshes.md)) |
| [0052](0052-a-package-is-a-standalone-mod-of-groups-with-its-own-meshes.md) | A package is a standalone mod of groups, with its own meshes | Accepted |
| [0053](0053-a-group-is-one-merged-model.md) | A group is one merged model | Accepted |
| [0054](0054-cut-triangles-away-in-the-editor-and-write-the-model-without-them.md) | Cut triangles away in the editor, and write the model without them | Accepted |
| [0055](0055-swap-a-groups-textures-in-its-own-copy-of-the-model.md) | Swap a group's textures in its own copy of the model | Accepted |
| [0056](0056-one-character-view-with-the-head-from-the-save.md) | One character view, with the head drawn from the save | Accepted |
| [0057](0057-shape-the-face-as-the-game-does-from-its-tri-files.md) | Shape the face as the game does, from its .tri files | Accepted |
| [0058](0058-draw-face-and-body-paint-into-the-skin-texture.md) | Draw face and body paint into the skin's texture | Accepted |
| [0059](0059-edit-body-paint-in-a-character-tab-and-save-it-as-a-new-save.md) | Edit body paint in a Character tab, and save it as a new save | Accepted |
| [0060](0060-a-character-comes-from-a-source-a-save-or-a-plugin.md) | A character comes from a source, a save or a plugin | Accepted |
| [0061](0061-pick-armours-and-characters-in-a-panel-on-the-left.md) | Pick armours and characters in a panel on the left | Accepted |
| [0062](0062-work-a-characters-stats-out-as-the-game-does.md) | Work a character's stats out as the game does | Accepted |
| [0063](0063-pick-weapons-in-a-tab-of-their-own.md) | Pick weapons in a tab of their own | Accepted |
| [0064](0064-change-everything-racemenu-can-except-sculpting.md) | Change everything RaceMenu can, except sculpting | Accepted |
| [0065](0065-show-a-characters-dialogue-as-a-tree-and-play-its-lines.md) | Show a character's dialogue as a tree, and play its lines | Accepted |
| [0066](0066-list-everything-recorded-in-a-characters-voice.md) | List everything recorded in a character's voice | Accepted |
| [0067](0067-place-things-in-the-world-in-a-places-tab.md) | Place things in the world in a Places tab | Accepted |

## Decision Relationship

```mermaid
flowchart TD
    A[0001: window on Patina] --> B[0002: saves read off the UI thread]
    A --> C[0003: Copy Report as output action]
    D[0004: BSD 3-Clause licence]
    E[0005: game files through skyplug-core] --> F[0006: switch, then Apply]
    E --> G[0007: game folder and Wine prefix in Settings]
    G --> H[0008: a tab for each copy]
    A --> H
    B --> E
    C --> F
    E --> I[0009: model preview, renderer in skyplug-core]
    B --> I
    I --> J[0010: outfit from the save]
    E --> J
    I --> K[0011: either body]
    J --> K
    I --> L[0012: hair picked by picture, patch plugin]
    F --> L
```

## Revisit Triggers

- Opening a save waits noticeably behind a folder scan → [ADR-0002](0002-read-saves-off-the-ui-thread.md).
- Arcanaeum gains an action that fetches or installs mods → [ADR-0003](0003-copy-report-is-the-output-action.md).
- skyplug-core 0.1.1 is published: drop the `path` dependency → [ADR-0005](0005-read-the-game-through-skyplug-core.md).
- skyplug-core 0.2.0 is published: drop the `path` dependency → [ADR-0007](0007-find-a-game-outside-steam-through-settings.md).
- A build other than Steam's or GOG's needs supporting → [ADR-0007](0007-find-a-game-outside-steam-through-settings.md).
- Switched plugins blocking a tab switch gets in the way → [ADR-0008](0008-a-tab-for-each-copy-of-the-game.md).
- Orbiting a big scene feels slow, or a model needs the game's own shading → [ADR-0009](0009-preview-models-with-the-renderer-in-skyplug-core.md).
- The scan for the inventory finds nothing in a save, or male characters need drawing → [ADR-0010](0010-preview-a-characters-outfit-from-the-save.md).
- Argonian or Khajiit characters need drawing with their own bodies → [ADR-0011](0011-draw-either-body-and-let-a-save-choose-it.md).
- Clear drops too much at once, or a character's body should be held to the save again → [ADR-0017](0017-an-outfit-from-a-save-is-where-the-list-starts.md).
- Survival warmth needs a number → [ADR-0018](0018-describe-an-item-by-what-the-game-says-about-it.md).
- Edits should be kept somewhere else, shared, or built into a plugin, or a saved edit no longer fits its mesh → [ADR-0029](0029-edits-are-saved-as-made-and-come-back.md).
- A fit should be checked at the lightest body weight too (the _0 meshes), or which weight a character uses → [ADR-0042](0042-draw-the-lightest-body-weight-to-check-a-fit-there-too.md).
- The editor works on top of its own mod, or Reset does not go back to the game's mesh → [ADR-0048](0048-the-editor-ignores-its-own-mod.md).
- A fit tears a mesh apart along its texture seams (a dagger handle came apart) → [ADR-0047](0047-the-fit-works-on-the-mesh-with-its-seams-closed.md).
- Fitting one item over another (the fit only stops at items, or pulls to the body) → [ADR-0046](0046-fit-over-an-item.md).
- An item should be made bigger or smaller by hand, or the fit cannot grow an item over another → [ADR-0045](0045-a-scale-tool-with-handles.md).
- Putting the edits in the game as a mod (a plugin to untick, new meshes under meshes/Arcanaeum), instead of overwriting files → [ADR-0044](0044-put-the-edits-in-the-game-as-a-mod-you-can-untick.md).
- Writing the saved edits into the game, the Put in game button, restoring the originals → [ADR-0043](0043-put-saved-edits-in-the-game-as-loose-meshes.md).
- How edits reach the game, or whether to override items or make new or merged ones → [ADR-0041](0041-edits-reach-the-game-as-overrides-new-and-merged-items-later.md).
- The picture should show which way x, y and z point, or look along an axis → [ADR-0040](0040-an-axis-gizmo-in-the-corner.md).
- The fit moves an item along an axis it should stay on (a belt sliding up the body) → [ADR-0039](0039-the-fit-can-lock-an-axis.md).
- An item should be placed by hand, moved along x, y or z, like Blender's arrows → [ADR-0038](0038-a-move-tool-with-arrows.md).
- The fit pushes an item off things it should not stop at, or items should (not) collide by default → [ADR-0037](0037-only-the-body-collides-until-an-item-is-ticked.md).
- The mesh of an item needs showing differently, or the mesh view should be in the headless pictures → [ADR-0036](0036-a-mesh-view-for-the-selected-item.md).
- Items should move more or less in relation to each other when fitted, or a material (leather, cloth) should behave differently → [ADR-0035](0035-stiffness-is-how-far-a-pull-spreads.md).
- The fit follows the body's curves too much or too little, or its smoothing needs another meaning, or the options row's controls misbehave → [ADR-0032](0032-smooth-is-a-distance-and-controls-the-fits-roundness.md).
- The window freezes while something is measured or computed, a computation needs more cores, or the dev profile's optimisation changes → [ADR-0031](0031-the-fit-runs-on-its-own-thread-and-several-cores.md).
- A fit needs another step, a different way to keep the item's form, or its numbers need to show something else → [ADR-0030](0030-fit-moves-the-whole-item-then-refits-it.md).
- An item needs fitting onto the body or other items as a whole, or the wrap's colliders, offset or smoothing need to change → [ADR-0028](0028-shrink-wrap-an-item-onto-what-it-collides-with.md).
- Edits need marking, resetting, saving or applying, or an item's edit state needs showing somewhere else → [ADR-0027](0027-edited-items-are-marked-and-can-be-reset.md).
- A brush should reach, or be limited to, other items than the selected one, or clicking the picture should select → [ADR-0026](0026-a-brush-edits-only-the-selected-item.md).
- The brush needs another tool beside it, a shortcut, or the palette moves → [ADR-0024](0024-the-brush-is-a-tool-you-pick.md).
- A piece cannot be seen for what covers it, or the fit's stretch numbers look wrong → [ADR-0034](0034-a-solo-view-and-stretch-that-ignores-seams.md).
- A control command is missing, or a command should do more than the window's controls do → [ADR-0033](0033-the-control-socket-drives-the-window-like-the-user.md).
- Something outside the app needs to see or drive the running window, or the socket needs more commands → [ADR-0025](0025-a-control-socket-on-the-running-window.md).
- A weapon should be drawn in the hand, or two of a kind need telling apart → [ADR-0019](0019-draw-a-weapon-sheathed-on-its-skeleton-node.md).
- The preview shows clipping the game doesn't, or hides clipping it does, or a body is shaded wrongly → [ADR-0021](0021-draw-only-the-body-the-game-draws.md).
- Clothes need to be judged against the body, or points of a garment need adjusting by hand → [ADR-0022](0022-show-how-far-clothes-stand-from-the-body.md).
- A garment's points need moving by hand, the brush needs a mirror or selection, or the edits file's format changes → [ADR-0023](0023-move-points-of-a-garment-by-hand-with-a-brush.md).
- Parts of a garment need deleting, or the editor needs more of Blender's edit mode (vertices, merge, separate) → [ADR-0054](0054-cut-triangles-away-in-the-editor-and-write-the-model-without-them.md).
- A group's piece needs other textures, or a texture picker or preview of the swap is wanted → [ADR-0055](0055-swap-a-groups-textures-in-its-own-copy-of-the-model.md).
- A face's shape is wrong, or RaceMenu's sliders and sculpting are wanted → [ADR-0057](0057-shape-the-face-as-the-game-does-from-its-tri-files.md).
- An overlay's glow, shine or normal map needs drawing, or paint is missing, in the wrong place or too soft → [ADR-0058](0058-draw-face-and-body-paint-into-the-skin-texture.md).
- Painted saves don't show their paint in the game, or makeup, a pack that isn't listed, or panes to drag are wanted → [ADR-0059](0059-edit-body-paint-in-a-character-tab-and-save-it-as-a-new-save.md).
- A head part is hidden or coloured wrongly → [ADR-0056](0056-one-character-view-with-the-head-from-the-save.md).
- The command's pictures need more than a contact sheet of angles, or the overlay needs a second use → [ADR-0020](0020-draw-an-outfit-from-the-command-line-over-a-staging-folder.md).
- A hair texture set (`TNAM`) or tint needs drawing, or a second kind of patch is wanted → [ADR-0012](0012-hide-hairs-with-a-patch-plugin.md).
- Steam's copy or Windows needs a Play menu, or the launch command's arguments need to change → [ADR-0013](0013-start-the-game-through-the-installs-launch-command.md).
- A line is missing from a character's dialogue or is said to be another's, a condition isn't decoded, or sound is needed elsewhere → [ADR-0065](0065-show-a-characters-dialogue-as-a-tree-and-play-its-lines.md).
- Plugins need reordering, not just switching, or one backup proves too few → [ADR-0006](0006-switch-plugins-then-apply.md).
- Interiors, the navmesh or a plugin written straight from the Places tab are wanted, or its files' format changes → [ADR-0067](0067-place-things-in-the-world-in-a-places-tab.md).
