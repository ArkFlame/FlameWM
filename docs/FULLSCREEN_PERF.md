# Fullscreen perf harness (scripts/fullscreen-perf)

Scoped, passive measurement for the fullscreen/gaming campaign (G38). It reads `/proc` for a fixed
window while the grid client or game is already running. It never drives input and never triggers a build.
The verdict is a composition (share of CPU and wakeups per process), not an absolute CPU number.

## Use

1. Start the workload (grid client or game) and note the PIDs of the compositor, Xwayland and shell.
2. Run one baseline and one candidate, each with N >= 5 samples of a 10 s window:

```
scripts/fullscreen-perf run --label base --pids compositor=PID,xwayland=PID,shell=PID \
  --workload tf2-640x480 --resolution 1280x800 --backend xwayland-emulated \
  --samples 5 --window 10 [--profile-file PATH] [--log PATH]
scripts/fullscreen-perf compare base cand
```

`--profile-file` is `$FLAMEWM_PROFILE_DIR/<process>.profile.log`. `--log` is a captured stderr with
`FLAMEWM_PROFILE_COMPOSE=1` lines. Only counter and profiler lines appended during each window are kept,
at most 50 per sample.

Output root: `$FULLSCREEN_PERF_OUT` (default `$HOME/.cache/fullscreen-perf`), outside the repo.

## Outputs

- `<root>/<label>/meta.env`: workload, resolution, backend, window, samples, pid names, kernel,
  clock ticks, git sha, dirty file count, and `bin_sha256_<name>` for each process.
- `<root>/<label>/samples.csv`: one row per sample and process. Columns: utime/stime/cpu ticks, PSS kB,
  threads, fds, voluntary context switches (wakeups) and wakeups per second.
- `<root>/<label>/counters.txt`: bounded profiler and counter lines per sample.
- `<root>/cand/summary.csv`: per-process mean and sd for each metric, and CPU and wakeup shares for both runs.

`compare` prints one line per process: CPU share base to cand, cpu ticks and wakeups/s as mean+-sd
with delta %, and PSS kB.

## Refusals

`compare` exits 1 without a result when any of these differ: workload, resolution, backend, window,
pid names (process roles), clock ticks, or kernel. It also refuses when either run has fewer than 5
samples. Resolution and backend are declared by the operator, not measured. Git sha and binary hashes are
recorded and expected to differ, so they do not block a comparison.

## Known limits

- PSS is a level, not a rate. Its sd is across samples only.
- Per-process cpu ticks come from `/proc/<pid>/stat`, which includes exited threads of that process.
- Span-level composition (which subsystem inside the compositor) comes from the profiler's own report.
  This harness passes the counter lines through and does not rank spans yet. That is the next step.
