V21-DONE
# L258-hunt-control-dbus

## Ownership
May edit crates/flamewm-control-dbus/src/lib.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in control D-Bus snapshot/ack paths. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Loaded route skills: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, `no-adhoc-scripts`.
- Read: `AGENTS.md`, `scripts/version`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`,
  `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`,
  `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, this unit, and the
  complete current `crates/flamewm-control-dbus/src/lib.rs`.
- Route evidence: FlameWM source-first + Rust systems; assigned narrow source-only D-Bus
  snapshot/ack defect hunt. `.vendor` reference not consulted; this ownership race is directly
  evidenced in the live source and does not require an upstream behavioral precedent.
- Defect fixed at `crates/flamewm-control-dbus/src/lib.rs:153–169`: `on_ready` staged marquee
  updates by sender, then applied them without checking current ownership. If owner A's update was
  staged before owner B began a marquee later in the same bus drain, A's stale rectangle was
  dispatched after B's begin. The trailing drain now revalidates each sender against the current
  `MarqueeOwner` and skips superseded updates.

## Completion

- Status: partial (useful production fix landed; the requested three-defect minimum was not met).
- Files changed:
  - `crates/flamewm-control-dbus/src/lib.rs` — reject staged marquee updates superseded by an
    ownership change during the same bus drain.
  - `docs/fusion/v21-units/L258-hunt-control-dbus.md` — record evidence, result, and deferred
    acceptance observations.
- Blockers: the source review established one concrete defect suitable for a safe production fix;
  no second or third defect could be confirmed strongly enough without guessing. Per brief, no test
  was written or run.
- Next worst problems found: no additional independently confirmed defect in this bounded pass.
- Future acceptance observations (not tests): deliver A's update, then let B begin before the same
  ready-drain ends; the host should retain B's rectangle and never apply A's stale rectangle.
- Route/commands: loaded the four skills above; performed bounded reads and one source edit. No
  shell commands, build, test, formatter, runtime, or git operation was run.
