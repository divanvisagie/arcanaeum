# 0039. The fit can lock an axis

Date: 2026-11-21

## Status

Accepted. The user, fitting a belt, saw that scaling made it slide up the body, and wanted to lock a direction so it works within its constraints.

## Context

The rigid step of the Fit tool solves for a move along all three axes and a scale. With the scale free, the best answer for the Casual Pirate Belt moves it 3.6 units up the body: a smaller belt that sits higher touches the skin as well as a bigger one in place. That is a fit, but not the one the user wants, because where the belt sits on the body is a decision already made.

## Decision

We will add **lock X / Y / Z** (`ctl fit lock=z`, `lock=xz`, `lock=none`; game axes, Z is up) to the Fit tool:

- The rigid fit does not move along a locked axis, including the start that re-centres a ring on the body's axis.
- The refit's moves and the push-out do not move along it either: the item works within the constraint. Where only moving along the locked axis would have fixed a clip, the clip stays and shows in the report's inside count.
- The lock is part of what the measuring depends on (`WrapKey`), so changing it measures again.

## Consequences

- On the belt, Z locked: no vertical move (was +3.6), the rigid fit takes a larger scale instead (93%, was 83%), and a few points (8) are left slightly inside (least gap -0.05) because the belt cannot go up to clear them. The number is the honest cost of the constraint; the user decides whether it is worth it or touches it up with the brush.
- A locked axis is not offered for Around the body and Nearest surface, which have no rigid step.
