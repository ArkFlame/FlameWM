# k03-startup-statx-breakdown
STATUS: OPEN

The first 5.8 s show 3912 statx calls. Using strace -f -e trace=statx (path args), group by path prefix and write docs/STARTUP_STATX.md with the top 10 prefixes; fix at most 2 redundant probes (cache or batch with one readdir) with tests.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change.

## Result
