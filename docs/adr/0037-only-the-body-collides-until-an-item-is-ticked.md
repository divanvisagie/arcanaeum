# 0037. Only the body collides until an item is ticked

Date: 2026-11-21

## Status

Accepted. Fitting a belt, the user saw a notch pressed into the middle of its back that the rest of the belt did not have, and asked for the root cause; then suggested collision off by default, and pointed out that if the belt was being pushed by things it does not touch, the collision itself was suspect.

## Context

Turning collision on for one item at a time showed where the notch came from. With the body alone the worst bend was 1.4 units and nothing was inside. Each other item then added: the cape 21.8 units (it hangs behind the back, nowhere near the belt), the Northgirl leg straps 10.1, the EC leather pants 3.4, the druid top 2.0, then the skirt and panties (the belt really overlaps those). Two things were wrong:

- A point's side of another item was taken once, from the nearest triangle where the point started, and then kept. After the fit moved the belt, the nearest triangle could belong to another item, or another part of the same one, so the stored side was noise. The push-out then saw a point "on the wrong side" by the distance to something far off and moved it through the item, by twice that distance.
- Items in a game outfit are often meant to overlap (a belt over a top, under a cape), so stopping the fit at all of them by default asks the impossible.

## Decision

- **Collision is opt-in.** The body always collides. A garment collides only when its **Collide** box is ticked (`ctl collide item=… on=true`); it is off for every item when a character loads. The state's `not_colliding` list becomes `colliding`.
- **A point is kept on its side of an item only against a small penetration** (`shrink::CONTACT`, 2 units). A point further through than that is treated as taken across on purpose and left alone, by the push-out and by the rigid fit alike. The side is still remembered from the start (forgetting it let a point through the item entirely: tested).

## Consequences

- The belt on Votuz fits with nothing inside the body, the least gap exactly the offset, and the worst bend 1.4 units: no notch. Ticking everything still deforms it (worst 2.8) because the skirt, panties and pants overlap it by design; the user chooses.
- A real collision against an item the point starts touching still works as before (the fit tests with the pants pass).
- The distant-item error is gone (cape 21.8 → 0, straps 10.1 → 0); a nearby item that clips can still push a point up to a couple of units.
- Amends [ADR-0028](0028-shrink-wrap-an-item-onto-what-it-collides-with.md).
