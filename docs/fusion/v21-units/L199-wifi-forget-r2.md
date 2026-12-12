V21-OPEN
# L199-wifi-forget-r2

## Ownership
EXTENDED: may edit crates/flamewm-shell/src/** (network popup, action routing), crates/flamewm-control-core/src/** request enum, ui/shell/network.html. Edit only. Prior L194 returned no code.

## Mission
Add a Forget button on saved Wi-Fi rows: new action id network.forget.N routed in the shell action handler, sends a ForgetNetwork-style request through the control path to the existing NetworkManager integration (grep for delete/forget first; add the request variant and handler if missing). Refuse to forget the active connection. Grep every symbol you call.

## Evidence
