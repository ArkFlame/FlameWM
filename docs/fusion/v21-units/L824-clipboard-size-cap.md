V21-OPEN
# L824 clipboard crate size cap

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol, trait bound and import exists, and guard every arithmetic. No builds/tests/git. Smallest coherent change (under ~30 changed lines, 2 files max). Do NOT change signatures/return types of any fn, rewrite working code paths, tested comparators, constants, existing key semantics; do NOT edit ui/*.html pinned by the render-compiler; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing and why it is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-clipboard: verify a maximum payload size when reading clipboard content (images/text) before allocating; add a const cap check on the existing read path returning the existing error type.

## Evidence
- `crates/flamewm-clipboard/src/lib.rs:42-50`: `MAX_READ_BYTES` is a fixed 1 MiB cap; `read_units` requests only enough X11 32-bit units to detect an over-limit reply.
- `crates/flamewm-clipboard/src/lib.rs:111-143`: PRIMARY and CLIPBOARD text reads apply that cap before converting bytes into `String`; keeper can choose its smaller limit.
- `crates/flamewm-clipboard/src/lib.rs:227-345`: all selection reads use the bounded property request, reject `bytes_after`/over-cap replies, and limit accumulated INCR chunks before retaining them. Oversize values use the existing `Ok(None)` refusal behavior rather than allocating beyond the cap.
- `crates/flamewm-clipboard/src/keeper.rs:199-203`: keeper passes its 256 KiB history cap to the same bounded read path.
- `crates/flamewm-clipboard/src/history.rs:6-9,24-36`: history cap is 256 KiB; pushes independently reject oversized strings.
- `crates/flamewm-screenshot/src/clipboard.rs:44` calls `serve_png`, which is an outgoing PNG path, not a clipboard read path. No incoming image reader exists in the inspected crate API.
- `.vendor/**` search found no local reference corpus for clipboard behavior; no upstream code was used.

## Status
Partial — no production change: the requested bounded text-read behavior is already present in the current source, so no safe source defect was identified to fix. The read path returns its existing `Ok(None)` refusal, not an error, for oversize content. Nothing was compiled or tested.

Files changed:
- `docs/fusion/v21-units/L824-clipboard-size-cap.md` — recorded source evidence, findings, and future acceptance observations.

Blockers: the brief asks for an existing error return on oversize content, but the current read contract and callers express refusal as `Ok(None)`; changing that would change behavior and signatures outside this task's constraints. The task also names images, but no incoming image-read path exists in this crate.

Next worst problems found: incoming clipboard reads are bounded; `get_files` uses the same cap. The separate screenshot PNG API only serves data and is outside the read-size mission.

Future acceptance observations (not tests): demonstrate that normal text at the cap is retained, oversized direct and INCR payloads are refused without retaining bytes past the cap, and fallback to STRING remains within the same limit and deadline; if an incoming image-read API is later added, enforce a cap before materializing its payload.
