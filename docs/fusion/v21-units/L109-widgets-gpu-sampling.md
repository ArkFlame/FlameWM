V21-OPEN
# L109-widgets-gpu-sampling

## Ownership
Sole writer: crates/flamewm-desktop/src/widgets/sampling.rs (uncommitted edits exist: re-read, keep them). Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, say exactly why with file:line and pick the next worst item in scope.

## Mission
GPU/CPU widget sampling: sample at most once per second, share one read per source across widgets, skip while no widget visible; cache the sysfs file handles instead of reopening.

## Evidence

- Route: FlameWM source-first, Rust systems, performance proof, and reference mining loaded. Required work was source-only; no runtime/performance claims or measurements are made.
- Current source: `crates/flamewm-desktop/src/widgets/sampling.rs:46-55,87-88,142-171` suspends scheduling while obscured, schedules sampling only for widgets that need it, and computes a shared metric demand in one widget-list pass. Its normal statistics cadence is `SAMPLE_INTERVAL` at `crates/flamewm-desktop/src/widgets/mod.rs:146-151` (four seconds).
- Current source: `crates/flamewm-desktop/src/widgets/lifecycle.rs:50-82,86-119` stops sampling while covered/obscured and samples immediately on resume; `refresh_after_change` also samples on each visible change at lines 121-133.
- Ownership blocker: actual `/proc` reads and file opens live in `crates/flamewm-desktop/src/widgets/samples.rs:124-143,145-193,196-205`, not this unit's sole-writer file. That file has no cached handles. Repository search found no GPU/sysfs sampler or GPU widget in `crates/flamewm-desktop/src`; therefore there is no GPU source handle to cache or wire from this assigned path. Editing the sampler implementation would exceed this unit's declared ownership.
- Reference scan: `.vendor` search for GPU/sysfs found only unrelated COSMIC `Cargo.lock` wgpu entries; no applicable sampling precedent was identified. No vendor source/revision/license was used.
- Next source-confirmed issue in the subsystem: `/proc/stat`, `/proc/meminfo`, `/proc/net/dev`, and `/proc/uptime` are reopened on refresh in `samples.rs`, and uptime is also reopened by `uptime_centiseconds`; address after the parent assigns that owner. Preserve the existing four-second cadence and visibility gates.
- Future acceptance observations (not tests): CPU/memory/network/uptime demand should share reads across consumers; each source handle should be cached with correct failure/recovery behavior; refreshes must not exceed one sample per second; no reads or paints while hidden; any GPU metric must be based on an actual supported source and remain absent/unknown when unavailable.

Status: partial (no production code changed; requested sampler/file-handle mechanism is outside this unit's sole-writer path, and no GPU/sysfs sampler exists in the assigned subsystem).
Files changed:
- `docs/fusion/v21-units/L109-widgets-gpu-sampling.md` — recorded live-source findings, ownership blocker, next issue, and future acceptance observations.
Blockers: implementation requires assignment authority for `crates/flamewm-desktop/src/widgets/samples.rs`; GPU sampling has no current source to extend. No tests were written or run.
