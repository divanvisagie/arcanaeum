# 0032. Smooth is a distance, and it decides how much the fit follows the body's curves

Date: 2026-11-21

## Status

Accepted. The user, fitting a belt onto a character whose back arches inward, expected that a larger **smooth** would make the belt follow the arch less. It did not: the belt stayed dented at the back however high smooth went.

## Context

The fit (ADR-0030) had two separate settings that were both counts of local smoothing passes: **smooth** (a number of passes of averaging each point's movement with its immediate neighbours) and **relief** (the passes that smooth the gap to the body to find the standoff). A broad feature of the body, such as the arch at the small of the back, is many units wide; a handful of passes, each spreading over one edge length, barely touched it, and the belt's edges are short (fractions of a unit), so the same number of passes meant very different distances on different items. The belt followed the arch because the refit took away the standoff, and the arch counted as standoff: the gap there was larger, and was pulled in.

## Decision

We will make **smooth** a distance in game units and let it set both smoothings:

- `smooth` (default 4 units, 0 to 60) is how far the item keeps its own shape. It is turned into a number of passes for each mesh from the mean length of its edges (`shrink::iterations_for`: about 4 sigma^2 / edge^2), so it means the same distance on any mesh.
- It smooths **the gap to the body** (`shrink::refit_from_field`): the standoff that is taken away is the gap spread over that distance, so a dent in the body narrower than that is not followed, and what is left of the gap (the item's own roundness, its ridges and layers) stays. And it smooths **each point's movement** over the same distance.
- 0 makes every point follow the body exactly (the item is pressed onto it); a large value moves the item nearly as one piece. The separate **relief** setting is gone: it was the same idea on its own scale.
- The searches for the gap (`shrink::gap_field`) are done when the item is measured, so changing smooth only repeats the cheap smoothing, on the fit thread (ADR-0031), and the picture follows it.
- The Fit options are laid out in three fixed rows, every control with an id of its own (`push_id`), and the spinner that shows the fit thread working is the last thing in its row. With ids numbered by position, the spinner appearing and disappearing changed the id of every control after it under the pointer, which made the number fields misbehave when hovered or dragged.

## Consequences

- A belt on an arched back stays round at a high smooth, and follows the arch at a low one; a test with a 2-unit dent in a tube shows the belt at the dent ending at radius 8.38, 9.34, 9.83, 10.34 and 10.87 for smooth 0, 2, 4, 8 and 16 (a round belt is 11, the dent's floor 8).
- A very high smooth on a dense mesh needs many passes (capped at 3000); on a mesh of fine edges (fur layers) that costs milliseconds on the fit thread, not in the window.
- Smoothing is by mesh edges, so on a mesh whose triangles are very uneven the distance is approximate.
- Amends [ADR-0030](0030-fit-moves-the-whole-item-then-refits-it.md) (relief is replaced by smooth; the refit's smoothing is a distance).
