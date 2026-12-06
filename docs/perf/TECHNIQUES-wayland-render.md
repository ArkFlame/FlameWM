# Wayland render techniques

Optimizations for the Wayland decoration/backdrop/clip path, ranked by expected gain.
No build, test or runtime measurement was run for this pass (the user forbids compiling
until 19:00), so the gains are static-analysis estimates; a repeatable measurement still
has to prove them (`flamewm-performance-proof`).

## Applied

### 1. bar-cache-outlives-capture

- File: `crates/flamewm-wm-wayland/src/render/titlebar.rs:403` (`Decorations::drop_desktop`)
- What it saves: `drop_desktop` ran on every paint whenever glass is flat (the default)
  or no backdrop consumer is visible, and cleared the whole `parts` map. That re-rastered
  (`chrome_pixels_over`, a full w x h pixel loop plus glyph raster) and re-uploaded every
  titlebar on every frame. It now drops only each bar's upload of the desktop capture, so
  bar pixels survive and are reused until their own inputs change.
- Competitor source: `.vendor/labwc/src/ssd/ssd-titlebar.c:352-362` keeps SSD titlebar
  scene subtrees alive and relies on idempotent node updates for no damage;
  `.vendor/kwin-master/src/plugins/blur/blur.cpp:571-584` keeps per-window blur data cached
  across frames.
- Risk: low. Bar pixels never contain the desktop (the blurred backdrop is a separate
  element), and `titlebar_backdrop` still returns `None` while no capture exists.

### 2. commit-fingerprint-before-elements

- File: `crates/flamewm-wm-wayland/src/render/backdrop.rs:737` (`collect_desktop_commits`),
  checked at `backdrop.rs:817` before `desktop_elements` (`backdrop.rs:665`) runs.
- What it saves: every paint used to build the full `Vec<Elem>` (surface-tree walk,
  texture import/clone, element structs) plus a commits `Vec` just to decide the capture
  was current. Now one surface-tree walk reads the same commit counters straight from
  `RendererSurfaceState` into a reused Vec. It also skips element building while a
  recapture is throttled. The fingerprint is a superset of the element commits, so an
  extra commit only causes an extra recapture, never a stale capture.
- Competitor source: `.vendor/kwin-master/src/plugins/blur/blur.cpp:663-666` restricts
  blur to the dirty region over cached render data;
  `.vendor/cosmic-epoch/cosmic-comp/src/backend/render/wayland/blur_effect.rs:273-289`
  keys blur work on its inputs instead of rebuilding unconditionally.
- Risk: low-medium. Ordering and counters were checked against
  `render_elements_from_surface_tree` in `third_party/smithay/src/backend/renderer/element/surface.rs`.

### 3. damage-tracker-pooling

- File: `crates/flamewm-wm-wayland/src/render/backdrop.rs:785` (`DESKTOP_TRACKER`),
  taken/returned at `backdrop.rs:845`.
- What it saves: a fresh `OutputDamageTracker::from_output` per capture and its internal
  `damage`/`opaque_regions`/`element_damage`/element-state Vec allocations. The tracker is
  keyed by output and size. Captures use buffer age 0, which always forces whole-output
  damage, so no damage state carries between captures; only the buffers are reused.
- Competitor source: `.vendor/kwin-master/src/plugins/blur/blur.cpp:577-584` keeps render
  passes per view; `.vendor/cosmic-epoch/cosmic-comp/src/backend/render/wayland/blur_effect.rs:118-160`
  keeps blur textures and state across frames.
- Risk: low. Age 0 makes the tracker stateless for correctness (verified in
  `third_party/smithay/src/backend/renderer/damage/mod.rs:692-712`).

### 4. per-window-cropped-backdrop-upload

- File: `crates/flamewm-wm-wayland/src/render/titlebar.rs:101` (`DesktopUpload`),
  `titlebar.rs:297` (`desktop_upload`), used at `titlebar.rs:489` (`titlebar_backdrop`).
- What it saves: each titlebar used to own a GPU copy of the whole reduced desktop
  (about 480x270x4 = 518 KB at 1080p) and re-upload it on every capture generation. It now
  uploads only the stored rows the bar samples (about 480x7x4 = 13 KB) with one texel of
  margin, and re-crops only when the capture, bar rect or scale changes. Resident bytes
  and upload bandwidth drop roughly 40x per window at 1080p. The eager full-image
  RGBA-to-BGRA copy in `set_desktop` is gone too: a bar converts only its own crop.
- Competitor source: `.vendor/kwin-master/src/plugins/blur/blur.cpp:663-666` blurs only
  the region behind the window; `.vendor/cosmic-epoch/cosmic-comp/src/backend/render/wayland/blur_effect.rs:385-403`
  caches each blur texture in framebuffer user data instead of duplicating the output.
- Risk: medium. The crop keeps the fractional sampling phase and one texel of margin, so
  bilinear taps and edge clamping match the full-image texture; this needs a pixel-level
  runtime check.

### 5. blur-zero-radius-early-out

- File: `crates/flamewm-wm-wayland/src/render/backdrop.rs:596` (`blur_reduced`).
- What it saves: below the blur's minimum radius the frosted pass is only a full-image
  copy of the crop with no tint (identity for the desktop crop), plus its output
  allocation. Return the stored pixels directly. Applies to the desktop and dock captures.
- Competitor source: `.vendor/kwin-master/src/plugins/blur/blur.cpp:504-521` skips blur
  when it cannot show; `.vendor/cosmic-epoch/cosmic-comp/src/backend/render/wayland/blur_effect.rs:221-223`
  returns no element for zero strength.
- Risk: low. `frosted_backdrop_with` is a pure copy when `radius < MIN_BLUR_RADIUS`
  (`crates/flamewm-image-core/src/blur.rs:185-238`).

### 6. consumer-gated-capture

- File: `crates/flamewm-wm-wayland/src/render/backdrop.rs:804-809`.
- What it saves: the capture, readback, blur and resident capture texture are dropped when
  no window the scene actually paints exists (minimized or other-workspace windows do not
  count anymore), no above-unmanaged surface exists, or the session is locked. Previously
  any `toplevels`/`x11` entry kept the capture alive and recapturing.
- Competitor source: `.vendor/kwin-master/src/plugins/blur/blur.cpp:504-521` (`shouldBlur`
  rejects desktop/fullscreen-effect/transformed cases before touching blur resources).
- Risk: low. The only consumers are `titlebar_backdrop` (managed, painted windows) and
  `surface_backdrop` (unmanaged, non-below surfaces), both gated above.

### 7. opaque-region-empty-fast-path

- File: `crates/flamewm-wm-wayland/src/render/backing_element.rs:74`
  (`RoundedMemoryElement::opaque_regions`).
- What it saves: for an element with no opaque regions (every titlebar backdrop upload is
  created without opaque regions), it skips the geometry query and the two scratch Vecs
  inside `clipped_opaque_regions`. The clipped result is empty by construction.
- Competitor source: `.vendor/cosmic-epoch/cosmic-comp/src/backend/render/wayland/blur_effect.rs:335-353`
  (damage reporting short-circuits to the default set when nothing changed).
- Risk: low.

### 8. per-window-decoration-cache (existing, retained)

- File: `crates/flamewm-wm-wayland/src/render/titlebar.rs:7` (`Decorations.parts`),
  `titlebar.rs:415` (`Decorations::element`), feedback repaint in `ChromeBuffer::repaint_feedback`.
- What it saves: titlebar pixels and their GL buffer are keyed per window by width, active,
  maximized, rounded and title; pointer hover repaints only the affected control columns.
- Competitor source: `.vendor/labwc/src/ssd/ssd-titlebar.c:352-362`.
- Risk: low (already in place; listed so the ranking has its reference point).

## Skipped (need a compiler or runtime proof)

- **gpu-dual-kawase-blur**: replacing the CPU `blur_reduced` with kwin/cosmic's
  downsample/upsample passes needs new GLSL programs, offscreen passes and a GPU
  pixel comparison. Reference: `.vendor/kwin-master/src/plugins/blur/blur.cpp:772-823` and
  `shaders/downsample.frag`/`upsample.frag`;
  `.vendor/cosmic-epoch/cosmic-comp/src/backend/render/wayland/blur_effect.rs:421-428`.
  Risk: high without compiling and runtime verification.
- **damage-region-capture**: capturing only the region behind consumers instead of the
  whole output would cut capture and readback to the visible chrome area, but this path is
  built around one shared full-output desktop capture. Reference:
  `.vendor/kwin-master/src/plugins/blur/blur.cpp:663-666`. Risk: high; needs runtime
  measurement and a redesign of the shared capture contract.
- **shared-desktop-texture**: one `MemoryRenderBuffer` per generation shared by all bars
  would cut uploads by the window count, but element ids are buffer identities. The damage
  tracker matches instances with `.any()` (`third_party/smithay/src/backend/renderer/damage/mod.rs:159-172`),
  so two bars with coincident rects could mask a moved bar's damage. The per-bar ownership
  comment at `titlebar.rs:126-127` records this constraint. Risk: high (pixel correctness).
- **clip-uniform-vec-reuse**: `Geometry::uniforms_banded` allocates a `Vec<Uniform>` per
  rounded element draw (`crates/flamewm-wm-wayland/src/clip.rs:219-234`), and
  `override_default_tex_program` consumes the Vec by value
  (`third_party/smithay/src/backend/renderer/gles/mod.rs:2351-2357`), so reusing it needs an
  upstream API change (slice input or returned buffer). Risk: medium; not worth an API
  change for one small allocation per element.
- **clip-zero-radius-bypass**: skipping the clip program when all radii are zero could save
  a program switch and uniforms for square windows, but the shader's band test could
  discard an edge fragment that the default program draws; without a GPU comparison that
  risks changing pixels. Risk: medium.
- **lazy-desktop-bgra**: deferring the RGBA-to-BGRA copy until a titlebar needs it was not
  pursued: the copy is one pass over the reduced image and only runs on captures.
