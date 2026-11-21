# 0024. The brush is a tool you pick, not a switch

Date: 2026-11-21

## Status

Accepted. The user said a brush should be a tool, "an actual tool", not a toggle button.

## Context

ADR-0023 added the brush as a **Brush** checkbox among the preview's view switches (Body, Pose, Clearance). Ticking it
opened a second row with Push, Pull and Smooth, the radius, the strength, Keep clear, Undo, Redo and Save edits, and
changed what the left mouse button did. That puts a way of working beside settings that only change what is drawn, and
the choice of what the left button does is hidden in a checkbox.

## Decision

We will make the left button's job a tool, picked from a palette:

- A small **tool palette** floats over the left edge of the picture: **Orbit**, **Push**, **Pull**, **Smooth**. Exactly one
  is active. Orbit is the default and turns the camera with the left button; a brush tool paints with it.
- The same view controls work with every tool: the **right** button turns the view, the **middle** button pans it (new: the picture
  follows the pointer, and the camera's pan is a sideways and upward shift of the view's centre in game units, kept in the preview
  and passed to the GPU view and to picking, so a brush still lands where the pointer is), the wheel zooms. Reset and a double click
  on the picture clear the pan with the turn and zoom. The middle button does nothing else, so a brush loses nothing.
- Picking a brush also turns on the Clearance overlay it works against (as the checkbox did).
- The **Brush** checkbox goes. The row under the view switches stays while a brush tool is active, headed by the tool's
  name, with the radius, strength, Keep clear, Undo, Redo and Save edits.
- The behaviour of the strokes, the footprint and the saved edits (ADR-0023) is unchanged.

## Consequences

- The tool in use is visible on the picture, where the pointer is, and the view switches only switch views.
- More tools (a mirror, a vertex selection, a "stay clear of this garment" brush) are another entry in the palette, not
  another checkbox.
- The palette covers a corner of the picture; it is small and sits over the empty left edge.
- No keyboard shortcut yet for choosing a tool (Ctrl+Z and Ctrl+Shift+Z still undo and redo).
- Amends [ADR-0023](0023-move-points-of-a-garment-by-hand-with-a-brush.md): its "with the brush on" wording means "with a brush tool".
