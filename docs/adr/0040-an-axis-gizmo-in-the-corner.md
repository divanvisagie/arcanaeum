# 0040. An axis gizmo in the corner

Date: 2026-11-21

## Status

Accepted. The user asked for Blender's axis indicator in the bottom-left corner, now that the tools (Move arrows, axis locks) talk about axes.

## Decision

We will draw, over the picture's bottom-left corner (above the camera readout), a ball at each end of the game's three axes as the camera sees them: X red, Y green, Z blue (the colours of the Move arrows, ADR-0038). The positive end is a filled ball with its letter, joined to the middle by a line; the negative end is a ring, joined by a faint dotted line, so each axis reads as one line through the middle (the rings alone, floating without it, were clutter). Nearer balls are drawn over farther ones and farther ones are dimmer.

Clicking a ball looks along that axis from its end: +X azimuth 90, -X 270, +Y 0, -Y 180, +Z and -Z from above and below (elevation ±85, the most the camera allows). The buttons Front, ¾, Right, Back, Left stay.

## Consequences

- The axes the Fit tool's locks and the Move arrows use are visible in every picture, including the screenshots sent over the socket and to the assistant.
- The directions are the game's (z up), not an item's own, as with the arrows.
- Straight above or below stops at 85°, so the picture is never exactly top-down.
