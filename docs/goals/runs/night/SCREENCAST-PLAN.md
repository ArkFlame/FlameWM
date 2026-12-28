# ScreenCast portal plan (night unit 1)

Status (2026-12-28 update): Route A is taken as a config-and-routing change; Route B is still open.
The two blockers that made Route A unsafe are settled from source (below). Changed files:
`packaging/xdg-desktop-portal/flamewm-portals.conf` (ScreenCast=wlr;gtk;kde;) and
`packaging/xdg-desktop-portal/check-portal-routing.sh` (line 38-39 contract: ScreenCast routes to wlr first,
never flamewm). No dependency added. Nothing ran at runtime: no cargo, no session. The change is inert until
a user installs xdg-desktop-portal-wlr, and that package is not a declared dependency (R-A2 is open).

## What is missing today

- `packaging/xdg-desktop-portal/flamewm.portal` advertises Screenshot, Settings and Inhibit only.
- `flamewm-portals.conf` has no `ScreenCast=` line and says ScreenCast is intentionally not advertised.
- `check-portal-routing.sh` asserts ScreenCast is absent (lines 27 and 38-39).
- `crates/flamewm-screenshot/src/screencast.rs` refuses `Start` with response 2.
- `crates/flamewm-pipewire/src/lib.rs` has no socket handshake, no SCM_RIGHTS, no stream state machine.

## Route A: xdg-desktop-portal-wlr (packaging and config)

Facts checked:

- Package `xdg-desktop-portal-wlr` 0.8.4-1 is in Ubuntu 26.10 (stonking/universe). Downloaded to scratch
  and extracted; not installed. Read from `usr/share/xdg-desktop-portal/portals/wlr.portal`:
  `Interfaces=...Screenshot;...ScreenCast;` and `UseIn=wlroots;sway;Wayfire;river;phosh;Hyprland;`.
- FlameWM is not in that `UseIn`. SETTLED from source (`.vendor/xdg-desktop-portal`, shallow clone, HEAD 383383e):
  `UseIn` is never a load filter. `register_portal` (xdp-portal-config.c:158-233) reads every `.portal` file
  and stores `use_in` only as data. `xdp_portal_config_find` (xdp-portal-config.c:837-906) first walks the
  `[preferred]` entries: an interface line, then `default`, matched by the `.portal` basename, and returns
  the first impl that supports the interface. `UseIn` is consulted only at lines 878-902, after portals.conf
  yields nothing. So an explicit `org.freedesktop.impl.portal.ScreenCast=wlr` overrides `UseIn`.
  Caveats: the `.portal` must be installed (the name must resolve), and the impl must list the interface.
  The frontend calls this once at startup (`desktop-portal/screen-cast.c:1142`, `init_screen_cast`) and binds
  to the result. If wlr is absent the list falls through to `default` (gtk;kde), as before.
- Dependencies: `Depends: pipewire, libpipewire-0.3-0t64, xdg-desktop-portal, ...`;
  `Recommends: slurp | wofi | bemenu`.
- Consent: SETTLED from source, v0.8.4 tag (`.vendor/xdg-desktop-portal-wlr-0.8.4`, commit 3415309) and main
  (0b79c3f) agree. The man page's "fall back to an arbitrary output" for `chooser_type=default` is stale.
  `wlr_chooser_default` (chooser.c:220-249) walks slurp, wmenu, wofi, rofi, bemenu, mew, fuzzel and returns
  `false` when none runs (line 248). Every failure is closed: a missing chooser exits 127 (`wait_chooser`,
  line 89); a cancel or empty output leaves `target->output` NULL (lines 173-175); the caller then fails
  (chooser.c:246, screencast.c:184-188). Only `chooser_type=none` picks an arbitrary output
  (chooser.c:255-262), and that is user-config only. Residual: a restore token from `xdpw_wlr_target_from_data`
  skips the chooser, but `setup_target` forces PERSIST_NONE unless `XDPW_PERSIST_MODE` is set (screencast.c:168-182).
  Hardening, not required: pin `chooser_type=simple` in a wlr config under `/etc/xdg/xdg-desktop-portal-wlr/`
  (the wlr lookup is `$XDG_CONFIG_HOME` then `SYSCONFDIR/xdg`, config.c:122-179). This needs a new install
  path and depends on XDG_CURRENT_DESKTOP reaching the D-Bus-activated wlr. Left as R-A4.
- Compositor: FlameWM advertises `zwlr_screencopy_manager_v1` (`crates/flamewm-wm-wayland/src/screencopy.rs`),
  which is the protocol wlr needs. X11 sessions have no equivalent; wlr cannot serve them.
- `apt-intel` is not installed. Only Ubuntu 26.10 was checked (`apt-cache policy`). Debian and other Ubuntu
  releases, and an isolated-target solver run, were not done. Under AGENTS.md this is an unverified gate.
- Vendor copies (2026-12-28, shallow, git-ignored under `.vendor/`): `xdg-desktop-portal` (HEAD 383383e),
  `xdg-desktop-portal-wlr` (HEAD 0b79c3f), and `xdg-desktop-portal-wlr-0.8.4` (tag v0.8.4, 3415309).

Route A needs, at minimum: (1) a verified rule that FlameWM can select wlr. DONE: portals.conf overrides UseIn
(see above). (2) a chooser pinned in our config so an arbitrary output never runs. NOT NEEDED for consent at
HEAD or 0.8.4 (the default chain fails closed, see above). Pinning remains hardening: R-A4. (3) a Debian gate
for xdg-desktop-portal-wlr and slurp/wofi/bemenu. OPEN: not added, so unverified. AGENTS.md treats `unknown`
and incomplete metadata as a failed gate, not a reason to guess.

## Route B: own PipeWire producer (large)

- Slice S1: pure handshake module in `flamewm-pipewire` (core hello, registry, client-node create), with
  byte fixtures. Owned: `crates/flamewm-pipewire/src/lib.rs` (plus a new module file).
- Slice S2: video producer fed from the existing screencopy path. Owned: `crates/flamewm-screenshot/src/screencast/stream.rs`,
  `crates/flamewm-screenshot/src/screencast.rs`. Start answers response 0 only after the stream is live.
- Slice S3: advertise ScreenCast in `flamewm.portal`; flip `check-portal-routing.sh` lines 27, 38-39 only after
  a routed run shows frames. Owned: three packaging files.
- Consent: `session.rs` fail-closed stays unchanged.

This is the route that matches the brief's acceptance. It cannot be verified here (no cargo, no services).

## Disjoint units for the owner

| Unit | Files | Gate |
|---|---|---|
| R-A1 Confirm UseIn | DONE from source (portals.conf overrides UseIn; xdp-portal-config.c:837-906). Runtime confirm still wanted: `busctl --user introspect` on a session with wlr installed | owner runs on a clean install (optional now) |
| R-A2 Debian gate | none yet: needs apt-intel or an isolated solver for xdg-desktop-portal-wlr and slurp/wofi/bemenu on every supported Ubuntu and Debian release. Not run. Nothing added to `control.in` | owner runs; blocks any Depends/Recommends line |
| R-A3 Route config | DONE (config only): `flamewm-portals.conf` (`ScreenCast=wlr;gtk;kde;`), `check-portal-routing.sh` contract lines 38-39. `control.in` untouched | 23/23 routing checks pass (`bash packaging/xdg-desktop-portal/check-portal-routing.sh`) |
| R-A4 Chooser pin (hardening) | `/etc/xdg/xdg-desktop-portal-wlr/FlameWM` (new), `scripts/package` + `packaging/install-manifest.txt` | after R-A2 and a check that XDG_CURRENT_DESKTOP reaches the D-Bus-activated wlr |
| R-A5 Runtime proof | none (needs a FlameWM session, wlr installed, and a real capture) | owner: confirm the chooser appears and frames flow; confirm no capture happens on cancel |
| B-S1 handshake | `crates/flamewm-pipewire/src/lib.rs` (+ module) | `cargo test -p flamewm-pipewire`, owner runs |
| B-S2 producer | `crates/flamewm-screenshot/src/screencast/stream.rs`, `screencast.rs` | after B-S1 |
| B-S3 advertise | `flamewm.portal`, `flamewm-portals.conf`, `check-portal-routing.sh` | after a routed run shows frames |

Units R-A3 and B-S3 both touch `flamewm-portals.conf` and `check-portal-routing.sh`: they are not disjoint and
must be run in sequence, one route at a time. R-A3 is now done, so B-S3 must extend the same ScreenCast line
(`wlr;gtk;kde;`), not add a second route.

## Recommendation

Route A is now the cheaper correct route. The UseIn question is settled, and the consent question holds at
source level without a pin. The remaining risk is runtime and packaging, not routing: the wlr package is not yet a
declared dependency, so a FlameWM install does not get ScreenCast until the owner decides R-A2. Route B stays the
long-term option if the owner wants FlameWM's own producer; it does not depend on a third-party chooser.
Owner order: R-A2 (Debian gate) → R-A5 (runtime proof on a session) → R-A4 (pin) → decide on B.

## Confidence and what is not claimed

- ~97%: xdg-desktop-portal binds ScreenCast to wlr when `ScreenCast=wlr;...` is in the FlameWM list and wlr.portal is installed (source: xdp-portal-config.c, screen-cast.c:1142). Version gap: the source is HEAD, not the Ubuntu package's xdg-desktop-portal version. Not checked.
- ~97%: wlr 0.8.4's default chooser cannot return an output without a chooser run (source: chooser.c, both tags).
- Not claimed: that a capture works on FlameWM. zwlr_screencopy is advertised, but slurp (layer-shell) and the PipeWire stream were not run.
- Pre-existing, not mine: `packaging/xdg-desktop-portal/flamewm.portal` in this worktree already had an uncommitted Inhibit addition (mtime 00:09, before this session). Left as is.
- Existing behaviour that R-A5 should also check: `default=gtk;kde;` already lets kde.portal (KWin) take ScreenCast when KDE's portal is installed. That is unchanged by this edit, but it means a FlameWM session can be routed to KWin.

## Evidence index

- Package metadata: `apt-cache show xdg-desktop-portal-wlr` (Ubuntu 26.10 archive).
- Extracted `wlr.portal` and `xdg-desktop-portal-wlr.5` man page: scratchpad under
  `/tmp/claude-1000/s/538500121479/scratchpad/` (wlr-deb/x, xdpw.5.txt).
- `portals.conf.5` man page: scratchpad `portals.conf.5.txt` (no UseIn rule stated).
- Source read (2026-12-28): `.vendor/xdg-desktop-portal/desktop-portal/xdp-portal-config.c` (lines 158-233, 611-906, 908-987),
  `desktop-portal/screen-cast.c:1130-1164`; `.vendor/xdg-desktop-portal-wlr/src/screencast/chooser.c` (18-92, 130-283),
  `src/screencast/screencast.c` (132-231), `src/core/config.c` (122-179), `src/screencast/screencast_common.c` (406-418),
  and the same chooser and man-page lines in the 0.8.4 clone.
- Routing check: `bash packaging/xdg-desktop-portal/check-portal-routing.sh` → `SUMMARY checks=23 passed=23 failed=0`.
- Not run: cargo, any session, apt-intel, or an isolated APT solver.
