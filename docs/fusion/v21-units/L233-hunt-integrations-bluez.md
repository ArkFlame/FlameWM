V21-DONE
# L233-hunt-integrations-bluez

## Ownership
May edit crates/flamewm-integrations-linux/src/** bluez/bluetooth files only (find with rg -l bluez). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in the BlueZ integration (device states, pairing agent replies, adapter power, signal handling). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route: FlameWM source-first + Rust systems; loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts`. Required governance and this unit read. Version script source read; it invokes forbidden Python, so version value not executed. No architecture exception introduced; no new crate edge.
- Reference: `.vendor/vela-main/bluetooth/src/rfkill.c` (local corpus; exact revision/license not available from permitted source-only evidence). Its adapter helper parses rfkill-prefixed names and walks adapter directories. No reference behavior needed to justify the fixes; source is not copied.
- `crates/flamewm-integrations-linux/src/bluetooth.rs:365`: `is_device` accepted any suffix beginning `/dev_`, so a Device1 signal on `/org/bluez/hci0/dev_AA.../service0001` could create a fake device entry. Require the BlueZ device address segment shape and reject nested paths.
- `crates/flamewm-integrations-linux/src/bluetooth.rs:425`: `apply_signal` interpreted matching interface/member on non-signal messages, allowing a crafted method return/error with matching metadata to mutate state. Reject non-signal message types first.
- `crates/flamewm-integrations-linux/src/bluetooth_agent.rs:171`: incrementing `next_id` overflowed in debug and could wrap/collide in release. Wrapping increment plus skipping IDs still pending avoids panic and preserves live prompt IDs; exhausted-ID cycle can only occur if every u64 ID is simultaneously pending, impossible under `MAX_PENDING`.
- Status: landed source changes. Future acceptance observations: nested GATT path ignored; non-signal message cannot mutate snapshot; ID wrap does not panic or overwrite a pending prompt.
- Blockers/next worst: full integration/runtime lifecycle and error-path observation is unverified; no tests/builds are allowed by task contract. No further source-confirmed defect edited.
- Commands: source reads/search only; no compilation, test authoring/invocation, execution, runtime launch, git, or cargo.
