# 0026. A brush edits only the selected item

Date: 2026-11-21

## Status

Accepted. The user asked for it: the list already has a selection, so a click on an item should decide what is being edited.

## Context

ADR-0023's brush picked whatever visible garment was under the pointer, and moved points of that garment. Fitting one garment
to another (the EC pants under the druid panties' straps) is exactly the case where that fails: the item that needs work is the
one underneath, so the pointer lands on the item on top, and the surface that hides the pants is the thing in the way.

## Decision

We will edit only the item selected in the Items list:

- With a brush tool active, the pick ray considers only the meshes of the selected item (`Scene::pick_only`, by group) and looks
  through everything else: the other garments and the body. The footprint, the dots, the ring and the strokes then act on that
  item alone. Keep clear (ADR-0023) still measures against the body.
- With nothing selected, or the selected item hidden, a brush does nothing: the picture says "Select an item in the list to edit it" (or
  that the item is hidden), and the settings row says "select an item in the list" in place of the item's name.
- The settings row names what is being edited ("Push tool on leatherpants_1.nif"). The control socket's `state` reports the selection.
- Selecting is as before: click an item in the list. Orbit does not care about the selection.

## Consequences

- A garment under another one, or inside a coat, can be reached and edited without hiding what covers it.
- It is no longer possible to paint "whatever is there": to change two items, select each in turn. An edit file still names the
  model of each moved mesh, so the saved format is unchanged.
- Selected items that share a path (the same ring twice in the list) are edited together: the selection is by path.
- Clicking a garment in the picture does not select it yet; only the list does.
- Amends [ADR-0023](0023-move-points-of-a-garment-by-hand-with-a-brush.md): the brush no longer picks the first visible garment.
