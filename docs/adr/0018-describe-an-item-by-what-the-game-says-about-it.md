# 0018. Describe an item by what the game says about it, and list weapons without drawing them

Date: 2026-11-15

## Status

Accepted. The weapons-are-not-drawn part is superseded by
[ADR-0019](0019-draw-a-weapon-sheathed-on-its-skeleton-node.md). The user asked for it while using the preview's Items list: a mod manager's user wants an
item's in-game facts (type, rating, slots, one- or two-handed), not where its files come from.

## Context

Selecting an item in the preview's list first showed what the preview itself knew: the model's path, the
archive it came from, its mesh count and its textures. That answers "why does this look wrong", which is
a different question from "what is this item". The facts a player or a mod author cares about are in the
records, and skyplug-core read only an armour's name, slots and models from them.

Things weighed:

- **Survival Mode's warmth.** The Creation Club plugin (`ccQDRSSE001-SurvivalMode.esl`) has no armour
  records; it sets three bonus values (warm 0.10, normal 0.05, cold 0.02, in globals) and Update.esm
  tags armour with the keywords `Survival_ArmorWarm`, `Survival_ArmorCold` and `Survival_BodyAndHead`.
  No script or effect in the plugin turns that into a number per item: the sum is in the game's engine.
  Showing a number would mean guessing the formula.
- **Weapons.** A character holding a dagger is a common case, and the outfit read already returns worn
  weapons, but they were counted and dropped ("a weapon or a torch"). A weapon's model is the weapon on
  its own, with no hand or sheath to place it, so drawing it in the scene would hang it at the origin,
  through the body.
- **Stagger.** The weapon record's `DNAM` seems to hold it at offset 96, but only by the pattern of
  vanilla values, not a reference.

## Decision

We will describe a selected item by what its record says, read in skyplug-core:

- An armour's type (light, heavy, clothing) and piece, material, armour rating, weight, value, slots by
  number and name, enchantment with its effects, the mod that adds it and the one that changes it, and
  the editor ID (`ArmourStats`, from `ARMO`, `KYWD`, `ENCH` and `MGEF`).
- A weapon's type (one-handed sword, two-handed axe, bow...), material, damage, speed, reach, crit damage,
  weight, value and enchantment (`WeaponStats`, `ArmourCatalog::weapons_for`, from `WEAP`).
- Survival Mode's warmth as a tier (Warm, Normal, Cold), from the keywords, and only when the load order
  has the Survival Mode plugin (`ArmourCatalog::has_plugin`). Normal applies to head, hair, body, hands
  and feet; other slots show nothing. There is no number.

Worn weapons are listed in the Items list after the armour, with their stats, and are not drawn: no hide
checkbox, and "not drawn" where the slots go. Stagger is not shown.

The model path, source, meshes and textures the first version showed are removed from the details; the
overall Textures report is unchanged.

## Consequences

- The details answer "what is this item", and a weapon a character holds is no longer missing from the
  outfit. The Items count includes weapons.
- Records are read for keywords, enchantments and magic effects when the catalog is built, and names are
  looked up in string tables when needed: a little more to read for every install.
- The warmth tier says what the keywords say, not how much it warms; "Normal" for headwear also relies on
  the slot list above being the game's, which was not confirmed against the game.
- A weapon on its own is not shown with the character. Drawing it held, or sheathed, would need the
  skeleton's weapon nodes and each weapon's own sheath placement, which this does not do.
- Torches and other worn lights are still counted and not listed.
- Stagger, and magic effect descriptions, are left out until there is something to check them against.
