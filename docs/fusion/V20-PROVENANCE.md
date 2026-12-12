# V20 upstream licence and revision provenance

Scope: section 8 of `V20-HANDOFF.md` and the `V20-research-*.md` reports. This is
source research, not an authorization to copy code. FlameWM is LGPL-2.0-only:
see `LICENSE` and `THIRD_PARTY_NOTICES.md`, which expressly prohibits copying
GPL-3 code into FlameWM. Separately aggregated themes are not linked code.
GPL-2.0-or-later material is not automatically suitable for copying into
LGPL-2.0-only files; GPL-2.0-only and LGPL-2.1-or-later material likewise require
separate compatibility review. Licence texts alone do not establish the
licence of every file.

**I** = independently reimplement ideas, without copying expression; **A** =
attributable reuse only after checking the exact file, licence conditions and
FlameWM compatibility. A is not permission to copy. All entries permit I;
the rule column identifies whether A may be investigated. Mixed or unresolved
licences default to I until file-level review.

Unless marked as supplied checkout revisions, local revision values were read
directly from `.git/HEAD` and, for symbolic HEADs, the named
`.git/refs/heads/*` file; COSMIC submodule HEADs are in
`.vendor/cosmic-epoch/.git/modules/`. They identify the checkout's recorded
revision, not proof that its working files are unmodified. A dash means no
named local checkout was found. Remote HEAD values below are immutable commits
whose metadata was consulted, not evidence that the earlier research actually
used that revision. Research reports sometimes consulted moving branch URLs.

## Pass 2 resolution (read-only `.vendor` inspection, no git, no build)

Method: `.git/HEAD`, `.git/refs/heads/<branch>` and `.git/modules/*/HEAD` read with
cat; licence files and `SPDX-License-Identifier` / `Cargo.toml` `license` fields read
with rg. Every local revision below was re-read in this pass and matches the table.
Packed-refs exist in several clones but were not needed: the loose branch ref matched
in every case.

| Upstream | Result of this pass | Status |
| --- | --- | --- |
| cosmic-comp | `Cargo.toml` `license = "GPL-3.0-only"`; `LICENSE` is GPL-3 text; submodule HEAD `8cb1802caada438bb5cc7670dfabdaca5fad0502` | RESOLVED (GPL-3.0-only). Still I. |
| cosmic-session | `Cargo.toml` `GPL-3.0-only`; `src/main.rs:1` `SPDX-License-Identifier: GPL-3.0-only`; `LICENSE.md` is GPL-3 text (the earlier "separate licence file not established" is now resolved); submodule HEAD `4b0a0a24e98b9e755b6a7146e4cb29539cacda0a` | RESOLVED (GPL-3.0-only). Still I. |
| KWin | `src/compositor.cpp:5-7` SPDX `GPL-2.0-or-later`; loose `master` ref `b5e89065b36546f0f815ae00214615c42d671877` matches. Tree-wide licence not audited; only the studied file is resolved | RESOLVED for the studied file. Still I. |
| PowerDevil | `daemon/powerdevilcore.cpp:4` SPDX `GPL-2.0-or-later`; `LICENSES/` present (GPL-2.0-only, GPL-2.0-or-later, GPL-3.0-only, GPL-3.0-or-later, LGPL 2.0/2.1 texts); loose `master` ref `a50a4775d0ef1b378a8a6e12249ea85547df329e` matches the supplied revision | RESOLVED for the studied file. Still I. |
| plasma-workspace | Loose `master` `09488e5e5741ba7995ea347d9cd00bbe3e381dbf` matches. No top-level LICENSE; only `ksmserver/LICENSE` at depth two; no `LICENSES/` at top. `StartTransientUnit` search finds no file in the checkout, so no studied mechanism file exists to resolve | UNRESOLVED (no studied file; no top-level licence). I only. |
| plasma-desktop | Loose `master` `da1320baee90418edba44294d874b184ae8af6c6` matches. `LICENSES/` lists 16 texts (BSD, GPL, LGPL, MIT, GFDL, KDE-accepted). No studied mechanism file identified | UNRESOLVED (no studied file). I only. |
| xfwm4 | `src/events.c:4-5` and `src/compositor.c:4-5` read "either version 2, or (at your option) any later version", i.e. GPL-2.0-or-later; `COPYING` is GPL-2.0 text; loose `master` `271ad9aec2cac13e71bd7d3fea7ef2abecf9237f` matches | RESOLVED (GPL-2.0-or-later for the two studied files). Still I. |
| IceWM | `src/wmclient.cc` header is `IceWM / Copyright (C) 1997-2001 Marko Macek` with no SPDX line and no version qualifier; `README.md:37-38` and `:70` say LGPL; `COPYING` is LGPL-2.0 text (`Version 2, June 1991`, library GPL). Loose `master` `1d93c1ecd779f34d6dccfd6c4b0808d4cc1599b8` matches | UNRESOLVED (LGPL version qualifier for `wmclient.cc` not stated). I only. |
| systemd | Corrected: the checkout DOES contain top-level `LICENSE.GPL2` and `LICENSE.LGPL2.1` (earlier pass said no licence text). `README` line 28-29: LGPL-2.1-or-later for all code, exceptions in `LICENSES/README.md`, but no `LICENSES/` directory is present. The four `man/*.xml` files carry `SPDX-License-Identifier: LGPL-2.1-or-later` (line 4). The web-consulted `src/core/dbus-cgroup.c`, `dbus-scope.c`, `dbus-manager.c`, `src/basic/cgroup-util.h`, `time-util.h` are absent. Loose `main` `36c8cc57cc3d033222fff73b893f9164ad193376` matches | RESOLVED for the four man pages. Source files still UNRESOLVED (absent). I only. |
| Gamescope | `LICENSE` line 1 `BSD 2-Clause License`; loose `master` `4c506b04cd1752271b0cd9ad53e959d7136e51f9` matches | RESOLVED (BSD-2-Clause). A remains possible per rule column. |
| Smithay | `LICENSE.txt` `MIT License`; `Cargo.toml:5` `license = "MIT"`; `.vendor/smithay-git` loose `master` `385347e83565e46de0379283e0e8209a4b6bcd55` matches. `.vendor/smithay-master` has no `.git/HEAD` | RESOLVED for the supplied revision. Archive revision still UNAVAILABLE. |
| wlroots | `LICENSE` MIT text; `meson.build:5` `license: 'MIT'`; loose `master` `efb9f030bec155eadbca6207b7345ee126728425` matches | RESOLVED (MIT). |
| Mutter | No local checkout (no `.vendor` entry at any depth checked) | UNAVAILABLE. Remote-only; I. |
| GNOME Shell | No local checkout | UNAVAILABLE. Remote-only; I. |
| gnome-settings-daemon | No local checkout | UNAVAILABLE. Remote-only; I. |
| Pop Shell | No local checkout (`.vendor/cosmic-epoch` contains `pop-launcher` only, not Pop Shell) | UNAVAILABLE. Remote-only; I. |
| Ananicy-cpp | No local checkout | UNAVAILABLE. Remote-only; I. |
| Linux kernel documentation | Not vendored; web pages do not establish SPDX terms | UNAVAILABLE (web only). I. |
| Hyprland | Not vendored | UNAVAILABLE (web only). I. |

Note on `.vendor/cosmic-epoch`: its `.git` is a directory with `modules/`; submodule
HEADs for `cosmic-comp` and `cosmic-session` are the revisions in the table above.

## Revision and licence table (updated)

| Upstream | Licence (SPDX; scope/evidence) | Revision consulted | Local reference | Fetch URL | Rule |
| --- | --- | --- | --- | --- | --- |
| Feral GameMode | BSD-3-Clause; `V20-research-sched-daemons.md` | `a74b8106a2236d1f2696aa44c93bc4c8ef13b42e`, pinned research | — (UNAVAILABLE locally) | https://github.com/FeralInteractive/gamemode | A |
| System76 Scheduler | MPL-2.0; `V20-research-sched-daemons.md` | `778f408b4e1c244ffbe47798f9e2fe45765f3dde`, pinned research | — (UNAVAILABLE locally) | https://github.com/pop-os/system76-scheduler | I; review MPL file obligations before any A |
| Pop Shell | GPL-3.0; GitHub licence endpoint, only/or-later unresolved | `7898b65c20735057faf0797f8ed056704ca55f0d`, remote HEAD metadata | UNAVAILABLE locally | https://github.com/pop-os/shell | I |
| cosmic-comp | GPL-3.0-only; `Cargo.toml` and `LICENSE`, pass 2 | `8cb1802caada438bb5cc7670dfabdaca5fad0502`, local submodule HEAD (matches) | `.vendor/cosmic-epoch/cosmic-comp` | https://github.com/pop-os/cosmic-comp | I |
| cosmic-session | GPL-3.0-only; `Cargo.toml`, `src/main.rs` SPDX, `LICENSE.md` (pass 2) | `4b0a0a24e98b9e755b6a7146e4cb29539cacda0a`, local submodule HEAD (matches) | `.vendor/cosmic-epoch/cosmic-session` | https://github.com/pop-os/cosmic-session | I |
| KWin | GPL-2.0-or-later for `src/compositor.cpp` (pass 2 SPDX); tree may be mixed | `b5e89065b36546f0f815ae00214615c42d671877`, local HEAD (matches) | `.vendor/kwin-master` | https://invent.kde.org/plasma/kwin | I |
| PowerDevil | GPL-2.0-or-later for `daemon/powerdevilcore.cpp` (pass 2 SPDX); mixed tree, `LICENSES/` present | `a50a4775d0ef1b378a8a6e12249ea85547df329e`, supplied checkout revision (matches loose ref); earlier report used moving branch | `.vendor/powerdevil-git` | https://github.com/KDE/powerdevil | I; behavior reference only, independent implementation |
| plasma-workspace | UNRESOLVED: no top-level licence text; no studied mechanism file (pass 2) | `09488e5e5741ba7995ea347d9cd00bbe3e381dbf`, local HEAD (matches) | `.vendor/plasma-workspace` | https://invent.kde.org/plasma/plasma-workspace | I; behavior reference only, independent implementation |
| plasma-desktop | UNRESOLVED per file: `LICENSES/` lists BSD, GPL, LGPL, MIT, GFDL, KDE-accepted texts; no studied file (pass 2) | `da1320baee90418edba44294d874b184ae8af6c6`, local HEAD (matches) | `.vendor/plasma-desktop` | https://invent.kde.org/plasma/plasma-desktop | I; behavior reference only, independent implementation |
| Mutter | GPL-2.0; GitHub licence endpoint and COPYING; only/or-later unresolved | `fda760cace8a8bbca4ee9e0b267d406f8a7184fe`, remote HEAD metadata and pinned COPYING | UNAVAILABLE locally | https://github.com/GNOME/mutter | I |
| GNOME Shell | GPL-2.0; GitHub licence endpoint and COPYING; only/or-later unresolved | `43f2d828db60bebd649eff939ef3f1b516b7aab8`, remote HEAD metadata and pinned COPYING | UNAVAILABLE locally | https://github.com/GNOME/gnome-shell | I |
| gnome-settings-daemon | GPL-2.0; GitHub licence endpoint and COPYING; only/or-later unresolved | `1273cd171031ce9b3b08f30ed2e1f6e9ac78be63`, remote HEAD metadata and pinned COPYING; earlier report used moving branch | UNAVAILABLE locally | https://github.com/GNOME/gnome-settings-daemon | I |
| Gamescope | BSD-2-Clause; local `LICENSE` (pass 2 confirmed) | `4c506b04cd1752271b0cd9ad53e959d7136e51f9`, local HEAD (matches) | `.vendor/gamescope` | https://github.com/ValveSoftware/gamescope | A |
| Hyprland | BSD-3-Clause; pinned `LICENSE` | `9728a2f9a925dd06e74503be9fd74493eb39cafe`, remote HEAD metadata and pinned LICENSE | UNAVAILABLE locally | https://github.com/hyprwm/Hyprland | A |
| Smithay | MIT; `Cargo.toml` and `LICENSE.txt` (pass 2 confirmed) | `385347e83565e46de0379283e0e8209a4b6bcd55`, supplied checkout revision (matches); earlier archive revision UNAVAILABLE | `.vendor/smithay-git` (`.vendor/smithay-master` has no HEAD) | https://github.com/Smithay/smithay | A |
| wlroots | MIT; local `LICENSE` and `meson.build` (pass 2 confirmed) | `efb9f030bec155eadbca6207b7345ee126728425`, local HEAD (matches) | `.vendor/wlroots` | https://gitlab.freedesktop.org/wlroots/wlroots | A |
| xfwm4 | GPL-2.0-or-later for `src/events.c` and `src/compositor.c` ("either version 2, or any later version", pass 2); `COPYING` is GPL-2.0 text | `271ad9aec2cac13e71bd7d3fea7ef2abecf9237f`, local HEAD (matches) | `.vendor/xfwm4-git` | https://gitlab.xfce.org/xfce/xfwm4 | I; behavior reference only, independent implementation |
| IceWM | UNRESOLVED: `COPYING` is LGPL-2.0 text; README says LGPL without version; `src/wmclient.cc` has no SPDX or version qualifier (pass 2) | `1d93c1ecd779f34d6dccfd6c4b0808d4cc1599b8`, local HEAD (matches) | `.vendor/icewm-git` | https://github.com/ice-wm/icewm | I; behavior reference only, independent implementation |
| Ananicy-cpp | GPL-3.0; pinned `LICENSE` per scheduling report, only/or-later unresolved | `3554447c1ca495478bd00e002078847dfd2205d6`, pinned research | UNAVAILABLE locally | https://gitlab.com/ananicy-cpp/ananicy-cpp | I |
| systemd | LGPL-2.1-or-later for the four studied `man/*.xml` files (SPDX, pass 2); top-level `LICENSE.GPL2`, `LICENSE.LGPL2.1`; README says LGPL-2.1-or-later with exceptions, `LICENSES/` absent | `36c8cc57cc3d033222fff73b893f9164ad193376`, local HEAD (matches) | `.vendor/systemd` | https://github.com/systemd/systemd | I; behavior reference only, independent implementation |
| Linux kernel documentation | Per-file SPDX unresolved; web documentation does not establish licence terms | web, not vendored | UNAVAILABLE locally | https://www.kernel.org/doc/html/latest/admin-guide/cgroup-v2.html ; https://www.kernel.org/doc/html/latest/accounting/psi.html | I |

Unresolved after pass 2: Pop Shell, Mutter, GNOME Shell, gnome-settings-daemon,
Ananicy-cpp, Hyprland and the Linux kernel documentation have no local checkout
(UNAVAILABLE). Among local checkouts, IceWM `wmclient.cc` (LGPL version qualifier),
plasma-workspace and plasma-desktop (no studied file identified), and the absent
systemd source files remain UNRESOLVED. Archive-based revisions for Smithay,
xfwm4 and IceWM remain UNAVAILABLE. Remote HEADs are still not proof that earlier
research read the same content.

## Mechanisms studied and gaps

| Upstream | Mechanism and path | Gap |
| --- | --- | --- |
| Smithay | `src/backend/drm/compositor/mod.rs`: DRM plane assignment and scanout | Plane eligibility and visible-element results need caller and backend inspection before use. |
| xfwm4 | `src/events.c` and `src/compositor.c`: window state, activation, mapping and fullscreen compositing | Resource snapshots must use canonical state and reliable visibility; fullscreen alone does not justify redirection changes. |
| IceWM | `src/wmclient.cc`: fullscreen, activation, workspace and visibility state | Snapshot integration is deferred; exact file licence and LGPL version qualifier remain unverified. |
| PowerDevil | `daemon/powerdevilcore.cpp`: separate inhibitions and action timer refresh | Power inhibition is distinct from scheduler priority; release and bus-loss behavior need integration. |
| Pop Shell | No exact mechanism file identified in the V20 research reports | No local checkout; exact file terms and applicability remain unverified. |
| plasma-workspace | Checkout-wide search for app scopes and `StartTransientUnit` in `V20-research-identity.md`; no mechanism file identified | Search found no implementation; checkout has no top-level licence text and no studied file for SPDX review. KDE launcher ownership remains unverified. |
| plasma-desktop | No mechanism file identified in the V20 research reports | The available `LICENSES/*.txt` list cannot establish terms for an unidentified file. |
| Mutter | `src/x11/window-x11.c`, `src/compositor/meta-window-actor.c`, `meta-window-actor-x11.c`, `meta-compositor-view-native.c`, and `clutter/clutter/clutter-frame-clock.c`: activation, visibility, scanout and frame scheduling | Web research reports GPL-2.0-or-later headers for the X11 actor and native view files; other exact terms and the earlier moving-branch revisions remain unverified locally. Scanout is not proof of focus or presentation. |
| GNOME Shell | No exact mechanism file identified in the V20 research reports | No local checkout; exact file terms and applicability remain unverified. |
| gnome-settings-daemon | `plugins/power/gsd-power-manager.c`: idle handling and session inhibition | No local checkout; file terms and moving-branch revision remain unverified; inhibition is distinct from scheduler priority. |
| Ananicy-cpp | `README.md`: process-name rules, types, cgroups and scheduling settings | No local checkout; README terms are unverified. Detecting active ownership and yielding is deferred. |
| systemd | `man/systemd-coredump.xml`, `man/org.freedesktop.systemd1.xml`, `man/systemd.resource-control.xml`, `man/systemd.scope.xml`: scopes, manager API and resource control; each header says `LGPL-2.1-or-later` | Confirm protocol behavior against supported versions; `src/core/dbus-cgroup.c`, `dbus-scope.c`, `dbus-manager.c`, `src/basic/cgroup-util.h` and `time-util.h` are absent from this checkout, so their file terms remain unverified. |
| Linux kernel documentation | [`Documentation/admin-guide/cgroup-v2.rst`](https://www.kernel.org/doc/html/latest/admin-guide/cgroup-v2.html) and [`Documentation/accounting/psi.rst`](https://www.kernel.org/doc/html/latest/accounting/psi.html): cgroup accounting and pressure | PSI may be unavailable or unsupported; use bounded fallback. Per-file licence terms remain unverified. |

## Research item classification (V20 classes)

Classes describe FlameWM's position, not the upstream project. Evidence paths are
relative to the repo root. "Unbuilt" means the code exists in the working tree or
the session-status commit list (`2aaa31c09`, `836ee17a9`, `6b5ca7c58`, `c166866a8`,
`39a177267`) and has not been compiled or run. Commit hashes were taken from the
session status snapshot, not re-verified with git in this pass.

| # | Research item (source) | Class | File / commit evidence | Remaining gap |
| --- | --- | --- | --- | --- |
| 1 | Feral GameMode renice, ioprio, governor, soft realtime (`V20-research-sched-daemons.md` Feral) | UNSAFE | Handoff section 4 forbids RT, renice, governor; no such code | None; do not port |
| 2 | Feral service ownership status (`com.feralinteractive.GameMode`) | IMPLEMENTED | `crates/flamewm-integrations-linux/src/resource_conflicts.rs:16`, `:35-36`, `:278` (`ConflictOwner::Feral`); unbuilt, `836ee17a9` | Status only; not yet fed to UI |
| 3 | Feral client registration (request start/end, `_for(pid)`, unregister on loss) | DEFERRED | No client calls in crates; desktops research line 33 | Needs service discovery, error handling, unregister on exit |
| 4 | Owning or impersonating the Feral D-Bus service | UNSAFE | Handoff section 4 (forbidden); desktops research line 35 | None |
| 5 | Third-party GameMode clients using FlameWM via a client implementation | UNSUPPORTED | Desktops research line 35: clients talk to the real service | None |
| 6 | System76 Scheduler ownership watch (`com.system76.Scheduler`) | IMPLEMENTED | `resource_conflicts.rs:17`, `:37` ("System76 Scheduler is running") | Status only; cross-WM attribution DEFERRED |
| 7 | System76 cross-WM attribution and broker | DEFERRED | `V20-research-sched-daemons.md` lines 64-65 | No broker design implemented |
| 8 | Name- or parent-name-only authority to move a process tree | UNSAFE | `V20-research-sched-daemons.md` lines 64-65 | None |
| 9 | Ananicy-cpp active-service detection | IMPLEMENTED | `resource_conflicts.rs` (Ananicy match, unbuilt) | Status only |
| 10 | Ananicy yielding to its rules | DEFERRED | `V20-research-sched-daemons.md` line 91 | Yield policy not written |
| 11 | Importing Ananicy rules or managing its cgroups | UNSUPPORTED | `V20-research-sched-daemons.md` lines 89-90 | None |
| 12 | Name-only targeting, affinity, blanket priority | UNSAFE | `V20-research-sched-daemons.md` lines 88-89; handoff section 4 | None |
| 13 | Coexistence conflict status (`absent / present-inactive / active / unknown`) | IMPLEMENTED | `crates/flamewm-integrations-linux/src/resource_conflicts.rs`, `resource_facts.rs`; unbuilt | Settings/UI display not wired |
| 14 | KWin scene fullscreen scanout and visibility (`compositor-hooks` row KWin) | DEFERRED | `V20-research-compositor-hooks.md` line 16 | Backend eligibility and lifecycle need tracing |
| 15 | wlroots direct scanout (`wlr_scene.c:2498-2505`) | DEFERRED | `V20-research-compositor-hooks.md` line 17 | Scanout is not required for focused-fullscreen policy |
| 16 | Smithay DRM plane eligibility | DEFERRED | `V20-research-compositor-hooks.md` line 18; `.vendor/smithay-git/src/backend/drm/compositor/mod.rs` | Caller and backend inspection needed |
| 17 | Gamescope focus, occlusion, scanout decisions | DEFERRED | `V20-research-compositor-hooks.md` line 19 | Decision logic not yet traced |
| 18 | COSMIC fullscreen render data (`cosmic-comp/src/backend/kms/surface/mod.rs:1510`) | DEFERRED | `V20-research-compositor-hooks.md` line 20 | Render and shell callers not inspected |
| 19 | Mutter and Hyprland frame and fullscreen mechanisms | DEFERRED | `V20-research-compositor-hooks.md` line 21 (moving `main` branch) | Not evidence of FlameWM behavior |
| 20 | FlameWM Wayland `xwayland_fullscreen::classify` | ALREADY PRESENT | `compositor-hooks` line 22; `src/xwayland_fullscreen.rs` | Classifier has no caller in this build; geometry or inferred intent is UNSAFE as proof of visible fullscreen |
| 21 | FlameWM X11 fullscreen state (`set_fullscreen`, `publish_window_state`) | ALREADY PRESENT | `crates/flamewm-wm-x11/src/wm/window_ops.rs`, `wm/client_state.rs:60-74` | Renderer projection or client property is not authoritative visibility |
| 22 | FlameWM shell `game_mode.rs` focused-fullscreen edge | ALREADY PRESENT | `crates/flamewm-shell/src/game_mode.rs:21-26,35-45` | UNSAFE as boost authority (no mapped, visible, output-covered or powered proof) |
| 23 | Generation-keyed snapshot emit, X11 | IMPLEMENTED | `crates/flamewm-wm-x11/src/resource_emit.rs` (160 lines), `runtime/mod.rs:421-821` hook; unbuilt | Consumer worker not running (see 33) |
| 24 | Generation-keyed snapshot emit, Wayland | DEFERRED | `crates/flamewm-wm-wayland/src/resource_snapshot.rs` (`build`, `emit`); only `pub mod` in `lib.rs:14`, no caller | Wire Wayland runtime hook |
| 25 | User-selected power profile (`ActiveProfile`) | ALREADY PRESENT | `crates/flamewm-integrations-linux/src/power_profiles.rs:1-29,305-317` | Runtime not verified |
| 26 | Programmatic profile hold (`HoldProfile`) | DEFERRED | `power_profiles.rs` has no `HoldProfile` (rg); desktops research line 12 | Needs service discovery and release handling |
| 27 | PowerDevil power and session inhibition | DEFERRED | Desktops research line 13; `daemon/powerdevilcore.cpp` | Inhibition is distinct from scheduler priority |
| 28 | EWMH fullscreen state (xfwm4 `events.c`, IceWM `wmclient.cc`) | ALREADY PRESENT | Desktops research line 21; `wm/client_state.rs` | Behavior reference only |
| 29 | Activation and focus (timestamp, source) | ALREADY PRESENT | Desktops research line 22 | None |
| 30 | Desktop, hidden and iconic state | ALREADY PRESENT | Desktops research line 23 | None |
| 31 | Mapping and actual visibility | DEFERRED | Desktops research line 24; `wm/overlay.rs:63-77` tracks `frame_mapped` only | Needs canonical visibility |
| 32 | Fullscreen compositing bypass (xfwm4 `compositor.c`, KWin) | DEFERRED | Desktops research line 25 | Fullscreen alone does not justify redirection change |
| 33 | Trusting X11 `_NET_WM_PID` / WM_CLASS hints as identity | UNSAFE | Desktops research line 35; identity research line 33-57; handoff section 3 | Use XRes and pidfd for trust |
| 34 | Wayland peer credentials (`SO_PEERCRED`) | DEFERRED | `V20-research-identity.md` line 10 ("integration deferred"); no `SO_PEERCRED` in `crates/` | Wire into Wayland snapshot |
| 35 | X11 XRes local PID | IMPLEMENTED | `crates/flamewm-wm-x11/src/resource_snapshot.rs` (XRes reference); unbuilt | Unbuilt |
| 36 | pidfd primitive | ALREADY PRESENT | `crates/flamewm-reactor/src/pidfd.rs` | Resource-owner use is in `process_identity.rs` (unbuilt) |
| 37 | Process identity (`ProcessIdentity` start time, uid, session, cgroup) | IMPLEMENTED | `crates/flamewm-integrations-linux/src/process_identity.rs`, `resource_facts.rs`; commit `836ee17a9` | Unbuilt; no Wayland peer creds |
| 38 | XWayland credentials identify XWayland, not its clients | UNSUPPORTED | Handoff section 3 | Client identity for XWayland clients is unavailable from creds alone |
| 39 | Steam, Proton, Wine, Flatpak, Electron, browsers shared scope | UNSAFE (quota) | Handoff section 3; identity research line 166 | Protected, no quota; detection not verified |
| 40 | KDE appscope and pressure-vessel ownership | DEFERRED | `V20-QUEUE.md` line 25 (fail open) | Unverified |
| 41 | Launcher-created app transient scope before exec | DEFERRED | `V20-research-identity.md` construction section; no launcher change in crates | Not implemented |
| 42 | systemd `StartTransientUnit` / `SetUnitProperties` codec | IMPLEMENTED | `crates/flamewm-integrations-linux/src/resource_systemd.rs:92,121`; driver `resource_systemd_backend.rs`; unbuilt, `c166866a8` | Actuation gated; `NoopResourceBackend` is the only backend in `resource_backend.rs:215-220` |
| 43 | systemd restore CAS and unset semantics | DEFERRED | `V20-QUEUE.md` line 25 (no CAS in SetUnitProperties, quotas gated); `crates/flamewm-platform/src/resource_recovery.rs` | Hard quotas stay gated until restore proof |
| 44 | Delegated cgroup v2 subtree writer (`cpu.weight`, `cpu.max`) | DEFERRED | No writer in crates (rg for `cpu.weight`/`cpu.max` finds only image and render code) | Not implemented |
| 45 | cgroup `cpu.stat` usage deltas and bounded top-K sampling | IMPLEMENTED | `crates/flamewm-api/src/resource_sampler.rs`; `resource_policy.rs`; unbuilt | Sampling loop needs worker running |
| 46 | PSI trigger fd | DEFERRED | `V20-research-backend.md` lines 163-197; no PSI consumer in resource crates | Bounded sampling fallback is the only path |
| 47 | cgroup v1 weight translation | UNSUPPORTED | `V20-research-backend.md` line 203 | Report unsupported |
| 48 | Hard CPU quota (`CPUQuota`) actuation | UNSAFE (until gate) | Handoff section 6; `resource_backend.rs:76-85` closed gate | Opens only with supervisor recovery proof |
| 49 | SIGSTOP, freezer, kill, `memory.high`, affinity, governor, RT, LD_PRELOAD | UNSAFE | Handoff sections 4 and 3 | None |
| 50 | Policy engine (`resource_policy.rs`, hysteresis, floors, debounce) | IMPLEMENTED | `crates/flamewm-api/src/resource_policy.rs`; review fix for debounce overflow; unbuilt, `2aaa31c09` | Tests stripped by parent (`V20-QUEUE.md` line 29) |
| 51 | Status DTO (`resource_status.rs`) | IMPLEMENTED | `crates/flamewm-api/src/resource_status.rs`; unbuilt | UI consumption pending |
| 52 | Lease and write-ahead journal | IMPLEMENTED | `crates/flamewm-platform/src/resource_lease.rs`, `resource_journal.rs`; unbuilt, `836ee17a9` | Not exercised |
| 53 | Recovery sweep | DEFERRED | `crates/flamewm-platform/src/resource_recovery.rs`; `crates/flamewm-wm/src/bin/flamewm-session.rs:151-154` observation-only | Restore path not built |
| 54 | Worker coordinator and mailbox | DEFERRED | `crates/flamewm-api/src/resource_worker.rs`, `resource_mailbox.rs` exist; no session-side worker stub | Lease custody lives inside the compositor process (`supervise()` in `resource_supervisor.rs`); no separate worker process |
| 55 | Worker service unit `flamewm-resource-worker@.service` | RETIRED | Unit and `--resource-worker` arm removed; no worker unit exists | Not applicable: lease custody is in-process |
| 56 | Settings Performance page (profiles, exclusions, fullscreen row) | IMPLEMENTED | `crates/flamewm-settings/src/nav.rs:121`, `exclusions_editor.rs`, `consts.rs:43-44`; commit `39a177267` | UI strings not exactly "Fullscreen GameMode"; not run |

Counts (56 rows): IMPLEMENTED 13 (unbuilt), ALREADY PRESENT 8, DEFERRED 22, UNSAFE 9, UNSUPPORTED 4. Each item is recorded once; several rows
cover sub-facts of one upstream mechanism. Handoff section 8 also asks for a
`docs/fusion/V20-RESEARCH.md` output file; that file does not exist in this tree.

## Remaining gaps

1. Nothing in V20 is built or run. Every IMPLEMENTED row is source-only evidence.
2. Wayland snapshot emit (row 24) has no runtime caller; X11 emit (row 23) has no running consumer.
3. Worker dispatch and recovery restore do not exist; hard quotas stay gated (rows 43, 48, 53, 54).
4. The worker service unit must not ship (row 55).
5. Licence: IceWM `wmclient.cc` version qualifier; plasma-workspace and plasma-desktop studied files not identified; systemd source files absent; Pop Shell, Mutter, GNOME Shell, gnome-settings-daemon, Ananicy-cpp, Hyprland and kernel docs have no local checkout.
6. Archive revisions for Smithay, xfwm4 and IceWM are UNAVAILABLE; remote HEADs are not proof of earlier research content.
7. PSI trigger, Wayland peer credentials, launcher transient scopes, KDE appscope and pressure-vessel detection are not implemented (rows 40, 41, 46, 34).
8. Push blocker from `V20-CHECKPOINT.md` line 25 (pre-push hook runs cargo and python) is unresolved; commits remain local.
