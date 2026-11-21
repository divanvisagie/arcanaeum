# 0035. Stiffness is how far a pull spreads

Date: 2026-11-21

## Status

Accepted. The user, fitting a belt, wanted a control for how much the points of an item move in relation to each other, "material flexibility": that points close together can't move much relative to each other, with a drop-off as they get further apart, so that leather and cloth behave differently; and that, like a fabric simulation, this is rigidity. Numbers, not presets.

## Context

The fit's smoothing (ADR-0032) blurred how far each point moved. That is not the same as keeping points where they are relative to each other, and it could not make a belt hold its own round shape over a dent in the body without also blurring everything else.

## Decision

We will add **stiffness** to the Fit method, in game units (`stiffness N units`, default 8, 0 to 100):

- Where each point would go on its own (to the offset from the skin, at the refit slider's share) is a target. The new positions are the ones that meet the targets while keeping each point's place relative to its neighbours: Laplacian ("as rigid as possible") deformation, the still picture of a cloth with a bending stiffness (`shrink::deform_stiff`; the equations are in the comment above it). It is a sparse linear system, solved by preconditioned conjugate gradients on three axes in parallel.
- The setting is the **decay length**: how far a pull on one point is felt by the others. In a beam on an elastic bed that is (bending stiffness / bed stiffness)^(1/4), and the pull dies away roughly exponentially over it; on a mesh with edges `e` long the weight on the shape term is 4 (length / e)^4 (`lambda_for_length`), so the number means the same on a fine mesh as on a coarse one. 0: every point goes to its own target (a cloth that follows every dent). A few units: a thin fabric. About ten: leather. Large: the item moves as one piece.
- Because the length goes with the fourth root of the bending stiffness, a material a hundred times stiffer only spreads a pull about three times as far, so there are no presets: the numbers are close together and the right one is found by eye. (A search for measured bending rigidities found cotton knits at roughly 2e-7 to 5e-6 N·m per unit width and nothing for leather.)
- Only the points that touch the body pull (a point's weight falls from 1 at the skin to a half at one unit away, `INNER_REACH`); the outer layers of a thick item follow. Without that a stiff, thick belt is pushed into the body by the layers that cannot also touch it.
- The earlier smoothing (strength and radius) stays for the "Around the body" and "Nearest surface" methods; the Fit method uses stiffness, the stretch limit and the push-out.
- The report's "bent" figures are in game units: how far each point ended up from where moving and scaling the whole item put it (mean, 95th percentile, largest); the item's overall size change is shown apart as "size". A uniform scale option (on by default) keeps the item's proportions.

## Consequences

- The belt over a dent in the back follows it less as the number grows (a test with a 2-unit dent: radius at the dent 8.38, 8.76, 9.39, 9.94 and 10.63 for 0, 1.5, 4, 8 and 16 units; a round belt is 11).
- A pull can overshoot slightly past its target before it settles, as a stiff beam does (a free point near a pulled group moves 0, 0.35, 2.0, 1.1 and 1.0 units for 0, 1, 3, 8 and 25).
- Parts that clip the body and cannot be fixed by moving or stretching (a strap lying across the thigh) are moved by the push-out, not by stiffness; on the belt most of the bending the report shows comes from there.
- The solve is one conjugate-gradient run per axis and runs on the fit thread (ADR-0031); on very fine meshes it is capped and may stop short, leaving a slightly less exact answer.
- A stiffness that is stretch only or bend only (as cloth simulations separate them) is not offered; the stretch limit is the separate control for stretch.
- Amends [ADR-0030](0030-fit-moves-the-whole-item-then-refits-it.md) and [ADR-0032](0032-smooth-is-a-distance-and-controls-the-fits-roundness.md).
