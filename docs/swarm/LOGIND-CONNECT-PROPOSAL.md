# Logind bus connect on the event loop (Round 224a)

Decision: (B) proposal only, no code change. Reason: the connection type is !Send.

Facts (read, not run):
- `logind.rs:821,827` call `system::SystemBus::connect()`; the reconnect factory (`logind.rs:1047`) runs
  on the compositor loop via the `due`-gated tick, so a wedged bus blocks the loop.
- `logind/system.rs:109` wraps `Channel::get_private(BusType::System)`. libdbus performs the auth
  handshake and `Hello` inside that call. The crate exposes no timeout for it; `dbus_bus_register`
  uses libdbus's default 25 s. This is not bounded to ~1 s. (libdbus source not vendored; unverified.)
- `dbus-0.9.12` `ffidisp::Connection` holds `IConnection { conn: Cell<*mut DBusConnection>, .. }`, so
  it is !Send. A worker thread cannot build it and hand it back over mpsc without `unsafe`, which is
  forbidden outside flamewm-lock.
- `flamewm-dbus-reactor` `BusPump::connect` (lib.rs:100) has the same blocking `get_private`; its
  steady-state calls are bounded (`MATCH_CALL_TIMEOUT` 2 s, `NAME_CALL_TIMEOUT` 5 s).

Options that keep the rule (no unsafe, no new deps):
1. Own the reconnect on a dedicated thread for its whole life: the thread creates and owns the
   connection and the compositor talks to it over channels. Larger refactor; needs a design review.
2. Move the logind session to the reactor's nonblock path (`dbus::nonblock`/tokio), which is async.
   Needs a new dependency decision.
3. Bound the wait by a socket-level timeout set after `get_private` returns; does not cover the
   handshake itself, so it is only partial.

Next unit: pick option 1 or 2, then add a regression test that a wedged daemon socket
(accepting but never replying) returns from the reconnect within the frame budget.
