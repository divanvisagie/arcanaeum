# 0017. An outfit read from a save is where the preview's list starts, not a lock

Date: 2026-11-15

## Status

Accepted. The user asked for it after using the Items list: the save is not being edited, so nothing
should be held to the character.

## Context

ADR-0011 made an outfit opened from a save set the body to the character's and lock the Female | Male
choice, unlocking only when the last piece was removed. That rule fitted a preview that only showed the
outfit. Since then the preview got an Items list (hide, remove, slots, conflicts), and the outfit became
what you edit from: take pieces out, hide them, add others. Nothing is written to the save; the
character is only the first list. Two things then got in the way:

- With the sex locked, there was no obvious way back to choosing by hand. The lock only released if every
  piece was removed one by one, and the greyed-out buttons gave no hint of that beyond a hover.
- Switching the body could not be made to work for a read outfit as it stood, even if the lock were
  lifted: the worker resolved the worn armours into the models for the character's sex only and turned
  them into plain model files, which are the same on either body. The other sex would have shown the same
  models.

Options weighed: keep the lock and add only a Clear button (the lock stays a trap for anyone who wants to
see the outfit on the other body); lift the lock but leave the pieces as files (a switch would draw the
wrong models); or lift it and keep both sets on each piece, as armours picked by hand already do.

## Decision

We will treat an outfit from a save as the list's starting point:

- The character's sex is the body to start with, and the **Female | Male** choice stays available.
- The worker returns each worn armour as a `Piece` with its models for both bodies (`Dressed::pieces`),
  the same type the armour picker adds. Switching the body then re-reads nothing from the save and draws
  the other sex's models, through the model cache.
- The Items panel has a **Clear** button that empties the list, the hidden set and the notices, and
  leaves the preview as it is at the start.
- The `locked` state and its hover text are removed.

## Consequences

- The outfit can be looked at on either body, and a person can go from a character's outfit to hand-picked
  models without removing pieces one by one.
- Changing the body with an outfit loaded can show an armour that has a model for one sex only as the
  same model on both, as ADR-0011 already does for armours picked by hand. It can also show a character on
  the opposite body from the one they wear, which the lock used to prevent. That is allowed on purpose.
- Clear drops the whole list at once and can't be undone; "Preview Outfit" on the save reads it again.
- Pieces from a read outfit keep their armour's name and slots for both bodies, so the Items list, the
  slot order and the conflict marks work the same for them as for hand-picked armours.
- Replaces the lock described in [ADR-0011](0011-draw-either-body-and-let-a-save-choose-it.md); the rest of
  that decision (both model sets per armour, the body files and the notes for Argonians and Khajiit) stands.
