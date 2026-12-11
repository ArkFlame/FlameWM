# V20 adaptive resource sampler: pure policy specification

Status: design only; unbuilt and untested. Defaults below are starting policy values,
not measured performance claims. The V20 handoff's identity, visibility, lease,
recovery and opt-in gates are mandatory; this sampler does not establish them.

## Existing source and ownership

- `crates/flamewm-task-manager/src/model.rs:36-52,54-94,104-130,519-615`
  provides machine-wide `/proc/stat` CPU percentages, per-process tick-derived
  percentages, a cached PID list, a top-64 ranking and a rotating slow set.
  These are useful algorithmic precedents, not cgroup `cpu.stat` counters or
  verified resource-unit identity. Process percentages cannot safely be summed
  into unit usage, especially across changing membership.
- `crates/flamewm-task-manager/src/lib.rs:146-161,176-195` starts that worker
  only while the window exists and parks it when hidden. Do not force the task
  manager open or use its visibility gate for resource policy.
- `crates/flamewm-shell/src/app/usage.rs:1-19,230-258` is an AI provider usage
  card and visibility-dependent fetch scheduler, not a CPU sampler. Its cached
  deadlines are a scheduling precedent only.
- WM supplies authoritative visibility and identity snapshots; a single
  off-thread backend owns cgroup reads, PSI subscriptions, clock and leases.
  A pure Rust policy module, in an existing appropriate core crate, owns only
  the state and decisions below. No UI, filesystem, clock, fd, syscall, timer,
  process enumeration or actuation is inside it. This is a proposed boundary,
  not a claim that the feature already exists.

## Interface and time

Pseudo-Rust; identifiers are semantic contracts, not existing API:

```rust
struct UnitKey { manager: ManagerId, unit: UnitId, cgroup: CgroupId, incarnation: u64 }
struct Stamp { session: SessionId, generation: u64 }
struct Counter { unit: UnitKey, stamp: Stamp, at_us: u64, usage_usec: u64 }
struct Context {
    stamp: Stamp, now_us: u64, active: bool, quota_opt_in: bool,
    recovery_ready: bool, capacity_cores: Option<f64>,
    units: Vec<UnitFacts>, psi: PsiState,
}
struct UnitFacts { key: UnitKey, class: PriorityClass, verified: bool,
    exclusive: bool, visibility_known: bool, excluded: bool }
enum PsiState { TriggeredSome, TriggeredFull, Quiet, Unavailable }
enum Input {
    Snapshot(Context), Samples { stamp: Stamp, values: Vec<Result<Counter, UnitKey>> },
    Tick { stamp: Stamp, now_us: u64 },
    ReleaseAck { stamp: Stamp, unit: UnitKey, lease: LeaseToken, ok: bool },
    QuotaAck { stamp: Stamp, unit: UnitKey, lease: LeaseToken, ok: bool },
}
struct Decision { plan: ResourcePlanDelta, read: Vec<UnitKey>, next_wake_us: Option<u64> }
struct ResourcePlanDelta { stamp: Stamp, urgent: Vec<Release>, normal: Vec<QuotaChange> }
fn advance(state: &mut SamplerState, input: Input) -> Decision;
```

`now_us` and counter timestamps use the same monotonic clock epoch and checked
arithmetic. The owner serializes inputs, supplies complete current unit facts on
each snapshot, and enforces a maximum of one in-flight read per unit. Reject
out-of-order timestamps and stale session/generation samples and ticks. Reads and
acknowledgements carry the stamp used when requested; after a generation change
discard read results and do not authorize new mutations from old acknowledgements.
A successful stale quota acknowledgement still identifies an actual lease, which
must be reconciled and released if no longer safe. A new session or unit
incarnation clears its baselines.
Generation changes invalidate pending reductions, not outstanding releases:
the owner must acknowledge an outstanding release by its original lease token,
even if the current generation has advanced. Acknowledgement cannot authorize
an old reduction. `Release` includes unit, original lease token and conditional
restore intent; `QuotaChange` includes unit, quota, generation and expected
lease token. Backend must revalidate generation, identity, safety and current
property immediately before every mutation.

Only positively verified, exclusive, same-session Background units with known
visibility and no exclusion are eligible. Unknown, shared, protected,
foreground, visible, and fullscreen units never receive quotas. A fullscreen
boost must be active, the session interactive and unlocked, quota opt-in on,
and recovery and effective capacity known before any reduction. On losing any
gate, immediately release affected leases. Weights and strongest-class
resolution belong to the broader policy, not this sampler.

Review fix: Apply weights first; quota is a separate opt-in reduction, never a
replacement for weight policy. Resolve the strongest class across every process
and descendant in a resource unit: any visible, protected, shared, excluded or
unknown member, or uncertain scope, vetoes a hard cap.

## Sampling and selection

Active cadence is 1 s. On each tick request the current top eight and all
leased units, plus the next eight other eligible keys in stable ascending
`UnitKey` order from a wrapping cursor; de-duplicate. Advance cursor past the
last visited key, wrapping on registry changes. This bounds reads to 24 per
tick (eight top, at most eight leased, eight rotation); every stable eligible
unit is eventually visited. No `/proc` scan on a window event. Registry
lifecycle events update eligibility and wake the worker. A newly discovered or
newly eligible unit starts without a baseline or hot streak.

Review fix: The 24-read limit applies per tick, including retries; defer excess
work rather than add reads. Keep at most eight ranked entries and bounded
per-registered-unit baselines/streaks, not an unbounded history. Do not admit
overlapping ancestor and descendant units: hierarchical counters include
descendants and overlapping leases would double-count and compound throttling.
Unverified disjointness makes the affected units ineligible.

For each valid fresh counter of the same incarnation, compute
`cores = (usage_usec - previous_usage_usec) / (at_us - previous_at_us)`.
Thus 0.30 means 30% of one logical CPU and multi-core values may exceed 1.
The first sample establishes a baseline only. If time is non-increasing, the
counter decreases, a read fails, or identity changes, clear its hot/low streak
and baseline; a valid reset counter becomes the new baseline. An active lease
with invalid/missing data is urgently released rather than treating missing as
zero. Do not derive demand from a stale cached rate: rank only valid rates
whose last sample is at most 4 s old; expire the rest and release expired
leases. With more than 32 cold units, discovery latency grows with registry
size; rotation still guarantees progress, not a fixed discovery deadline.

Maintain at most eight ranked candidates, sorted by descending most recent
fresh rate and then ascending `UnitKey` for deterministic ties. Include only
eligible units. A candidate becomes hot on two **consecutive fresh readings**
strictly above 0.30 cores; a reading at or below 0.30 resets its hot streak.
Selection into top eight alone never starts a quota: the first baseline and
both qualifying delta readings must already exist. A selected hot unit that
leaves the top eight loses its lease urgently. Re-entry requires a new
baseline and two fresh hot deltas; selection cannot reuse a previous lease's
streak. At most eight leases exist, selected in rank order.

Review fix: Clear the baseline on leaving the top eight only for a previously
leased unit. A never-leased rotating candidate must retain its fresh baseline
and streak long enough to qualify; otherwise discovery cannot promote it.

For an active lease, three consecutive fresh rates strictly below 0.08 cores
release it; rates at or above 0.08 reset the low streak. Quota-constrained
usage is not unconstrained demand: low-rate release is a probe, not proof of
low demand. Clear baseline and streak on release; a new cap requires a new
baseline and two fresh hot deltas. Other immediate safety releases do not wait
for this hysteresis. Failed or delayed reads never count as low or hot.

## Quota and aggregate budget

Capacity `C` is the backend's conservative effective logical-core capacity,
including online cpuset and all applicable ancestor `cpu.max` limits. It must
be finite and positive; unknown or changed ancestry invalidates it until
recomputed. If capacity shrinks, urgently release enough leases before any new
reductions; do not rely on in-flight reductions to bring the total under the
new limit.

Review fix: Derive `C` conservatively from the effective CPU set and each
finite ancestor quota divided by its period; `max` is unlimited, not zero.
Ancestor bandwidth is shared with siblings, so this is an upper bound, not
reserved or guaranteed available capacity. Unknown hierarchy or effective
cpuset disables reductions. Capacity shrink does not wait for low-rate
hysteresis or new samples before releasing affected leases.

Use a common 100,000 us quota period. The aggregate ceiling is
`B = min(0.8, 0.20 * C)` cores, representing at most 20% of effective
capacity and at most 0.8 core total. A unit floor is 0.10 core (10,000 us per
period); if `B < 0.10`, apply no quota. The maximum admission count is
`N_max = min(8, floor(B / 0.10), hot_count)`; actual `N` follows hysteresis
below and never exceeds `N_max`. Admit the highest ranked hot units. For `N > 0`:
`target = min(0.10, B / N)` cores; with these defaults each admitted group
gets 0.10 core and aggregate is at most `B`. The budget is elastic as `C`
changes; it is a ceiling, not a mandate to consume all capacity. Do not
configure a quota below the floor or override an existing stricter external
policy: if the original finite quota cannot safely be preserved, skip the
unit. Backend checks representability, period and actual effective hierarchy;
if it cannot apply the exact safe value, skip rather than round upward.

Review fix: `cpu.max` is two space-separated fields, `$MAX $PERIOD`, both in
microseconds; `max` in the first field means unlimited. For a direct cgroup
write, 0.10 core at a 100000 us period is `10000 100000`, not a percentage or
`10000/100000`. Compare existing finite limits as quota/period ratios, not raw
quota values; never raise an existing stricter limit. Preserve and restore its
original period and `max`/inherited manager semantics. Check any burst policy
and scheduler applicability; if the intended ceiling cannot be guaranteed
without modifying another property or unsupported scheduler classes, skip it.

For capacity fluctuations, hold the previous admission count while capacity
remains at least `N * 0.10 / 0.20`; decrease immediately below that bound.
Increase by at most one group only after two consecutive capacity observations
at least `(N + 1) * 0.10 / 0.20 + 0.25` cores, subject to `B`, eight and
eligible hot count. Candidate displacement is immediate if a leased unit is
no longer selected; replacement waits for release acknowledgement. These
rules prevent budget overshoot during transitions; if the admission count is
zero, the same two-observation increase rule applies.

## Priority, backpressure and failure

Every snapshot advances the generation; its urgent lane contains releases for
promotions, invalidation, disable, lock, suspend, seat or output loss,
fullscreen exit, broker loss and capacity shrink. Snapshot coalescing retains
the latest complete state and the union of lease-token releases, never merely
the newest release. Drain urgent releases before normal work; discard normal
plans from older generations. A release remains pending until confirmed restored
or confirmed yielded under compare-and-swap ownership rules. No new quota or
reduction is issued while any required release is pending. On failure, surface
degraded status, retry through the recovery owner, and block reductions; never
pretend the quota was removed. Revalidate immediately before writing, since a
promotion can arrive between plan and actuation. Recovery restores original
manager properties only if current value still equals the last applied value.

`ResourcePlanDelta` is a delta against acknowledged leases, not an assertion
that writes succeeded. The owner feeds back completion and keeps a durable
lease journal; absence of journal or independent recovery disables hard caps.
On restart, release/reconcile old leases before allowing new reductions.

## PSI and quiet backoff

The backend attempts separate nonblocking CPU pressure `some` and `full`
trigger subscriptions on the relevant cgroup's `cpu.pressure`, each on its
own fd, using `some 300000 2000000` and `full 100000 2000000` respectively.
Register successful fds with the native event owner; convert readiness to
typed PSI events, never pass fds into policy. PSI is a wake hint, not evidence
of a particular unit's demand or permission to cap. A trigger resets quiet
backoff and requests an immediate bounded sampling tick, coalesced with any
in-flight tick; continue 1 s active cadence while leases or hot candidates
exist. Unsupported `full`, denied trigger setup, unavailable pressure data,
poll failure or fd loss selects bounded timer sampling; re-arm/reopen only at
the next discovery wake, and never spin. Partial availability may use the
working trigger but still uses the fallback timer.

Review fix: PSI trigger syntax is `<some|full> <stall_us> <window_us>`.
Windows must be 500000–10000000 us; unprivileged monitors require a multiple
of 2000000 us, so the original 1000000 us windows were invalid for them.
The replacement preserves the original stall fractions. Notifications are
limited to one per window; they cannot guarantee 1 s discovery. Close failed
or superseded fds, register each trigger on a separate open fd, and retain
bounded timer fallback. System-wide CPU `full` is undefined and reported as
zero; it is not a substitute for cgroup CPU `full`.

With no active lease and no hot streak, after three quiet 1 s ticks switch to
discovery intervals 5 s, 10 s, then 15 s maximum, one interval per quiet
discovery. A discovery is still the bounded cursor pass above. A lifecycle,
eligibility, fullscreen or PSI event resets to 1 s and requests an immediate
tick. While inactive, disabled or locked, release first and use event-only
waiting; do not collect process data while locked. Each decision returns one
optional absolute deadline; the caller coalesces timers and never schedules a
deadline in the past.

## Kernel references and implementation checks

- [cgroup v2: CPU interface files](https://docs.kernel.org/admin-guide/cgroup-v2.html#cpu-interface-files):
  `cpu.stat` usage is in microseconds; `cpu.max` is quota/period and hierarchy
  matters. `cpu.weight` is relative, not a reservation.
- [Pressure Stall Information: monitoring](https://docs.kernel.org/accounting/psi.html#monitoring-for-pressure-thresholds):
  threshold syntax, per-trigger fd and poll notifications; the cgroup PSI
  interface is documented under PSI cgroup support.
- [cgroup v2: cpuset interface files](https://docs.kernel.org/admin-guide/cgroup-v2.html#cpuset-interface-files):
  effective CPU sets inform capacity, not a license to change affinity.

Review fix: Parse `cpu.stat` as keyed values: `usage_usec`, `user_usec` and
`system_usec` are always reported and account for the cgroup and descendants.
The bandwidth fields `nr_periods`, `nr_throttled`, `throttled_usec`,
`nr_bursts` and `burst_usec` are conditional and non-hierarchical; they are
not substitutes for usage or proof of ancestor throttling. Usage covers all
scheduler classes, but `cpu.max` applies to fair-class processes and only
conditionally to BPF schedulers; it is not a universal CPU cap. `cpu.weight`
ranges from 1 to 10000, defaults to 100, and distributes among active siblings
under contention rather than reserving CPU.

Before implementation, validate the backend's actual PSI support, permission,
quota granularity and effective-ancestor calculations on supported kernels.
Deterministic pure-module cases should cover first/reset/failed/out-of-order
samples, multi-core deltas, cursor fairness and ties, freshness expiry, hot and
low boundaries, tiny and shrinking capacity, failed release, generation races,
PSI fallback and locked event-only mode. Runtime and recovery validation remain
separate; none was performed in this source-only phase.
