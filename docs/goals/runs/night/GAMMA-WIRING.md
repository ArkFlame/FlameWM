# wlr-gamma-control wiring hooks (night review)

Scope: `crates/flamewm-wm-wayland/src/protocols/gamma_wire.rs` (reviewed and edited).
`state/mod.rs` and `handlers.rs` were not edited; the hooks below are for the owner of those files.
Nothing here is compiled or run (reviewer brief forbids cargo). Status: the adapter is still not wired
(commit 938a96fbd says "not yet wired"), so the blocking read below is latent, not live.

## 1. Verified against registry sources

- `wayland-server 0.31.14`: `GlobalDispatch<I, GlobalData, State>` (`src/global.rs:95-122`) with
  `bind(state, handle, client, resource: New<I>, global_data, data_init)` and
  `can_view(client: Client, &GlobalData)`. `Dispatch<I, UserData, State>` (`src/dispatch.rs:89-122`)
  with `request(state, client, resource, request, data, dhandle, data_init)` and
  `destroyed(state, ClientId, resource, data)`. All signatures in `gamma_wire.rs` match.
- `DisplayHandle::create_global<State, I, U>` requires `U: Send + Sync + 'static`
  (`src/display.rs:126`). `GammaGlobalData` holds `Box<dyn Fn + Send + Sync>`, so it qualifies.
- `Resource::from_id(&DisplayHandle, ObjectId)` (`src/lib.rs:192`) is used by the new `output_removed`.
- `wayland-protocols-wlr 0.3.12`: `gamma_control::v1` is not feature-gated beyond `server`
  (`src/lib.rs:61-72`). Single versions of wayland-server and wayland-backend in `Cargo.lock`.
- Protocol XML (`wlr-protocols/unstable/wlr-gamma-control-unstable-v1.xml`): `set_gamma` says the fd
  "can be memory-mapped" and must be exactly 3 x gamma size. The fd is therefore read from offset 0,
  not from the current file offset. `failed` lists refused output, failed set, another client holding
  the control, and transfer.
- `smithay` (vendored `third_party/smithay`): `Output::from_resource(&WlOutput) -> Option<Output>`
  (`src/wayland/output/mod.rs:212`) and `Output::name() -> String` (`src/output.rs:333`).

## 2. Fixes made in gamma_wire.rs

1. `read_ramp` blocked the compositor thread: `read_to_end` on a pipe with an open writer that never
   writes freezes the desktop. Now it does `fstat` and accepts only regular files (plain or memfd),
   then reads with `pread` from offset 0, capped at 6 x size + 1 bytes.
2. Unplug: added `GammaHolders::remove_output`, `GammaHolders::output_held`, and
   `pub fn output_removed(state, display, output)`, which sends `failed` to the live control and drops
   its holder. This commit had no unplug path at all.
3. `gamma_size` is only advertised for sizes in `1..=u32::MAX`. A zero size is refused.
4. Unit test `an_unplugged_output_gives_up_its_holder_once` added.

## 3. Wiring hooks (owner of state/mod.rs, handlers.rs, drm/)

A. State fields (`state/mod.rs`, initialised next to `blue_light_lut_outputs` in `state/windows.rs:149`):
   - `pub gamma_controls: flamewm_wm_wayland::protocols::gamma_wire::GammaControls,` (Default)
   - `pub gamma_pending: Vec<(String, Option<flamewm_wm_wayland::protocols::gamma::GammaRamp>)>,`
   - `pub gamma_table_sizes: Vec<(String, usize)>,` filled where `GammaProps` is read on surface
     build (`drm/outputs.rs`): size only when `gamma.lut.is_some() && gamma.size >= 2`.

B. Global, next to `init_output_power_global` in `handlers.rs`:
```rust
use flamewm_wm_wayland::protocols::gamma_wire;
gamma_wire::create_global::<State>(&self.display, |client| {
    flamewm_wm_wayland::protocols::security_context::may_see_global(
        &crate::compat::client_kind(client),
        "zwlr_gamma_control_manager_v1",
    )
});
```
   The name is already in the privileged list (`security_context.rs:24`, `:242`).

C. Dispatch forwarding (`handlers.rs`, same style as the output-power impls at `handlers.rs:157-212`):
```rust
type Gamma = gamma_wire::GammaControlDispatch;
impl GlobalDispatch<ZwlrGammaControlManagerV1, gamma_wire::GammaGlobalData> for State {
    fn bind(state: &mut Self, h: &DisplayHandle, c: &Client, r: New<ZwlrGammaControlManagerV1>,
            g: &gamma_wire::GammaGlobalData, di: &mut DataInit<'_, Self>) {
        <Gamma as GlobalDispatch<_, _, Self>>::bind(state, h, c, r, g, di)
    }
    fn can_view(c: Client, g: &gamma_wire::GammaGlobalData) -> bool {
        <Gamma as GlobalDispatch<_, _, Self>>::can_view(c, g)
    }
}
impl Dispatch<ZwlrGammaControlManagerV1, ()> for State {
    fn request(state: &mut Self, c: &Client, r: &ZwlrGammaControlManagerV1,
               req: zwlr_gamma_control_manager_v1::Request, d: &(), h: &DisplayHandle,
               di: &mut DataInit<'_, Self>) {
        <Gamma as Dispatch<_, _, Self>>::request(state, c, r, req, d, h, di)
    }
}
impl Dispatch<ZwlrGammaControlV1, gamma_wire::GammaControlData> for State {
    fn request(state: &mut Self, c: &Client, r: &ZwlrGammaControlV1,
               req: zwlr_gamma_control_v1::Request, d: &gamma_wire::GammaControlData,
               h: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        <Gamma as Dispatch<_, _, Self>>::request(state, c, r, req, d, h, di)
    }
    fn destroyed(state: &mut Self, c: ClientId, r: &ZwlrGammaControlV1,
                 d: &gamma_wire::GammaControlData) {
        <Gamma as Dispatch<_, _, Self>>::destroyed(state, c, r, d)
    }
}
```
   Type inference on `<Gamma as Dispatch<_, _, Self>>` should pick the right impl from the argument
   types. If it does not, spell out `ZwlrGammaControlV1, gamma_wire::GammaControlData, Self`.

D. Handler (`handlers.rs`):
```rust
impl gamma_wire::GammaControlHandler for State {
    fn gamma_controls(&mut self) -> &mut gamma_wire::GammaControls { &mut self.gamma_controls }
    fn gamma_ramp_size(&self, output: &str) -> Option<usize> {
        self.gamma_table_sizes.iter().find(|(n, _)| n == output).map(|(_, s)| *s)
    }
    fn apply_external_ramp(&mut self, output: &str, ramp: Option<GammaRamp>) {
        self.gamma_pending.push((output.to_owned(), ramp));
    }
}
```
   Writes happen on the DRM thread (D, see below). `gamma_ramp_size` must reflect the current mode.

E. Unplug (`drm/outputs.rs`, `scan_connectors`, right after `state.output_power.disconnect(...)`, about line 517):
```rust
let gone_name = gone.output.name();
state.gamma_pending.retain(|(n, _)| n != &gone_name);
state.gamma_table_sizes.retain(|(n, _)| n != &gone_name);
let display = state.display.clone();
flamewm_wm_wayland::protocols::gamma_wire::output_removed(state, &display, &gone_name);
```
   `output_removed` is the only call that sends `failed` on unplug. Do not call `apply_external_ramp(None)`
   for a vanished output.

F. DRM apply and built-in arbitration (`drm/mod.rs`, in the paint method, before the
   `for out in &mut self.surfaces` loop at about line 3100):
   - Drain `state.gamma_pending`. For each entry, find the surface by name. For `Some(ramp)` with
     `ramp.red.len() == out.gamma.size as usize` (all three tables), call
     `outputs::gamma_commit(&self.device, out.crtc, out.gamma, Some(&[ramp.red, ramp.green, ramp.blue]))`.
     For `None`, call it with `None` and reset the output's `blue_light` so the built-in table is rewritten.
     Make `gamma_commit` `pub(crate)` if `drm/mod.rs` needs it.
   - Skip the built-in call while held: wrap the `sync_blue_light(...)` call at about line 3104 in
     `if !state.gamma_controls.output_held(&out.output.name()) { ... }`. Also keep the veil
     (`blue_light_lut_outputs`) off a held output.
   - A failed external commit should send `failed` to the control. That needs a handle from
     `output_removed`-style lookup; it is not implemented.

## 4. Known gaps and risks

- While a wlr client holds an output, the brightness gain (`output_brightness.gamma_gain`) is not
  applied. A protocol client's ramp replaces the built-in curve as sent.
- `set_gamma` returns silently for a non-holder, as the protocol allows. A client that keeps
  calling after `failed` keeps getting no reply.
- A regular file on a hung network or FUSE mount can still block `pread`. Accepted; memfd is the
  normal case.
- No test covers `read_ramp` on a real FIFO or a regular file. The pipe case needs a timeout harness.

## 5. Confidence

- High (read against the registry sources above): the Dispatch and GlobalDispatch bounds and signatures
  in `gamma_wire.rs`, and the blocking-read finding.
- High, but unverified by compiler: the new `gamma_wire.rs` code (`read_at`, `fstat`, let-else,
  `remove_output`, `from_id`). Every line was checked by reading, not by `cargo check`.
- Medium: the hook sites in section 3. The lines were read in `drm/outputs.rs` and `drm/mod.rs`, but the
  `GammaProps` field visibility, `Copy` on `GammaProps`, and the `Drm`/`State` borrow split were
  inferred, not checked by compile.
