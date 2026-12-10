# V11 nested runtime evidence (2026-12-10, private winit session, own D-Bus, flamewm-proof)
- 01-idle.png: idle desktop, xclock above icons.
- 03-tray-hover.png: wifi tray item hover highlight.
- 07-marquee.png: marquee outline (2px red, no fill) above wallpaper, hidden behind the xclock window (below windows). 08-after.png: outline gone on release.
- Alt+Tab ROOT CAUSE (log alttab-before-fix.log): ui/shell/switcher.html had id="switcher-row--state" in all 8 rows (duplicate runtime id) and empty state divs (no text child), so the shell document failed to build ("window switcher failed (nonfatal)") and the card never showed. Introduced by 13a66467a.
- 13-alttab.png: after fix, vertical list (xclock, Desktop) with highlighted Desktop row. 14-alttab-after.png: Alt released, windows hidden, card closed.
Not covered: KMS/hardware, blur frames, CPU numbers, gaming.
