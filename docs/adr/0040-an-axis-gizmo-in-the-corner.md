# 0040. An axis gizmo in the corner

Date: 2026-11-21

## Status

Accepted. The user asked for Blender's axis indicator in the bottom-left corner, now that the tools (Move arrows, axis locks) talk about axes.

## Decision

We will draw, over the picture's bottom-left corner (above the camera readout), a ball at the positive end of each of the game's three axes as the camera sees them: X red, Y green, Z blue (the colours of the Move arrows, ADR-0038). Each is a filled ball with its letter, joined to the middle by a line (the negative ends, which Blender draws as rings, are left out: they only added clutter). Nearer balls are drawn over farther ones and farther ones are dimmer.

Clicking a ball looks along that axis from its end: X from azimuth 90, Y from 0, Z from above (elevation 85, the most the camera allows). The buttons Front, ¾, Right, Back, Left stay, and give the other sides.

## Consequences

- The axes the Fit tool's locks and the Move arrows use are visible in every picture, including the screenshots sent over the socket and to the assistant.
- The directions are the game's (z up), not an item's own, as with the arrows.
- Straight above stops at 85°, so the picture is never exactly top-down.
