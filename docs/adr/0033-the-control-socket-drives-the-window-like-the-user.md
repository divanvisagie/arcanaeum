# 0033. The control socket drives the window the way the user does

Date: 2026-11-21

## Status

Accepted. The user asked for the assistant to be able to use the same tools they use in the running window, setting values, opening a character, turning the camera and taking pictures, so that both look at the same window and the work can be watched and corrected.

## Context

ADR-0025 gave the socket three read-only commands: `ping`, `state` and `snapshot`. That lets an assistant see the window but not change anything in it, so every experiment (a smoothing value, a method, a camera angle) needed the user at the keyboard.

## Decision

We will add commands that do what the user does, as ordinary requests on the same socket (`{"cmd": ..., ...}`, one JSON line each); the window decides what a command is (`Request::Remote`, `App::remote`, `Preview::remote`):

- **App level:** `characters` lists the characters and their saves; `open_outfit character=NAME [save=INDEX|TEXT]` opens a character's outfit in the preview, as the Preview Outfit button does (the newest save unless one is given).
- **Items:** `select item=NAME` (an item is named by its name in the list or part of its path, in any case; a name that matches nothing or several says what the names are), `visibility item=NAME shown=BOOL`, `collide item=NAME on=BOOL`.
- **Tools:** `tool name=orbit|push|pull|smooth|fit`; `brush radius= strength= keep_clear=`; `fit method= offset= rigid= refit= amount= smooth= radius= stretch= move= scale= body=` with the values as the window shows them (percentages 0 to 100, distances in game units); `apply`, `cancel` (the same code as the buttons), `reset [item=NAME]`, `undo`, `redo`.
- **Camera and view:** `camera azimuth= elevation= zoom= pan_x= pan_y= reset=BOOL`; `focus item=NAME [margin=]` centres an item and zooms it to fill the picture from the current angle; `view body= pose= clearance= margin= sex=` (body, pose and sex read the models again).
- **Waiting:** `state` reports `idle` (nothing loading, being read or being fitted) and the fit's `busy`; the client's `wait [timeout=S]` polls it, so a script sets values, waits, and then takes the picture.
- The client takes the commands as `arcanaeum ctl <cmd> key=value ...` (numbers, booleans, JSON and text are told apart), `ctl raw '<json>'` for a whole object, and `ctl snapshot --out FILE`.
- A command that changes a model page makes the preview the page shown, so the picture is of what was changed.

## Consequences

- The assistant and the user work in the same window and see the same thing; the user can watch, take over, and correct.
- Anything the commands do is what the user could do with the mouse, through the same code (Apply and Cancel are shared methods), so the tests of the commands are tests of the tool.
- The socket is as private as before (the runtime folder, the user's own); anything running as the user can now also change the window's state and, through Apply, the edits that are saved beside the game's `Data`. Those edits are only data (ADR-0029) and Reset removes them.
- Strokes of the brush are not available: it needs a pointer. The fit and the camera are enough for what they were added for; a `dab` command could be added.
- The commands change what the window shows, but nothing is applied to the game: that is a separate step (the plugin to come).
- Amends [ADR-0025](0025-a-control-socket-on-the-running-window.md).
