# 0065. Show a character's dialogue as a tree, and play its lines

Date: 2026-12-29

## Status

Accepted. The user asked for a Dialogue option for a chosen NPC that shows all the options there are as a tree, like the node editors in
their other apps, and for a small play button on each line to hear it.

## Context

No plugin lists what a character says. Every response (`INFO`) carries conditions, and whoever passes them can say it. So "Maerin's
dialogue" is something to work out, and it has a sharp part (lines whose conditions name her) and a wide one: over 5,000 lines need only a
faction or a quest's part that she could be given in play.

Gainwire paints its own node editor (its ADR-0004). It shares no crate, and most of it is for wiring and moving nodes.

The game's recordings are xWMA inside `.fuz` files. symphonia, which rodio decodes with, has no WMA.

## Decision

- **skyplug-core works the dialogue out** (`dialogue`), says conditions in words (`conditions`) and finds the recordings (`voice`). The
  condition functions' names and parameters are xEdit's.
- **Four kinds of line**, each with a tick box and a count: written for them, for their kind (voice, faction, race, class), for anyone, and only
  if they get a role. Only the first is on, or the second too for somebody nothing is written for.
- **What isn't decoded is said to be**, in the condition's own text and colour. We don't guess.
- **The canvas is Gainwire's look, painted here** (`src/dialogue.rs`): its grid, headers, ports and wires, without editing. It adds zoom.
- **A topic is drawn once**, after the line that gets there in the fewest steps. Any other way to it ends in a small node that takes you there,
  so loops and shared menus end. Lines without a prompt have sections of their own, by kind, away from the tree.
- **It is read on a thread of its own**, the whole load order's at once, and kept for the next character until the preview is reloaded
  or **Refresh**, over the tree, is pressed. That reads only the dialogue again, and keeps the place, the ticks and the chosen line, to look at
  a mod while it is being made (2026-12-30).
- **rodio plays, as in UnAmp**, and the `ffmpeg` program unpacks xWMA, as in the voice picker and skyvoice. A decoder of our own for one old
  format, or linking FFmpeg's libraries, is more than a play button is worth. The whole file is decoded first: the times inside xWMA drift.
- **A line with no recording keeps its button**, disabled, and says so. If only the number of a file fits, and not its name, it plays but the
  panel says the game may not play it.

## Consequences

- Without `ffmpeg`, wave files play and the game's own don't, with a message that says why. Nothing else needs it.
- Building on Linux needs ALSA's headers (`libasound2-dev`).
- What a script does (which line it starts, what a line's script changes) isn't in the records, so those lines are under "Said by a script" and
  "Nothing here leads to these".
- Conditions are told, not judged against a save: the tree shows what can be said, not what will be now.
- `ARCANAEUM_SOUND=off` plays into nothing, for tests and for a second copy.
