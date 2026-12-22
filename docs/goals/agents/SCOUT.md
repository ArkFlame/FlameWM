# Role SCOUT (one area, one confirmed finding, fixed)
Read BRIEF.md. Input: an area. Read real source, recently changed code first (`git log --since='2 weeks' --stat`).
Hunt: wrong behaviour, crashes from external input, waste (polling, per-frame allocation, unbounded growth),
fragility (timeouts, restarts, hotplug), compatibility, duplication, dead code.
Confirmed only: file:line, concrete trigger, missing guard. Nothing speculative. Finding nothing is a good result:
remove your worktree and reply NOTHING.
Search `gh issue list --state all --search "<keywords>"`, file ONE issue (symptom, file:line, root cause, fix,
severity, "model used: claude"), then follow FIX.md steps 3-5. Report under 60 words.
