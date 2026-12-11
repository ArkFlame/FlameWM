# X11 WM gap scout (flamewm-wm-x11, flamewm-x11-desktop)

Scope: vendor reference in `.vendor/` (read-only). Not compiled: no cargo gate was run for this scout.
Rows marked "repo" were checked with `rg` against `crates/flamewm-wm-x11/src` and `crates/flamewm-x11-desktop/src`.

| Mechanism | Upstream reference | Repo state | Priority |
| --- | --- | --- | --- |
| `_NET_WM_STATE_FOCUSED` | EWMH 1.5; xfwm4 `src/hints.c` atom list | Was absent. Now implemented in `wm/publish.rs:publish_active` + `set_client_focused`, advertised via `atoms.rs` | Done this slice |
| `_NET_WM_USER_TIME` focus-stealing guard | icewm `src/wmclient.cc` (`_XA_NET_WM_USER_TIME`), xfwm4 `src/focus.c` (~L163) | Repo has `wm/focus_guard.rs` input-recency guard but no `_NET_WM_USER_TIME` / `_NET_WM_USER_TIME_WINDOW` read | High |
| `_NET_STARTUP_ID` startup notification | icewm `src/wmapp.cc` (`_XA_NET_STARTUP_ID`), xfwm4 `src/display.c` atom table | 0 hits in repo | Medium |
| `_NET_REQUEST_FRAME_EXTENTS` | icewm `src/wmmgr.cc:806` (client message handler) | 0 hits in repo (`_NET_FRAME_EXTENTS` is published, the request is not answered) | Low |
| `_NET_WM_SYNC_REQUEST` / `_NET_WM_SYNC_REQUEST_COUNTER` | xfwm4 `src/display.c:132` (atom only); icewm marks NOT supported (`COMPLIANCE:181`) | 0 hits in repo; resize tearing mitigation absent | Medium, large |
| `_NET_WM_BYPASS_COMPOSITOR` | xfwm4 `src/compositor.c:3929`, `src/hints.c:1197` | 0 hits in repo | Low (no unredirect policy hook yet) |
| `_NET_WM_FULLSCREEN_MONITORS` | icewm `src/wmframe.cc:3470` | 0 hits in repo | Low |
| XSMP session management | icewm `src/ysmapp.cc:149` (`SmcOpenConnection`) | 0 hits (`SESSION_MANAGER`, `Smc`) | Out of WM scope; session is owned by `flamewm-x11-desktop` |
| DPMS | xfwm4/icewm: no DPMS call in the scouted WMs; screensaver query only in icewm | Lock side is NOT missing DPMS: `crates/flamewm-lock/src/x11.rs:149-189` dlopens `libXext.so.6` at run time and resolves `DPMSEnable`/`DPMSForceLevel`; `set_display_power` (`x11.rs:515`) drives them. WM idle query is the x11rb screensaver `ms_since_user_input` (`crates/flamewm-wm-x11/src/idle.rs:110-111`); `flamewm-wm-x11/Cargo.toml:32` enables `screensaver` only (no `dpms` feature) and the WM makes no DPMS calls. Lock on-path gap analysed in `V19-lock-dpms.md` | Medium (WM: idle-to-lock only; lock: see `V19-lock-dpms.md`) |
| DAMAGE tracking | xfwm4 `src/compositor.c:3386` (`XDamageCreate`, `XDamageReportNonEmpty`); icewm `src/preview.cc:37` | Used for switcher previews (`wm/mod.rs:552`) only | Medium |
| XSYNC counters | xfwm4 `src/display.c:132` | Not used | Low |
| Desktop icon performance | xfdesktop-master, mate-desktop-master | Not scouted in depth this slice | Open |
| lightdm, sddm, polkit | display manager / auth agent, not WM mechanisms | n/a | n/a |

## Next units (ranked)
1. `_NET_WM_USER_TIME` read plus focus-stealing veto in `wm/focus_guard.rs` (icewm `wmclient.cc`).
2. `_NET_STARTUP_ID` parse for busy-cursor hand-off.
3. `_NET_REQUEST_FRAME_EXTENTS` reply in `wm/events.rs` client-message path (icewm `wmmgr.cc:806`).
4. DPMS: enable `dpms` feature and gate `idle.rs` on `DPMSInfo`.
