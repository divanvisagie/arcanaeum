# 0022. Show how far clothes stand from the body, as an overlay

Date: 2026-11-15

## Status

Accepted. Fitting a garment to a body was being judged from screenshots and from numbers that did not agree: a render
hid clipping (ADR-0021) and a script measured it. The user asked for a way to see the points and, later, to adjust them.

## Context

Mod clothes clip the body when they are cut for a different body, or when a weight slider or a pose moves one more than
the other. The install has `tools/esp/verify_clearance.py`, which measures the signed distance from a garment's vertices,
triangle centres and edge midpoints to the body under it. Seeing where it fails needs a picture of it.

## Decision

We will colour the garment by that distance:

- `src/clearance.rs`: the signed distance from a point to the nearest triangle of the body, positive on the side of the
  surface normal, clamped to ±3 units, with a uniform grid so a whole outfit takes a moment. The body is every underlay
  mesh the game draws (ADR-0021): the skin shapes bundled in a garment, and the default body, hands and feet where nothing
  worn covers their slot.
- Each garment vertex of a scene carries its distance (`Vertex::clear`); the shader tints a garment red where it is
  inside the body and orange where nearer than a margin, fading out at the margin. The body itself is never tinted.
- The GUI has a Clearance checkbox and a margin field (default 0.15 units, the install's rule for loose cloth). `arcanaeum
  shot --clearance MARGIN` draws it headless.

## Consequences

- Distances are measured at the vertices and interpolated: a triangle that dips into the body between its vertices isn't
  coloured (the script's triangle centres and edge midpoints catch it).
- Measured once, when the models load, against the body of that moment: hiding a covering item afterwards doesn't re-measure.
- Bind pose and weight 1 only, as the preview is (ADR-0021).
- A tight garment (a bolero jacket) is meant to sit within the margin, so a loose-cloth margin tints most of it orange; the
  margin is adjustable for that.
- Adjusting points by hand (a brush with a "stay outside the body" lock, saved as per-vertex offsets for a script in the
  install to apply) builds on this and is not part of it.
