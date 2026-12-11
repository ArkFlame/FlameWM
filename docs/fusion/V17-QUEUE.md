# V17 queue
- V17-001 I01 provenance: done (snapshot branch, fmt commit 44a08373c).
- V17-002 I02 compile triage: cargo check --workspace --all-targets running; log scratchpad/check1.log.
- V17-010 scout X11 WM RTTs (from V16-216): implement items 7 (dock/strip double restack), 2 (pipelined manage reads), 3 (pipeline is_switcher_card_window), 9 (_NET_CURRENT_DESKTOP echo counter) AFTER delivery; items 6 and 8 need audit.
- V17-011 scout UI: analog clock face rebuilt per second (widgets/sync.rs:23-50); panel full repaint (Dock lacks region paint, render-x11 app/mod.rs:877-885); task-slot reindex per event; dock layout cache dropped per window change. AFTER delivery.
