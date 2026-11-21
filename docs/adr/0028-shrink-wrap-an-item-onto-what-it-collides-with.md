# 0028. Shrink wrap an item onto the body and the other items

Date: 2026-11-21

## Status

Accepted. The tool is called **Fit** now, and its default method is the one in [ADR-0030](0030-fit-moves-the-whole-item-then-refits-it.md); what is described here is its "Around the body" and "Nearest surface" methods. The user asked for it after seeing a belt standing far from the body: a brush is a primitive way to close a gap of that size, and what is wanted is "a resize with collision detection", with the other items able to be left out.

## Context

The brush (ADR-0023, ADR-0026) moves points a little at a time, where the pointer is. Fitting a garment onto a body, or onto the pieces under it, is a whole-item job: every point has to go from where it is to near the surface it should sit on. By hand that is hundreds of strokes, and the result is uneven.

Considered: moving points towards a centre line through the body and stopping where they meet something (it needs a centre; it fits belts and torso pieces and fails for legs); and a nearest-surface projection, as 3D tools do (a shrinkwrap), which finds its own direction anywhere on the body but sends a point that is deep inside the body to the wrong side of it, so a belt that sits too far back is wrapped badly. Both are offered: the first is the default, the second is for limbs. A first version had only the nearest-surface projection, with an Only inward option; the user showed it could not wrap a belt that sat too far back, so it was replaced.

## Decision

We will add a **Wrap** tool beside Orbit and the brushes (`src/shrink.rs`). Its first job is that **nothing ends up inside the character**, from any starting place: an item that sits too far back (inside the body at the front, away from it at the back) is wrapped as well as one that is well placed. Only then does it shrink.

- It works on the selected item (ADR-0026). Each of its points is taken to an **offset** from the colliders (default 0.15 game units, the install's rule for loose cloth).
- **Around the body** (the default): from the body's axis at the point's height (the middle of the skin's cross-section there), a line through the point is followed outwards; the first thing it crosses is the skin, and the point goes to the offset beyond it. It does not depend on where the point started. Another garment that the point is outside of on that line stays outside it (the outermost one at or below the point). This suits belts, skirts, coats and torso pieces.
- **Nearest surface**: each point goes to the offset from the nearest surface of the colliders (the body, from either side; another garment, on the side the point is on). This suits pieces on a limb, where there is no single axis.
- The colliders are the **body** (the skin the game draws, ADR-0021; a checkbox) and every other shown item. Each item in the list has a **Collide** checkbox, off by default since ADR-0037: ticking it puts the item into the collision world. A hidden item, and the body parts a worn item covers, never collide.
- Each point's movement is **smoothed** over its neighbours, a number of times (default 6), so the item keeps its folds and layers. High smoothing moves it nearly as one piece.
- A slider sets the **amount**, 0 to 100%, from where the item is now to the wrapped position. It starts at 0, so choosing the tool changes nothing. The result is shown live. **In the around mode, at any amount, a point that would still be inside is put back outside** (`shrink::clear`): the amount only chooses how far it shrinks, not whether it collides. There is no "only inward": a wrap that only moved inward would leave the front of a misplaced belt in the body.
- Nothing is kept until **Apply**, which makes it one step in the undo history (ADR-0027); **Cancel**, a change of tool or of selected item drops it. The distances come from `Body::search` and `Body::ray_hits`, queries in the clearance grid (ADR-0022).

## Consequences

- A belt, a skirt or a coat can be taken onto the body in a moment, and onto, say, a pair of pants under it, without painting. The brush stays for the details.
- Every point goes to the body's skin, so an item with a wide gap, such as a flared skirt hem, will gather onto the body at 100%: the amount and the smoothing are how far it goes.
- The around mode uses one axis per height for the whole body, so it is wrong for a piece on a single leg or arm (use Nearest surface), and the first crossing from the axis is the skin of the torso, not an arm held out to the side.
- Measuring the colliders happens on the window's thread when the tool, the selection, a Collide box, the offset or a hidden item changes (not while only the amount or the smoothing moves): on a very large outfit it may pause a moment. A worker thread is the next step if it does.
- The wrap treats the bind pose and one weight, as the rest of the preview does (ADR-0021); the other weight is handled by the script that applies saved edits.
- A wrap is kept as moved points, so it is saved, reset and shown as edits like a brush's (ADR-0027).
