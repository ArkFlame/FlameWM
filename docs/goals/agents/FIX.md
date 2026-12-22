# Role FIX (one issue or one defect)
Read BRIEF.md. Input: issue number or task text.
1. `gh issue view N --comments`; `git log --oneline main --grep '#N'`; read the evaluator verdict if given.
2. Reproduce by reading: trigger, path (file:line), why no guard stops it. If main already handles it, stop.
3. Compare `.vendor` desktops for behaviour questions. Fix at the root, smallest coherent change, both X11 and
   Wayland when both have the bug. Note CPU, memory, wakeup and I/O effect.
4. Add a unit test that fails without the change. Run the BRIEF compile checklist. Commit.
5. Write the closing draft (under 900 chars): cause, commits, AI-reviewed only vs built/run, residual risk.
Report under 60 words: fixed / already fixed / needs hardware / not fixable, commits, the one open risk.
