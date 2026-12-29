# 0063. Pick weapons in a tab of their own

Date: 2026-12-29

## Status

Accepted. The user asked for a way to choose weapons for a character, perhaps as another tab on the left.

## Context

The left panel (ADR-0061) picks armours from a plugin's records. Weapons came into the list only with a character, and only the first
one a plugin's character carries.

## Decision

- **A Weapons tab between Armour and NPCs**, the same picker over weapon records: plugins, then the plugin's weapons with their type and
  damage. The filter finds types too ("bow").
- **A weapon is drawn sheathed where the game puts it**, as before. The game has one place for each kind, so adding a weapon hides the others
  kept in the same place; they stay in the list and can be shown.
- **A plugin's character opens with every weapon they carry**, so that the list is all they have and Save Adjustments keeps all of it.
- Weapons without a model are listed but can't be added.

## Consequences

- A saved look has the weapons with the clothes, told apart by their records. Whatever puts a look in the game has to give the weapons as
  things carried, not as part of the outfit.
- Weapons the game picks from a list for a character aren't shown, nor are arrows, which are another kind of record.
- A look saved before this has only the weapon that was shown then.
