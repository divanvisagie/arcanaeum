# 0025. A control socket on the running window

Date: 2026-11-21

## Status

Accepted. The user asked for a way for the assistant they work with to talk to a running Arcanaeum and see what they see,
"maybe through a unix socket", and pointed out that it would also end opening and closing a scratch copy for every picture.

## Context

The only ways to look at Arcanaeum from outside were `arcanaeum shot`, which draws models offscreen and is not what is on
screen, and screenshot mode, which starts a second copy of the whole app, takes a picture and quits. Neither shows the window
the user has open, with the outfit, tool and camera they set up; every look cost a start-up; and a second copy means a second
config to keep from touching the first.

Seriously considered: an MCP server inside the app (needs a client registered and a port; the socket below can be wrapped by a
small stdio MCP shim later if one is wanted); a TCP port on localhost (any local program could connect, and ports clash); screen
capture from outside (Wayland does not allow it, and it would show other windows).

## Decision

We will listen on a Unix-domain socket and answer one JSON line per request (`src/control.rs`):

- The socket is `control.sock` in `$XDG_RUNTIME_DIR/arcanaeum/` (folder 0700, socket 0600, so only this user), or the path in
  `ARCANAEUM_CONTROL`; `ARCANAEUM_CONTROL=off` turns it off. The first running copy keeps it: a second copy that finds it answering
  does not take it over, and screenshot mode and the tests never listen.
- `{"cmd":"ping"}` says it is there (version, pid). `{"cmd":"state"}` says what the window shows: the view and, for the model
  preview, the items with their slots, the sex, the view switches, the tool and the camera. `{"cmd":"snapshot","out":"/abs/file.png"}`
  writes a picture of the window, the GPU-drawn model included, with egui's own capture.
- Requests wait for the window's next frame (the listener wakes it), so they are answered on the UI thread and can read its state
  without locks. A snapshot that never comes back is answered with an error after 10 s.
- `arcanaeum ctl ping | state | snapshot [--out FILE]` is the client; it opens no window and its exit code says whether it was ok.

## Consequences

- An assistant, or a script, can see exactly what the user sees, and read it as text, without starting anything.
- The window can now be driven the same way later: commands to choose a tool, set the camera or add a model are more cases of
  `Request`, not new machinery. None of that exists yet; only reading and pictures do.
- Anything running as the user can read the window's state and picture, which is the same reach it already has to the user's files.
- Linux and macOS only; on Windows the module is a stub and `ctl` says so.
- The snapshot is the whole window at its size on screen, not a render at a chosen size or angle (`arcanaeum shot` does that).
