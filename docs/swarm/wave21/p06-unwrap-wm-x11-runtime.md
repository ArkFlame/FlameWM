# p06-unwrap-wm-x11-runtime
STATUS: PARTIAL

rg non-test unwrap()/expect( in crates/flamewm-wm-x11/src and flamewm-ui-x11/src reachable from X events or settings input; fix up to 10 with typed handling and a test each.

Cite a .vendor/ precedent or say none exists. Pure moves keep behavior identical; include_bytes/include_str paths need one more ../ per subdirectory. No visual change. Never run cargo; mark edits UNBUILT.

## Result
STARTED

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-wm-x11/src/event_pump.rs:43` | Infallible wrapper used `expect` in the event pump reachable from X events. | Replaced the panic path with exhaustive handling of `Infallible`; added `infallible_convenience_returns_none_for_empty_source` at line 312. UNBUILT. | No behavior change expected; test/build not run. |
| `crates/flamewm-ui-x11/src/lib.rs:561` | Remaining apparent production-path `expect` is inside a `#[test]` module; other matches found in test/support code. | No change; no non-test unwrap/expect reachable from UI X events or settings input found. UNBUILT. | Search-only finding; no compile/runtime verification. |

No relevant `.vendor/` precedent was applicable: this change handles an uninhabited Rust error type rather than an X11 semantic. PARTIAL — the in-scope production unwrap/expect was replaced with typed exhaustive handling and a focused regression test; no visual behavior changed. Build and tests were not run as required, so all edits remain UNBUILT.
