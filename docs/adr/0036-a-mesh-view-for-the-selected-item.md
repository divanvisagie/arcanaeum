# 0036. A mesh view for the selected item

Date: 2026-11-21

## Status

Accepted. The user asked for a mesh mode "for the selected item but not for the rest" to see what a fit does to an item.

## Context

Judging a fit by shaded surfaces hides how the mesh itself moves: how triangles are stretched, squashed or folded, and how coarse or dense an item is (the Casual Pirate Belt has a dense upper band and a lower strap of a few large triangles, which explains why the two fit so differently).

## Decision

We will add a **Mesh** switch (beside Solo; `ctl view wire=true`) that draws the edges of the selected item's triangles over it, in one colour, and only that item's: the rest, and the body, stay solid.

- Each garment mesh gets, when it is uploaded, a list of its edges (each once). A line pipeline in the same pass draws them with the mesh's own vertex buffer, so they follow the item when it is edited, fitted or reset with no extra work.
- The lines are pulled a little towards the camera in the vertex shader (`vs_wire`), so they do not fight the surface they lie on, and they are depth-tested, so an edge behind something is hidden, as it should be.
- Skin shapes are not drawn as a mesh, and neither are hidden items. With nothing selected there is nothing to draw.
- It combines with Solo (the item alone, as a mesh) and with the clearance tint.

## Consequences

- How a fit moved the mesh can be seen directly.
- The lines are one pixel wide (the target is multisampled); on a very dense mesh seen from far they merge into a solid colour, so zoom in (`ctl focus` does).
- Drawn on the GPU in the window only; `arcanaeum shot` (the headless pictures) does not have it.
