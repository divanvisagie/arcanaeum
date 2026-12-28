# 0059. Edit body paint in a Character tab, and save it as a new save

Date: 2026-12-28

## Status

Accepted. The user asked for body paint to be editable, for the panel beside the picture to have tabs from the latest Patina, for a switch
that takes the clothes off, and chose a new save over changing the one that is open.

## Context

ADR-0058 draws RaceMenu's body paint. It is kept in the `.skse` file beside the save, so changing it means writing that file, which nothing
here did before. RaceMenu always gives the player paint layers (`OverlayInterface::OnAttach` and `HasOverlays` in its source), so a
character with none needs nothing more than the entries. The paint packs have no list of their designs: each has a script that calls
`AddBodyPaint("name", "texture")` and the like when the race menu opens.

## Decision

- **The panel beside the picture has two pane tabs** (Patina's `pane_tabs`; Patina goes from 0.1.19 to 0.1.31). **Items** is the panel as
  it was. **Character** has the Head and Paint switches, Face and Hair…, which were in the toolbar, a Clothes switch, and the body paint.
  The panel stays where it is: Patina's pane area, with panes to split and drag, was left out until there is more to arrange. It is drawn
  with an empty list too, so Hair… can always be reached.
- **Clothes off hides every item at once** and shows the body, putting it on if it was off. Each item's own switch is kept.
- **Save as New Save writes a copy**: the `.ess` with only its number and date changed, and the `.skse` with the paint. It is numbered after
  the character's last numbered save, as the game does. It never writes over a file. The alternative was to change the `.skse` in place
  with a backup, which spares a save but risks one that matters.
- **Only the player's layers of that sex are made again.** Every other byte of the `.skse` is copied: other mods' parts, other characters,
  and what a layer has besides its texture, colour and strength (a glow). The result is read back before it is written.
- **A new layer has the colour that changes nothing** (128, 128, 128), written out, so the game has no colour of its own to put there.
- **The designs are read out of the packs' compiled scripts**, and how many layers there are from `skee64.ini`. A design whose texture isn't
  installed is left out, and how many there are is said.
- **The game's own makeup and warpaint aren't edited.** They are inside the `.ess`.
- **A change draws in about 0.13 s** where it took 1.2 s: read paint and painted skins are kept, the blending and the clearance use every
  core, and textures the GPU has aren't sent again. While one load runs, later changes wait and are drawn together.
- skyplug-core has the reading and writing (`paint::with_overlays`, `paint::save_painted_copy`, `saves::write_copy`, `paintpacks`).

## Consequences

- Checked on a copy of a real save: the records are laid out as RaceMenu lays out its own, and all but them is the same. **Not yet loaded in
  the game.**
- A save made without RaceMenu has nowhere to put the paint and is refused, with what to do.
- The new save is the newest, so the game's Continue loads it.
- Paint not saved is lost when another character is opened or the app closed.
- Argonians and Khajiit aren't drawn with their own skin (ADR-0010), so theirs can't be edited.
- A pack that puts its designs' names together in its script, rather than writing them in the call, isn't listed.
