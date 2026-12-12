# L178 shared-hub request

`WorkerResult::Completed(Result<String, String>)` in
`crates/flamewm-explorer/src/main.rs` loses rename identity and destination.
Add a dedicated result variant:

```rust
RenameCompleted {
    from: PathBuf,
    to: PathBuf,
    result: Result<(), String>,
}
```

Update the `WorkerJob::Rename { from, to }` worker arm in
`crates/flamewm-explorer/src/workers.rs` to send this result rather than the
generic `Completed`. Handle it in `crates/flamewm-explorer/src/app/input.rs`:
on success, replace only the matching current-tab `Entry` path/name, replace
the old path with the new path in `selected_paths` and the selection anchor if
present, preserve the row's other metadata, clear busy/progress state, and
report success without calling `scan()`. On failure, preserve the existing
entry and selection, clear busy/progress state, and set an explicit
rename-failure status including the returned error (so name conflicts remain
visible). Do not alter other generic file-operation completion behavior.

This touches the shared worker-result enum/worker dispatch outside this unit's
owned `app/**` paths. Parent applies this hub request; worker leaves it
unmodified.
