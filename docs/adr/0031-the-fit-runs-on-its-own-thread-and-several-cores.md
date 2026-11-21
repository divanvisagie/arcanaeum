# 0031. The fit runs on its own thread, on several cores

Date: 2026-11-21

## Status

Accepted. The user found the window froze whenever the Fit tool measured something (selecting an item, ticking a Collide box, moving a slider) and asked why a multi-core machine and a Rust program were using one thread, even in a debug build.

## Context

The Fit tool (ADR-0030) ran in the window's own thread: building the colliders' lookup grid, the rigid fit, the refit's gap field, the push-out and the report. On a realistic outfit (a body of 64,000 triangles, an item of 3,000 points) in the dev profile, measured with `cargo test bench_fit -- --ignored --nocapture`:

| stage | window's thread, dev | threads + no repeated work, dev | threads, `opt-level = 1` |
|---|---|---|---|
| rigid fit | 433 ms | 83 ms | 8 ms |
| refit | 217 ms | 40 ms | 3 ms |
| push-out | 877 ms | 141 ms | 12 ms |
| report | 4640 ms | 33 ms | 2 ms |
| "around" plan | 266 ms | 47 ms | 14 ms |
| counting what starts inside (once per measuring) | in the report | 646 ms | 50 ms |

The report was the worst: it looked every point up several times, and a lookup for a point far from the body is the slow kind (it widens its search shell by shell). Every stage looped over points one at a time, and the window waited for all of it.

## Decision

We will do three things:

- **A thread of its own** (`src/fitjob.rs`). The window sends a snapshot of the item and the colliders (`Job::Measure`) and then the settings (`Job::Update`), and shows the newest answer when it arrives (`Preview::fit_poll`); a spinner shows in the options row meanwhile. The thread keeps what it measured between updates, and updates that pile up while it works are skipped: only the newest counts. Answers for an older measuring are dropped. The window never waits.
- **Several cores** for the per-point searches (`rayon`): the distance and ray queries of the rigid fit, the refit, the push-out, the wrap plans and the report. They run on a pool of the machine's cores less two, so the window and the GPU keep theirs.
- **Less repeated work.** The count of points inside the body before the fit is measured once, with the measuring, not on every update; the numbers use one pass. The distance query scans only the new cells when it widens, and returns at once when there is nothing to collide with.

We will also set `opt-level = 1` for Arcanaeum's own code in the dev profile (`debug = true` stays). Dependencies stay unoptimised, except skyplug-core, which already was optimised.

## Consequences

- Selecting an item, ticking Collide or moving a slider no longer stops the window: a spinner shows while the thread works, and the picture changes when it is done.
- The first dev build after the profile change is a long one (the whole crate is rebuilt); later builds are the same as before. A dev build of Arcanaeum's own code takes somewhat longer than at `opt-level = 0`.
- The snapshot copies the item's points and the colliders' triangles on the window's thread: a few milliseconds for a normal outfit, and the price of not sharing the scene's locks with another thread.
- The brush, the clearance overlay and the loading of models are not changed here. The brush still runs in the window's thread; at `opt-level = 1` it is fast enough, and its dabs are small.
- `rayon` is a new dependency (with `rayon-core`).
- If dependencies (egui, wgpu) in the dev profile prove too slow for the interface itself, `[profile.dev.package."*"] opt-level = 2` is the next step; it makes the first build long.
