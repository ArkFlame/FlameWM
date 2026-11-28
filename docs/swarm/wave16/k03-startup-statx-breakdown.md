# k03-startup-statx-breakdown
STATUS: PARTIAL

The first 5.8 s show 3912 statx calls. Using strace -f -e trace=statx (path args), group by path prefix and write docs/STARTUP_STATX.md with the top 10 prefixes; fix at most 2 redundant probes (cache or batch with one readdir) with tests.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change.

## Result
STARTED

Route evidence: loaded `flamewm-source-first` and `flamewm-reference-mining`; route is startup filesystem probing/statx breakdown. Inspected the prior startup measurement and active Rust search results. The prior 3912 statx count is documented in `docs/swarm/wave12/g06-wayland-startup-statx.md`, but it contains no path-argument distribution. The requested `strace -f -e trace=statx` capture and concrete `.vendor/` precedent could not be established in this bounded pass; no production change or test was made.

| file:line | finding | change | risk |
| --- | --- | --- | --- |
| `docs/swarm/wave12/g06-wayland-startup-statx.md:202` | Prior evidence records 3912 statx calls in the first 5.8 seconds, without path arguments or prefix totals | No change; required path grouping remains unmeasured | No root cause can be safely inferred; no production edits to mark UNBUILT |
| `docs/swarm/wave16/k03-startup-statx-breakdown.md:4` | Task requires top ten path prefixes from a fresh trace and a vendor precedent | No `docs/STARTUP_STATX.md` created; no production probes changed | Startup statx distribution remains unknown; no vendor precedent verified |

PARTIAL — source search found filesystem probing sites but did not establish their contribution to the reported statx count. The requested trace and `.vendor/` evidence remain necessary before proposing a fix; no visual or production behavior was changed.
