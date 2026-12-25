# Optimization + risk sweep brief (all workers)

Repo: /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender (Rust workspace, shared checkout).
Goal: same behavior, better code, less CPU and RAM, fewer bugs. Target **30 distinct improvements** in the
files you own (each one a separate "area": a function, loop, struct or module fixed). Quality over padding:
every item must be a real, defensible change.

## Rules
- Edit ONLY files inside your ownership list. Other workers edit the rest at the same time. Re-read a file right
  before you edit it.
- NEVER run: cargo, git, python/python3, sleep loops, ctx_execute. No builds, no tests. Use rg/fd/sed and the
  Read/Edit tools. The master compiles once at the end.
- Scan the source, find problems, fix them. Review your own edit before moving on: is it correct (edge cases,
  errors, races), compilable by reading, and a strict improvement? Do not leave half-edits. Do not leave a
  file that cannot compile.
- Behavior must stay identical for valid use. Do not change public signatures used by other crates (rg for
  callers before touching anything `pub`). No new dependencies. Do not delete or weaken tests; do not touch
  `docs/ARCHITECTURE_EXCEPTIONS.toml`, `Cargo.toml`, `Cargo.lock`, packaging, or CHANGELOG.
- `.vendor/**` is read-only.

## What to look for
Performance/resources: needless `clone()`/`to_string()`/`format!` in hot or per-frame/per-event paths,
`Vec`/`String` allocated in loops (reuse, `with_capacity`, `clear()`), O(n^2) scans (use maps/sets/early exit),
repeated lookups, full-collection rebuilds on unchanged input, polling and timers that can be event-driven,
blocking I/O or long locks on UI/event threads, unbounded caches/queues/logs (add caps), large copies of
snapshots, redundant redraw/repaint/damage, repeated syscalls (stat/read/exec) that can be cached or gated,
`Box<dyn>`/`Arc` churn, missing early returns, iterator chains that collect then iterate again.
Risks/bugs: `unwrap()`/`expect()`/indexing/slicing that can panic on real input, integer overflow/underflow
(`as` casts, `-` on unsigned), division by zero, lock poisoning panics, deadlock-prone lock ordering, fd/handle
or thread leaks, missing cleanup on error paths, TOCTOU file races, unchecked external input (paths, sizes,
D-Bus/Wayland/X11 data), unbounded recursion, swallowed errors that hide failures (log them via the file's
existing logging style).

## Report (required, last step)
Write `docs/swarm/opt-<UNIT>.md` (UNIT is given in your task) with a numbered list, one line each:
`N. path:line - what changed - why (cpu/ram/bug/risk)`. The count of lines is your delivered count; be honest.
Then reply in one paragraph: count delivered, files touched, anything you were unsure compiles.
