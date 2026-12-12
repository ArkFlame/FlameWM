V21-DONE
# L163-widgets-weather-fetch

## Ownership
May edit crates/flamewm-shell/src/weather_host.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Weather: fetch only when the widget or popup is visible and data older than TTL; one in-flight request; backoff on failure.

## Evidence

- Route: `flamewm-source-first` and `flamewm-rust-systems` loaded; `flamewm-semantic-modularization` checked. Weather fetch ownership remains in `crates/flamewm-shell/src/weather_host.rs`.
- Current source: `weather_host.rs` owns TTL, one tracked receiver, retry schedule, popup-open request, and worker; `app/weather.rs` exposes tray visibility and applies network availability; `app/popups.rs:137-140` requests a fetch at weather-popup open and publishes its current feed.
- Reference-first: no local `.vendor` weather source was found in the bounded filename search; no external reference was used.
- Constraints: no dependency/architecture edge changed. `scripts/version` invokes prohibited Python, so version resolution was not run.

## Status

Partial: popup-open refresh now respects the existing freshness interval and does not bypass failure backoff. Existing visible-tray periodic scheduling and one-receiver handling remain intact.

## Files changed

- `crates/flamewm-shell/src/weather_host.rs` — suppress fresh popup-open fetches and retain ordinary scheduler deadlines.
- `docs/fusion/v21-units/L163-widgets-weather-fetch.md` — record route, evidence, constraints, remaining risk, and future acceptance.

## Blockers

- `apply_settings` currently drops the tracked receiver on disable/location change, but cannot cancel its worker; a subsequent fetch can overlap that detached request. Generation-safe cancellation/serialization is not resolved in this assigned file without changing broader ownership semantics.
- Existing in-file source-only fixtures assert that opening always fetches even when fresh; those expectations now conflict with the requested TTL behavior. Tests were not edited or run.

## Next worst problems found

- Establish cancellation or true single-worker serialization across disable/location changes while preventing late results from replacing the new location's state.
- Record successful completion time rather than request-start time as the freshness reference, if TTL is intended to describe the age of the data.

## Future acceptance observations (not tests)

- Opening the popup with data younger than the configured refresh interval causes no fetch; opening with stale data causes one.
- A stale popup-open request respects the active exponential retry deadline; a fresh open leaves the periodic tray deadline intact.
- Hide the tray, keep the popup visible through TTL expiry, and observe whether the desired visible-popup refresh occurs; current caller only signals popup opening and has no close/visibility lifecycle in this unit's ownership.
- Change location or disable weather during a slow fetch, then observe that no overlapping worker or stale forecast is accepted.
- Observe freshness from successful response completion and preserve worker wake delivery.
