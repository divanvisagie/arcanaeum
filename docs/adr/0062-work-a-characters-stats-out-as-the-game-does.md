# 0062. Work a character's stats out as the game does

Date: 2026-12-29

## Status

Accepted. The user asked for the abilities, skill levels and so on of a plugin's character.

## Context

A character's record (`NPC_`) has their class, level, spells and perks. For most of them it also says "auto calculate": the game makes
the health, magicka, stamina and skills from the race, the class's weights and the level, and the numbers in the record aren't used. Many
also take their level from the player's. So the numbers can't just be read.

The rule isn't written down exactly anywhere we could read. But the Creation Kit left its results in the records of `Skyrim.esm`, so a
rule can be checked against them.

## Decision

- **A Stats tab beside Items and Character**, for a plugin's character: class, race, level rule, health, magicka, stamina, the 18 skills,
  spells and abilities (the race's too), and perks. It only shows; nothing there can be changed.
- **The rule**, in skyplug-core's `npcstats`: 8 skill points and 10 attribute points a level after the first, shared by the class's weights,
  and 5 health a level on top. What is left after rounding down goes to the largest remainders, the last first. The three numbers are read
  from the load order's game settings.
- **A character who levels with the player has a level to drag**, within their own limits. It starts at the lowest they can be.
- What a template gives (level and skills, spells and perks) is followed, and said.

## Consequences

- Of 920 auto calculated characters in `Skyrim.esm` with no skill at 100, 866 come out the same in every skill, the rest one point off in some.
- When a skill reaches 100 the rest of its points go to the others in a way we don't know. The tab says those numbers are approximate.
- What perks, abilities and worn things add isn't counted. A character met in a save may differ, since the game keeps theirs there.
