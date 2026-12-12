V21-DONE
# L155-wifi-secrets-prompt

## Ownership
May edit crates/flamewm-shell/src/** network/wifi dialog code, ui/shell/network.html. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Wi-Fi secured network connect: password prompt with show/hide, wrong-password retry state from NM result, no secret kept after submit.

## Evidence

- Route: FlameWM source-first and Rust systems; lean-code and no-adhoc-scripts. Workspace version script cannot be run because it invokes prohibited Python; no version assertion made.
- Contract: `docs/fusion/V21-HANDOFF.md` §§3–12; source-only ban honored. `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, and `.agents/JOBS.md` consulted.
- Existing path: `host/weather_network.rs` submits a non-empty secret and clears state on identity change/success; `host/run.rs` maps failed NetworkManager result to a retry message and retains the prompt; `host/projection.rs` projects only a mask; `network.html` contains a password input. Existing check source `host/network_secret_prompt_tests.rs` confirms submit identity and reprojection behavior, but was not run or modified.
- Implemented: helper snapshot tracks reveal state; `network.secret.visibility` toggles it and reprojects; projection sets the input `type` through `UiDocumentAccess::attribute` and labels the button Show/Hide. Confirmed attribute projection reaches `RuntimeDocument::set_attribute` in `crates/flamewm-ui-document/src/template.rs` and `crates/flamewm-render-core/src/model/document.rs`.
- Vendor precedent: none used; no source/revision/license evidence to record.
- Outcome: UNVERIFIED / source implementation landed. Secret input buffer and mask length are cleared immediately after the submit request is queued; failed NetworkManager outcome retains the prompt/error so the user can enter a fresh password. Reveal resets on submit and prompt clear.
- Future acceptance observations: verify reveal toggles only display, secret is never included in projection/logs, submit and cancel clear editor value, wrong-password result keeps prompt and accepts a fresh value.
- Checks: none permitted or run. Build, tests, runtime, and formatting all unrun.
