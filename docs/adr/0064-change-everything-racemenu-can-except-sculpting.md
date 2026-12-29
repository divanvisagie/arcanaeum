# 0064. Change everything RaceMenu can, except sculpting

Date: 2026-12-29

## Status

Accepted. The user asked for all the controls RaceMenu has, without mesh sculpting, in an arrangement that makes sense, for a skin tone that
really changes, and for a search in every dropdown.

## Context

The look editor (ADR-0060) had the game's own sliders, the parts and the skin tone. Many characters also keep their skin tone as a layer of
make-up over the whole face, at full strength, so a new tone changed the body and not the face.

## Decision

- **RaceMenu's own files say what there is.** skyplug-core's `racemenu` reads `facegenmorphs/<plugin>/races.ini`, `morphs.ini` and the slider
  files, with their names from the translations. A slider mod's sliders show without anything about it in the code.
- **Make-up comes from the race's record**: the layers, their kinds and the colours the game offers. A layer of the kind "skin tone" always takes
  the skin tone, in the picture and in the saved look.
- **Groups by part of the body**, closed but for Body and Hair, each with the number of its controls in use, and a search box over them all.
  Every slider has a × that puts it back.
- **Sizes of body parts** (RaceMenu's node scales) are drawn on a scaled skeleton. Edits to models are kept in the shape for the plain one, so
  such a scene is only drawn in the Character tab with no tool chosen, and no edit is saved from it. The control socket refuses with the reason.
- **One dropdown** (`src/dropdown.rs`) for the whole app: a search box over the list, Enter for the first found. The two pickers of the group
  window with tabs of their own (effects, ingredients) keep theirs, which search already.

## Consequences

- The look file has six more keys: `complexion`, `height`, `hair_own_colour`, `racemenu_sliders`, `scales`, `tints`. A file without them leaves
  those as the plugin has them.
- Whatever puts a look in the game has to know them: the face file needs the sliders, make-up and complexion made into it, the record the
  height, complexion and make-up, and the sizes need a script, as body paint does.
- RaceMenu's sculpting is neither drawn nor changed.
