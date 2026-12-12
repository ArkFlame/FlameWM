V21-DONE
# L67-settings-percent-sliders

## Ownership
flamewm-settings page templates + app_impl_*.rs (L6x owns nav cache; you own the sliders/search).

## Mission
Identify numeric bounded-percentage settings (volume, opacity, brightness, blur intensity) and give each a proper percent slider with the field's real range/step/stored units; add settings search over real labels navigating to the field. Preserve persistence and focus.

## Handoff sections
7 (S01, S02)

## Evidence

Reference: existing in-tree `GlassSlider`/`GLASS_SLIDERS` range-slider mechanism (flamewm-settings
`sliders.rs`, `app_impl_1.rs` drag/keyboard handlers) and the `IntegerStepper` table. No vendor
source was needed: the percent keys are already typed `Percent` in
`flamewm-platform/src/settings/product.rs` and validated 0..=100 (0..=80 for lock dim).

## Status

landed (source only; nothing compiled or tested).

## Files changed

- `crates/flamewm-settings/src/sliders.rs`: extended the range-slider table from 3 to 10 entries
  (surface opacity/outline/blur, dock surface opacity/blur, accent opacity, blue light), each with
  its real inclusive range and stored percent key.
- `ui/settings.html`: replaced the seven matching stepper controls with the shared
  `slider-control` markup (track/rail/fill/thumb plus the existing value pill), keeping every
  existing node id.
- `crates/flamewm-settings/src/app_impl_3.rs`: dropped duplicate value-text writes now owned by
  `sync_glass_rows`.
- `crates/flamewm-settings/src/search_field.rs`: added a field-level search index (page slug plus
  real control labels/keywords) with `field_page_matches`, `field_has_matches`,
  `field_first_match`.
- `crates/flamewm-settings/src/app_impl_1.rs`: sidebar row visibility now also matches field-level
  search terms.
- `crates/flamewm-settings/src/app_impl_2.rs`: empty-state and Enter-to-open honor field-level
  matches; Enter opens the page that owns the matching control.

## Blockers

- Build/test/run checks are prohibited in this source-only phase (no cargo/rustc), so the changes
  are unverified beyond static review.

## Next worst problems found

- `handle_glass_slider_drag` and the keyboard path hardcode `SettingValue::Percent`; an
  Integer-backed bounded field cannot join the slider table without a type-preserving write.
- Lock background blur/dim and widget opacity are bounded percentages still rendered as steppers;
  they are Integer-backed and need the type-preserving path first.
- Search navigates to the owning page, not to a scrolled/focused field node; the document API has
  no scroll-to-node action yet.

## Future acceptance observations (not tests)

- Drag each converted slider on appearance/surfaces/dock/displays, release once, confirm one final
  write and no oscillation with external updates.
- Keyboard: arrows/Home/End on a focused slider change exactly one stored unit and clamp.
- Sidebar search: "dock opacity" shows Dock, "night shift" shows Displays, "dim" shows Lock Screen,
  Enter opens that page; an unmatched query keeps the empty state.

## Follow-up verification pass

- `app_impl_2.rs`: `sync_nodes` projected the nav rows from page titles only while `sync_page`
  used title-or-field matches under the same section key, so a field-only query (e.g. "dock
  opacity") left the sidebar blank with no empty state. Both projections now share the predicate.
- `app_impl_2.rs`: the colour-picker doc comment had moved onto `nav_search_text`; restored it to
  `color_picker_text`.
- `search_field.rs`: rebuilt `FIELD_SEARCH` from the actual per-page control labels (all 19 nav
  pages; the first table mapped controls to the wrong page, e.g. "avatar" to Theme and
  "selection opacity" to Accessibility) and made `field_page_matches` require every query word to
  appear on the page instead of matching whole phrases only.
- Next worst: the stepper handlers in `actions.rs` and the `SURFACE_STEPPERS` rows for the
  converted controls are now unreachable from the markup but still covered by
  `stepper_controls`/`value_text_tests`; removing them needs the tests updated in the same change.
