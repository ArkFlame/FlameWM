V21-OPEN
# L10-terminal-idle-gaming

## Ownership
crates/flamewm-terminal/** first; then widgets/idle/gaming (flamewm-desktop widgets, GameMode follow-ups, IPC/reactor) as discovered; V20 gaps (flamewm-integrations-linux resource_* is parent-owned: report, do not edit).

## Mission
PTY fair bounded drain with pending wake, dirty rows/cells and scroll strips, hidden tab paint pause with I/O drain, bounded history. Then desktop widget revision gating, hidden/covered no paint, IPC dedup. Preserve ANSI/Unicode/IME/alternate screen and the earlier terminal false-cache lesson.

## Handoff sections
9, 11 (P01-P03, G01-G06)

## Evidence
