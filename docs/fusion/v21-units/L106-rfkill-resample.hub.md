# L106 rfkill resample — hub request

Parent-owned integration needed before this unit can implement `/dev/rfkill`
events without violating native event-source ownership:

1. Add an rfkill readiness source owned by `flamewm-reactor`; expose its watch
   and bounded nonblocking drain through `LinuxIntegrationRuntime`.
2. Register and dispatch that source in
   `crates/flamewm-wm-x11/src/runtime/mod.rs`, alongside the existing
   `LinuxIntegrationSource` watches. Do not add periodic polling or a blocking
   read to `flamewm-integrations-linux`.
3. Once that API is available, this unit can own
   `crates/flamewm-integrations-linux/src/rfkill.rs` and the corresponding
   `lib.rs` integration: reread authoritative soft/hard flags after Bluetooth
   and Wi-Fi radio actions and on rfkill readiness, and publish only changed
   snapshots with exactly one revision increment per changed snapshot.

The current unit must not add a timer, private event loop, or duplicate
reactor/source owner as a workaround.
