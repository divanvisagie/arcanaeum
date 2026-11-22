# 0049. The views are the tabs, and the installs are a drop-down

Date: 2026-11-22

## Status

Accepted. The user asked for it: the installs had taken the tabs, and the views were in a sidebar.

## Context

ADR-0008 gave each copy of the game (Steam, GOG) a tab in the title bar. The views (Load Order, Model Preview, the characters' saves) lived in a sidebar, so the sidebar took a third of the width on every view, though only the saves need a list. The title bar's right side held Copy Report, which is also in the Edit menu with its shortcut.

## Decision

- **The tabs are the views:** Characters, Model Preview and Load Order, in the order of use: look at a character, preview their model, then check the load order for what that changed. Load Order's tab carries the number of changes not applied, as the sidebar row did. The Characters tab comes back to the save it last had open.
- **The installs are a drop-down where Copy Report was**, showing the install in use. It lists them, and has Rename…, New Install… and Remove Install. Switching still waits while changes are not applied (ADR-0008's rule).
- **The sidebar (characters and their saves) is drawn only on the Characters tab.** Other views have the whole window.
- Copy Report stays in the Edit menu (Ctrl+Shift+C).

## Consequences

- The other views can use the width the sidebar took.
- Switching install is two clicks instead of one, and the tab bar no longer shows how many installs there are.
- Ctrl+PageUp/PageDown now move between views, not installs; Ctrl+Shift+T still adds an install. There is no shortcut for switching installs.
- Switching install returns to Load Order, as before.
