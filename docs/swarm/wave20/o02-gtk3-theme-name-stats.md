# o02-gtk3-theme-name-stats
STATUS: PARTIAL

Symbolized strace: ~/.local/share/themes/* stats (404 at startup, e.g. Breeze-Dark/gtk-3.0 repeated 8x) come from crates/flamewm-session-core/src/appearance.rs:153-156 gtk3_theme_name closure. Read it and its callers: resolve the GTK3 theme dir once per call (single read_dir / one is_dir per candidate), and make callers compute it once per startup, not per variable. Add a test. Behavior identical.

## Result
STARTED

- `crates/flamewm-session-core/src/appearance.rs:153`, GTK3 candidate closure rescanned roots by candidate, enumerate theme roots once and test each entry's GTK3 directory once, risk: directory enumeration errors remain ignored as before; `UNBUILT`.
- `crates/flamewm-wm/src/main.rs:38`, startup resolver was invoked independently by XSettings and materialization paths, resolve theme once and pass it to both, risk: live settings continue resolving once per snapshot; `UNBUILT`.
- `crates/flamewm-session-core/src/appearance.rs:551`, existing theme selection behavior lacked scan regression coverage, add scan/selection test, risk: test was not executed; `UNBUILT`.

PARTIAL — implementation and regression test are edited; required build/tests were explicitly forbidden and remain unverified. Version script was inspected but not run because it invokes Python. Loaded routes: `flamewm-source-first` and `no-adhoc-scripts`; route ledger was not written because scope is limited to the handoff and relevant source/test files.
