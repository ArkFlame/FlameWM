V21-DONE
# L240-hunt-weather

## Ownership
May edit crates/flamewm-shell/src/weather_host.rs and weather_auto.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in weather host/auto (fetch freshness, error backoff, lookup cancellation, parse of provider JSON). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

Route: `flamewm-source-first`, `flamewm-reference-mining`, `lean-code`, and
`no-adhoc-scripts` loaded. Version was not obtained because `scripts/version`
executes forbidden Python. `.vendor/**` was searched for weather precedent; none was used.

Three source-confirmed defects and fixes:
- `weather_host.rs:223-227`: a recent fetch timestamp from the old location/disabled
  generation made a new active location look fresh. With the tray hidden, opening the
  popup then failed to fetch the newly selected city. Reset freshness on activation.
- `weather_auto.rs:168-176`: when enabled while offline or when the six-hour cadence
  elapsed offline, lookup still started and incurred network work. Require online state
  for due lookups; no deadline is advertised while offline. Reconnection remains an
  immediate edge-triggered lookup.
- `weather_auto.rs:67-71,93-96`: valid location data was rejected when optional provider
  timezone data was null, absent an `id`, or the wrong JSON type. Ignore malformed
  optional timezone metadata while retaining location data.

Files changed:
- `crates/flamewm-shell/src/weather_host.rs` — clear previous-generation freshness when
  weather becomes active.
- `crates/flamewm-shell/src/weather_auto.rs` — suppress offline lookups and tolerate
  malformed optional timezone metadata.

Blockers: compilation, tests, formatting, runtime checks, and git were prohibited and not
run. No tests were added or edited. Next source-confirmed issue: `AutoLookup` can miss a
network-up edge if it occurs while a lookup is still in flight; consider retaining a
pending refresh edge until that request settles.

Future acceptance observations: change location after a recent fetch with the tray hidden
and open the popup; verify no lookup starts while offline and one starts on reconnection;
feed valid location fields with null/malformed timezone metadata and confirm location is
preserved with no timezone. Nothing was compiled or tested.
