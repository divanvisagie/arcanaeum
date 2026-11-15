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
| [0008](0008-a-tab-for-each-copy-of-the-game.md) | A tab for each copy of the game | Accepted |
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
- A weapon should be drawn in the hand, or two of a kind need telling apart → [ADR-0019](0019-draw-a-weapon-sheathed-on-its-skeleton-node.md).
- A hair texture set (`TNAM`) or tint needs drawing, or a second kind of patch is wanted → [ADR-0012](0012-hide-hairs-with-a-patch-plugin.md).
- Steam's copy or Windows needs a Play menu, or the launch command's arguments need to change → [ADR-0013](0013-start-the-game-through-the-installs-launch-command.md).
- Plugins need reordering, not just switching, or one backup proves too few → [ADR-0006](0006-switch-plugins-then-apply.md).
