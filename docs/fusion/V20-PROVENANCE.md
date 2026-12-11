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

| Upstream | Licence (SPDX; scope/evidence) | Revision consulted | Local reference | Fetch URL | Rule |
| --- | --- | --- | --- | --- | --- |
| Feral GameMode | BSD-3-Clause; `V20-research-sched-daemons.md` | `a74b8106a2236d1f2696aa44c93bc4c8ef13b42e`, pinned research | — | https://github.com/FeralInteractive/gamemode | A |
| System76 Scheduler | MPL-2.0; `V20-research-sched-daemons.md` | `778f408b4e1c244ffbe47798f9e2fe45765f3dde`, pinned research | — | https://github.com/pop-os/system76-scheduler | I; review MPL file obligations before any A |
| Pop Shell | GPL-3.0; GitHub licence endpoint, only/or-later unresolved | `7898b65c20735057faf0797f8ed056704ca55f0d`, remote HEAD metadata | — | https://github.com/pop-os/shell | I |
| cosmic-comp | GPL-3.0-only; `Cargo.toml` and `LICENSE` | `8cb1802caada438bb5cc7670dfabdaca5fad0502`, local submodule HEAD | `.vendor/cosmic-epoch/cosmic-comp` | https://github.com/pop-os/cosmic-comp | I |
| cosmic-session | GPL-3.0-only; `Cargo.toml`; separate licence file not established | `4b0a0a24e98b9e755b6a7146e4cb29539cacda0a`, local submodule HEAD | `.vendor/cosmic-epoch/cosmic-session` | https://github.com/pop-os/cosmic-session | I |
| KWin | GPL-2.0-or-later for `src/compositor.cpp`; tree may be mixed | `b5e89065b36546f0f815ae00214615c42d671877`, local HEAD | `.vendor/kwin-master` | https://invent.kde.org/plasma/kwin | I |
| PowerDevil | GPL-2.0-or-later for `daemon/powerdevilcore.cpp`; mixed tree, see `LICENSES/` | `a50a4775d0ef1b378a8a6e12249ea85547df329e`, supplied checkout revision; earlier report used moving branch | `.vendor/powerdevil-git` | https://github.com/KDE/powerdevil | I; behavior reference only, independent implementation |
| plasma-workspace | File-level SPDX unresolved; no top-level licence text in this checkout | `09488e5e5741ba7995ea347d9cd00bbe3e381dbf`, local HEAD | `.vendor/plasma-workspace` | https://invent.kde.org/plasma/plasma-workspace | I; behavior reference only, independent implementation |
| plasma-desktop | Mixed: `LICENSES/` includes GPL, LGPL, BSD and MIT; no studied mechanism file identified | `da1320baee90418edba44294d874b184ae8af6c6`, local HEAD | `.vendor/plasma-desktop` | https://invent.kde.org/plasma/plasma-desktop | I; behavior reference only, independent implementation |
| Mutter | GPL-2.0; GitHub licence endpoint and COPYING; only/or-later unresolved | `fda760cace8a8bbca4ee9e0b267d406f8a7184fe`, remote HEAD metadata and pinned COPYING | — | https://github.com/GNOME/mutter | I |
| GNOME Shell | GPL-2.0; GitHub licence endpoint and COPYING; only/or-later unresolved | `43f2d828db60bebd649eff939ef3f1b516b7aab8`, remote HEAD metadata and pinned COPYING | — | https://github.com/GNOME/gnome-shell | I |
| gnome-settings-daemon | GPL-2.0; GitHub licence endpoint and COPYING; only/or-later unresolved | `1273cd171031ce9b3b08f30ed2e1f6e9ac78be63`, remote HEAD metadata and pinned COPYING; earlier report used moving branch | — | https://github.com/GNOME/gnome-settings-daemon | I |
| Gamescope | BSD-2-Clause; local `LICENSE` | `4c506b04cd1752271b0cd9ad53e959d7136e51f9`, local HEAD | `.vendor/gamescope` | https://github.com/ValveSoftware/gamescope | A |
| Hyprland | BSD-3-Clause; pinned `LICENSE` | `9728a2f9a925dd06e74503be9fd74493eb39cafe`, remote HEAD metadata and pinned LICENSE | — | https://github.com/hyprwm/Hyprland | A |
| Smithay | MIT; `Cargo.toml` and `LICENSE.txt` | `385347e83565e46de0379283e0e8209a4b6bcd55`, supplied checkout revision; earlier archive revision unknown | `.vendor/smithay-git` | https://github.com/Smithay/smithay | A |
| wlroots | MIT; local `LICENSE` | `efb9f030bec155eadbca6207b7345ee126728425`, local HEAD | `.vendor/wlroots` | https://gitlab.freedesktop.org/wlroots/wlroots | A |
| xfwm4 | GPL-2.0-or-later for `src/events.c` and `src/compositor.c`; `COPYING` contains GPL-2.0 text | `271ad9aec2cac13e71bd7d3fea7ef2abecf9237f`, supplied checkout revision; earlier archive revision unknown | `.vendor/xfwm4-git` | https://gitlab.xfce.org/xfce/xfwm4 | I; behavior reference only, independent implementation |
| IceWM | `COPYING` contains LGPL-2.0 text; README says LGPL, but `src/wmclient.cc` has no SPDX header or version qualifier: only/or-later unresolved | `1d93c1ecd779f34d6dccfd6c4b0808d4cc1599b8`, local HEAD; earlier archive revision unknown | `.vendor/icewm-git` | https://github.com/ice-wm/icewm | I; behavior reference only, independent implementation |
| Ananicy-cpp | GPL-3.0; pinned `LICENSE` per scheduling report, only/or-later unresolved | `3554447c1ca495478bd00e002078847dfd2205d6`, pinned research | — | https://gitlab.com/ananicy-cpp/ananicy-cpp | I |
| systemd | LGPL-2.1-or-later for the four studied `man/*.xml` files listed below, per their SPDX headers; `README` says code is LGPL-2.1-or-later with exceptions | `36c8cc57cc3d033222fff73b893f9164ad193376`, local HEAD | `.vendor/systemd` | https://github.com/systemd/systemd | I; behavior reference only, independent implementation |
| Linux kernel documentation | Per-file SPDX unresolved; web documentation does not establish licence terms | web, not vendored | — | https://www.kernel.org/doc/html/latest/admin-guide/cgroup-v2.html ; https://www.kernel.org/doc/html/latest/accounting/psi.html | I |

Mechanisms studied and gaps:

| Upstream | Mechanism and path | Gap |
| --- | --- | --- |
| Smithay | `src/backend/drm/compositor/mod.rs`: DRM plane assignment and scanout | Plane eligibility and visible-element results need caller and backend inspection before use. |
| xfwm4 | `src/events.c` and `src/compositor.c`: window state, activation, mapping and fullscreen compositing | Resource snapshots must use canonical state and reliable visibility; fullscreen alone does not justify redirection changes. |
| IceWM | `src/wmclient.cc`: fullscreen, activation, workspace and visibility state | Snapshot integration is deferred; exact file licence and LGPL version qualifier remain unverified. |
| PowerDevil | `daemon/powerdevilcore.cpp`: separate inhibitions and action timer refresh | Power inhibition is distinct from scheduler priority; release and bus-loss behavior need integration. |
| Pop Shell | No exact mechanism file identified in the V20 research reports | No local checkout; exact file terms and applicability remain unverified. |
| plasma-workspace | Checkout-wide search for app scopes and `StartTransientUnit` in `V20-research-identity.md`; no mechanism file identified | Search found no implementation; checkout lacks a top-level licence text and no exact file was identified for SPDX review. KDE launcher ownership remains unverified. |
| plasma-desktop | No mechanism file identified in the V20 research reports | The available `LICENSES/*.txt` list cannot establish terms for an unidentified file. |
| Mutter | `src/x11/window-x11.c`, `src/compositor/meta-window-actor.c`, `meta-window-actor-x11.c`, `meta-compositor-view-native.c`, and `clutter/clutter/clutter-frame-clock.c`: activation, visibility, scanout and frame scheduling | Web research reports GPL-2.0-or-later headers for the X11 actor and native view files; other exact terms and the earlier moving-branch revisions remain unverified locally. Scanout is not proof of focus or presentation. |
| GNOME Shell | No exact mechanism file identified in the V20 research reports | No local checkout; exact file terms and applicability remain unverified. |
| gnome-settings-daemon | `plugins/power/gsd-power-manager.c`: idle handling and session inhibition | No local checkout; file terms and moving-branch revision remain unverified; inhibition is distinct from scheduler priority. |
| Ananicy-cpp | `README.md`: process-name rules, types, cgroups and scheduling settings | No local checkout; README terms are unverified. Detecting active ownership and yielding is deferred. |
| systemd | `man/systemd-coredump.xml`, `man/org.freedesktop.systemd1.xml`, `man/systemd.resource-control.xml`, `man/systemd.scope.xml`: scopes, manager API and resource control; each header says `LGPL-2.1-or-later` | Confirm protocol behavior against supported versions; the web-consulted `src/core/dbus-cgroup.c`, `dbus-scope.c`, `dbus-manager.c`, `src/basic/cgroup-util.h` and `time-util.h` are absent from this checkout, so their local file terms remain unverified. |
| Linux kernel documentation | [`Documentation/admin-guide/cgroup-v2.rst`](https://www.kernel.org/doc/html/latest/admin-guide/cgroup-v2.html) and [`Documentation/accounting/psi.rst`](https://www.kernel.org/doc/html/latest/accounting/psi.html): cgroup accounting and pressure | PSI may be unavailable or unsupported; use bounded fallback. Per-file licence terms remain unverified. |

Unresolved local evidence: Pop Shell, Mutter, GNOME Shell,
gnome-settings-daemon, Ananicy-cpp and the Linux kernel documentation have no
matching checkout under `.vendor/` at depth two; their exact studied file
headers and local revisions cannot be checked. In particular the Linux web
pages do not establish SPDX terms for either source document. IceWM's
`src/wmclient.cc` has no SPDX identifier and its copyright header does not state
an LGPL version or later-version option; the text of `COPYING` alone does not
settle that choice. The local systemd checkout has no top-level licence text or
`LICENSES/` directory. Plasma file-specific gaps are listed above. `fd` was
unavailable, so the checkout search used `find .vendor -maxdepth 2 -type d`.
The absence of a checkout does not resolve any licence qualifier.

The new checkout revisions do not establish
the revisions of the earlier archive-based research. Follow up unresolved
archive revisions, upstream licence qualifiers and
file-level terms before any attributable reuse. This table does not establish
that remote HEADs match previously consulted branch contents or that local
working trees match their HEADs.
