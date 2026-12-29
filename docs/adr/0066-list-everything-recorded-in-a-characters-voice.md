# 0066. List everything recorded in a character's voice

Date: 2026-12-30

## Status

Accepted. The user asked for all the lines there are in the voice, under what the Dialogue tab's side panel already has, each with a play
button, and a search that filters them. Until then this was done with throwaway scripts.

## Context

The tree (ADR-0065) shows what a character can say. Giving one a new line without voicing it means finding a recording that exists, and most of
a voice's recordings belong to other characters: of the 1,766 in Maerin's, she can say fewer than 700 without being given a role.

## Decision

- **The files say what there is.** skyplug-core's `DialogueCatalog::recorded` goes from the recordings to their words, not from the
  character's lines to their recordings. So lines of anybody with the voice are in it, from the game and from every active mod.
- **A line is a response**, not a whole `INFO`: each is a file of its own, and the one that can be used. So what plays is known by its record
  and its response's number, and the tree, which plays all of a line, isn't lit by it.
- **The filter wants every word, in any order, matched from its start.** Matching anywhere found "life" for "if". It stays when another
  character is opened, to look for the same in their voice.
- **Sorted by the words**, then the noises ("(Laughing)"), then recordings that no plugin has words for, which show their file's name.
- **The rows are placed by their measured heights and only those in view are painted**: some voices have thousands, and long lines wrap.

## Consequences

- The words are what the plugins say is said. A few of the game's files hold another line's recording, which only listening tells.
- It only finds and plays. Putting a recording on a character is still done outside Arcanaeum.
