V21-DONE
# L432 systemd quota threshold

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, throttles or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it; edit only templates that the code actually loads (rg the include_str!/loader before touching any ui/*.html, never ui/index.html mock). Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-integrations-linux resource backend: CPUQuota/MemoryHigh writes require systemd >= 242 per the V20 notes. Find the version probe (rg 'systemd' version Manager.Version) and ensure unsupported versions return an explicit Unsupported result and write nothing, with the probe cached per backend instance. Fix whichever part is missing.

## Evidence

- Current source: `resource_systemd_backend.rs` probes `org.freedesktop.systemd1.Manager.Version` as a D-Bus property for each probe, previously without caching or a quota write version gate.
- Reference: `.vendor/systemd/man/systemd.resource-control.xml` (`.vendor/systemd`, local revision not established; LGPL-2.1/GPL-2.0 license files are present) documents the CPU quota and MemoryHigh unit properties. This confirms upstream property names, not the 242 introduction threshold; no version history precedent was found, and the configured threshold remains project-provided.
- Test/source search: no `MemoryHigh` implementation exists in `crates/flamewm-integrations-linux/src/resource*`; this patch gates the existing CPU quota writes only.

## Status: landed

- `crates/flamewm-integrations-linux/src/resource_backend.rs` — explicit `Outcome::Unsupported` and `Unsupported::SystemdQuotaVersion`; canonical systemd quota minimum constant.
- `crates/flamewm-integrations-linux/src/resource_supervisor.rs` — quota capability check uses the canonical 242 threshold.
- `crates/flamewm-integrations-linux/src/resource_systemd_backend.rs` — caches successful manager version responses per backend instance, serves later probes from cache, and refuses unsupported/unknown quota writes before building or sending a D-Bus mutation.
- `crates/flamewm-integrations-linux/src/resource_systemd_backend.rs` — clears the cached version after bus loss so a restarted/replaced manager is reprobed before quota writes.
- `docs/fusion/v21-units/L432-systemd-version-gate.md` — records implementation and static evidence.

Blockers: Build and tests were explicitly prohibited. No MemoryHigh mutation path exists here, so no such write could be gated.

Next worst source-confirmed problems: no MemoryHigh mutation model/write path exists; add one only if product requirements call for it. The bus-loss path now invalidates the cached version, but manager replacement without a detected bus loss remains an environmental lifecycle edge.

Future acceptance observations (not tests): on a manager version below 242, both quota set and restore complete as `Outcome::Unsupported(SystemdQuotaVersion)` without sending a SetUnitProperties call; on version 242 or newer, existing quota mutation behavior remains; repeated capability probes on one backend do not issue another Version property request; unprobed or malformed version fails closed without a write.

Additional source review: `SystemdResourceBackend::lose_bus`, `on_reply`, `submit`, and `probe_systemd_version` were traced. A detected bus loss now clears the cached manager version before reconnection, avoiding reuse across manager restarts. No test/build/runtime commands were run as prohibited by the brief. Future acceptance observation: after bus loss and reconnection, a quota operation must wait for a fresh probe and use that manager's version; unknown versions must remain fail-closed.
