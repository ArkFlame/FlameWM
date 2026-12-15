V21-DONE
# L322 journal unknown record

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; never reorder existing stages or rewrite existing tests. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed. Quotas stay default off.

## Mission
crates/flamewm-integrations-linux/src/resource_sweep_io.rs and resource_supervisor.rs: an unknown/corrupt journal record aborts the whole sweep. Make the sweep skip and count an unparsable record (log once with the line index, never the content), continue with the rest, and report the skipped count in the SweepReport.

## Status

- Status: landed (source-only; UNBUILT / UNTESTED).
- `crates/flamewm-platform/src/resource_journal.rs`: retain valid records while collecting one-based line numbers for bounded unparsable records.
- `crates/flamewm-platform/src/resource_recovery.rs`: log each skipped line once without record contents, report the count, continue valid-record recovery, and rewrite away skipped lines.
- `crates/flamewm-integrations-linux/src/resource_supervisor.rs`: allow restore-only sweep when the journal contains only unparsable records.
- Blockers: none for source implementation. Build and runtime behavior remain unverified under the source-only restriction.
- Next worst source-confirmed problem: duplicate decodable lease records still fail `validate_records` and abort parsing; they need a distinct safe policy before being skipped.
- Future acceptance observations: mixed valid/corrupt records still process valid leases; corrupt-only snapshots are rewritten when boot identity permits; each rejected record produces exactly one line-indexed, content-free log; the report count matches rejected lines.
- Reference review: `.vendor/**/*journal*` had no matching file, so no applicable local vendor precedent or revision/license was available.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-semantic-modularization`, `lean-code`, and `no-adhoc-scripts`; read the V21 handoff, architecture, workspace harness/routes, and agent contracts.
