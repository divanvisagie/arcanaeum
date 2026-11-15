# 0019. Draw a weapon sheathed on its skeleton node

Date: 2026-11-15

## Status

Accepted. The user tried to view a worn weapon and the preview said "not drawn".

## Context

[ADR-0018](0018-describe-an-item-by-what-the-game-says-about-it.md) listed a character's worn weapons
with their stats and left them out of the picture, because a weapon model is the weapon alone: drawn
as it is, it hangs at the origin through the body. That was a stopgap, and it was not what the user
wanted: when a character wears a dagger they want to see it on them.

The game does not draw a weapon at the origin either. It attaches the model to a node of the skeleton:
the right hand when drawn, and when sheathed `WeaponSword`, `WeaponDagger`, `WeaponAxe`, `WeaponMace`,
`WeaponBack` or `WeaponBow`. The game's skeleton (`skeleton_female.nif`, `skeleton_male.nif`) has those
nodes with their transforms, and skyplug-core already reads a skeleton's nodes to pose skinned armour.
Options weighed: put the weapon in the right hand (the preview's pose is the skeleton's bind pose, with
the arms out, so a held weapon would stick out sideways); or sheathe it, which is where a worn weapon is
in the game when nobody is fighting.

## Decision

We will draw a weapon sheathed. skyplug-core gets `Model::attach(skeleton, node)`, which moves a model's
vertices by a node's transform and says whether the skeleton had the node, and `WeaponKind::sheath_node`,
which names the node for each kind of weapon: swords, daggers, axes and maces on their own node, two-handed
weapons and staves on `WeaponBack`, bows and crossbows on `WeaponBow`, fists on none. The preview worker
attaches a weapon after reading it (from the cache, so the cached model stays unplaced and works for either
body), using the skeleton of the body being drawn. A weapon is then an item like any other: it has a hide
checkbox, and hiding it leaves its meshes out of the draw. If the skeleton lacks the node, the weapon is
drawn at the origin and the report says why.

## Consequences

- A character's weapons show on them, where the game puts them, and can be hidden.
- Two weapons of a kind share a node, so they would overlap: the game has one sheath node for each kind.
  The save says which hand each weapon is in (`WornItem::left`, from `WornLeft`), so the right-hand weapon
  is the main one and is drawn, and the left-hand one starts hidden and can be shown (it then sits in the
  same place). Its row says "left hand" and the details say "Held in". If the same model is in both hands,
  it stays shown.
- A weapon is shown sheathed, with no scabbard unless the model has its own, and not in the hand.
- The first scene a weapon is part of takes a mesh or two more; nothing else changes in the cost of a load.
- Weapons added by file path are not placed, since a path says nothing about what kind of weapon it is.
- Supersedes the "listed but not drawn" part of
  [ADR-0018](0018-describe-an-item-by-what-the-game-says-about-it.md); the rest of that ADR stands.
