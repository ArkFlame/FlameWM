# iNiR design port: token extraction and FlameWM mapping

Status: research and mapping only. No iNiR-inspired preset is wired into the
settings or the shell yet. See "Status" below for what was and was not done.

Reference source: `.vendor/iNiR-main/modules/common/Appearance.qml` (2075 lines),
read for the rounding, font, colour and animation tokens.

## 1. iNiR tokens (extracted)

### Radii (`Appearance.rounding`, standard theme, `scale = 1.0`)

Each value is `Math.round(N * scale)`, where `scale` comes from theme metadata
(default 1.0). The Regalia, Cookie and ZZZ themes override these; they are not ported.

| iNiR token | Base px | Notes |
| --- | --- | --- |
| `rounding.unsharpen` | 2 | Hairline corners |
| `rounding.unsharpenmore` | 6 | |
| `rounding.verysmall` | 8 | |
| `rounding.small` | 12 | |
| `rounding.normal` | 17 | Editorial variant uses 10 |
| `rounding.large` | 23 | Media player radius |
| `rounding.extralarge` | 28 | Desktop widgets and cards (M3 extra-large) |
| `rounding.verylarge` | 30 | Panels |

### Font sizes (`Appearance.font.pixelSize`, times `fontSizeScale`, default 1.0)

| iNiR token | px |
| --- | --- |
| `smallest` | 10 |
| `smaller` | 12 |
| `smallie` | 13 |
| `small` | 15 |
| `normal` | 16 |
| `large` | 17 |
| `larger` | 19 |
| `huge` | 22 |
| `hugeass` | 23 |

### Colour roles (M3 layers)

- `colLayer0Border`: `mix(m3outlineVariant, colLayer0, 0.4)`. This is the subtle 1 px border.
- `colLayer1Base`: `m3surfaceContainerLow`. Layer 1 is the card surface.
- `colOutline`: `m3outline`, or a brighter variant when high contrast is on.
- `colShadow`: `m3shadow = #000000`.
- `colLayer0Active`: `mix(colLayer0, colOnLayer0, 0.8)`. This is the pressed fill.
- Transparency: `contentTransparency` is set from `_transparencyEnabled`. Layers use
  `ColorUtils.transparentize(...)` only when transparency is enabled.
- Accent: tonal, derived from the wallpaper through M3 scheme generation. The
  wallpaper-driven palette itself is not ported.

### Animation

- Expressive default curve: `[0.38, 1.21, 0.22, 1.00, 1, 1]`, 500 ms (line 982,
  comment "Default, 500ms"). The property name was not confirmed by the grep and needs a
  check before it is quoted as the curve for a specific element.
- Element move: `duration = calcEffectiveDuration(expressiveDefaultSpatialDuration, movement)`,
  using `bezierCurve` from `resolveCurveBezier("movement", ...)`. The numeric
  `expressiveDefaultSpatialDuration` was not extracted.
- Click bounce: `resolveCurveBezier("clickBounce", ...)`.

### Shadow and blur

iNiR puts shadows and blur in Quickshell `StyledRectangularShadow` and the
compositor blur. FlameWM is lightweight, so no extra full-screen blur pass is part of
this port.

## 2. FlameWM tokens (current)

| FlameWM token | Value | Where |
| --- | --- | --- |
| `--radius-sm/md/lg/xl` | 3 / 6 / 9 / 11 px | `ui/base/tokens.css` (legacy scale) |
| `--r-sm/md/lg/pill` | 4 / 8 / 12 / 999 px | `ui/base/tokens.css` (current scale) |
| `--fs-xs..2xl` | 11, 12, 13, 15, 18, 22 px | `ui/base/tokens.css` |
| `--font-xs..xl` | 10, 11, 12, 13, 14, 16 px | `ui/base/tokens.css` (legacy) |
| `--sp-1..6` | 2, 4, 8, 12, 16, 24 px | `ui/base/tokens.css` |
| `--rim` | `#ffffff7f` (1 px) | `ui/flamewm.css`, `ui/shell/flamewm.css` |
| `--accent` | `#3daee9` (Breeze blue) | `ui/flamewm.css`, `ui/settings.css` |
| `--surface` | `#000000bf` (75% black) | `ui/shell/flamewm.css` |
| `--panel` | `#0a0a0a` | `ui/flamewm.css` |
| `--text`, `--muted` | `#f7f9ff`, `#aeb4bb` | CSS roots |
| `--hover-fill`, `--pressed-fill` | `#ffffff40`, `#ffffff26` | `ui/settings.css` |
| `--card` | `#00000033` | `ui/settings.css` |
| `--line`, `--control`, `--track` | `#ffffff1a`, `#ffffff14`, `#ffffff47` | `ui/settings.css` |
| Palette and accent projection | `project_palette_tokens`, `project_accent_tokens` | `crates/flamewm-shell/src/settings_projection/palette.rs` |

## 3. Mapping and status

| iNiR token | FlameWM token | Status | Why |
| --- | --- | --- | --- |
| `rounding.verylarge` 30 (panels) | `--r-lg` 12, or a new `--r-panel` 24-28 | Planned unit | Needs a new token and a projection; the current scale tops out at 12 |
| `rounding.extralarge` 28 (cards) | new `--r-card` 20-28 | Planned unit | Same as above |
| `rounding.large` 23 | `--r-lg` 12 | Skipped | Changing the existing scale would move every surface; it is not a safe default change |
| `rounding.normal` 17 / `small` 12 | `--r-md` 8 / `--r-sm` 4 | Skipped | Same reason |
| Pill chips (`--r-pill` 999) | `--r-pill` already exists | Ported in token form only | Chip and segmented styles still need CSS per control |
| `colLayer0Border` (outline mix, 1 px) | `--rim` | Skipped | `--rim` is alpha 0.5 white; changing its alpha changes every window border |
| `colLayer1Base` card surface | `--card` `#00000033` | Skipped | Needs a glass card style, which is part of the preset |
| Tonal accent from wallpaper | `--accent` from palette projection | Skipped | Wallpaper M3 scheme generation is a large port; the user can pick the accent today |
| `pixelSize` scale | `--fs-*` tokens | Skipped | Current sizes already match the iNiR scale closely |
| Expressive curve `[0.38,1.21,0.22,1]` 500 ms | none | Planned unit | Needs an animation token and a check of the shell's animation code |
| Shadow `#000000` | none | Skipped | A shadow is a paint cost; add it only with a measured frame budget |
| Blur passes | none | Skipped | Full-screen blur costs too much for FlameWM |
| Thin sliders with round thumbs | `.settings-slider` in `ui/settings.css` | Planned unit | CSS only, low risk |
| Circular primary buttons | none | Planned unit | CSS only |
| Settings sidebar groups, search, preset chips | `ui/settings.html`, `ui/settings.css` | Planned unit | Needs settings markup and an action for each chip |
| Font picker search, preview, grouping, rescan | `crates/flamewm-settings/src/installed_fonts.rs` | Planned unit | `installed_families` and `scan_font_directories` exist with tests; the search, grouping and rescan UI does not |
| Glyph family honouring | `crates/flamewm-render-core/src/glyphs.rs` `set_preferred_family` | Exists; not verified on Wayland | Called from `model/style/runtime.rs`; the Wayland path was not run |
| Island, widgets, control centre, lock screen, customize panel | `ui/shell/*.html` | Planned units | Each is a new surface; see Units below |

## 4. Status of this change

- Done: extraction of the iNiR tokens and the mapping table above.
- Done (unit 1, partial): `appearanceStyle` (`default` | `inir`) and `cornerRadiusPx`
  (0..=32, 0 = style default) are stable platform keys. Values live in `APPEARANCE_STYLES`
  and `CORNER_RADIUS_MAX_PX` in `flamewm-api/src/settings.rs`, and round-trip through
  `flamewm-platform/src/settings/tests.rs`. The Settings Surfaces page has the Default/iNiR
  chips and a corner-radius stepper. `popup_corner_radius` resolves the override, then the
  preset (`INIR_PANEL_RADIUS_PX` = 24), then the decoration shape. Defaults keep 12 px.
- Done (unit 6): `.slider-rail` 4 px and `.slider-thumb` 14 px round; `.settings-button.primary`
  circular. No markup uses `.primary` yet.
- Reused, not added: margin (`windowMargin`), border width and alpha (`windowOutlineWidth`,
  `windowOutlineOpacity`). Their existing steppers already apply to windows.
- Not done: padding and surface opacity. Adding them would need a new runtime knob, and surface
  opacity would touch the taskbar, which must keep its layout. Also not done: the sidebar
  search (unit 4), the preset's radii for widgets and the launcher (owned by another agent),
  and a screenshot of the settings window.
- Token note: `--r-panel` 20 px and `--r-card` 18 px already exist in `ui/base/tokens.css`.
  The defaults stay unchanged. The iNiR preset applies through the runtime `corner_radius`
  hook, because runtime CSS variables are colours only (`set_color_variable`).

## Performance

- The preset and every option cost no runtime work beyond the paint of the surfaces they
  already draw. Radii go through `corner_radius` (paint-only), and colours through
  `set_color_variable` (`touch_paint` only, no relayout).
- No new full-screen pass, shadow or blur was added.
- Persistence goes through the settings control client, which writes on each chip or stepper
  action. A slider drag should debounce before it writes, so each tick does not produce a
  disk write. The steppers do not drag yet, so no debounce was added in this change.

## 5. Prioritized units for later

1. Add `--r-panel` and `--r-card` tokens, then a selectable preset that sets them, the
   pill chips, and the 1 px `--rim` alpha. Gate: a screenshot of the settings window in
   both styles.
2. Settings sidebar groups with a search field and preset chips. Gate: the search filters
   rows; a chip changes the preset.
3. Font picker: a search field, a live preview line, grouping into system, `~/.fonts`
   and `~/.local/share/fonts`, and a bounded rescan. Gate: unit tests for the filter and
   grouping; a glyph-path check on Wayland with a missing family to confirm the fallback.
4. Thin sliders with round thumbs and circular primary buttons, CSS only.
5. Dock and panel: floating rounded dock with a separator, and the island pill.
6. Widget cards, control centre toggle tiles, lock screen, customize panel.

## 6. Widget cards and launcher: what changed

- Shared tokens in `ui/base/tokens.css`: `--r-card` 18px, `--r-panel` 20px, `--rim-glass`
  (1px, `#ffffff26`), `--chip-fill`, `--chip-fill-strong`, `--glass-fill`.
- Shared classes in `ui/base/components.css`: `glass-card`, `chip`, `chip-accent`,
  `pill-search`, `circle-button`, `thin-slider`, `thin-slider-fill`. The desktop compile and the
  shell build both stage this sheet.
- Widget cards get `glass-card` in `crates/flamewm-desktop/build.rs`; weather hours get `chip`;
  the media play button gets `circle-button`. Card-only layout is in `ui/desktop/widgets.css`.
- Launcher (`ui/shell/launcher.html`): `glass-card` popup, `pill-search` field, `--r-panel` radius.
- Lint test `widget_chrome_uses_shared_tokens_and_classes` in
  `crates/flamewm-desktop/src/widgets/tests.rs` fails on hex colours or raw radii in the shared
  sheets and on a card or chip that drops its shared class.
- Not present in this repo: a macOS "rocket" or app-grid launcher. `rg` finds no `rocket`
  or `launchpad`. The launcher is the list popup in `ui/shell/launcher.html`.
- Not done: a media progress slider (`MediaSnapshot` carries no playback position, so a fill
  would be invented); a sparkline inside the CPU gauge card (the history card already draws
  the sparkline with its cache).

## 7. Widget and launcher performance

Reasoned from the code. Nothing below was timed in this change.

- Clock: only cards whose output reads the wall clock (`uses_wall_time` in
  `crates/flamewm-desktop/src/widgets/render.rs`) are re-synced on the clock tick.
- Rings and sparklines are rasterized only when their key changes: `RingKey` for the gauge
  and `GraphKey` (`graph_matches`) for history and network in
  `crates/flamewm-desktop/src/widgets/sync.rs`.
- Calendar cells are rebuilt from `calendar_weeks`, which is pure and tested.
- Translucency is a flat rgba fill and a 1px border. No blur, shadow or animation is added;
  the existing surface-blur option stays opt-in.
- Rounded-rect borders use the existing `ring_coverage` path in
  `crates/flamewm-render-core/src/outline.rs`. It is not re-rasterized per frame by this change.
- Measured by reading pixels in a seeded capture (`desktop.png`, clock card interior vs a strip
  outside it): before the fix both were about 213/176/195, so the inline transparent background
  hid `glass-card`. After `sync_card_chrome` stopped writing that background for cards without
  a surface, the card reads as a tinted glass panel with its rim.
- Engine check: the render core already resolves dirty nodes into surface damage
  (`take_incremental_damage`, `resolve_node_damage` in `flamewm-render-core/src/model/damage.rs`).
  Rounded rects paint as scanline spans with one `row_inset` sqrt per row and a LUT blend
  (`fill_rounded_rect_cpu` in `soft.rs`), so a separate mask cache would save about 18 sqrt calls
  per card. None was added.
- Open: no paint-count or timing test was added for the card path. The repo's scoped-perf
  pattern (`.agents/skills/scoped-perf-tests/SKILL.md`) is the place for one, if the owner
  wants a measured composition.

## 8. Open: changed widget card damages the full surface (found 0.2.0)

A deterministic paint-count test (unchanged state -> `SurfaceDamage::None`) passes, but changing one text card
yields `Full` instead of a region: `sync_custom` calls `document.size()` on text spans, which goes through
`set_size_px` -> `touch_geometry` -> `touch()` and latches `dirty.full`. Gauge cards hit the same path via
`replace_image_for_node_shared`. Fix belongs in render-core: record non-isolated geometry and same-size image
changes as tracked node damage so `resolve_node_damage` validates moved boxes. Needs render-core damage tests
(it changes damage semantics for every window). Test not committed because it fails by design until then.

## 9. Surface padding: setting kept, row removed (0.2.0 follow-up)

`surfacePaddingPx` (0..=24) is stored and validated, but nothing paints it: it needs a per-node padding override
in `flamewm-render-core` next to `set_border_radius`. The Settings row was removed so no control ships without an
effect. Re-add the row (settings.html, tables.rs `surface-padding`, golden re-pin) together with the painter.
`widgetOpacityPercent` (20..=100) is live for desktop widget cards.
Render-core now records node size changes and same-size image replacement as tracked damage (see section 8);
the production X11 pump still maps document `Full` to `None`, so the region path is not yet the live consumer.
