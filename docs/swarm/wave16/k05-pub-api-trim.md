# k05-pub-api-trim
STATUS: PARTIAL

In crates flamewm-api, flamewm-platform, flamewm-shell-core: find pub items with no use outside their crate (rg each name across crates) and make them pub(crate) or delete if unused; up to 15, record each in Result.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change.

## Result
STARTED
| `crates/flamewm-api/src/blue_light.rs:135` | `schedule_active` is used only within `flamewm-api`; existing boundary/wraparound unit tests cover it at lines 309-331. | Narrowed `pub` to `pub(crate)`; UNBUILT. | No behavior or visual change; no build/test run per brief. |

Vendor precedent: `.vendor/kwin-master/src/placementtracker.cpp:22` keeps `dataForWindow` as a component implementation method used by the component's own implementation rather than exposing it as a public API; this trim likewise limits helper visibility to its owner.

PARTIAL: One evidenced API visibility trim is complete. Other candidates were not changed without proving crate-wide use; builds and tests were prohibited and remain unverified.
