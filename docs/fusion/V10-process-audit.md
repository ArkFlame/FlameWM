# V10 process and disk audit (read-only)

Scope: repo `/run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender`. No process was signalled, no file deleted, no cargo or git mutation. Evidence: `ps -eo`, `/proc/<pid>/{cwd,exe,cmdline,status}`, `du -sh`.

## 1. Gate state

- No `cargo`, `rustc`, `rust-analyzer`, `nextest` or project test binary is running. `pgrep -f 'cargo|rustc|rust-analyzer|flamewm|target/debug|target/release|nextest'` matched only the watchdog and MCP processes listed below.
- Result: no active gate. Nothing is classified "active gate".

## 2. Project-owned processes

Ancestry is shown as `pid(cmd)` from the init side down to the process.

| PID | PPID | Start (lstart) | cwd | Cmdline (cut) | Children | Class | Proposed graceful action |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1219363 | 3264 (konsole, started 2026-11-20 10:09) | 2026-12-07 11:34:06 | flamewm-webrender | `/usr/bin/zsh` | 2141886 (claude) | active: interactive shell of the current Claude session | none; close its konsole tab with `exit` when the session ends |
| 2141886 | 1219363 | 2026-12-09 16:07:45 (elapsed 1d 01h) | flamewm-webrender | `claude` (2.1.340) | 2142125, 2142126, 2142127, 2142128, 2142267, 2142278, 2142285, 2142333 | active: session owner, do not kill | `/exit` in its terminal; the MCP children exit with it |
| 2142125 | 2141886 | 2026-12-09 16:07:47 | flamewm-webrender | `npm exec chrome-devtools-mcp@latest --browserUrl=http://127.0.0.1:9222` | 2142257 (sh) to 2142258 (node chrome-devtools-mcp) | active: MCP helper of 2141886 | exits with 2141886 |
| 2142126 | 2141886 | 2026-12-09 16:07:47 | flamewm-webrender | `node .../mongodb-mcp-server --readOnly` | none | active: MCP helper | exits with 2141886 |
| 2142127 | 2141886 | 2026-12-09 16:07:47 | flamewm-webrender | `uv tool uvx arxiv-mcp-server` | 2142215 (python3.13 arxiv-mcp-server) | active: MCP helper | exits with 2141886 |
| 2142128 | 2141886 | 2026-12-09 16:07:47 | flamewm-webrender | `node context-mode/2.2.4/server.mjs --agent claude-code` | none | active: MCP helper | exits with 2141886 |
| 2142267 | 2141886 | 2026-12-09 16:07:48 | flamewm-webrender | `node tools/gamebanana-mcp/dist/index.js` | none | active: MCP helper | exits with 2141886 |
| 2142278 | 2141886 | 2026-12-09 16:07:48 | flamewm-webrender | `node tools/codex-image-mcp/index.mjs` | none | active: MCP helper | exits with 2141886 |
| 2142285 | 2141886 | 2026-12-09 16:07:48 | flamewm-webrender | `node ArkFlame/codex-mcp/dist/src/cli.js serve` | none | active: MCP helper | exits with 2141886 |
| 2142333 | 2141886 | 2026-12-09 16:07:48 | flamewm-webrender | `node ArkFlame/claude-opencode-mcp/dist/index.js` | none | active: MCP helper | exits with 2141886 |
| 1005932 | 1678 | 2026-12-07 10:59:07 (elapsed 3d 06h) | flamewm-webrender | `socat UNIX-LISTEN:/tmp/.X11-unix/X0,fork ABSTRACT-CONNECT:/tmp/.X11-unix/X0` (state SN) | none | unclear: X11 socket relay, cwd is this repo; owner not established | leave alone; SIGTERM only after confirming no X session uses display :0 |
| 2465124 | 1678 | 2026-12-09 17:18:00 (elapsed 1d 00h) | flamewm-webrender | `timeout 40 bash /tmp/flamewm-x11-watchdog.AAlFlH/bin/flamewm-session-wrapper` | 2465125 (bash wrapper, state S) to 2465147 (bash flamewm-session) | obsolete: a 40 s timeout wrapper alive for a day | confirm `/tmp/flamewm-x11-watchdog.AAlFlH` is not in use, then `kill -TERM 2465124` (children follow; never `-9`) |
| 2465125 | 2465124 | 2026-12-09 17:18:00 | flamewm-webrender | `bash .../flamewm-session-wrapper` | 2465147 | obsolete (child of 2465124) | goes with 2465124 |
| 2465147 | 2465125 | 2026-12-09 17:18:02 | flamewm-webrender | `/bin/bash .../flamewm-session` | none | obsolete (child of 2465124) | goes with 2465124; verify no flamewm X session is open first |

Shells (not this repo, listed because they were counted as jobs): 15800 zsh (cwd `Server 26.2`), 15618 zsh (`Velocity`), 1272159 zsh (`SIU`), 2099139 zsh (`LinsaFTW/opencode`), 1734616 zsh (`FlameMC-Canvas`, owns claude 1645972). All are under konsole 3264 and are not ours; leave alone.

Not ours (other repos, do not touch): sleep holds in `/run/media/linsaftw/SDD/work/tools/b7-bots/testserver-C` and `testserver-E` (PIDs 2014390, 2023208, 2320519, 2383229, 2418245, `sleep 2147483647`); `node /tmp/claude-1000/.../bench/mock.mjs` (19197, cwd LinsaFTW/opencode); `bun /tmp/opencode/floor.ts` (1566798); Chromium renderers under `LinsaFTW/SIU`; `codex app-server` (1410026, 3119804); `opencode serve` and its context-mode children (83332, 292386, 292735, 297872, 298270, 298558); a `[codex] <defunct>` zombie under 1734616.

Note on the user's "3 shells": the flamewm-related jobs are one zsh (1219363), one Claude session (2141886) with its ten MCP helpers, the X11 relay 1005932, and the stale watchdog 2465124 tree. Only the watchdog tree is obsolete.

## 3. Disk

Sizes from `du -sh`. Nothing has been deleted.

In-repo build outputs (all gitignored by `.gitignore` lines `/.target*/` and `/target-*/`):

| Path | Size | Notes | Safe to remove? |
| --- | --- | --- | --- |
| `.vendor/` | 2.7G | read-only reference | NO |
| `.target/` | 25G | debug 1.3G, release 7.9G measured; remaining ~15.8G in other subdirs, not inspected | candidate, after gate idle is confirmed |
| `.target-package/` | 2.0G | debug 1.4G, release 637M | candidate (package build output) |
| `target-rel/` | 8.4G | debug 4.3G, release 4.1G | candidate; check `docs/BUILD_TARGETS.md` that it holds no benchmark baseline first |
| `.target-j02/` | 295M | | candidate |
| `.target-monitor-shell/` | 292M | | candidate |
| `target-shared/` | 407M | | verify it is not a shared baseline first |
| `target-bin/` | 1.1M | | keep (small) |
| `tools/x11-resize-drive/target/` | 42M | tool build output | candidate |

Cargo cache outside the repo:

| Path | Size | Notes | Safe to remove? |
| --- | --- | --- | --- |
| `/home/linsaftw/.cache/cargo-target/` | 27G total | | |
| `.../debug/` | 23G | deps 21G, build 1.2G, examples 556M; no dep file older than 14 days at top level | candidate; rebuild cost is high |
| `.../debug/examples/` | 556M | | candidate |
| `.../release/` | 3.9G | build 2.0G, deps 2.0G | candidate |
| `.../tmp/rfs-transfer-*` | 201M (8 dirs x 9.1M shown) | transient transfer dirs | candidate |
| `.../flamewm/` | 28K | | keep |

Shared SDD scratch (`/run/media/linsaftw/SDD/tmp`, 38G total). The path `/run/media/linsaftw/SDD/tmp/opencode-targets` does not exist here; the scheduler's `pk-canonical` set is also absent.

| Path | Size | Safe to remove? |
| --- | --- | --- |
| `sgx-soak/` | 17G (g4h, g4i, s8fix about 1.1G each) | candidate; confirm no run in progress |
| `sgx-smoke-r4/` | 7.2G | candidate |
| `flame-release/` | 2.8G | candidate |
| `flame-upstream-merge/` | 1.9G | candidate |
| `opencode-optimization/` | 1.9G | candidate |
| `flame-proof-0/` | 1.8G | candidate |
| `live-accept/` | 1.4G | verify first: name suggests an acceptance run |
| `flamewm-snap-target/` | 966M | candidate |

Total candidate bytes are not summed here because some paths are unverified. The largest safe-looking wins are `sgx-soak/` (17G), `.target/` (25G), `target-rel/` (8.4G), and `~/.cache/cargo-target/debug/` (23G, but costly to rebuild).

## 4. Proposed actions (none executed)

1. Terminate the obsolete watchdog tree 2465124 with `kill -TERM 2465124` after confirming its temp dir and any flamewm X session are idle.
2. Confirm the owner of socat 1005932 before touching it.
3. Let session 2141886 end with `/exit`; do not kill it.
4. Disk: once no gate is running, remove the in-repo `.target-j02/` and `.target-monitor-shell/` and `~/.cache/cargo-target/tmp/rfs-transfer-*` first (smallest risk), then review `sgx-soak/` and the cargo debug cache.
5. Do not delete `.vendor/`, `.git/`, `docs/` baselines or anything `docs/BUILD_TARGETS.md` names as a baseline.
