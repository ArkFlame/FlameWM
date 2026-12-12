V21-OPEN
# L46-ipc-coalesce

## Ownership
flamewm-control-*, shell IPC publishers (L32 owns x11 reactor files; you own control crates + shell publishers).

## Mission
Semantic snapshot dedup with trailing update, bounded queues and deadlines, remove duplicate subscriptions; never coalesce ordered actions.

## Handoff sections
9 (G04)

## Evidence
