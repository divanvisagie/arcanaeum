# 0034. A solo view, and stretch that ignores seams

Date: 2026-11-21

## Status

Accepted. Both came from fitting a belt in the running window with the control socket (ADR-0033).

## Context

- The belt being fitted was mostly hidden by the pieces worn over and beside it, so its fit could not be judged by eye. Hiding those pieces (the visibility switch) is not the same as not showing them: a hidden item is not a collider and does not cover the body parts it covers in the game, so hiding the Druid Cuirass made the fit use the plain body instead of the body bundled in the cuirass, and the clearance overlay and the fit disagreed.
- The stretch figures of the fit (ADR-0030) were in the hundreds and thousands of percent. The meshes have seam and doubled points: edges a hundred-thousandth of a unit long, where any difference in how the two ends move is an enormous percentage of almost nothing. The numbers meant nothing, and the stretch limit (`limit_strain`) was holding such points back, which can leave a dent or a tear.

## Decision

- **Solo** (a switch beside Clearance; `ctl view solo=true`): draw only the selected item's garment meshes and every skin shape, and leave the other garments out of the picture only. They are still there for the fit, the collisions and the clearance, so what is shown is what is measured. The GPU draw takes the groups to show (`Paint::solo`).
- Edges shorter than `shrink::MIN_EDGE` (0.05 game units) are ignored when measuring stretch and when limiting it.

## Consequences

- A piece worn under others can be looked at from any angle without changing what it is fitted to.
- The stretch numbers are about edges the eye can see. A push-out that moves one point a long way next to a very short edge can still show a large figure; that is real.
- Solo draws the skin shapes bundled in other items, so what shows under the selected item is the body the game draws there.
