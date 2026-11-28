# j02-unwrap-audit-shell
STATUS: PARTIAL

rg non-test unwrap()/expect( in crates/flamewm-shell/src and crates/flamewm-desktop/src; fix up to 10 reachable from runtime input (fds, env, files, D-Bus), each with a test.

Cite a concrete .vendor/ precedent (path + choice) in the Result. Each production fix gets a unit test. No visual change.

## Result
| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-shell/src/osd.rs:317` | `expect("rule end")` is in CSS rule parsing; runtime-input reachability was not established. | None; no safe production fix/test pair could be justified within this pass. | Audit remains incomplete; no visual changes. |
| `crates/flamewm-desktop/src/rubber.rs:66-84` | Selection diff path propagates the callback error with `?`; no unwrap/expect in this reachable behavior. | None. | None identified. |
| `.vendor/cosmic-epoch/cosmic-settings-daemon/cosmic-pipewire/src/route.rs:50,61` | Reference choice: unwrap the PipeWire property ID as an assumed typed invariant; this does not establish safe handling for FlameWM runtime input. | Reference only; no production edit. | Reference is not an applicable precedent for safely recovering from malformed input. |
| `docs/swarm/wave15/j02-unwrap-audit-shell.md:2-` | Recorded the partial audit outcome. | Marked `STATUS: PARTIAL` and documented findings. **UNBUILT** | Audit/build/tests are incomplete. |

The production audit and requested fixes are **PARTIAL**: the available search evidence did not establish a runtime-input-reachable failure suitable for a justified fix and regression test, so no production files were changed. The reference precedent is the cosmic-pipewire route handler noted above, which assumes a valid typed property rather than recovering from malformed input. `scripts/version` was not executed because it invokes forbidden `python3`; `git` and `cargo` were not run per the brief. All edits are UNBUILT.
