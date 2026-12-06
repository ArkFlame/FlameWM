# FlameWM: reuse, duplication and architecture-level performance

Status: research note, read-only pass over the source tree. No code was edited, nothing was committed.
Scope: UI, render, startup and shell-script paths, plus `Cargo.toml` release profile and duplicate
dependencies. Line numbers were read from the working tree at the time of this pass; files
under active edit by other agents (see `git status`) may have moved.

## Method and limits

- Composition-first, per `.agents/skills/scoped-perf-tests/SKILL.md`. Shares below are estimates of
  the relevant path from code reading and the few timings listed in section 7. No profiler run was
  made for this note, so every share is marked `est.` and needs a one-second scoped sample before it
  decides an order of work.
- Search used `rg` over `crates/`, `scripts/` and `Cargo.toml`, `cargo tree -d --offline`, and
  `sed` reads of the specific sites. The repo's own `scripts/find-dup-blocks` produced no output in
  this environment, so no block-level clone count is claimed.
- Coverage is partial. Sleep-poll loops were checked by name and by the `thread::sleep` sites that
  came back; the 186-file grep for `sleep(` was too broad to audit line by line.
- `docs/ARCHITECTURE.md` section 9 already records the compile-time inventory; this note does not
  repeat it.

## 1. Top 10 (ranked by impact times confidence, then by risk)

| # | Finding | Share (est.) | Size | Risk | Gate |
|---|---|---|---|---|---|
| 1 | Fontconfig subprocesses: 3 separate helpers, one unbounded, two with sleep-poll loops | low single-digit % of picker/font-change path; terminal first-open blocks its loop | S | low | unit test with fake `fc-list`/`fc-match`; settings picker test |
| 2 | Five "bounded subprocess" helpers; `probe.rs` copy never kills a wedged child | startup-path correctness; no steady-state share | S | low | extend `output_bounded_gives_up_on_hung_commands` to assert reaped child |
| 3 | Two compiled copies of the start-menu view (`async_projection/start_view.rs`, `app/start_view.rs`) | maintenance; per-open projection cost unknown | M | medium | `cargo test -p flamewm-shell` + start-menu scenario screenshot |
| 4 | Two text/glyph stacks: `flamewm-render-core/src/glyphs.rs` and `flamewm-wm-wayland/src/font.rs`, each with its own font search and glyph cache | titlebar text path, est. 5-15% of Wayland frame CPU (estimate, unmeasured) | M | medium | glyph pixel-identity tests; titlebar screenshot diff |
| 5 | Wayland title font is located synchronously on first titlebar paint (up to 5 candidates x depth-4 walk) | first-frame latency; one-time | S | low | timing log at first paint; startup_diag stage order test |
| 6 | Live backdrop hashes every captured pixel byte-serially each refresh (FNV-1a) | est. 1-4% of backdrop path while a translucent window overlaps; capture round-trip likely dominates | S-M | low | `hash_pixels` unit test kept; scoped 1 s drag sample |
| 7 | Scroll/list model spread over about 20 files; thumb, drag and ease math exists at least twice | low; correctness drift risk | M | medium | explorer scroll tests + ui-core virtual list tests |
| 8 | Release profile: `opt-level = "s"` on the shell, desktop, wm, settings and app crates that also carry hover/projection work | unknown; needs A/B composition sample | S (config) | medium | scoped 1 s hover sample, opt 3 vs s |
| 9 | Duplicated primitives: hex color parsers (4), FNV-1a (4), IBM Plex default name (9 sites), escape/quote (5) and unescape (4) helpers | build/maintenance; no runtime share | S each | low | one test per shared owner |
| 10 | Shell session chain functions (`chain_*`, 13 names) defined twice in `flamewm-session-wrapper` and `flamewm-wayland-session` | startup ordering risk | S-M | medium | `scripts/tests/wayland-session-matrix.sh`, `scripts/test-session-fallbacks` |

Ranking note: #4 has the largest share, but it is also the highest-risk change and needs a sample
first. #1, #2 and #5 are cheap and sit on the startup or UI-thread path, so they go first.

## 2. Duplicated logic across crates

### 2.1 Fontconfig and bounded subprocess helpers (finding 1, 2)

Three `fc-*` call sites each build their own process handling:

| Site | What it does | Timeout | Wait |
|---|---|---|---|
| `crates/flamewm-settings/src/installed_fonts.rs:132-160` (`run_fc_list`) | `fc-list : family`, reads stdout on a thread | `FC_LIST_LIMIT` | `try_wait` plus `sleep(10 ms)` loop |
| `crates/flamewm-render-core/src/glyphs.rs:228-258` (`preferred_font_file`) | `fc-match -f ...`, 3 s bound | 3 s | `try_wait` plus `sleep(5 ms)` loop |
| `crates/flamewm-terminal/src/settings.rs:81-84` (`discover_mono_fonts`) | `fc-list :spacing=mono family` via `.output()` | none | blocking; cached once by `OnceLock` |

The terminal copy has no deadline. A wedged fontconfig stalls the terminal's first font-picker open
for as long as fontconfig takes, which is on the UI thread. The render-core copy runs `fc-match` for a
title font path; its 5 ms poll wakes every 5 ms for the duration of the match. (Its callers were
not traced.)

Other bounded helpers that do the same job:

- `crates/flamewm-wm/src/bin/flamewm-session/session_env.rs:317` `output_bounded`: drains both pipes on
  threads, polls with a deadline, kills on timeout.
- `crates/flamewm-wm-wayland/src/probe.rs:502` `output_bounded` (used by `busctl`, `PROBE_TIMEOUT`):
  spawns a thread that calls `wait_with_output` and `recv_timeout` on the channel. On timeout it
  returns `None` and never kills the child, so a wedged `busctl` keeps running and its waiter thread
  is never released. This is a real defect, not only duplication. See finding 2.
- `crates/flamewm-explorer/src/dndext.rs:127` `run_with_timeout`: the most complete version. It uses
  a pidfd for event-driven waiting and drains pipes on threads, so it has no sleep loop.

Proposal: one `flamewm-proc` (or a module in `flamewm-platform`) with
`run_bounded(program, args, timeout) -> Result<Output, ProcError>`, implemented as the explorer's
pidfd version, with a kill and reap on the deadline path. Then:

- terminal, settings and render-core call it (fixes the missing deadline in terminal);
- probe.rs and session_env.rs both call it (fixes the leak);
- fontconfig results are cached in one place (`FontCatalog`): one `fc-list` per process, one
  `fc-match` per family, as `installed_fonts` and `glyphs` each already do for their own lists.

Measured on this machine (single run, cold-ish cache): `fc-list :spacing=mono family` 30 ms,
`fc-list : family` 19 ms, `fc-match` for a family 17 ms, one font-directory walk at depth 4 of the
same roots 15 ms. These are wall times for a single process and are used only to size the path,
not as a verdict.

Risk: low. Callers keep their own fallbacks (`installed_fonts` already falls back to a file scan).
Test gate: a fake program that sleeps past the deadline must be killed and reaped (extend
`flamewm-wm/src/bin/flamewm-session/tests.rs:455`), and the probe test at `probe.rs:609` must assert
the child is gone.

### 2.2 Two glyph and font stacks (finding 4, 5)

- `crates/flamewm-render-core/src/glyphs.rs` (1145 lines): fontdue `Font`, global
  `FONT: Mutex<Option<Option<FontCache>>>` (line 201), `HashMap<(char, u32), GlyphEntry>` plus a
  separate `advances` table, byte cap `GLYPH_BYTE_CAP = 8 MiB` (line ~125), entry cap `CACHE_LIMIT`,
  and LRU eviction by a full `min_by_key` scan over the map (`evict_for_glyph`). The scan is O(n)
  per eviction, and with 1024 entries every insert past the cap costs a full pass. Small, but it
  is on the glyph-miss path.
- `crates/flamewm-wm-wayland/src/font.rs`: its own `FONT: Mutex<FontSlot>` (line 43),
  its own `search_roots()` and `find()`, its own `CANDIDATES` (IBMPlexSans, NotoSans, DejaVuSans,
  LiberationSans, Cantarell; lines 10-16), and `HashMap<(char, u32), Arc<Glyph>>` with a
  `CACHE_LIMIT` entry cap but no byte budget.
- `crates/flamewm-render-core/src/glyphs.rs:15` repeats the same IBM Plex candidate name. The
  X11/Xft side does not use these at all; it goes through fontconfig and `flamewm-render-x11/src/xft`.

So the codebase has three text stacks: Xft (X11 chrome), `glyphs.rs` (render-core, used by the
soft/compiled renderer), and `font.rs` (Wayland titlebar). The first two both start from fontconfig
or a file search and both cache per (char, size). They differ only in cache policy.

Proposal: move font discovery to render-core as `FontCatalog::title_font(family)` (one candidate
list, one search, one fc-match through the shared helper in 2.1). Give `font.rs` a thin wrapper
that calls `render-core::glyphs`, and drop its cache. Use one byte-capped LRU with an O(1) or
bucketed eviction instead of the full scan. Estimated share: the Wayland titlebar text path is
the biggest per-frame text consumer in a window-heavy session; the estimate of 5-15% of Wayland
frame CPU is unmeasured and should be checked with the scoped one-second titlebar sample before
this is scheduled.

Risk: medium. Titlebar pixels are compared in tests (`render/decoration_tests.rs`,
`render/outline_tests.rs`). The move changes nothing if the same font file is chosen.
Gate: the existing glyph tests (`glyphs.rs:983-1082` cover eviction and trim) plus a titlebar
screenshot compared before and after on the same font.

### 2.3 Two start-menu view modules (finding 3)

Both modules are compiled:

- `crates/flamewm-shell/src/async_projection.rs:24` declares `mod start_view;` and re-exports it
  (`pub use start_view::*`), giving `async_projection/start_view.rs` (576 lines).
- `crates/flamewm-shell/src/app.rs:58` declares `mod start_view;`, giving `app/start_view.rs`
  (581 lines). `app/tests.rs:11` runs an `include_str!("start_view.rs")` source-scan test against it.

A line diff of the two shows about 1000 changed lines, so they diverged rather than being an exact
copy. Which one the live launcher calls must be settled by reading `launcher.rs:272`
(`schedule_visible`) and the async projection entry points. Only one should survive. This is the
largest pure-duplication block found in the UI crates.

Proposal: pick the async projection as owner (it is the one the launcher schedules), port the
`app/start_view.rs` controller calls onto it, and delete the other. Size M. Risk medium: the start
menu's ordering and icon-async behaviour must be preserved. Gate: `cargo test -p flamewm-shell`,
plus a start-menu open with a typed query, screenshot read and compared before and after.

### 2.4 Scroll, list and thumb math (finding 7)

Scroll state and geometry exist in at least these places:

- `crates/flamewm-ui-core/src/virtual_list.rs:14` `visible_range`.
- `crates/flamewm-explorer/src/scroll.rs`: `max_lead` (14), ease (25), `thumb_length` (105),
  `thumb_geometry` (112), `drag_origin` (121). These are the list maths for the explorer.
- `crates/flamewm-explorer/src/app/scroll.rs:5` `spawn_frame_ticker`, a request-driven ticker. It
  is not a polling loop: it sleeps once per request, then runs `on_tick`.
- `crates/flamewm-ui-x11/src/surface_runtime.rs:516` and `:553` `scroll_offset` / `set_scroll_offset`.
- `crates/flamewm-render-core/src/model/interaction.rs:99` and `:124`: the core `ScrollState`.
- `crates/flamewm-render-x11/src/app/scroll.rs` (the X11 renderer's own scroll path).
- `crates/flamewm-terminal/src/screen.rs`, `crates/flamewm-assistant/src/model.rs`,
  `crates/flamewm-settings/src/view.rs`, `crates/flamewm-shell/src/app/start_view.rs` each keep
  their own offset handling.

Proposal: one `ScrollModel` in `flamewm-ui-core` (offset, clamp, thumb geometry, drag origin, ease
step), used by the explorer, settings and start menu. Terminal and assistant keep their own
scrollback logic (it is a different model). Size M. Risk medium. Gate: explorer scroll tests and
`virtual_list` tests, plus a one-second drag sample on the explorer list before and after.

### 2.5 Rounded-shape coverage (checked, partly duplicated)

Rounded-corner coverage is computed in three places:

- `crates/flamewm-render-core/src/outline.rs:34` `inside_rounded` and `:88` `rounded_rect_sdf`
  (SDF, used by `ring_coverage_sdf`).
- `crates/flamewm-render-x11/src/native/coverage.rs:21` `build_coverage` / `:32`
  `build_coverage_scaled`, and `native/rounded.rs` (65 lines).
- `crates/flamewm-render-core/src/soft.rs` (corner-radius leaves corner empty, test at 368).

I did not confirm that these three produce the same anti-aliasing. If they do not, the X11 and
soft paths disagree at corners. Proposal: one `rounded_coverage(radius, w, h)` in render-core and
have the X11 coverage builder call it. Size M, risk medium (anti-aliasing change is visible).
Gate: pixel-level test that the three agree on a radius grid, then a corner screenshot.

No separate gradient or border rasterizer duplicate was found by name. `rg` for `gradient` returned
no production function.

### 2.6 Color, hash and token primitives (finding 9)

- Hex colour parsers (production, not tests): `crates/flamewm-api/src/color.rs:5`
  (`parse_hex_rgb`) and `:12` (`parse_hex_u32`); `crates/flamewm-terminal/src/themes.rs:140`
  (`parse_hex`); `crates/flamewm-settings/src/tables.rs:298` (`parse_hex_color`);
  `crates/flamewm-render-compiler/src/compile/values.rs:172` (`parse_color_literal`). Four
  parsers; their handling of a leading `#` was not compared line by line. Proposal: `flamewm-api::color` as the one owner
  with explicit `#`-optional parsing; the terminal and settings parsers become calls. Size S.
- FNV-1a: `crates/flamewm-render-core/src/lib.rs:57` (`fnv1a64`);
  `crates/flamewm-render-compiler/src/utilities.rs:285` (`fnv_bytes`, const);
  `crates/flamewm-image-core/src/decode_cache.rs:154` (`fnv1a`);
  `crates/flamewm-render-x11/src/external_drawable.rs:85` (`external_content_hash`, word-tail aware);
  `crates/flamewm-render-x11/src/app/live_backdrop.rs:142` (`hash_pixels`, byte serial).
  Proposal: one word-at-a-time `fnv1a64` in render-core (or a tiny shared module) that
  `external_content_hash` and `hash_pixels` call. See finding 6 for the performance angle. Size S.
- The IBM Plex Sans default family name is a literal in about nine places:
  `flamewm-shell/src/settings_projection/mod.rs:29` (`DEFAULT_FONT_FAMILY`),
  `flamewm-api/src/settings_groups.rs:173`, `flamewm-skin/src/typography.rs:34`,
  `flamewm-platform/src/settings/product.rs:324`, `flamewm-xsettings/src/lib.rs:62`,
  `flamewm-settings/src/installed_fonts.rs:17` (`DEFAULT_FAMILIES`),
  `flamewm-render-x11/src/xft/backend.rs:109` and `xft/backend_measure.rs:78-79`,
  `flamewm-wm-x11/src/chrome.rs:931` (comment). Proposal: one `DEFAULT_FONT_FAMILY` in
  `flamewm-api`, re-exported. Size S, risk low.

### 2.7 Quoting, escaping and unescaping (finding 9)

- Quote: `flamewm-assistant-core/src/openai.rs:395` (JSON string quoting),
  `flamewm-terminal/src/store.rs:82`, `flamewm-api/src/failure_record.rs:175` (`quote`) and `:196`
  (`quote_names`), `flamewm-applications/src/launch_feedback.rs:272` (`quote_field`),
  `flamewm-remote-fs/src/shell.rs:6` (shell quoting, correct to differ), `flamewm-x11-canary/src/output.rs:5`
  (`json_str`).
- Unescape: `flamewm-integrations-linux/src/audio_protocol.rs:246`,
  `notification_history.rs:378`, `removable_mounts.rs:178` (`unescape_mount`), and
  `flamewm-terminal/src/suggest.rs:276`.

Only the JSON quote helpers (openai, canary `json_str`) and the notification/audio unescape pair
look like the same rule. Shell and desktop-Exec quoting must stay separate. Proposal: a shared
`json_escape` in one crate, with a per-format test each; do not merge the shell or Exec rules.
Size S, risk low for JSON, medium for the rest (wire formats).

### 2.8 Log and stage-line formatters (finding in section 3)

- `crates/flamewm-wm-wayland/src/startup_diag.rs:184` `stage_text` and `:333` `stage_line`
  (documented field order, pinned by a test in `main.rs:864`).
- `crates/flamewm-session-core/src/diagnostics.rs:318` `log_line`.
- `crates/flamewm-api/src/failure_record.rs:127` `to_log_line`.
- `scripts/flamewm-wayland-session:595` `log()` and `:601` `stage()`.

Proposal: one stage/log line owner in `flamewm-session-core`, with the Wayland field order kept
as its contract. Size S-M. Risk medium: the stage text is parsed by the startup matrix; keep the
field order byte-identical.

### 2.9 Duplicate dependency versions (`cargo tree -d --offline`)

Duplicates: `x11rb` 0.13.2 and 0.14.0; `calloop` 0.13.0 and 0.14.4; `rustix` 0.38.44 and 1.1.4;
`thiserror` 1.0.69 and 2.0.21; `syn` 2.0.119 and 3.0.5; `hashbrown` 0.15.5 and 0.17.1; `miniz_oxide`
0.8.9 and 0.9.1; `getrandom` 0.3.4 and 0.4.3; `digest`/`crypto-common`/`block-buffer` (two each).

`x11rb` 0.13.2 and `calloop` 0.13.0 come from the smithay and winit pins; the workspace uses 0.14.
Both are upstream-blocked (already recorded in `ARCHITECTURE.md` section 9). Nothing in this repo
to change. Runtime impact is one extra protocol copy in the Wayland binary, not a frame cost.

### 2.10 Shell session scripts (finding 10)

`scripts/flamewm-session-wrapper` (21 functions) and `scripts/flamewm-wayland-session` (46) both
define the `chain_*` state machine: `chain_works`, `chain_wait`, `chain_supervisor`,
`chain_recover`, `chain_record`, `chain_now_ms`, `chain_ms`, `chain_guard_trip`, `chain_forward`,
`chain_degraded`, `chain_clear_guard`, `chain_cause`, plus `make_private_runtime_dir`. Thirteen
names defined in both files. Proposal: `scripts/lib/session-chain.sh`, sourced by both. Size S-M.
Risk medium: this is the startup fallback chain. Do not start this until the in-flight edits to
these two scripts (listed as modified in `git status`) have landed. Gate:
`scripts/tests/wayland-session-matrix.sh` and `scripts/test-session-fallbacks`.

## 3. Hot-path findings

### 3.1 Live backdrop per-refresh hash (finding 6)

`crates/flamewm-render-x11/src/app/live_backdrop.rs:142` hashes the captured target byte by byte
with FNV-1a (`bytes.iter().fold(...)`). It runs on every refresh at `factor` downscale,
`BLUR_DOWNSCALE = 4` (`backdrop/blur.rs:6`), so it scans `(w/factor)*(h/factor)*4` bytes. The
refresh cadence is `LIVE_INTERVAL = 50 ms` (`live_backdrop.rs:26`) and is driven by XDamage and
geometry changes (`window_backdrop.rs:262`, `:540`), so it does not tick idle.

Share estimate: the hash is serial (one multiply per byte, dependent chain), so it costs roughly
one byte per few cycles. At 20 Hz over a 320x200 reduced target that is about 256 KB per refresh,
well under a millisecond. The capture (`capture_drawable_rect`, line 395) is the likely larger
cost, plus the blur on change. Estimate: hash 1-4% of the backdrop path,
capture and blur the rest. Unmeasured.

Proposal: keep the hash for correctness, but make it word-at-a-time (as
`external_content_hash` already does) and, better, skip the capture entirely when the damage
tracker reports no change under the window (this removes the hash and the capture together).
Size S (word-at-a-time) and M (damage-gated skip). Risk low. Gate: `hash_pixels` tests at
`live_backdrop.rs:931-936` stay; add a damage-gated skip test; scoped one-second drag sample.

### 3.2 Per-frame allocations (counted, not profiled)

Token counts of `format!`, `to_string`, `to_owned`, `.clone()`, `vec![`, `Vec::new`, `collect` in
frame files (crude, not per frame): `flamewm-wm-wayland/src/state/mod.rs` 40,
`render/dock_backdrop.rs` 25, `flamewm-render-x11/src/app/surface_backdrop.rs` 24 (also 29 blur
mentions), `render/mod.rs` 19, `render/titlebar.rs` 15, `flamewm-render-x11/src/app/damage_plan.rs`
16, `app/live_backdrop.rs` 10.

These counts do not show which allocations run per frame. The next step is a scoped one-second
sample of the allocator in the Wayland frame loop (`render/stage_timers.rs` already has a
`report` that ranks stages by share), then fix the top share. No allocation fix is proposed here
without that sample.

### 3.3 Fontconfig in the picker and terminal (see 2.1)

The terminal's `discover_mono_fonts` runs `fc-list` once per process, which is fine for cost but
unbounded for hangs. `installed_fonts::installed_families` runs `fc-list` (19 ms measured) when the picker
is built; whether it is cached between opens was not traced. If it is not, reusing the
`FontCatalog` from 2.1 removes that cost on every reopen.

### 3.4 Checked, no finding

- Shell timers (`flamewm-shell/src/app/timers.rs`) are deadline-driven with one shared reactor
  wake (`publish_wake`); a hidden taskbar clock and a hidden dock do not keep waking (tests at
  `timers.rs:431`).
- Explorer glide ticker (`app/scroll.rs:5`) runs only on requests.
- Wayland frame scheduling has no idle paint timer: `state/frame_pacing.rs:24` `plan_frame` and
  `:61` `arm_retry`, consistent with `ARCHITECTURE.md` section 8.
- Dock backdrop (`render/dock_backdrop.rs`) caches its blurred capture and checks a stamp per frame
  (`:129-151`), so the blur is not repeated on paced paints.
- Blur implementations: `flamewm-render-x11/src/backdrop/blur.rs:48` delegates to
  `accel::blur_rgba` (`accel/fallback.rs:89`), so the CPU blur is one path, not a duplicate.

## 4. Startup critical path

Order of work before the first visible frame, as read from code (not timed end to end):

1. X11 session: `flamewm-session.rs:549` and `:574` run `xrandr --query` and `xrandr` with
   `PRE_WM_COMMAND_LIMIT`, one after another. `session_env.rs:189` runs `busctl --version`. The
   ordering against the WM spawn was not traced; if these run before the WM, they are independent
   and could overlap.
   Share: unmeasured, bounded by the limit. Proposal: M, parallel probes with the shared helper
   from 2.1.
2. Wayland: `main.rs:153` `main`, then `probe::run` for `--probe` only (line 179). The `busctl`
   probes in `probe.rs` run through the leaking `output_bounded`; fix per 2.1 first.
3. Wayland first titlebar paint: `render/titlebar.rs:907` calls `font::with_glyphs`, which loads
   the font on first use (`font.rs:82` `load`, candidate search at `:87` with depth 4). Up to five
   candidates each walk the font roots; the walk over this machine's font roots is 15 ms, so a
   missing candidate set costs about 75 ms on the render thread, once. Proposal: start the title
   font load on a worker thread at backend init (before the first frame is queued), and keep the
   synchronous path as the fallback. Size S, risk low. Gate: `startup_diag` stage-order test, and
   first-paint timestamp before and after.
4. Terminal and settings: fontconfig is run lazily on picker open, which is fine for the frame
   path but not for hangs (see 2.1).

## 5. Build profile (`Cargo.toml`)

- `[profile.release]` (lines 68-73): `opt-level = 3`, `lto = "fat"`, `codegen-units = 1`,
  `panic = "abort"`, `strip = "symbols"`. These are sane for a shipped binary. `strip = "symbols"`
  removes backtrace symbols; note that crash reports from the field lose function names unless a
  separate debuginfo artifact is kept. Not a perf issue.
- Per-package `opt-level = "s"` (lines 80-115): `flamewm-wm`, `flamewm-desktop`, `flamewm-shell`,
  `flamewm-apps`, `flamewm-archiver-app`, `flamewm-assistant`, `flamewm-explorer`,
  `flamewm-finder`, `flamewm-imageviewer`, `flamewm-lock`, `flamewm-settings`,
  `flamewm-task-manager`, `flamewm-audio-helper`. The stated reason is idle footprint, and the
  comment says paint and decode stay at opt 3 in the `-x11`, `-ui-core`, `-render-core` and
  `-image-core` crates.
  Concern: `flamewm-shell` and `flamewm-desktop` hold projection, layout and popup code that runs
  on every hover and every settings change (`projection/start.rs`, `settings_projection/*`). Those
  are per-interaction, not per-frame, but they are the paths a user feels. `opt-level = "s"` can
  be several percent slower on that kind of code.
  Proposal: measure, do not guess. One scoped one-second sample: hover across the start menu and
  the dock with `opt-level = "s"` and with `3` for `flamewm-shell` only; compare the composition
  of the top three shares. Keep `s` if the difference is within noise. Size S (config only). Risk
  medium (binary size and idle RSS trade-off the comment is protecting).
- `[profile.release.package.flamewm-render-compiler] opt-level = 2`: build-time tool, fine.
- Dev profile: not used for ship; no finding.

## 6. Priority order for the next units

1. Finding 2 (probe leak) and finding 1 (fontconfig helper, deadline on terminal): one shared
   bounded-process helper. Smallest change, removes a real hang and a real leak.
2. Finding 5 (warm the title font off the first paint). Small, startup-only.
3. Finding 9 (colour, FNV, default font name). Mechanical, low risk, reduces drift.
4. Finding 6 (live backdrop word-hash, then damage-gated skip). After a one-second sample.
5. Finding 3 (start-menu duplicate). Needs an owner decision on which copy survives.
6. Finding 4 (glyph and font stack unification). Largest share, highest risk; sample first.
7. Finding 7 (scroll model) and 8 (profile A/B) as scoped samples.
8. Finding 10 (shell chain library) once the in-flight script edits land.

## 7. Measurements taken

All single runs on this machine, wall clock, for sizing only:

| Probe | Result |
|---|---|
| `fc-list :spacing=mono family` | 30 ms, 22 lines |
| `fc-list : family` | 19 ms, 395 lines |
| `fc-match` for a family | 17 ms |
| `find` over font roots, depth 4 | 15 ms, 1313 entries |

No frame, CPU or allocator sample was taken for this note. The shares in section 1 are estimates
and are labelled as such. The next units should replace each `est.` with a one-second scoped
sample using `flamewm-profiler` counters, as `.agents/skills/scoped-perf-tests/SKILL.md` requires.

## 8. Gates and evidence for the units above

- Every change: `.agents/runtime/pk-build-scheduler.sh` does not apply here (that is the ArkFlame
  Pumpkin tree). For FlameWM use the repo's own gate scripts (`scripts/gate`, `scripts/lint`,
  `scripts/tests`) and the tests named per finding. Confirm the exact command in `scripts/gate`
  before running it.
- Any pixel change (findings 4, 7, rounded coverage): a before and after screenshot read by eye,
  with the pixel delta measured, not only a passing test.
- Any startup change (findings 1, 2, 5, session chain): the startup matrix and a first-paint
  timestamp, one run before and one after.

## 9. Not verified in this pass

- Whether `app/start_view.rs` or `async_projection/start_view.rs` is the one the live launcher uses
  at run time (only compile-time declarations were checked).
- Whether the three rounded-coverage paths produce identical anti-aliasing (2.5).
- The exact per-frame allocation count (3.2) and the capture-versus-hash split (3.1).
- Whether `opt-level = "s"` costs measurable time on hover (section 5).
- `widgets-core` `estimate_text_width` (`crates/flamewm-widgets-core/src/widget_text.rs:315`)
  approximates advance width and may disagree with the real measure in `glyphs.rs`; not checked,
  and it matters for layout accuracy, not speed.
- `scripts/find-dup-blocks` returned no output here; a block-level clone census is still to do.
