# l03-icon-theme-startup-scan
STATUS: PARTIAL

About 1468 statx at startup go to /usr/share/icons/* across about 12 themes (Breeze_Light, breeze_cursors, breeze-dark, Oxygen_* ...). Find the startup code that stats every installed icon theme (crates/flamewm-integrations-linux/src/icon_theme*.rs, icon_service/, icons/) and restrict startup to the active theme plus its Inherits chain plus hicolor; other themes load lazily on first lookup. Keep lookup results identical (add a test that resolves the same icon before and after). Cite .vendor/ KDE or freedesktop icon-theme precedent.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change. Read docs/STARTUP_STATX.md first.

## Result
| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-integrations-linux/src/icon_theme/lookup.rs:175-243` | Index build parses active theme inheritance and builds roots only for ordered themes, but explicitly adds Breeze in addition to hicolor. | None: removing Breeze changes established fallback behavior, including tested behavior at `tests.rs:351-364`, and would violate pixel-identical lookup without a compatible design. | Startup's reported 1468 statx calls are not freshly attributable to this path. |
| `crates/flamewm-integrations-linux/src/icon_theme/lookup.rs:245-340` | File-index directory scan is deferred with `OnceLock` until first lookup; no eager all-theme scan is visible in this owner. | None. | No executed runtime evidence to confirm actual startup statx behavior. |
| `.vendor/LingmoOS-main/core32/kcms/icons/main.cpp:233-246` | KDE-derived icon settings code enumerates theme directories to find theme metadata; it does not establish that FlameWM can drop its Breeze fallback. | Reference only; no precedent-based production edit justified. | This precedent concerns settings enumeration, not icon lookup behavior. |
| `docs/swarm/wave17/l03-icon-theme-startup-scan.md:2-14` | Recorded findings and scope limitation. | Documentation status/result updated. UNBUILT. | Startup behavior remains unverified. |

PARTIAL: Source inspection found lazy lookup scanning and ordered inheritance in the active index, but the existing explicit Breeze fallback prevents safely narrowing the chain while preserving lookup behavior. No production edit or regression test was made. Build/runtime verification was excluded by the brief; rerun a fresh startup statx trace and identify the caller responsible for the reported all-theme scans before changing production code.
