# 0047. The fit works on the mesh with its seams closed

Date: 2026-11-21

## Status

Accepted. After the Druid Panties were fitted over the EC Leather Pants (ADR-0046), the user found the pommel of the panties' dagger handle pushed away from the rest of its handle, a piece left sticking out of the thigh.

## Context

A mesh stores a texture seam or a hard edge as duplicate vertices at one spot, so the triangles on its two sides share no vertex. The fit treated vertices as joined only through triangles, so such a mesh was several unrelated pieces to it: the Dagger of the panties is 703 vertices in 9 pieces by index and 2 real ones once vertices at the same spot are counted as one (the Scabbard and the Pouch 3 → 1). Each piece was pulled to its own target and pushed out of the pants on its own, so a seam could open. Linking the duplicates in the neighbour graph (done as well, it also helps the brush) still left the two sides with their own targets and their own push-out: measured on the panties, seams still tore by up to 0.59 units.

## Decision

The Fit method works on the **welded mesh**: vertices at the same spot (to a thousandth of a unit) are one vertex, `shrink::Welded`. For the stiffness solve, the stretch limit and the push-out, the targets and weights of the vertices a seam has are averaged and the mesh's edges join the merged vertices; the result is given back to every duplicate. The rigid fit already moved the duplicates alike. The neighbour graph the brush and the other methods use also links duplicates, and the mean edge length ignores those zero-length links.

The report says how far a seam opened (`seam_max`, in the state and, when above 0.05 units, a warning line under the numbers): the largest distance between vertices that were at the same spot before the fit.

## Consequences

- On Votuz's panties over the pants: seams torn up to 0.000 units (0.59 with only the graph links), with the same fit otherwise: 1374 points inside the pants before and none after, bent 0.51 on average. The dagger handle stays in one piece.
- A seam that is meant to be open (two pieces that only happen to touch at one point) is merged too; at a thousandth of a unit that has not been found to matter.
- Tests: merging, closing the seam, and that the raw mesh tears where the welded one does not.
