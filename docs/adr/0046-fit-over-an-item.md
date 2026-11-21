# 0046. Fit over an item

Date: 2026-11-21

## Status

Accepted. The user wants to fix the Druid Panties being covered by the EC Leather Pants: the panties should sit over the pants. ADR-0045 found that the Fit tool cannot do it.

## Context

The Fit tool treats the body as the surface to sit on (it pulls an item to a standoff from it, and pushes it out where it goes inside), and every other item only as something to stop at (ADR-0037): a point is kept on the side of it where it started, so an item that begins under another stays under it. Scaling an item up by hand and then fitting does not help either: the fit pulls it straight back to the body (measured: 130% by hand, then the fit took it a further ×0.66).

## Decision

We will add **Over** beside **Collide** on each item in the list while the Fit tool is open (`ctl over item=… on=true`). An item ticked Over is **treated like the body**: its meshes join the surface the fit sits on, so the selected item is pulled to a standoff from it, ends outside it, and is pushed out of it where it started inside, which is exactly what stopping at it does not do. Over and Collide are exclusive (ticking one clears the other). Untick **Body** to fit over only the ticked items; with the body on as well, the nearest of the body and the ticked items is the surface at each point. The ticks are not saved with an item's edits; they are the fit's settings for the session, like Collide.

## Consequences

- On Votuz, with the Druid Panties selected, EC Leather Pants ticked Over and the body off: 1374 points of the panties were inside the pants; after the fit none are (least gap 0.13 for a 0.15 standoff), the item grew about 3% and bent by 0.57 units on average (at most 3.6). The panties' leaf accents and straps, mostly hidden before, show over both thighs.
- The surface is whatever the ticked item's mesh is: a thin single-sided cloth works because its normals point outward; an item with inverted normals would be treated as inside out.
- Scale and Move still do what they did and layer with this: they place the item first, then the fit settles it onto the surface.
- A ticked item that is also hidden is not a surface (hidden items never take part, ADR-0028).
