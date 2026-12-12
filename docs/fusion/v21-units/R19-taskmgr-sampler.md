V21-OPEN
# R19-taskmgr-sampler

## Ownership
flamewm-task-manager sampler/sample_gate/model (L29 edits app.rs; you own sample*.rs, model.rs).

## Mission
Off-thread bounded /proc reads, incremental CPU deltas keyed by PID+starttime, visible/detail-only expensive reads, backoff on permission errors, reuse buffers.

## Handoff sections
6 (T02,T04)

## Evidence
