# 0030. Fit: move and scale the whole item, then refit it keeping its relief

Date: 2026-11-21

## Status

Accepted. The refit's smoothing (the relief passes and smooth) was replaced by a single distance in [ADR-0032](0032-smooth-is-a-distance-and-controls-the-fits-roundness.md). The user found the wrap (ADR-0028) "working somewhat" and asked for something better, after seeing what Outfit Studio's own tools do for the problem.

## Context

The wrap sends every point on its own to a distance from the skin, then smooths a little. For a stiff piece such as a belt that is wrong in four ways: it presses the piece's thickness and layers flat (every point lands at the same height), it bends a stiff piece like cloth, it can stretch triangles without limit, and it reports nothing.

Outfit Studio's `fit_to_body` (its `src/mcp/McpToolsFitting.cpp` and the guides in `res/mcp/guides`) does it differently: a non-rigid fit whose displacement is kept smooth and which keeps the form; gap modes (a constant gap, keep the gap each point has and only pull out what clips, keep the gap to the old body); a "relief" step that finds ridges and rims and adds them to the gap so the piece is not pressed flat; rigid parts with scaling for stiff accessories ("collar, choker, bracelet, belt": the piece "moves and scales as a whole instead of bending onto the body"); a limit on how much edges may stretch; a last gentle push-out of what still clips; and numbers for what it did.

## Decision

We will make the Wrap tool the **Fit** tool, with a new default method in three steps (`src/shrink.rs`), and keep the wrap as two other methods ("Around the body", "Nearest surface"):

1. **Move and scale the whole item** (`fit_rigid`). One move and one scale (width and depth, about the body's axis) for all the meshes of the item together, found by a damped least-squares fit on a sample of its points against the body's distance and normal: going inside the body counts four times as much as standing off it, and points far away pull progressively less. A piece that goes round the axis starts centred on it, so a belt that is far to one side is brought round, not pushed through. Other garments are collision surfaces the item stays on its own side of. **Move** and **Scale** can each be switched off. A slider takes it from 0 to 100%.
2. **Refit** (`refit_moves`, `limit_strain`). The gap to the skin is smoothed over the mesh (**relief** passes; broader relief with more) and that smooth part, the standoff, is taken away: what is left of the gap, the ridges, layers and rims, stays. 0 relief presses it flat. The movement is smoothed over neighbours (**smooth**), and where it would stretch or squash an edge by more than **stretch** (default 30%) the points at both ends give way. A second slider takes it from 0 to 100%.
3. **Push out** (`push_out`). Whatever still clips, a point nearer the skin than the offset, or nearer another item than that on its own side, is put out in a few passes (the early passes spread each push over the neighbours so it leaves no dent; the last is exact).

Nothing happens until a slider moves (both start at 0), the result is shown live, and **Apply** keeps it as one undo step (ADR-0027); Cancel and a change of tool or selection drop it. After each change the options row shows numbers (`shrink::report`): points inside the body before and after, the least gap, and the largest and mean edge stretch. The colliders, the Collide checkboxes, the body checkbox and the offset are as in ADR-0028.

## Consequences

- A belt keeps its shape, thickness and layers: the rigid step changes nothing about its form, and the refit keeps what makes it a belt.
- The rigid step needs the item to have the body around it to be centred on; for a piece that does not go round the axis (a pauldron, a quiver) it starts where it is and only moves and scales as far as the fit asks. Use the switches.
- The scale is one number for width and one for depth: a piece cannot be made taller by it. Height is moved, not scaled.
- Measuring (the rigid fit, the refit's gap field) happens when the tool, the selection, a Collide box, the offset, the method, Move, Scale or relief change, on the window's thread; moving the sliders and the smoothing and stretch settings re-runs the cheap parts and the push-out. A large outfit may pause a moment; a worker thread is the next step if so.
- The refit is measured after the whole rigid fit and applied at the slider's amounts, so with the rigid slider part way it is an approximation of what the refit would be there.
- `Body::search` (ADR-0028) now scans only the new cells when it widens, and returns at once for an empty set of colliders.
- Amends [ADR-0028](0028-shrink-wrap-an-item-onto-what-it-collides-with.md): the tool is called Fit; its wrap is the "Around the body" and "Nearest surface" methods.
