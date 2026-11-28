#!/usr/bin/env bash
set -Eeuo pipefail
trace="$(mktemp)"
trap 'rm -f "$trace"' EXIT
cat >"$trace" <<'TRACE'
123 100.000000 epoll_wait(3, [], 8, -1) = 0
123 106.000000 epoll_wait(3, [], 8, -1) = 0
123 107.000000 statx(AT_FDCWD, "x", 0, STATX_ALL, {}) = 0
123 111.000000 ppoll([], 1, NULL, NULL, 8) = 0
TRACE
result="$(awk -v rss=42 -v start=106 -v duration=5 '
  $2 + 0 >= start {
    if ($0 ~ /(epoll_wait|epoll_pwait|ppoll)\(/) wakeups++
    if ($0 ~ /statx\(/) statx++
  }
  END {printf "{\"idle_rss_kb\":%d,\"wakeups_per_s\":%.1f,\"statx_per_s\":%.1f}", rss, wakeups/duration, statx/duration}
' "$trace")"
[[ "$result" == '{"idle_rss_kb":42,"wakeups_per_s":0.4,"statx_per_s":0.2}' ]]
printf 'PASS: steady-state syscall window excludes warmup records\n'
