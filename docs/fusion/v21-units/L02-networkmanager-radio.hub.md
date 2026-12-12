# L02 shared hub request

## NetworkManager access-point identity

The NetworkManager parser reads the D-Bus `SSID` byte array with
`String::from_utf8_lossy` (`crates/flamewm-integrations-linux/src/network_manager/reply.rs`,
around line 461). The resulting `AccessPointProperties`, `flamewm_integrations_core::network::AccessPoint`,
and shell-facing `NetworkAccessPointSnapshot` carry only a rendered `String`. This loses raw SSID
identity for invalid UTF-8 and permits distinct byte SSIDs to collapse to the same replacement-text
value. `publish_access_points` also determines saved/known state by SSID string alone, so identical
display strings are treated as equivalent without checking security compatibility.

Requested shared API change: extend the shell-facing access-point DTO with raw SSID bytes (for
identity/compatibility decisions; never render raw bytes), preserving `ssid: String` as the display
label for existing consumers. Propagate bytes through `AccessPointProperties` and core
`AccessPoint`; determine known/saved compatibility using raw SSID plus AP security compatibility,
not display string. Audit constructors and consumers across crates, including UI identity/filter
code. The API DTO and cross-crate consumers are outside this unit's ownership; parent integration
is required before this can be completed without editing shared hubs.

No tests or builds may be authored or run under this worker's source-only contract. Future
acceptance observations: distinct invalid-UTF-8 SSIDs remain distinct while rendering safely;
same SSID with incompatible security is not marked saved; same SSID/security on different AP paths
remains separately selectable.
