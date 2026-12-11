# V19 Settings `sync_nodes` section keys

Status: source-only, UNBUILT, UNTESTED. No cargo, tests or frame capture were run.

## Mechanism

- `SettingsApplication::keyed_section(name, revision, document, project)` (app_impl_2.rs) runs
  `project` unless `section_revisions[name] == revision`. The key is recorded only after
  `project` returns `Ok`, so an erroring section retries.
- `revision` is `client.settings().map(|s| s.revision)`. With no snapshot the section always runs
  and its key is removed.
- `sync()` clears every key when `NodeFailures` recorded a rejected write, so a section whose
  write failed re-projects on the next sync.
- `section_revisions` (lib.rs field, app_impl_1.rs `new()`) starts empty. The document is created
  once per window (runtime.rs:26) and `new()` is the only construction, the same reset point as
  `token_revision` and `open_picker_rows`.
- `sync` is not run while obscured (runtime.rs 135/211/260), so a skipped section never hides a
  deferred write.
- flamewm-settings never mutates `SettingsSnapshot.values` locally (grep: no `values.insert` or
  `remove` in the crate). The snapshot is only replaced by refresh or `adopt_settings`, so the
  revision is the only change signal for settings-only inputs. This is the same assumption
  `token_revision` already makes.

## Section table (sync_nodes order)

| Section | Inputs read (complete) | Keyed |
| --- | --- | --- |
| surface-root: `project_surface_outline` + `project_glass_roles` | settings snapshot | yes `surface-root` |
| nav rows, nav-selection position, nav-search-text, nav-empty | client.ui().page, appearance_tab, nav_query, nav_search_focused, accent setting | no (nav query and focus are UI state) |
| accent-nodes: nav-selection background, `sync_accent_nodes`, accent-selected swatches | `accent` setting only | yes `accent-nodes` |
| display-output-0..7 cards | displays snapshot (outputs, generation via ordering), pages.output_page, ui.selected_output, accent | no |
| OUTPUT_PAGER (`project_pager`) | pages.output_page, displays output count | no |
| selected-display block (title, resolution, primary, rotation) | displays, ui.selected_output | no |
| `sync_display_scale` | scale_drag (preview), displays generation | no |
| `sync_display_canvas` | canvas_source (displays + canvas state), canvas_snap, canvas_hint, accent | no |
| `sync_display_modes` | displays, ui.selected_output, pages.mode_page, ui.pending_display_transaction | no |
| `sync_setting_toggles` (on/off twins, animation sub-rows, SETTING_TWINS) | settings snapshot, consts | yes `toggles` |
| `sync_font_family` | settings snapshot | yes `font-family` |
| `sync_font_picker` (page Fonts only) | font_scan (async scan), font_query, font_page, font_search_focused, fontFamily, ui.page | no |
| ui_font_defaults + ui_text_shadow | settings snapshot | yes `ui-font-defaults` |
| `sync_value_text` | settings, themes registry (async scan), file_manager_label (async probe), panels snapshot | no |
| `sync_weather` (incl. `sync_usage`) | settings snapshot, accent | yes `weather` |
| `sync_time_zone` | settings, system zone read from `/etc/localtime` (filesystem) | no (external read) |
| `sync_theme_pickers` | theme_picker, theme_rows cache, themes registry, open_picker_rows | no (own cache) |
| theme-install-status | theme_status (async install) | no |
| `sync_appearance` > `sync_color_rows` | settings snapshot (outlines, group switches, text, consts) | yes `color-rows` |
| `sync_appearance` > `sync_color_picker` | color_picker (UI state) | no |
| `sync_appearance` > `sync_glass_rows` | drag_preview (drag_value), settings, taskbar material | no |
| `sync_appearance` > percent value texts (5 keys) | settings snapshot | no (left running, mixed block) |
| `sync_appearance` > `sync_animation_speed` | drag_preview, settings | no |
| token projection | settings revision | existing `token_revision` |
| `option:decoration` (`sync_option_setting`) | settings + accent | yes `option:decoration` |
| `option:appearanceStyle` | settings + accent | yes `option:appearanceStyle` |
| `sync_render_backend` | render_probe (child process result, UI), renderBackend | no |
| `option:titlebarButtonStyle` | settings + accent | yes `option:titlebarButtonStyle` |
| `animation-styles` | settings + accent | yes `animation-styles` |
| `lock-screen` (incl. `avatar_label`, pure) | settings + accent | yes `lock-screen` |
| `segment-rows` (incl. `dock_rows`, pure) | settings + accent | yes `segment-rows` |
| `sync_taskbar_outputs` | selected_display, output_page_slot (pages, displays), ui | no |
| `sync_hotkeys` | hotkey_armed, ui.hotkey_capture, shortcuts snapshot | no |
| `sync_api_key` | api_key_draft (UI), assistant.apiKey | no |
| about version | constant | no (trivial) |
| `sync_error` | self.error | no |
| `sync_page_visibility` (called from sync_nodes) | ui.page, appearance_tab, XDG caches (`sync_startup`, `sync_defaults`) | no |
| `sync_startup_extras` (in sync_startup) | startup_pick, startup_command draft, XDG candidates | no |

## Purity checks done by reading

- `project_surface_outline`, `surface_outline`, `project_glass_roles`, `card_fill`: snapshot-only.
- `sync_accent_nodes` and `project_on_accent_token` / `on_accent_color`: colour in, no state read.
- `sync_color_rows`: settings snapshot, group switches (`group_custom`), consts, `kde_accent_name`.
- `sync_segment_rows`, `sync_lock_screen`, `sync_animation_styles`, `sync_option_setting`: settings, accent, consts, `highlight_*`, `dock_rows`, `avatar_label` and `file_name_label` (path string only).
- `sync_weather`, `sync_usage`: settings, `weather_location_text` (pure string).
- Not pure: `time_zone_label` reads `/etc/localtime`; `render_probe` and the async scans are UI or background state.

## Not keyed, and why

Every section marked "no" reads UI state, drag preview, a scan or probe, an external read or
another snapshot (displays, panels, shortcuts). Keying those needs their own revision or
generation inputs, which this pass did not prove. They keep running on every sync. The five
percent value texts in `sync_appearance` are settings-only but sit in a mixed block, so they
were left running.

## Gaps for the next pass

- Key displays (`generation`) for the output cards, pager and mode rows.
- Key shortcuts revision for `sync_hotkeys`, and panels generation for the taskbar edge line.
- Key the five percent texts in `sync_appearance`.
- Build and capture (`scripts/shots/shot.mjs`) to confirm no stale node after a settings change.
