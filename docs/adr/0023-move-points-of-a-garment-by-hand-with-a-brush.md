# 0023. Move points of a garment by hand with a brush, and save them as offsets

Date: 2026-11-15

## Status

Accepted. The clearance overlay (ADR-0022) shows where a garment clips the body; the automatic fit that fixes the bulk of it
leaves spots (the points over the nipples, the shoulders, slivers at an edge) that are judged by eye and wanted fixed by hand.

## Context

Skyrim mod clothes are fitted by sculpting vertices in a 3D tool. The install has no such tool, and the numeric fix
(`tools/esp/refit_top.enforce`, push only) can't know what looks right. Arcanaeum already loads the models, draws them on the
GPU and measures the distance to the body; what was missing was picking a point, moving it, and getting the result back to the
model files. skyplug-core reads NIFs but doesn't write them, and the install's Python tools already write positions in place
(`nifgeom.with_positions`).

## Decision

We will add a brush to the model preview and keep the model files out of Arcanaeum:

- `Scene` vertices sit behind a lock with a version counter; a change rewrites only the GPU vertex buffers, not the textures.
  `Scene::pick` casts a ray through the preview's orthographic camera against every drawn triangle, body included, so a
  garment hidden behind the body can't be painted through it. A triangle only counts where the picture shows it: the shader's
  alpha test (and a nearly clear alpha blend) is applied to the texture at the hit, so transparent cloth is looked through.
- `src/sculpt.rs`: the brush acts on a **footprint**: from the triangle that was hit it spreads along the mesh's edges as far as the
  radius measured along the surface, and only through vertices that face the viewer, so it stays on the visible surface (not
  through a fold to another layer, not round a tube). The preview draws the footprint as dots, and the picked point as a ring,
  before the button is pressed. **Push** and **Pull** move those vertices along their own normals, **Smooth** moves them towards
  the average of their neighbours, all with a smooth falloff. Strength is per second, so it doesn't depend on the frame rate. With **Keep clear** on, a vertex that would end
  inside the body or nearer than the margin is pushed out along the body's surface normal. A stroke is one undo step.
- With the brush on, the left button paints and the right one turns the camera. The Clearance overlay turns on with it.
- **Save edits** writes `<name>.edits.json` in `arcanaeum-edits/` next to the game's `Data` folder: for each moved mesh the model,
  the shape's name, its vertex count, and `[vertex, dx, dy, dz]` for each vertex that moved, from where it was loaded.
- The install's `tools/esp/apply_edits.py` applies the file to both weights of the garment (the same offset on the same vertex),
  refuses a shape whose vertex count differs, and then enforces the margin mathematically against the bundled body, so the
  guarantee doesn't rest on the brush's lock.
- `arcanaeum shot --edits FILE` draws saved edits without the GUI.

## Consequences

- Arcanaeum never writes a NIF. The edits are data, can be kept in the install, re-applied to a new build of a garment and
  reviewed as a list.
- Offsets are in the posed positions the preview shows. For a garment whose bind pose is the pose (the DX ones) that is the
  file's own space; for one where posing moves vertices, the offset is applied unrotated.
- A first version picked any triangle under the pointer and moved every vertex of the mesh within the radius in 3D: it grabbed
  invisible (alpha-cut) cloth and the far side of folds, and its ring was drawn under the picture. The footprint and the
  visibility test replace that.
- Normals of an edited mesh are recomputed from its triangles while painting (shading only; the file keeps its own).
- The measure of clearance is the one of ADR-0022: at the vertices, in the bind pose, at the weight loaded; the other
  weight is handled by the script.
- Edits to a scene are dropped when the models are read again (a changed list, the body or sex switch, a file change); saved
  files are not affected. Not undoable past that point.
- No mirror, no vertex selection, no symmetric strokes, no per-weight edit yet.
