# 0038. A Move tool with arrows

Date: 2026-11-21

## Status

Accepted. The user asked for the control Blender has, arrows for moving along x, y and z, to place an item by hand.

## Context

The brush moves points of an item and the Fit tool moves and scales it onto the body, but there was no way to place a whole item by hand: nudge a belt up a little, slide a strap back.

## Decision

We will add a **Move** tool to the palette (beside Fit; `ctl tool name=move`):

- Three arrows, X red, Y green, Z blue, are drawn over the selected item, from the middle of the box round its shown garment meshes. Their length on screen is fixed (90 points); each points along its game axis as the camera sees it. An axis that points almost at the camera has no arrow to grab (as in Blender, turn the view).
- Pressing the left button on an arrow drags the item along that axis, by the pointer's movement along the arrow's direction on screen over the points per game unit (the view is orthographic, so this is exact). Pressing anywhere else still turns the view. Holding Shift steps by half a unit. The drag is a live preview and releasing keeps it as one step to undo (`Sculpt::set_preview` / `commit_preview`), so it saves, shows as edited, can be reset and undone like any brush edit (ADR-0027, ADR-0029).
- `ctl move dx= dy= dz=` does the same drag in one step, so the tool can be tried without a pointer.
- Only the selected item moves, and only its shown meshes. Nothing is moved while it is hidden or nothing is selected, and the picture says so.

## Consequences

- The edit is a translation of every point, so a belt placed this way and then fitted keeps both. It is saved in vertex positions like the brush's, which is what Save/Apply to the game will write.
- Rotation and scale arrows (the rest of Blender's gizmo) are not here; the Fit tool scales.
- Axes are the game's (x, y, z with z up), not the item's own; an item that was rotated by the game's skeleton moves along the world's axes.
