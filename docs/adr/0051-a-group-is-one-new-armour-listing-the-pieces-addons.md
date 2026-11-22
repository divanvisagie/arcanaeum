# 0051. A group is one new armour that lists its pieces' addons

Date: 2026-11-22

## Status

Proposed. The aim and the spike below are settled with the user; the dialog, the stats and the enchantment merge are the plan, not yet built. This is the "new and merged items" half that ADR-0041 left open.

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
- **Getting it in the game:** to start with by its console ID (shown in the dialog). **A forge recipe** is next: a recipe record (`COBJ`) at the forge (the workbench keyword the pieces' own recipes use) whose ingredients are the sum of the pieces' recipes, worked out when the group is made and then editable in the dialog like the stats (the user's request, 2026-11-22). The pieces' recipes are read from the load order; a piece with none adds nothing.
- **Slots** stay the union of the pieces' for now; editing them is left out.
- **Not part of this:** a merged mesh. If one file ever matters (many addons on one item), it is a separate decision.

## Consequences

- The work is records, not meshes: writing an `ARMO` and an `ENCH`, no NIF writer beyond what ADR-0044 has.
- A group is only as good as the game's handling of its addons: two pieces on one slot, or an addon limited to some races, may not draw as the editor shows. The dialog warns about slots; the rest has to be tried in the game.
- Stable FormIDs commit us to keeping a group's record when the plugin is rebuilt, and to a way to retire one.
- A new item in a save depends on the plugin: unticking `Arcanaeum Groups.esp` with the item in a character's inventory leaves a save with a missing item.
- The pieces are not replaced: the originals stay in the game, and the group is an extra item.
