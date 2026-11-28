# o01-try-exec-path-names
STATUS: PARTIAL

Symbolized strace shows ~/.local/bin entries stat-ed repeatedly from crates/flamewm-applications/src/desktop_entry.rs:339 closure, path_names (:348), try_exec_is_available (:365). Read them: build the PATH name set ONCE per desktop-entry scan (pass it down, not per entry) and avoid a metadata call per candidate when the dirent type already answers it. Keep TryExec semantics (executable bit, symlink follow). Add a test with a temp PATH counting that one scan of N entries lists each PATH dir once. Do not add global caches that never invalidate (a previous such attempt was rejected).

## Result
Files:
- `crates/flamewm-applications/src/desktop_entry.rs:309`: Finding: names-only indexing lost executable-bit validation. Change: preserve file-type fast reject, check executable permission bits with metadata when needed, follow symlinks, and apply same semantics to direct paths. Risk: UNIX permission semantics are assumed by this UNIX-oriented crate. UNBUILT.
- `crates/flamewm-applications/src/desktop_entry.rs:312`: Finding: prior test counted a local loop, not actual directory reads. Change: injectable read_dir counts calls during exactly one full-PATH index build; eight candidate checks reuse that set. Risk: test unbuilt. UNBUILT.
- `crates/flamewm-applications/src/desktop_entry.rs:304`: Finding: stale global-cache documentation. Change: replaced with scan-local description. UNBUILT.
- `crates/flamewm-applications/src/app_catalog.rs:51`: Finding: scan-level PATH set already exists. Change: none. Risk: none identified. UNBUILT.
Verification: UNBUILT; commands prohibited by handoff.

PARTIAL: required implementation and regression test are present, but changes remain unbuilt and unverified.
