# V20: Wayland and XWayland identity trace

## Scope and pinned source

This is a static source trace, not a runtime identity or security proof. The
workspace is version 0.2.47 (`Cargo.toml:6`). `Cargo.lock:2805-2806` pins
Smithay 0.7.0, but `Cargo.toml:154-156` overrides it with the local
`third_party/smithay` path; that checkout declares 0.7.0
(`third_party/smithay/Cargo.toml:16`). The active path checkout, not
`.vendor/smithay-master`, is authoritative here. The matching registry
`wayland-server` is 0.31.14 (`Cargo.lock:3369-3372`); paths below starting
`registry/` mean `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

## Wayland connection to window

* The ordinary socket is created by `ListeningSocketSource::with_name` and
  its callback inserts the accepted stream with `ClientState::default()`
  (`crates/flamewm-wm-wayland/src/main.rs:493-506`). A second ingress is the
  security-context listener: its callback inserts `stream` with sandbox
  information in `ClientState` (`crates/flamewm-wm-wayland/src/handlers.rs:1917-1932`).
  `ClientState` implements backend `ClientData`
  (`crates/flamewm-wm-wayland/src/state/mod.rs:560-566`). These are places to
  inspect the Unix stream before insertion, or to obtain the returned client
  and query it after successful insertion; neither is currently an identity
  verification.
* Smithay reexports `wayland_server::Client`. Its
  `get_credentials(&DisplayHandle)` returns `Result<Credentials, InvalidId>`
  (`registry/wayland-server-0.31.14/src/client.rs:35-46`); `Credentials`
  contains pid, uid and gid (`registry/wayland-backend-0.3.17/src/types/server.rs:65-73`).
  The Rust backend on Linux calls `socket_peercred`
  (`registry/wayland-backend-0.3.17/src/rs/server_impl/client.rs:311-316`);
  its non-Linux fallback returns zeroes (lines 319-323). The client API itself
  warns against using the information uncritically for security
  (`registry/wayland-server-0.31.14/src/client.rs:37-41`).
* `new_toplevel` allocates a window ID, adds the model record, stores the
  `(id, surface)` association and caches the underlying surface
  (`crates/flamewm-wm-wayland/src/handlers.rs:942-960`).
  `ToplevelSurface::wl_surface()` returns the resource
  (`third_party/smithay/src/wayland/shell/xdg/mod.rs:1680-1684`).
  With the `wayland_server::Resource` trait in scope, `wl_surface.client()`
  resolves its owning `Client`, or `None` for a dead object
  (`registry/wayland-server-0.31.14/src/lib.rs:149-156`).
  The toplevel's own `client()` returns a Smithay `ShellClient`, not the
  `wayland_server::Client` needed for `get_credentials`
  (`third_party/smithay/src/wayland/shell/xdg/mod.rs:1424-1435`).

## XWayland is not an ordinary peer

The active compositor uses Smithay's XWM, not xwayland-satellite:
`XWayland::spawn` and `X11Wm::start_wm` are called in
`crates/flamewm-wm-wayland/src/xwayland.rs:1111-1140`. Smithay creates a
socket pair (`third_party/smithay/src/xwayland/xserver.rs:127-128`) and
inserts its end with `XWaylandClientData` (lines 203-215). FlameWM also
recognizes that client-data type (`crates/flamewm-wm-wayland/src/state/mod.rs:1911-1915`).
Consequently, a Wayland surface belonging to XWayland does not identify the
individual X11 application; socket-pair credentials can reflect the creator,
not even necessarily the subsequently spawned XWayland process. Never put
those credentials into a window's trusted PID.

XWM map requests route docks and desktop windows to unmanaged handling and
other windows to `manage_x11`
(`crates/flamewm-wm-wayland/src/xwayland.rs:2336-2366`); override-redirect
windows have a separate mapped callback (lines 2369 onwards).
For an X11 window, the active Smithay `X11Surface::get_client_pid()` asks
XRes `query_client_ids` for `LOCAL_CLIENT_PID` using the window XID
(`third_party/smithay/src/xwayland/xwm/surface.rs:955-972`). It can return an
error or `Ok(0)` on failure/no connection (lines 973-986): treat both as
Unknown. `X11Surface::pid()` instead returns a cached property (lines
372-375); do not treat that client-supplied value as equivalent to XRes.
XRes support, response provenance, PID namespace and lifetime still require
validation. This trace does not establish that FlameWM currently calls
`get_client_pid`, nor does it recommend putting an XRes result into the
Wayland-peer-only field proposed below.

## Bounded cache and trust boundary

Associate at most one credential observation and verification state with each
live `ClientData`, scoped to its connection and released at disconnect. Keep
only the pid/uid/gid and provenance/verification outcome needed by the policy;
do not build an unbounded PID-to-client or per-surface map. Existing
`ClientState` is a natural owner for ordinary and security-context clients;
XWayland has different client data and must remain explicitly excluded.
Capture failures and unsupported/zero credentials as Unknown, and use a
positive checked PID conversion. A socket may be inherited or passed between
processes, and security-context listener provenance needs separate scrutiny:
peer credentials alone do not prove the process currently issuing requests.
Define and verify that policy before labeling any PID trusted. PID reuse,
namespace mapping, disconnects and stale windows prevent using a cached number
as a durable process identity or authorization token.

## Proposed hunks, not applied

The per-window record is `Managed` (`crates/flamewm-wm-wayland/src/model.rs:159`);
`WindowModel::add` initializes it at lines 609-635. These intentionally
fail-closed hunks outline the integration, not a completed verifier:

```diff
--- a/crates/flamewm-wm-wayland/src/model.rs
+++ b/crates/flamewm-wm-wayland/src/model.rs
@@
 pub struct Managed {
     pub id: WindowId,
+    pub trusted_pid: Option<u32>,
@@
         self.windows.push(Managed {
             id,
+            trusted_pid: None,
             rect,
```

```diff
--- a/crates/flamewm-wm-wayland/src/handlers.rs
+++ b/crates/flamewm-wm-wayland/src/handlers.rs
@@
         self.model.add(id, rect, workspace);
+        // Only a separately verified native Wayland peer may populate this.
+        let trusted_pid = surface.wl_surface().client().and_then(|client| {
+            if client.get_data::<smithay::xwayland::XWaylandClientData>().is_some() {
+                return None;
+            }
+            verified_native_peer_pid(&client, &self.display)
+        });
+        if let Some(window) = self.model.get_mut(id) {
+            window.trusted_pid = trusted_pid;
+        }
```

`Resource` must be in scope. `verified_native_peer_pid` is deliberately
unspecified and does not exist: this hunk is not compilable until an actual
fail-closed verifier is designed. Its contract must require recognized native
client provenance, successful `Client::get_credentials`, a positive PID and
the additional verification discussed above; merely calling
`get_credentials`, comparing a UID, or observing `ClientState` is insufficient.
It must return `None` for XWayland, sandbox/stream provenance not verified,
dead clients, errors, zeroes and all other uncertain cases. Default `None`
also keeps X11 windows added through other paths Unknown. This proposal does
not change source or apply these hunks.

## Unknowns and validation still needed

No live credentials, backend selection, socket handoff, namespace translation,
XRes availability or result, PID lifetime, or security policy was tested.
Whether a peer can be verified strongly enough for any intended consumer is
Unknown; until then every `trusted_pid` stays `None`. XRes results remain
separate observations, not proof of authorization. No build, test, execution,
installation or Git command was run under this brief.
