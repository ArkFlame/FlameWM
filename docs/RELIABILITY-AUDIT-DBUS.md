# D-Bus reliability audit

Status: fixed for every connection opened through `flamewm-dbus-reactor`. Enforced by a lint test.
Scope: all crates except `flamewm-wm-wayland`, which is owned by another lead. Its two legacy
exceptions are listed below.

## The failure

`dbus` 0.9.12 exposes `Channel::watch()`. That method unwraps the current watch fd, which is only
set once `Channel::set_watch_enabled(true)` has run. A channel from `get_private` or `open_private`
that never enabled watch tracking therefore panics on the first `watch()` call. Under the release
profile `panic = "abort"`, the panic terminates the compositor.

The invariant is documented in the crate's source, not in its signatures. Rust cannot express "this
method may only be called after that setter", so the compiler accepted every offending call.

## Why earlier audits missed it

- Audits grepped for `unwrap()` and `expect()`. The panic came from an `unwrap` inside the `dbus`
  crate, which is not in the workspace, so the grep never saw it.
- Audits read the call sites that used `watch()` and judged each one by its local code. The
  sites looked correct; the broken precondition was set (or skipped) at connection time, in a
  different function.
- Reviews treated a green unit test as proof. The unit tests never opened a real bus, so the
  missing `set_watch_enabled` was never executed.
- Audits treated the `dbus` crate as a stable leaf. Its panic behaviour was not part of any
  contract the project had written down.

## What changed

- `BusPump::connect(kind)` and `BusPump::connect_address(address)` are the only constructors. Both
  call `set_watch_enabled(true)`, then `ensure_watchable`, which checks that the watch list is
  non-empty and the channel is connected. A pump that cannot be watched is never returned.
- `BusPump::watch()` runs `watch_contract` over `Channel::watch()`. The reactor is the only code
  that calls the raw accessor.
- `BusPump::on_ready` drains at most `MAX_DISPATCH_PER_TURN` (32) messages per wake.
- Backlog fix: libdbus can hold messages in its internal queue after a bounded turn while the
  socket is empty. The fd then stays quiet, so the engine never calls `on_ready` again until
  unrelated traffic arrives. A turn that hits the bound now sends a no-reply wake message to the
  pump's own unique name. The socket becomes readable, the engine calls back, and the wake is
  dropped before the handler sees it. The chain ends on the first turn that visits fewer
  messages than the bound. Found by `bounded_dispatch_drains_a_queue_in_slices`, which failed
  before this change with messages stranded in libdbus.
- `flamewm-applications` (`browser_secrets.rs`) and `flamewm-integrations-linux`
  (`polkit_agent.rs`, `SystemLogind`) now use `BusPump` instead of raw `dbus::blocking::Connection`
  or `Channel`.

## Tests

- `crates/flamewm-dbus-reactor/tests/real_bus.rs`: 10 real-IPC tests against an isolated
  `dbus-daemon --session --nofork --print-address=1` in a temporary directory. The tests never
  touch the host bus. They cover fd pollability and a round trip, unknown-member and
  wrong-argument-type error replies, the remote error name through a blocking call, bus-name
  exclusivity and `NameLost`, daemon death reported as an error, malformed bytes from a raw peer,
  bounded dispatch with no stranded messages, a 1 MiB round trip, and refusal of a 130 MiB message.
  A missing `dbus-daemon` fails these tests instead of skipping them.
- `crates/flamewm-dbus-reactor/tests/bus_connection_lint.rs`: the lint. It fails on any new
  `get_private(`, `open_private(`, `new_private(`, `set_watch_enabled(`, `watch_fds(`,
  `dbus::blocking` connection, `dbus::channel` import, or `Channel::watch` outside
  `crates/flamewm-dbus-reactor/`. Comments are skipped. It also fails when a legacy exception
  stops violating, so the list cannot rot.
- Unit tests in `flamewm-dbus-reactor` cover `unreachable_bus_is_an_error`, the dormant watch
  contract, the watch-flag mapping, and the system and session target split.

## Legacy exceptions (must shrink)

| Path | Violation | Owner |
| --- | --- | --- |
| `crates/flamewm-wm-wayland/src/logind/system.rs` | `SystemBus` owns a raw `Channel` and calls `Channel::watch` | wayland lead |
| `crates/flamewm-wm-wayland/src/logind/tests.rs` | `real_bus` test opens `Channel::open_private` directly | wayland lead |

## Checklist for any external API contract

Apply this to every third-party crate that has a runtime precondition the type system does not
express: D-Bus, Wayland, DRM, PAM, libinput, any `unsafe` FFI wrapper.

1. Read the crate's source for every `unwrap`, `expect`, `panic!` and `unreachable!` reachable
   from the public API. Do not stop at the public methods; follow each one into the library.
2. Write each precondition down as a sentence: "X must be called before Y", "Z is only set when
   W is enabled". Put it next to the constructor that establishes it.
3. Make the precondition unrepresentable: one constructor that establishes it and returns an error
   when it cannot be established. Do not expose the raw type to product code.
4. Add a lint test that fails when product code reaches the raw API outside that constructor.
   Keep a short, dated exception list that must shrink.
5. Add a real-IPC or real-device test that runs the path end to end. A mock that skips the setup
   will hide the same bug.
6. Test the negative case: the peer dies, the bus is unreachable, the peer sends garbage, the
   message is oversized. Each must produce an error, not a panic.
7. Check liveness, not just correctness. For an fd-driven loop, confirm that every queued item is
   eventually delivered and that the fd becomes readable again after a bounded turn.
8. Record the dependency version and the source line of each precondition in the audit doc, so
   an upgrade shows up as a diff.

## Honest limits

- The lint is text-based. It matches tokens on code lines, so an alias such as
  `use dbus::channel as ch;` followed by `ch::Channel::get_private` could slip past it. The
  `dbus::channel` token catches the import in the common case.
- The `dbus` crate still contains internal unwraps and its own state handling. The reactor
  prevents reaching them through the public surface, not inside the library.
- After a disconnect, a stale fd can remain in the engine's poll set until the engine removes it.
  The reactor reports `is_connected() == false`, but it does not unregister the fd itself.
- The wake message relies on the bus routing a message back to its sender. Tests show this with
  `dbus-daemon` 1.16.2. Another broker or a restricted policy could drop it; the test would then
  fail, not hang, because the bounded assertions run.
- `polkit_agent` real-bus coverage for `SystemLogind` is compiled and its existing fake-helper
  tests pass, but the login1 reply parsing has no dedicated real-bus test yet.
- The existing polkit e2e harness and the wayland logind tests skip silently when `dbus-daemon`
  is missing. The new reactor tests do not.
- Nothing here is a substitute for running the compositor under a real session. The regression
  signal is the reactor's real-IPC suite, not a live desktop run.

## Counts (this audit)

- `on_ready` call sites: about 25 across the crates. Each runs once per fd wake; none needed a
  change after the backlog wake, because the reactor now re-wakes itself.
- Non-test `expect`/`unwrap` calls in the scanned code: 2, neither on a bus result.
- Raw `dbus::blocking::Connection` users migrated to `BusPump`: 2.
- Legacy lint exceptions: 2, both in `flamewm-wm-wayland`.
