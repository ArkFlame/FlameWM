# l03-icon-theme-startup-scan
STATUS: OPEN

About 1468 statx at startup go to /usr/share/icons/* across about 12 themes (Breeze_Light, breeze_cursors, breeze-dark, Oxygen_* ...). Find the startup code that stats every installed icon theme (crates/flamewm-integrations-linux/src/icon_theme*.rs, icon_service/, icons/) and restrict startup to the active theme plus its Inherits chain plus hicolor; other themes load lazily on first lookup. Keep lookup results identical (add a test that resolves the same icon before and after). Cite .vendor/ KDE or freedesktop icon-theme precedent.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change. Read docs/STARTUP_STATX.md first.

## Result
