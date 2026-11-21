# 0021. Draw only the body the game draws, and shade it as the game does

Date: 2026-11-15

## Status

Accepted. The user compared the preview with the game and found it didn't match: clipping the game showed was hidden in
the preview, and clipping the preview showed wasn't in the game. Two bodies on a character looked like one.

## Context

The preview put the installed body, hands and feet under every model, as an underlay pushed 4 game units behind the
clothes (`GARMENT_PUSH`) "so a garment lying slightly inside it still shows". That was a workaround for a rule it did not
implement. In the game each worn armour addon has a biped slot mask. The default body is slot 32, hands are 33 and feet are
37. Any slot a worn addon covers is not drawn from the default body; the armour's own model supplies that surface, and a
cuirass that carries its own body shape (the DX Druid's `UNP_BODY_0`) shows that body. So the preview drew two bodies, the
installed one poking through clothes cut for the bundled one, and then hid the poking with the depth push, which also hid
every real clip of up to 4 units.

A second mismatch: the game's bodies use model-space normal maps (shader flag 0x1000 of flags 1). The shader treated every
normal map as tangent-space. Read as model space with the channels as (R, B, G) the map agrees with the body mesh's own
normals at a median of 0.99; read as tangent-space, 0.57. Bodies came out with blotchy, cratered shading.

Options weighed: tune the depth push (no number matches both cases); decide the covered slots once at load (hiding the
cuirass in the list would then not bring the body back); tag the default body per slot and decide at draw.

## Decision

We will draw what the game draws:

- Each default body, hands and feet mesh gets its own group. A group is hidden whenever a shown item covers its slot (32, 33,
  37). An item's slots are its armour addon's; for a model that came from a file they are the body parts of its own shapes.
  `Loaded::covered_defaults` computes the hidden groups; the picture takes them with the hidden items, and `arcanaeum shot`
  uses them too.
- The depth push of the underlay is 0.02 game units, only to stop z-fighting with a garment lying exactly on a body.
- A shape whose shader has `Model_Space_Normals` is shaded with its normal map decoded as model space, (R, B, G) to (x, y, z).
  skyplug-core's `Mesh::model_space_normals` carries the flag.

## Consequences

- Clipping shows as it does in the game. A garment cut for the bundled body is judged against that body, not the installed one.
- Hiding an item in the list brings back the default body it covered, with no reload.
- The body is still always the weight-1 shape, in the bind pose, with no head: the game uses the character's weight and
  pose. Those remain differences from the game.
- Replaces the depth-push workaround described in `skyplug-core` `Model::merge_underlay`'s docs; the CPU renderer there
  still has its own `garment_bias`.
