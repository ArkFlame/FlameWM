# V20 queue and ownership (UNBUILT / UNTESTED)

Model: `openai/gpt-6.1-terra` via OpenCode MCP `delegate_task` (shared checkout, no git/cargo). Fallback on quota: native Claude Agent. No SubQ.
Note: earlier pool 541cc4307b (gpt-6.2-sol) stopped on ChatGPT usage limit; terra accepted work at launch.

## Wave 1 (running, one sole-writer doc each)
| Run | Workstream | Output |
|---|---|---|
| mxjlv8sk-6c6f54 | 9 upstream: Feral/System76/Ananicy | V20-research-sched-daemons.md |
| mxjlva3z-e90d01 | 2/3 compositor hooks | V20-research-compositor-hooks.md |
| mxjlvdas-49be33 | 5 backend systemd/cgroup | V20-research-backend.md |
| mxjlvg6i-d583fc | 8 wiring scout | V20-scout-wiring.md |
| mxjlvlie-9ce27d | 4 identity | V20-research-identity.md |
| mxjlvog1-022356 | 6 sampler | V20-design-sampler.md |
| mxjlvqzm-6f1c4b | 7 recovery | V20-design-recovery.md |
| mxjlvuf3-3cae7c | 9 desktops/X11/power | V20-research-desktops-x11-power.md |
| mxjlvx0f-d30446 | 8 settings/UI | V20-design-settings-ui.md |
| mxjlvzox-98289b | 1 policy | V20-design-policy.md |

## Next (implementation wave, after docs land; parent integrates shared files)
G01-G40 from handoff section 9 stay ready; assign only on proven gap. Implementation briefs: pure policy module, snapshot emit (Wayland), snapshot emit (X11), backend worker, sampler, lease journal/recovery, settings schema+migration, status DTO/UI, security/perf reviewer (workstream 10 starts when first source lands).
Rule: one writer per path; shared files (state/mod.rs, settings schema roots, Cargo manifests) edited only by parent from hunk handoffs.

## Progress (parent log)
- Docs reviewed: sampler, policy (owner flamewm-api/resource_policy.rs), recovery (no CAS in SetUnitProperties => quotas gated). Landed: daemons, desktops (partial), control-security, identity (partial; KDE appscope + pressure-vessel unverified => fail open), wiring.
- Briefing lesson: "docs only" wording made workers refuse to read Rust; briefs now say read all source, write one doc.
- Implementation running: v20-i-policy (flamewm-api/src/resource_policy.rs), v20-i-sampler (resource_sampler.rs), v20-i-lease (flamewm-platform/src/resource_lease.rs). Parent adds `mod` lines in lib.rs files after files land.
- Traces running: v20-t-wayland, v20-t-x11; retries: backend2, settings2, consolidate2; provenance, packaging.
- RULE: workers must NOT author tests (goal: no test authoring). Parent stripped cfg(test) modules added by v20-rv-policy-status from resource_policy.rs/resource_status.rs.
- RULE: workers must NOT author tests (goal). Parent stripped cfg(test) modules from resource_policy.rs/resource_status.rs.
