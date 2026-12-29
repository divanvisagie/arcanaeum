# 0061. Pick armours and characters in a panel on the left

Date: 2026-12-29

## Status

Accepted. The user asked for the armour picker to move to a panel on the left, with a tab for choosing an NPC.

## Context

Armours were picked in a floating window ("From a Plugin…") and characters in another ("Open NPC…", ADR-0060). Both lay over the picture
they change, and had to be moved or closed to see the result.

## Decision

- **The preview has a panel on the left with two pane tabs**, as the panel on the right has (ADR-0059). **Armour** has the plugins, and
  under them the chosen one's armours. **NPCs** has the characters. The tab isn't called Characters because the window's own Characters tab
  is the list of saves.
- **It is shown from the start**, and **Browse** in the toolbar hides it. The two buttons that opened the windows are gone.
- Left is what there is to choose from, right is what is chosen. Choosing a character turns the right panel to its Character tab.
- **Each list is read when its tab is first shown**, and kept, with its filter, while the panel is hidden.

## Consequences

- The picture is narrower by the panel's 300 points until it is hidden or dragged smaller.
- The load order's armours are read whenever the preview is opened with the panel on, not only when picking; on the same worker as the
  models, so the first model waits for it.
- Hidden or shown isn't remembered between runs.
