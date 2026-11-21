# 0045. A Scale tool with handles

Date: 2026-11-21

## Status

Accepted. The user, fitting items over other armour, found that everything in the fit is built to shrink an item onto the body and nothing grows it, and asked for a resize tool that grows and shrinks an item as Blender does.

## Context

The Fit tool moves and scales an item to sit a standoff from the skin and keeps it from clipping. Its pull is towards the body. Other items only push an item out where one of its points goes inside them, and a point is kept on the side of another item it started on (ADR-0037, `sides_of`): an item that begins inside a garment stays inside it. Measured on the Casual Pirate Belt: with the body on the fit takes it to 88%; with the body off and the Druid Panties and Skirt ticked as colliders it does nothing at all (scale 1.00, no move) even when the belt was first shrunk to 70% (it stays inside, on its own side); only with the body on again does it grow (123%), because the body is inside the belt. So the fit cannot be used to make an item bigger to clear another item, and there was no plain way to do it by hand.

## Decision

We will add a **Scale** tool to the palette, beside Move (`ctl tool name=scale`), that grows and shrinks the selected item about the middle of its box:

- Three handles, X red, Y green and Z blue, each a line with a square at the end (Move's have arrowheads), and a white circle at the middle for all three together. Dragging a handle out by its length doubles the item along that axis (in and past the middle shrinks it, never below 5%); dragging the middle circle up and to the right grows it, down and left shrinks it. Shift steps by 5%. A label shows the factor while dragging, and one drag is one step to undo.
- The same gizmo, drag state and preview path as the Move tool (ADR-0038): the result is a change of every point, shown live with `set_preview` and kept with `commit_preview`, so it undoes, saves with the item's edits, resets, and reaches the game in the mod (ADR-0044), where each change is taken back through the shape's transform or bones as every edit is.
- `ctl scale s=1.3` (all three) or `sx=`, `sy=`, `sz=`; `px=`, `py=`, `pz=` scale about another point. The axes are the game's (Z up).

## Consequences

- An item can be made bigger or smaller by hand, by axis or all together, then fitted, moved or touched up with the brush.
- The scale is about the box's middle, not the body's axis or an origin; to scale about another point, Move first or use `ctl scale` with a pivot.
- The Fit tool still cannot grow an item over another item. A way to say "fit over this item" (treating a ticked item like the body: the item must end outside it, and is pulled to sit close to it) is not built; it would change the Collide setting from on/off to off / stop at / fit over.
