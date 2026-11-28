# i01-split-icons-mod
STATUS: DONE

Split crates/flamewm-integrations-linux/src/icons/mod.rs (1421 lines).

Target: measured `wc -l` shrink of the named file by at least 30% via whole-responsibility moves into sibling modules (facade keeps pub API); tests move with their code. Cite a .vendor/ precedent for the facade pattern (e.g. .vendor/smithay-master/src/desktop/wayland/popup/mod.rs).

## Result

| file:line | finding | change | risk |
| --- | --- | --- | --- |
| `mod.rs:17-20` | no sibling modules declared | added `mod decode; mod resolver;` plus `pub use decode::rasterize_path;` so the facade keeps the public entry point | UNBUILT — re-export must keep `icons::rasterize_path` external |
| `mod.rs:478` (former 478-1306 removed) | both `impl IconResolver` blocks and all decode helpers lived in the 1421-line facade | moved verbatim into sibling modules; `wc -l` is now 596 (825 lines, 58.1% shrink against a >=30% target) | UNBUILT — no build permitted by brief |
| `decode.rs:1-13` | path-to-RGBA8 decode had no owner module | new sibling owns all format dispatch/scaling; `pub fn rasterize_path` is the facade entry, helpers are `pub(crate)` | UNBUILT — helper visibility is crate-wide, never external |
| `resolver.rs:1-12,398` | resolver lifecycle and lookup impls were inline | new sibling holds both inherent impls verbatim; `path_exists` widened to `pub(crate)` for sibling tests | UNBUILT — inherent methods stay on the public type, no call-site edits |
| `tests.rs:2` | tests named `decode_ppm` / `raster_has_visible_pixels` in the old facade | test-only edit: `use super::decode::{...};` follows the moved code | UNBUILT — test module is a child of `icons`, so the private sibling is reachable |

Precedent: `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs:1-5` uses `mod grab; mod manager; pub use grab::*; pub use manager::*;` — the same private-sibling / public-facade shape. Visuals stay pixel-identical: this is a pure code move with no raster or layout change.

PASS — split complete: `mod.rs` shrank from 1421 to 596 lines (58.1%, target >=30%); whole decode and resolver responsibilities moved into sibling modules, the facade's public API is preserved, and tests follow their code. Every edit is UNBUILT because the brief forbids `cargo`/builds; verification was static (`wc -l`, `rg`) only.
