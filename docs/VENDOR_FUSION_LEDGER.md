# Vendor FUSION ledger

Cross-session index for the vendor FUSION campaign (rules: docs/VENDOR_FUSION_CAMPAIGN.md). Engineering defects stay in docs/ENGINEERING_LEDGER.md.

HEAD at start: 882fe4eee (after 0.2.36).

## Vendor inventory (local .vendor only)

| repo | revision | license file |
|---|---|---|
| ark-master | 882fe4eee | COPYING.icons |
| coconut-main | 882fe4eee | none |
| CodexBar-main | 882fe4eee | LICENSE |
| cosmic-epoch | e98f828 | none |
| creamui-main | 882fe4eee | none |
| cursors-icons-themes-kdestore | 882fe4eee | none |
| FileWheel-main | 882fe4eee | LICENSE |
| flamewm-c-reference | 882fe4eee | none |
| flamewm-liquid-glass | 882fe4eee | none |
| gamescope | 4c506b0 | LICENSE |
| icewm-master | 882fe4eee | COPYING |
| iNiR-main | 882fe4eee | LICENSE |
| jay | 26cca10 | LICENSE |
| kensaku-master | 882fe4eee | LICENSE |
| kwin-master | b5e8906 | none |
| labwc | c6a55f3 | LICENSE |
| libdrm | 92e145c | LICENSES |
| libinput | 2b2ea5d | COPYING |
| lightdm-main | 882fe4eee | COPYING.GPL3 |
| LingmoOS-main | 882fe4eee | LICENSE |
| LordOS-main | 882fe4eee | LICENSE |
| MacTahoe-gtk-theme-main | 882fe4eee | COPYING |
| MacTahoe-icon-theme-main | 882fe4eee | COPYING |
| mangowm | 39e26f2 | LICENSE |
| mate-desktop-master | 882fe4eee | COPYING |
| mesa | 237a6ae | none |
| nox-main | 882fe4eee | none |
| plasma-desktop | da1320b | COPYING.DOC |
| plasma-workspace | 09488e5 | none |
| polkit | 213680d | COPYING |
| polkit-kde-agent-1 | b54248c | LICENSES |
| qtbase | 0410419 | licenseRule.json |
| rustfetch-main | 882fe4eee | LICENSE |
| RustWebRender-0.0.9 | 882fe4eee | LICENSE |
| sddm-develop | 882fe4eee | LICENSE |
| seatd | 92b1617 | LICENSE |
| smithay-master | 882fe4eee | LICENSE.txt |
| starling-main | 882fe4eee | LICENSE |
| sway | c320345 | LICENSE |
| systemd | 36c8cc5 | LICENSE.GPL2 |
| terminator-master | 882fe4eee | COPYING |
| vela-main | 882fe4eee | LICENSE |
| wlroots | efb9f03 | LICENSE |
| xfdesktop-master | 882fe4eee | COPYING |
| xfwm4-master | 882fe4eee | COPYING |
| xwayland-satellite | 6f6b617 | LICENSE |

Revision `none` = not a git checkout (archive); license `none` = no top-level license file found.

## Task rows

| id | status | owner | next step |
|---|---|---|---|
| F14/F15/F16 outline+move+selection pipeline | IMPLEMENTING | scouts a1-a3 | trace live path, exact stroke damage, incremental icon membership |
| F16 desktop selection | TESTED (unit) | selection agent | spatial index + no per-motion node writes landed 3ac1d898f; Bay Trail measurement owed |
| F15 move snap lookup | TESTED (unit) | primary | snap_target_and_work skips output lookup unless a snap can fire; hide-scrub and snap-ring all-output wake remain OPEN |
| F10 output-local wake/callbacks | TESTED (unit) | drm agent | marquee scoped wake, per-output callback answers, secondary-output layer callbacks; snap ring still wakes all outputs (needs SnapPreview rect accessor) |
| F21 DPMS | WIRED + TESTED (unit) | dpms agent | output_power.rs, wlr protocol global, drm commit_power, paint gate; idle timer + inhibit hook 7a/7b OPEN; hardware proof owed |
| F07/F08 multi-GPU | PARTIAL | multigpu agent | render-node feedback tranche, cross-device import path, backoff in dmabuf.rs; settle hook applied in drm/mod.rs; S4/S5/S6/S8/S9 OPEN, S10 hardware proof owed |
| F23/F24 session | TESTED (shell) | session agent | per-session log/env ownership, process-group kill, session target; live two-session run owed |
| F25 portal | STAGED | portal agent | S0/S1/S2 pure logic landed; PipeWire crate NOT-PRESENT offline, S3-S5 wait on dependency decision |
| F02-F04 Vulkan | STAGED | plan only | docs/VENDOR_FUSION_VULKAN_PLAN.md; no ash/vulkano locked offline; needs dependency and licence decision |
| G-SCOUT fullscreen/gaming vendor scout | SCOUTED | fullscreen scout | docs/fusion/vendor-fullscreen-scout.md; kwin b5e8906, gamescope 4c506b0, sway c320345, wlroots efb9f03, cosmic-epoch e98f828; icewm/xfwm4/smithay are not own repos (parent HEAD leaks); hyprland absent from .vendor |
| G-H1 OR game-child placement | IMPLEMENTED (unit, uncompiled) | fullscreen scout | crates/flamewm-wm-wayland/src/fullscreen_or_child.rs; port of gamescope steamcompmgr.cpp:5809; wiring hunk in xwayland.rs owned by xwayland agent; cargo test owed |
| G-H2 focus-loss restore per mode | IMPLEMENTED (unit, uncompiled) | fullscreen scout | crates/flamewm-wm-wayland/src/fullscreen_focus_restore.rs; desktop keeps, mode-switch exits on focus loss/Alt+Tab; handlers.rs wiring owed |
| G-H3 scanout overlay veto | IMPLEMENTED (unit, uncompiled) | fullscreen scout | crates/flamewm-wm-wayland/src/scanout_overlay_veto.rs; drm/mod.rs scanout_eligible wiring hunk owed (only switcher vetoes today); REEMIT NEEDED: none (no TS) |
