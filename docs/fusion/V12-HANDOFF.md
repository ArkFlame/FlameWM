# V12 handoff (2026-12-10)
Goal: responsiveness first. User report on a ~0.2.40 Bay Trail build: ~4 s between visible updates, laggy cursor/menus, marquee CPU spikes. Not yet reproduced; identity of installed build unverified.
State: HEAD 307adf9be (0.2.41 version bump; package build running via scripts/build-deb, log scratchpad/deb3.log). KINGSTON has only 0.2.40 (broken Alt+Tab). b9bdb7601 fixes Alt+Tab (nested frames in docs/fusion/evidence/v11-nested/). 0.2.41 is NOT a regression fix.
Suspect commits: 4c17dbb65 (pacing wired), 3a483cca1, 8c0d73dbe, c3bc96890 (per-output cursor, lower-z capture).
Process: native agents only; one Cargo owner (main session); workers read-only or disjoint paths.
Nothing here is verified on KMS/Bay Trail hardware.
