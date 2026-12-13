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
