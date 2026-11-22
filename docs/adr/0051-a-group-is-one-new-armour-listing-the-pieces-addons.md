# 0051. A group is one new armour that lists its pieces' addons

Date: 2026-11-22

## Status

Accepted and built. Partly superseded by [ADR-0052](0052-a-package-is-a-standalone-mod-of-groups-with-its-own-meshes.md): groups go in packages (a plugin each, not one shared `Arcanaeum Groups.esp`), and will get meshes of their own instead of listing the originals' addons. This is the "new and merged items" half that ADR-0041 left open.

## Context

The user wants to take two or more pieces of armour (a Druid cuirass and its bracers, a cape and a belt) and make them **one new armour**: put it in the game as a plugin, merge the enchantments of the pieces, and edit its stats and enchantments. ADR-0041 expected this to need a mesh builder that joins the pieces' meshes into one file.

It does not. An armour record (`ARMO`) lists the armour addons (`ARMA`) it is worn as, and each addon has its own model and slots. A spike on the user's GOG install (2026-11-22) wrote a light plugin with one new `ARMO`, a copy of the Druid Quiver Belt's record with a new FormID, both slots (46 and 47) in its slot mask and the addons of both the cape and the belt. In the game it was found with the console, worn, and **drew both pieces, as one item**. The meshes were not touched.

What the spike did not try: enchantments (it kept the belt's), stats (copied from the belt), two addons that cover the same slot, and an edited piece (ADR-0044) inside a group.

## Decision

- **A group is one new `ARMO` record whose addon list is the addons of its pieces, and whose slot mask is the union of theirs.** No mesh is merged. The pieces keep their own models, edited ones included (the edits are addon overrides, ADR-0044, so a group that lists the original addon gets the edit).
- The new records live in a generated light plugin of their own, **`Arcanaeum Groups.esp`**, loaded last, with the plugins that define the pieces as its masters. Like the hair picks and the edits (ADR-0012, ADR-0044) it can be unticked or removed. Written by `skyplug-core`, which reads the pieces' `ARMO` records and copies what a group does not change.
- **FormIDs are given once and kept.** A group is saved (JSON beside the edits, `arcanaeum-edits/`) with the FormID of its record; rebuilding the plugin gives the same IDs. A save that holds the item keeps working across rebuilds. Removing a group removes its record, and the user is told that a save holding it will lose it.
- **In the editor:** items are selected with Ctrl-click, and **Group…** opens a dialog: the pieces, name and editor ID, weight, value and armour rating (the pieces' values to start with, editable), the slots as a read-only union with a warning for two pieces on one slot, and the enchantment as a list of effects that can be removed or added to. The group then shows as **one row** (marked new); double-clicking it reopens the dialog. **Put in game** writes the groups with the edits, in the same step.
- **Enchantments (built):** a group's enchantment is a new `ENCH` record in the same plugin. The dialog starts with every effect of every piece, in order, each with the piece it came from; the user can change a magnitude, take an effect out, and add one found on another item of the outfit (not the whole list of magic effects yet). An armour's enchantment is always a constant effect on the wearer, so that is what is written; conditions an original effect had are not copied. Two effects of the same kind are kept as two entries. A group with no effects has no enchantment (the first piece's is not kept).
- **Getting it in the game:** to start with by its console ID (shown in the dialog). **A forge recipe (built):** a recipe record (`COBJ`) at the smithing forge (`CraftingSmithingForge`, Skyrim.esm `088105`) that makes one of the group's armour. It starts as the pieces' own forge recipes added up, item by item (two pieces that both need leather give one leather entry with the counts added), and the dialog lets the user change a count, take an ingredient out, add one found in another item's recipe in the outfit, or switch the recipe off. Only the forge's recipe of a piece counts (tempering has recipes of its own); the last plugin to change a recipe wins. The recipe has no conditions, so the perks the pieces' recipes ask for are not asked for. A piece with no recipe adds nothing; if none has one the dialog says so and the user adds what it takes (from other items' recipes, not yet from every item in the game).
- **Improving it (tempering):** the armour is only in the armour workbench's list of what can be improved if a recipe record at that bench (`CraftingSmithingArmorTable`, `0ADB78`) names it. A group gets one when asked ("Can be improved at the armour workbench"), starting as the pieces' tempering recipes added up (one leather or one ingot each, usually) and editable like the forge recipe. It carries the two conditions every armour's has, copied byte for byte from the game's: an enchanted item can only be improved with the Arcane Blacksmith perk. (The first version did not write one, so a group could not be improved.)
- **Pickers:** adding an effect or an ingredient is a drop-down with a search box that lists everything from the start, scrolling and narrowing as you type, with the outfit's own on top (and where they came from). Effects: every magic effect of the load order with a name (a tick, on to begin with, narrows it to the ones that work while worn, a constant effect on the wearer, since the others do nothing, or something the game did not mean, on armour), and a second tab of the enchantments armour has in the game, where one choice adds all its effects. Ingredients: every miscellaneous item and alchemy ingredient with a name, which can be narrowed to either kind. A found effect starts at a strength of 10, a found ingredient at a count of 1. The lists are read once on the worker whenever the window is opened, for a new group or a changed one.
- **Slots** stay the union of the pieces' for now; editing them is left out.
- **Not part of this:** a merged mesh. If one file ever matters (many addons on one item), it is a separate decision.

## Consequences

- The work is records, not meshes: writing an `ARMO` and an `ENCH`, no NIF writer beyond what ADR-0044 has.
- A group is only as good as the game's handling of its addons: two pieces on one slot, or an addon limited to some races, may not draw as the editor shows. The dialog warns about slots; the rest has to be tried in the game.
- Stable FormIDs commit us to keeping a group's record when the plugin is rebuilt, and to a way to retire one.
- A new item in a save depends on the plugin: unticking `Arcanaeum Groups.esp` with the item in a character's inventory leaves a save with a missing item.
- The pieces are not replaced: the originals stay in the game, and the group is an extra item.
