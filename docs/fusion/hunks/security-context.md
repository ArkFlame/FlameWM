# security-context: wiring hunk for wp_security_context_v1, privileged-global gating, data-control caveat

Status: policy done and tested in `crates/flamewm-wm-wayland/src/protocols/security_context.rs`
(`may_see_global`, `data_control_visible`, `sandbox_from_context`, `is_flatpak`, `is_valid_flatpak_app_id`,
`desktop_id_for_sandbox`). Sections 1 to 4 are wired: `compat.rs` owns `client_kind` and
`global_visible`, and every privileged global the compositor creates is filtered through them. Smithay
has no filter for `zwp_keyboard_shortcuts_inhibit_manager_v1`, so that one stays visible and
`sync_shortcuts_inhibitor` never activates it for a sandboxed client. Section 5 is half done: data
control is hidden from sandboxed clients, but still advertised to the others while the session is locked.
Runtime check: `cargo run -p flamewm-wm-wayland --example sandbox_globals_client` inside a session.

References: smithay `.vendor/smithay-master/src/wayland/security_context/mod.rs` (`SecurityContextState::new`
takes a `Fn(&Client) -> bool` filter that hides the manager global; `SecurityContextHandler::context_created`
yields a `SecurityContextListenerSource` whose `Event` is a `UnixStream`). wayland-server 0.31.14
`global.rs`: `GlobalDispatch::can_view(client: Client, global_data: &U) -> bool`.

## 1. Client kind (`state/mod.rs`)

`ClientState` gains one field; the `Default` derive keeps working because `ClientKind` now derives `Default`
(`Unsandboxed`):

    pub struct ClientState {
        pub compositor: CompositorClientState,
        pub kind: crate::protocols::security_context::ClientKind,
    }

Helper to read it everywhere (`pub fn client_kind` in `state/mod.rs`; a fail-closed default
is deliberate: a client without our `ClientState` is treated as sandboxed):

    pub fn client_kind(client: &Client) -> ClientKind {
        client.get_data::<ClientState>().map_or(
            ClientKind::Sandboxed(SandboxInfo::default()),
            |data| data.kind.clone(),
        )
    }

## 2. Sandbox listener (`handlers.rs`, or a new `protocols/security_context_wiring.rs`)

    impl SecurityContextHandler for State {
        fn context_created(&mut self, source: SecurityContextListenerSource, context: SecurityContext) {
            let info = sandbox_from_context(
                context.sandbox_engine.as_deref(),
                context.app_id.as_deref(),
                context.instance_id.as_deref(),
            );
            tracing::info!(engine = ?info.engine, app_id = ?info.app_id, "sandbox security context");
            let kind = ClientKind::Sandboxed(info);
            let inserted = self.loop_handle.insert_source(source, move |stream, _, state| {
                let data = Arc::new(ClientState { kind: kind.clone(), ..ClientState::default() });
                if let Err(error) = state.display.insert_client(stream, data) {
                    tracing::warn!(?error, "sandbox client rejected");
                }
            });
            if let Err(error) = inserted {
                tracing::warn!(?error, "sandbox listener not armed");
            }
        }
    }

    // No delegate line here: see the note below.

Note: smithay 0.x has no `delegate_security_context!` macro; `SecurityContextState` uses the `Dispatch2` /
`GlobalDispatch2` traits, so the single `smithay::delegate_dispatch2!(State);` in `protocols/idle_notify.rs`
covers it. Do not add a second `delegate_dispatch2!`. Check `grep -n delegate_security .vendor/smithay-master`
before writing the line; if it is absent, use only `delegate_dispatch2!`.

`insert_client` on the main socket stays `ClientState::default()` (`main.rs` around line 478).

## 3. Global creation (`handlers.rs` or `state/mod.rs` `State::new`)

    let _security = SecurityContextState::new::<State, _>(&display_handle, |client| {
        may_see_global(&client_kind(client), SECURITY_CONTEXT_MANAGER_INTERFACE)
    });

Keep the returned `SecurityContextState` alive in a `State` field (its `GlobalId` must not drop).

## 4. Privileged globals (`can_view` on each `GlobalDispatch` impl)

`GlobalDispatch::can_view(client: Client, global_data: &U) -> bool` is a default method. Override it on the
impls that create privileged globals. Each one calls the same pure policy:

- `handlers.rs` `impl GlobalDispatch<ZwlrOutputPowerManagerV1, ()> for State` (around line 119):
  `fn can_view(client: Client, _: &()) -> bool { may_see_global(&client_kind(&client), "zwlr_output_power_manager_v1") }`
- `screencopy.rs` `impl GlobalDispatch<ZwlrScreencopyManagerV1, ()> for State` (around line 501): same with
  `"zwlr_screencopy_manager_v1"`.
- `lock_global.rs` `install`: replace the filter `|_| true` with
  `|client| may_see_global(&client_kind(client), "ext_session_lock_manager_v1")`. The closure type is
  `for<'c> Fn(&'c Client) -> bool`, so `client_kind(client)` takes `&Client`.
- Gamma (`zwlr_gamma_control_manager_v1`), layer shell, foreign-toplevel and dmabuf export: find their
  `create_global` / `::new` sites in this crate and apply the same rule; the names are already in
  `PRIVILEGED_INTERFACES`.

Test: `cargo test -p flamewm-wm-wayland security_context` (owner) runs the policy tests; a real Flatpak client
connecting through the listener socket (see `docs/fusion/gaps-flatpak.md`) is the runtime proof still missing.

## 5. Caveat fix: ext-data-control advertised during session lock (`protocols/compat.rs`)

Today `CompatState::new` advertises `ext_data_control_manager_v1` to every client, including while the session
is locked, and `client_is_sandboxed` is a constant `false`. Replace both:

1. Delete `pub fn data_control_client_allowed(sandboxed: bool)`, the `client_is_sandboxed` placeholder and the
   test `data_control_refuses_sandboxed_clients` (its replacement is in `security_context.rs`:
   `data_control_hidden_from_sandbox_and_during_lock`).
2. Add `session_locked: Arc<AtomicBool>` to `CompatState::new(display, session_locked)`. `State::new` creates
   the flag once (`Arc::new(AtomicBool::new(false))`), stores a clone in `State`, and passes a clone in.
3. Replace the `DataControlState::new` closure:

        let locked = session_locked.clone();
        let data_control = DataControlState::new::<State, _>(
            display,
            Some(&primary_selection),
            move |client: &Client| {
                let kind = crate::state::client_kind(client);
                data_control_visible(&kind, locked.load(Ordering::Relaxed))
            },
        );

4. Session-lock handler (`impl SessionLockHandler for State`, grep `fn lock(` in this crate): `lock` stores
   `true`, and `unlock` stores `false`, both with `Ordering::Relaxed` on the shared flag. Set it before the
   lock surface is mapped so a client racing the lock never sees the global.
5. Imports: `use std::sync::atomic::{AtomicBool, Ordering};`, and import `data_control_visible` and
   `ClientKind` from `crate::protocols::security_context`.

Residual, not fixed by this hunk: a data-control object bound before the lock keeps working; smithay's
filter does not revoke bound objects. The follow-up is to destroy them on lock (smithay exposes no per-object
revoke) or to clear the selection while locked. Record in `VERIFY-REAL-REGRESSIONS.md` when wiring lands.

## 6. Module registration (`protocols/mod.rs`)

    pub mod idle_notify;
    pub mod security_context;   // already present

Owner: whoever holds `protocols/mod.rs` (currently modified by another unit). `idle_notify.rs` is not compiled
until this line exists.
