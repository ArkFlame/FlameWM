# L97 airplane apply shared-owner handoff

Status: implementation slice landed, but this is not an end-to-end verified route.

## Implemented

- Added typed `SystemAction::SetAirplaneMode(bool)` with wire method/action support.
- Added Linux integration coordinator persisting initially-on Wi-Fi/Bluetooth flags to
  `$XDG_RUNTIME_DIR/flamewm-airplane-radios` before radio requests. Repeated enable calls retry
  shutdown for those radios still observed on. Requests use NetworkManager and BlueZ; accepted
  requests do not change observed snapshots.
- Added Connections Airplane action and projected state from observed Wi-Fi/Bluetooth off plus the
  runtime journal.

## Unresolved contract

- Control service dispatch in the X11/Wayland crates is outside L97's assigned paths; parent must
  route `SetAirplaneMode` through their existing Linux integration dispatch.
- Request acceptance is not equivalent to confirmed native state. Confirmed per-radio outcomes,
  adapter/service generations and
  compare-before-restore are required before claiming robust airplane policy.
- If an external actor turns a radio off while policy is active, current journal cannot distinguish
  that from a radio this policy successfully turned off. Do not claim external-change-safe restore.
- No tests, checks, builds or runtime operations were authorized or performed.

## Reference

No local `.vendor` source for airplane radio policy was found by scoped globbing. No upstream
revision or license evidence is available; implementation followed the local L52 contract and
existing Bluetooth/NetworkManager owner APIs only.
