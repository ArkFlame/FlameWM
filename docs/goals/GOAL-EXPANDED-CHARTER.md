# Expanded overnight charter

Extends `GOAL-OVERNIGHT-PERF.md`; its hard rules (no builds, tests, commits or uploads) still apply.

## Aim
A fast, simple, responsive desktop of KDE Plasma's quality and breadth: extreme performance, extreme visuals,
extreme customization. Judged by what the user sees and feels, not by units closed.

## Tracks (30 agents: 20 performance, 10 support)
| Track | Outcome | Done when |
|---|---|---|
| Performance | Lower idle wakeups, per-frame CPU, RAM | Ledger unit landed and reviewed |
| Bugs | Real defects found by reading code, including CHANGELOG known issues | Root cause and fix landed |
| Resilience | No panic, hang or black screen from a failing client, helper or device | Failure path handled |
| Responsiveness | Windows and popups open without visible delay | Blocking work removed from open paths |
| Compile time | Smaller crates and modules, chosen from measured build timings | Split landed, public API unchanged |
| Simplicity | Dead and duplicate code removed | Less code, same behaviour |
| Visuals | Gaps against Plasma in sharpness, motion, consistency | Fix landed, cost stated |
| Customization | Gaps against Plasma settings | Small, complete options |
| Review | Compile errors and behaviour changes in landed diffs | Every diff reviewed |

## Priority when tracks compete
1. Crashes, data loss, black screen. 2. Visible bugs. 3. Responsiveness. 4. Idle and per-frame cost.
5. Simplicity and compile time. 6. Visuals. 7. Customization.

## Limits
- Visual and option changes are allowed when they are improvements the ledger names, so the user can veto them.
- Nothing is compiled, so prefer small, self-contained changes; a module split is one owner, one crate at a time.
- Track everything in `OVERNIGHT-PERF-LEDGER.md` (ids: U perf, B bug, M module, V visual, C customization).
