# 0027. Edited items are marked in the list and can be reset

Date: 2026-11-21

## Status

Accepted. The user asked for it: edits should be undoable back to normal, live, with "a little reset button" on the item as in an image editor.

## Context

The brush (ADR-0023, ADR-0026) had Undo and Redo, one step per stroke, and nothing to say which items had been touched or to put one back in a single action. Undoing a long session stroke by stroke is slow, and a list of items gives no sign of which ones are edited.

## Decision

We will show edits on the item and let them be reset there:

- An item with moved points shows a **●** and, if it is the first row of the item, a small **Reset** button in the Items list. The tooltips give the number of points moved from where the model was loaded.
- **Reset** puts every point of that item back as loaded. The Items header has **Reset edits** beside Clear, for every edited item.
- A reset is one step in the same undo history (`Sculpt::reset`): Undo brings the edits back, Redo resets again. The saved original is the loaded positions the brush already keeps, so a reset is exact.
- The control socket's `state` reports `edited` (points moved) for each item.

## Consequences

- It is visible at a glance which items have been changed, and one click undoes all the changes to one.
- Reset does not touch a saved edits file or anything applied to the game; it only puts the picture back. Removing saved or applied edits is a separate action, to come with the plugin that applies them.
- Edits are measured against the models as loaded, so reloading the models (a changed list, the sex switch) drops unsaved edits as before (ADR-0023), and the marks go with them.
- Items that share a path (the same ring twice) are reset together, as they are selected together (ADR-0026). Only the first row of such an item has the button.
