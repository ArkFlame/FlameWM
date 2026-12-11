# V20 process and resource-unit identity

Source-only design, not an implementation or runtime proof. Workspace version is
0.2.47 (`Cargo.toml`). The handoff is `docs/fusion/V20-HANDOFF.md`. Reference
trees are evidence, not dependencies. Revisions and licences of the reference
checkouts were not established; no reference code should be copied.

## Evidence and integration points

* **Wayland, available API; integration deferred.** `Cargo.lock` pins Smithay
  0.7.0 and wayland-server 0.31.14. In the local registry,
  `wayland-server-0.31.14/src/client.rs::Client::get_credentials` takes a
  `DisplayHandle` and returns `Result<backend::Credentials, InvalidId>`;
  `wayland-backend-0.3.17/src/types/server.rs::Credentials` has PID, UID and
  GID. These are connection credentials, not client-supplied surface metadata.
  In `crates/flamewm-wm-wayland/src/main.rs`, the listening callback inserts
  clients; `handlers.rs::new_toplevel` and `toplevel_destroyed` are the
  surface lifecycle hooks. `handlers.rs` already uses
  `self.display.get_client(surface.id())` elsewhere. Associate credentials
  with the client and generation, then a surface with that client; do not use
  app ID or title as authority. Unix peer credentials have connection-time
  semantics: inherited or passed sockets and proxies can make the peer differ
  from the process drawing a window. Treat that ambiguity as shared/unknown,
  not proof of an exclusively owned workload.
* **X11, protocol available but not enabled.** Workspace x11rb is 0.14.0
  (`Cargo.toml`); `crates/flamewm-wm-x11/Cargo.toml` does not enable its
  `res` feature, nor does any other workspace manifest explicitly enable it.
  The registry's `x11rb-0.14.0/Cargo.toml` defines `res`; generated
  `src/protocol/res.rs::query_client_ids` accepts `ClientIdSpec` values.
  `x11rb-protocol-0.14.0/src/protocol/res.rs` defines
  `ClientIdMask::LOCAL_CLIENT_PID` and `ClientIdValue`. Negotiate XRes 1.2,
  query the **client window XID**, inspect the returned mask and value, and
  reject missing, malformed, zero or invalid PIDs. The installed
  `/usr/include/X11/extensions/XRes.h` declares the equivalent libXRes
  `XResQueryClientIds`, `XResGetClientPid` and value cleanup APIs.
  `.vendor/flamewm-c-reference/src/wmclient.cc::YFrameClient::getNetWMPid`
  supplies a window and PID mask, iterates `XResGetClientPid` results, and
  calls `XResClientIdsDestroy`. Its fallback to `_NET_WM_PID` is not acceptable
  for this authority. This example is not a proposal to add libXRes.
  `.vendor/xserver/Xext/xres.c::ProcXResQueryClientIds` and its client-ID
  construction use `GetClientPid`; `.vendor/xserver/os/client.c::DetermineClientPid`
  obtains local client credentials. Remote, unsupported or unavailable
  credentials therefore cannot be replaced with `_NET_WM_PID`. X server
  trust and local transport are prerequisites, not guaranteed by the reply.
  Hook `crates/flamewm-wm-x11/src/wm/manage.rs::manage` and `unmanage`, including
  existing startup management, with asynchronous, generation-fenced results.
* **XWayland, mapping required.** A Wayland peer credential for an XWayland
  surface identifies the XWayland connection, not the X11 application.
  `crates/flamewm-wm-wayland/src/xwayland.rs::manage_x11`,
  `map_window_request`, `forget_x11`, `unmapped_window` and
  `destroyed_window` provide mapping and lifetime hooks; `X11Surface::window_id`
  supplies the XID. Query XRes on the corresponding XWayland X server,
  preserving X server connection identity and window generation. Whether the
  existing Smithay XWM connection exposes the required request path needs
  implementation investigation; do not silently substitute XWayland's PID.
* **Lifetime.** `crates/flamewm-reactor/src/pidfd.rs::open` and
  `wait_readable` already wrap pidfds, with unsupported/permission failures
  possible. `crates/flamewm-wm/src/bin/flamewm-session/session_env.rs::
  stat_starttime` parses field 22 after the parenthesized command; do not split
  the whole stat line on spaces. Both are precedents, not a claim that these
  helpers are exposed to the proposed owner. pidfds track process lifetime,
  not an entire workload.
* **Scopes.** The work-in-progress [systemd desktop integration
  conventions](https://systemd.io/DESKTOP_ENVIRONMENTS/#xdg-standardization-for-applications)
  specify `app[-<launcher>]-<ApplicationID>-<RANDOM>.scope` and
  `app[-<launcher>]-<ApplicationID>[@<RANDOM>].service`: the launcher is
  optional and the scope suffix is mandatory random text, not a specified PID.
  The conventions encourage services rather than scopes. Names are hints, not
  ownership proof; neither form bypasses the external ownership veto.
  `.vendor/systemd/man/systemd-coredump.xml` illustrates an application scope
  under `app.slice`; `.vendor/systemd/man/org.freedesktop.systemd1.xml` describes
  `StartTransientUnit`. `.vendor/cosmic-epoch/cosmic-session/src/systemd.rs::
  spawn_scope` creates a scope for supplied PIDs, a launch precedent rather
  than proof of exclusive ownership. A targeted search of
  `.vendor/plasma-workspace` found no appscope, `app-...scope`, or
  `StartTransientUnit` implementation. KDE's actual launcher mechanism remains
  unverified; a KDE-like unit name alone cannot establish exclusive ownership.

## Sandbox and compatibility topology evidence

* [Flatpak's command reference](https://docs.flatpak.org/en/latest/flatpak-command-reference.html)
  distinguishes a running sandbox's instance ID from its application ID and
  allows listing instances. Current upstream
  [`flatpak-run.c`](https://github.com/flatpak/flatpak/blob/main/common/flatpak-run.c)
  constructs `app-flatpak-<escaped app ID>-<escaped instance ID>.scope`.
  This is an upstream implementation pattern, not proof that a particular
  running scope is exclusive or controlled by FlameWM. Instance or scope
  names alone cannot override the external ownership and unknown-member vetoes.
* [Flatpak sandbox permissions](https://docs.flatpak.org/en/latest/sandbox-permissions.html)
  describe restricted access to outside processes and portal APIs for access
  to external resources. A portal-mediated action may involve a process outside
  the sandbox; do not attribute its process or unit to a requester merely from
  the action or sandbox ID.
* The [Steam Runtime README](https://github.com/ValveSoftware/steam-runtime)
  describes Linux namespace container runtimes for games and different runtime
  choices across Proton versions, including a legacy non-container runtime.
  A container or Proton label is therefore not a fixed process or cgroup
  topology; namespace mapping and exclusive attribution still require proof.
  The linked pressure-vessel container-runtime documentation was inaccessible
  (HTTP 403), so its exact launcher and helper topology remains unverified.
* The [wineserver manual](https://manpages.debian.org/bookworm/wine/wineserver.1.en.html)
  states that Wine processes using the same server share registry, shared memory
  and kernel objects; different `WINEPREFIX` values allow independent Wine
  sessions. Its socket and lock directory is derived from the prefix directory's
  device and inode. A prefix can be shared by multiple workloads and a prefix
  string is not an exclusive scope identity; unknown sharing vetoes quota.

## Construction and authority

1. Define `ProcessIdentity` as a trusted provenance (Wayland connection or
   local XRes plus server/connection identity), host PID, UID, session,
   `/proc/<pid>/stat` starttime and, when available, a retained pidfd. Client
   properties, executable names, argv, environment and process ancestry are
   classification hints only. Check UID and session against the compositor's
   session, and establish that PID and `/proc` are in the same PID namespace;
   ambiguous namespace translation fails closed. A peer PID alone is not an
   ownership claim.
2. Off the WM thread, read starttime, open pidfd, read `/proc/<pid>/cgroup`
   and relevant session/UID facts, then re-read starttime and check that the
   pidfd has not signalled. Reject exit, changed starttime, unreadable data,
   mismatched UID/session, or stale window generation. Opening a pidfd after a
   PID has already been reused cannot by itself establish the original peer;
   if binding the credential event to the live process cannot be established,
   mark unknown. Revalidate at operation time. No pidfd: conservatively
   observe only; never treat repeated PID lookup as stable authority.
3. Define `ResourceUnitIdentity` separately: user manager identity, actual
   cgroup-v2 path and unit identity, generation/lifetime, ownership provenance,
   and `Exclusive`, `Shared` or `Unknown` classification. Resolve membership
   from `/proc/<pid>/cgroup` and the manager, not from a constructed unit name.
   Recheck membership, unit lifetime, UID and session before each operation.
   A path or unit name can be reused; a stale observation is not an identity.
4. Eligible means an explicitly application-owned transient scope established
   at a controlled launch boundary, with a recorded launch-to-scope binding
   and verified current membership and exclusive workload attribution. A
   plausible `app-*.scope`, matching desktop ID, or common parent alone is
   insufficient. Existing scopes without that proof are observation-only.
   Create a scope before executing a supported owned launch; failure must leave
   the normal launch functional without applying policy. Do not migrate
   arbitrary existing processes or write systemd-owned cgroups directly.
5. Feed generation-keyed identity/visibility deltas to the one off-thread
   Linux backend and pure policy owner described by the handoff. Bounded
   delivery must preserve latest state and urgent promotion/release; stale
   responses after unmanage, remap, disconnect or X server restart are dropped.
   Broker failure leaves the WM unchanged. Never target an arbitrary PID for
   resource writes; use authorized unit operations on proven stable scopes.

## Vetoes and failure modes

* Shared or unknown membership, incomplete descendant attribution, unit
  changes, external unit ownership, foreign session/UID, a service or broad
  slice, or an XWayland/compositor process: **no quota**. Never move or modify
  `user.slice`, `session.slice`, `app.slice`, `system.slice` or XWayland.
  Multiple windows on one process/unit are aggregated; a hidden window cannot
  demote a unit containing a visible, focused, game or unknown workload.
  Promote and release immediately; debounce demotion only.
* Steam, Proton, Wine and wineserver may share helpers or a wineserver across
  games and launchers; Flatpak, portals and pressure-vessel may interpose
  launchers, namespaces or shared services. A portal process is not proof of
  its requester's identity. Browser/Electron helpers may similarly be shared.
  Do not assume names, parentage, a sandbox ID or cgroup nesting establish
  exclusivity. If game and helper share a scope, protect the entire scope.
* Isolating `steamwebhelper` is only a possible controlled **launch-boundary**
  design: a launcher would need to prove a dedicated scope before exec, with
  no game, wineserver or unknown descendants sharing it. Existing shared
  processes must never be moved or singled out by name. This separation is
  unverified and may be unsupported by Steam's launch topology.
* XRes absent/old, remote clients, denied queries, malformed replies, client
  disconnect, socket passing, PID namespaces, PID reuse, `/proc` permission
  restrictions, pidfd failure, cgroup migration, manager restart, unit reuse,
  scope creation failure and races all yield unknown or revoke eligibility.
  Release any previously applied policy through the owning backend when
  authority is lost; report failures without blocking the compositor.

## Verification boundary

Only source, documentation and local headers were inspected. No build, test, runtime,
installation or Git operation was performed. SO_PEERCRED behavior for each
active backend, actual XWayland XRes accessibility, namespace mapping,
systemd unit lifetime binding, KDE appscope, pressure-vessel internals, and
actual Steam/Wine/Flatpak/portal process and cgroup topologies remain to be
verified before implementation or eligibility claims. The requested Exa fetch
tool was unavailable; sources above were obtained using an alternative fetch.
This document changes no runtime behavior.
