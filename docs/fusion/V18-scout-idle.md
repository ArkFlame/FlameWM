# V18 scout: idle wakeups (finder, settings, tray, dock) (static, UNVERIFIED; saved by the integrator)

- F1 finder: a 5 s placeholder tick repaints while the window is obscured, no guard (`crates/flamewm-finder/src/lib.rs:70, 483-484, 558-568`); settings guards the same path with `!self.obscured`; `Visibility` events are ignored (lib.rs:533). Runs only while the finder is open. Fix: skip paint when obscured, repaint once on uncover.
- F2 dock bounce: stops correctly (period end or window arrival), off by default (`dock.launchBounce` false). Edge: a pending hop that expires while the dock is hidden leaves `dock_bounce` Some, which keeps `dock_idle` false (`flamewm-shell/src/app/dock.rs:429`). Fix: clear on expiry regardless of hidden state (path owned by the dock writer this round).
- Settings and tray are event-driven, no periodic timers, no DBus polling found. Finder index updates are inotify-driven.
- Not covered: OSD/tooltip deadlines, autohide timers.
