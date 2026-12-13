# V21 checkpoint

- 2026-12-12: HEAD bac1497a3 (v0.2.48), clean tree except untracked scratch files. V21 handoff persisted verbatim at docs/fusion/V21-HANDOFF.md. Source-only; old build exception expired.
- Models discovered: openai/gpt-6-luna (healthy, favourite), opencode/subq-savant-1.4-free (healthy). Other pool 541cc4307b (gpt-6.2-sol) is limit-stopped from earlier work and not reused.
- Pool d9a78f64ee launched with 10 lanes L01-L10.

- UI specimen persisted: docs/fusion/V21-UI-REFERENCE.html (static mock; panels Connections/Volume/Settings/Task Manager/states).

- 2026-12-12 22:00: round 1 landed ~53 lines (workers stopped at hub requests/analysis). Brief rewritten (shared edits allowed, analysis-only = failure). Round 2 units L21-L29 launched on luna (L28/L29 spilled to subq at cap). Start-ghost worker run mxkyj3hm-d0355f separate.

## Checkpoint 2026-12-12T23:58:21Z
Landed (local, UNBUILT/UNTESTED): audio popup pitch, finder paint keys, bluetooth path/ids, notification stale actions, reactor EINTR/deadline/timeline, rubber comment. Reverted: NM reply.rs hunks (multi-hint reject, strength error, state map).
Pool d9a78f64ee: briefs through L246; L236-L246 hunts queued/running. Open: V20 resource_facts/runner quota-lease diff (needs review), L167, L192/L199 r2 results.

## Provider state 2026-12-13T00:24:26Z
All worker providers exhausted: openai/gpt-6-luna (ChatGPT usage limit, backoff until ~00:47Z), opencode free lanes (free-limit), commandcode (insufficient credits), open-design and opencode-go (limit hits). Native Claude subagents barred by standing user rule. Pool d9a78f64ee limit-stopped with 7 queued: L268-L274 hunts + L167 retired. Resume: run_pool with luna lane after cooldown, brief template /tmp/claude-1000/s/675843781594/scratchpad/v21-brief.md (copy of pool briefTemplate).

## Checkpoint (parent, source-only)
Local commits this stretch (UNBUILT/UNTESTED): 5ab26ec87 79bf4b7f3 2544a6c8d e01cf2c56 4c9d8637c 1f28a77fa 68f246a9a 791a03cd9 191fcbbd7 35b2f612d da65c366f. Reverted worker diffs: Finder grouped headers, Alt+F4 (ACTIONS.len pin), start scoring rewrite, toast hover pause, tab wrap, Ctrl+Enter reveal, airplane strict parse, task-manager clipboard (startup connect+dep), start recents (per-call alloc), toast order flip. Open: L304 P0 taskbar hover needs runtime measurement; Start recents need a persisted store; widget resize handle, terminal URL click produced no diff. Perf audits L551-L555 found no defect (caches already exist).

## Checkpoint 2 (parent, source-only)
Local commits (UNBUILT/UNTESTED) since the previous checkpoint: 0d4191e99 finder Alt+1..9; e9b655527 volume tooltip; 70c7dabb7 battery/Bluetooth/network/clock tooltips; 574b2225a explorer nav and show-desktop titles; a5a0183af explorer empty folder + terminal Ctrl+Shift+=; b0268566d breadcrumb font key + shell recents module; 12aee4421 Alt+D, finder Ctrl+Backspace, terminal Insert keys; 08467ff8d launcher recents persisted; 2ecc14b0d explorer drag autoscroll; e15205ca5 type-ahead ASCII; 61efb9f58 widgets clock date / toast borrow; f8606c5bd explorer drop status cache, task-manager header gate; f61a37de0 Menu/Shift+F10 menus, notification Up/Down; 17fecd36d finder preview scroll; d9c9a3bbb list focus Home/End.
Reverted as unsafe: render-x11 damage diffs (L69/L71 hover work stays open pending runtime measurement), quick-controls slider/audio focus rewrites, explorer sidebar/F6/Tab rewrite, terminal Shift+F10 and bell removal, settings Ctrl+PageUp release handler, explorer comparator rewrite.
