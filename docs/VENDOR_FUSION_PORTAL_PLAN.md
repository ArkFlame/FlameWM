# F25 scout: ScreenCast portal provider plan

Status: scout only. No code changed. No cargo, network or runtime run. Every claim below is from a file read in this checkout.

## 1. Current state (file:line)

- `crates/flamewm-screenshot/src/screencast.rs:10-17`: `INTERFACE` = `org.freedesktop.impl.portal.ScreenCast`, `MEMBERS` = `CreateSession`, `SelectSources`, `Start`, `REFUSAL` text, and `is_call()`. Nothing else in this file.
- `crates/flamewm-screenshot/src/portal.rs:278-288` (`handle()`): every ScreenCast member is answered with response 2 and empty results. No session table, no stream.
- `crates/flamewm-screenshot/src/portal.rs:672-736` (test): runs CreateSession, SelectSources, Start on a private dbus-daemon, asserts response 2 and no streams, and asserts `OpenPipeWireRemote` gets a bus error.
- `crates/flamewm-screenshot/src/portal.rs:253-267`: `CONSENT_SOURCE_AVAILABLE = false`. Screenshot is fail-closed for non-interactive calls; interactive calls return response 2 (`portal.rs:266-270`).
- `packaging/xdg-desktop-portal/flamewm.portal:1-4`: `Interfaces=org.freedesktop.impl.portal.Screenshot;` only. ScreenCast is not advertised, so xdg-desktop-portal does not route it here.
- `packaging/xdg-desktop-portal/flamewm-portals.conf`: no ScreenCast line; `default=gtk;kde;` is the fallback chain.
- `packaging/xdg-desktop-portal/check-portal-routing.sh:25-28`: asserts the backend advertises Screenshot only. Changing the `.portal` file breaks this gate by design; it must change with the slice.
- `crates/flamewm-screenshot/src/record.rs:15-60`: `FrameSource` trait (`next_frame() -> Result<Image, String>`), `ScreencopyFrames` (`:212-227`), `Source` enum (`:229-241`), `frames()` (`:244`). Pixel source is wlr-screencopy via `wayland::Screencopy` and ffmpeg for encode. No PipeWire.
- `crates/flamewm-screenshot/Cargo.toml`: deps are `wayland-client`, `wayland-protocols-wlr`, `x11rb`, `png`. No pipewire, no libspa, no zbus.
- `Cargo.lock`: zero hits for `pipewire`, `libspa`, `spa-`.
- `~/.cargo/registry/cache` and `registry/src`: no `pipewire` or `libspa` crate present. Availability therefore NOT-PRESENT locally; would need a fetch (network forbidden for this scout).
- `docs/backlog/wl-portal-frames-feasibility.md:18-31`: explains why no binding was added (native dependency, `flamewm-reactor` owns event sources, D-portal owner not named). `:32-48` is the owner request: new crate `crates/flamewm-screencast-pipewire`.
- `docs/BACKLOG.md:106`: `wl-portal-frames` BLOCKED on D-portal.

## 2. Reference providers (.vendor)

- COSMIC (PRESENT, the only full provider): `.vendor/cosmic-epoch/xdg-desktop-portal-cosmic/src/screencast.rs` (499 lines, zbus `ScreenCast` interface, `SelectSources` options with cursor_mode, restore_data, persist_mode at `:125-160`; consent via `screencast_dialog::show_screencast_prompt` at `:235`); `screencast_thread.rs` (1001 lines): PipeWire main loop, `stream.connect(Direction::Output, None, ALLOC_BUFFERS, params)` at `:664-671`, listeners `param_changed` (filters `SPA_PARAM_Format`, `:330-334`), `add_buffer`/`remove_buffer`/`process` (`:687-692`); buffer types DmaBuf first with MemFd fallback (`:443-492`, `:873-881`); modifier choice in `choose_modifier` (`:230`). `buffer.rs:17-49`: memfd and gbm dmabuf creation.
- KWin (NOT-PRESENT for the provider): `.vendor/kwin-master/src/plugins/` contains only `blur`. The only PipeWire reference is `kwin-master/src/plugins/CMakeLists.txt:124` (`if (PipeWire_FOUND)`). No screencast source.
- plasma-workspace (NOT-PRESENT): `plasma-workspace/CMakeLists.txt` mentions PipeWire only; no `xdg-desktop-portal-kde` screencast source in the tree.
- wlroots (PRESENT, compositor-side frame source, no PipeWire): `types/wlr_ext_image_copy_capture_v1.c` and `types/wlr_screencopy_v1.c`. This is the frame feed a FlameWM provider would use, not the transport.
- xwayland-satellite, labwc, sway, jay, mangowm: not inspected for portal code in this scout.

PipeWire negotiation rules to port (from COSMIC, not invented):
1. Connect the output stream with `ALLOC_BUFFERS` and an initial EnumFormat pod list (DmaBuf with modifier list, then MemFd/shm).
2. On `param_changed(SPA_PARAM_Format)`, fix the chosen format and modifier, then publish buffer params (`SPA_PARAM_Buffers` with `SPA_DATA_DmaBuf` or `SPA_DATA_MemFd`).
3. On `process`, dequeue a buffer, copy or import the frame, queue it back.
4. Expose the node id only after the stream is connected; the portal `Start` response carries `streams: a(ua{sv})` with that node id.

## 3. Gap list

1. No PipeWire owner crate and no `pipewire`/`libspa` dependency (AGENTS: must be named under D-portal first; Debian/Arch availability must be checked with the dependency gate).
2. No session table: CreateSession/SelectSources/Start have no state; a session handle is never stored or closed.
3. No consent source: `CONSENT_SOURCE_AVAILABLE` is a const false and there is no prompt UI for ScreenCast (`portal.rs:253-267`).
4. No screen-lock signal reachable from the portal (`flamewm-session-core` has no lock-state API; grep found none). Captures cannot be gated on lock today.
5. `.portal` does not advertise ScreenCast, so the end-to-end path through real xdg-desktop-portal routing is unverified (`check-portal-routing.sh:25-28`).
6. No restore-token store (persist_mode, restore_data).
7. No frame bridge from wlr-screencopy or ext-image-copy-capture into a PipeWire buffer; `FrameSource` (`record.rs:15-17`) is the only existing seam and returns owned `Image`, not dmabuf.
8. Cursor embedding: no cursor metadata path (COSMIC uses `MetadataCursor`, `screencast_thread.rs:73-79`).

## 4. Staged slices (exact interfaces)

S0 (hardware-independent, now): session state machine, no streams.
```rust
// crates/flamewm-screenshot/src/screencast_session.rs (new, pure, host-testable)
pub enum Phase { Created, Selected(SelectedOpts), Started, Closed }
pub struct SelectedOpts { pub sources: SourceTypes, pub cursor: CursorMode, pub persist: PersistMode }
pub struct SessionTable { /* handle -> (app_id, Phase) */ }
impl SessionTable {
    pub fn create(&mut self, handle: &str, app_id: &str) -> Result<(), Refusal>;
    pub fn select(&mut self, handle: &str, opts: SelectOpts) -> Result<(), Refusal>; // only from Created
    pub fn start(&mut self, handle: &str, gate: &dyn CaptureGate) -> Result<StartResult, Refusal>; // only from Selected
    pub fn close(&mut self, handle: &str);
}
```
Tests: phase order enforced, close on app disconnect, at most one active session per app, option bits (sources 1/2/4, cursor 1/2/4, persist 0-2) parsed and rejected when unknown.

S1 (hardware-independent, now): consent and lock gate, fail-closed.
```rust
pub trait CaptureGate { fn allow(&self, req: &CaptureRequest) -> GateDecision; }
pub struct FailClosed; // default: always Deny(NoConsentSource)
pub enum GateDecision { Allow, Deny(Refusal) }
pub struct CaptureRequest { pub app_id: String, pub sources: SourceTypes, pub cursor_embedded: bool }
```
Start returns `(2, {})` for every gate except one that returns Allow. Keep `REFUSAL` as the default text. Lock state is a separate input: `pub trait LockState { fn locked(&self) -> bool }`, which must be provided by the session owner; until it exists, the gate denies all.

S2 (hardware-independent, now): frame seam.
```rust
pub trait FrameSink { fn format_offer(&self) -> Vec<FrameFormat>; fn accept(&mut self, frame: FrameRef) -> Result<(), SinkError>; }
pub enum FrameRef<'a> { Shm { w: u32, h: u32, stride: u32, bytes: &'a [u8] }, Dmabuf { fd: BorrowedFd<'a>, modifier: u64, stride: u32 } }
```
Adapt `record.rs` `FrameSource` into a `FrameSink` with a fake sink test. No PipeWire needed.

S3 (hardware-dependent, needs D-portal decision and dependency gate): owner crate `crates/flamewm-screencast-pipewire`.
```rust
pub struct PwStream;
impl PwStream {
    pub fn open(target: NodeTarget, formats: &[FrameFormat]) -> Result<Self, PwError>; // ALLOC_BUFFERS, Direction::Output
    pub fn node_id(&self) -> u32;
    pub fn push(&self, frame: FrameRef<'_>) -> Result<(), PwError>;
    pub fn stop(self);
}
```
Binding choice (`pipewire` crate via bindgen vs. raw `libspa` FFI) is the owner's call; both link `libpipewire-0.3`.

S4: `Start` returns `(0, {streams: a(ua{sv})})` only when S3 reports a live `node_id`; otherwise stays response 2.

S5: flip `flamewm.portal` to `Interfaces=...Screenshot;ScreenCast;` and add a `ScreenCast=flamewm;gtk;` line in `flamewm-portals.conf`, and update `check-portal-routing.sh:25-28` in the same commit. Only after a routed run on a private bus shows the frontend receives frames.

## 5. Security and lock-privacy rules

- Default deny. Any missing gate, consent source, lock signal or PipeWire owner returns response 2 with no streams.
- Lock: no frame is pushed while the session is locked. A lock transition ends every active stream and closes sessions.
- Consent is per start. Persisted restore data (persist_mode) is never honored without a fresh consent decision that matches the saved sources.
- Cursor is embedded only when `CaptureRequest.cursor_embedded` was consented.
- One active stream per app; sessions die when the client bus name disappears.
- Frames never leave memory except through the stream node; no temp files.
- Buffers are zeroed before reuse; dmabuf fds are closed on remove_buffer.
- No capture of the lock surface itself.

## 6. Can be implemented now without hardware

S0, S1 (with `LockState` fake), S2, and the tests for the session table and gate. These are pure Rust in `flamewm-screenshot` and run with `cargo test` on the host once the owner allows gates. None of them adds a native dependency. S3 to S5 wait for D-portal.

Verification still needed (not run here): host tests for S0-S2; a private dbus-daemon test that proves the session phases; a real PipeWire node run on hardware (the user's machine) before any frame claim.
