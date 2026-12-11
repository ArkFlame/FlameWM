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

Local revision values are read directly from `.git/HEAD` and, for symbolic
HEADs, the named `.git/refs/heads/*` file; COSMIC submodule HEADs are in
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
| PowerDevil | Unresolved; GitHub licence endpoint returns `NOASSERTION` | `a50a4775d0ef1b378a8a6e12249ea85547df329e`, remote HEAD metadata and pinned README; earlier report used moving branch | — | https://github.com/KDE/powerdevil | I |
| plasma-workspace | Mixed; file-level SPDX unresolved | `09488e5e5741ba7995ea347d9cd00bbe3e381dbf`, local HEAD | `.vendor/plasma-workspace` | https://invent.kde.org/plasma/plasma-workspace | I |
| plasma-desktop | Mixed: `LICENSES/` includes GPL, LGPL, BSD and MIT; exact file unresolved | `da1320baee90418edba44294d874b184ae8af6c6`, local HEAD | `.vendor/plasma-desktop` | https://invent.kde.org/plasma/plasma-desktop | I |
| Mutter | GPL-2.0; GitHub licence endpoint and COPYING; only/or-later unresolved | `fda760cace8a8bbca4ee9e0b267d406f8a7184fe`, remote HEAD metadata and pinned COPYING | — | https://github.com/GNOME/mutter | I |
| GNOME Shell | GPL-2.0; GitHub licence endpoint and COPYING; only/or-later unresolved | `43f2d828db60bebd649eff939ef3f1b516b7aab8`, remote HEAD metadata and pinned COPYING | — | https://github.com/GNOME/gnome-shell | I |
| gnome-settings-daemon | GPL-2.0; GitHub licence endpoint and COPYING; only/or-later unresolved | `1273cd171031ce9b3b08f30ed2e1f6e9ac78be63`, remote HEAD metadata and pinned COPYING; earlier report used moving branch | — | https://github.com/GNOME/gnome-settings-daemon | I |
| Gamescope | BSD-2-Clause; local `LICENSE` | `4c506b04cd1752271b0cd9ad53e959d7136e51f9`, local HEAD | `.vendor/gamescope` | https://github.com/ValveSoftware/gamescope | A |
| Hyprland | BSD-3-Clause; pinned `LICENSE` | `9728a2f9a925dd06e74503be9fd74493eb39cafe`, remote HEAD metadata and pinned LICENSE | — | https://github.com/hyprwm/Hyprland | A |
| Smithay | MIT; `Cargo.toml` and `LICENSE.txt` | Unresolved: archive has no `.git/HEAD`; package version is not an immutable revision | `.vendor/smithay-master` | https://github.com/Smithay/smithay | A after identifying revision |
| wlroots | MIT; local `LICENSE` | `efb9f030bec155eadbca6207b7345ee126728425`, local HEAD | `.vendor/wlroots` | https://gitlab.freedesktop.org/wlroots/wlroots | A |
| xfwm4 | GPL-2.0-or-later for `src/compositor.c`; `COPYING` contains GPL-2.0 text | Unresolved: archive has no `.git/HEAD`; `4.20.0-dev` in research is not an immutable tag | `.vendor/xfwm4-master` | https://gitlab.xfce.org/xfce/xfwm4 | I |
| IceWM | LGPL-2.0; `COPYING` contains version 2, only/or-later unresolved | Unresolved: archive has no `.git/HEAD`; `VERSION` says `4.1.0`, not proof of a matching tag | `.vendor/icewm-master` | https://github.com/ice-wm/icewm | I until file terms and revision are verified |
| Ananicy-cpp | GPL-3.0; pinned `LICENSE` per scheduling report, only/or-later unresolved | `3554447c1ca495478bd00e002078847dfd2205d6`, pinned research | — | https://gitlab.com/ananicy-cpp/ananicy-cpp | I |
| systemd | LGPL-2.1-or-later for code per local `README`, with exceptions; documentation file terms unresolved | `36c8cc57cc3d033222fff73b893f9164ad193376`, local HEAD | `.vendor/systemd` | https://github.com/systemd/systemd | I |
| Linux kernel documentation | Unresolved per-file SPDX; repository licence endpoint returns `NOASSERTION` | `4ec72f133408234710423aa2978cb6645137ea93`, remote HEAD metadata and pinned cgroup-v2 and PSI documentation | — | https://github.com/torvalds/linux | I |

The pinned kernel documents consulted are
[`Documentation/admin-guide/cgroup-v2.rst`](https://raw.githubusercontent.com/torvalds/linux/4ec72f133408234710423aa2978cb6645137ea93/Documentation/admin-guide/cgroup-v2.rst)
and [`Documentation/accounting/psi.rst`](https://raw.githubusercontent.com/torvalds/linux/4ec72f133408234710423aa2978cb6645137ea93/Documentation/accounting/psi.rst).
Follow up unresolved archive revisions, upstream licence qualifiers and
file-level terms before any attributable reuse. This table does not establish
that remote HEADs match previously consulted branch contents or that local
working trees match their HEADs.
