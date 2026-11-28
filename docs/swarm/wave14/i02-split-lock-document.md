# i02-split-lock-document
STATUS: DONE

Split crates/flamewm-lock/src/document.rs (1399 lines).

Target: measured `wc -l` shrink of the named file by at least 30% via whole-responsibility moves into sibling modules (facade keeps pub API); tests move with their code. Cite a .vendor/ precedent for the facade pattern (e.g. .vendor/smithay-master/src/desktop/wayland/popup/mod.rs).

## Result
STARTED

Facade precedent: `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs:1-5` declares private `mod grab; mod manager;` then re-exports `pub use grab::*; pub use manager::*;` — the same private-module + `pub use` facade applied here.

| file:line | finding | change | risk | build |
| --- | --- | --- | --- | --- |
| crates/flamewm-lock/src/document.rs:1-14 (edit 1/3) | monolith held every responsibility and its `pub` API inline | facade: `mod pixels; mod wallpaper;` plus `pub use` re-exports of `circle_crop`, `background_image`, `background_for_output`, `shared_root_background`, `release_wallpaper_caches`, `cover_rgba`; internal `use pixels::{avatar_runtime, svg_image}` | every previously-`pub` name must still resolve at `document::*`; checked by rg only, no cargo | UNBUILT |
| crates/flamewm-lock/src/document.rs:20-31,105-341 → document/wallpaper.rs:1-443 (edit 2/3) | wallpaper decode, cover-scale, shared-root crop and bounded raster cache were inline | whole responsibility moved verbatim to sibling `document/wallpaper.rs` with its 9 tests; `cover_rgba` kept `pub` so `pixels::circle_crop` can call it | relies on `crate::background` and cross-module `cover_rgba`; no cargo | UNBUILT |
| crates/flamewm-lock/src/document.rs:38-40,667-757 → document/pixels.rs:1-164 (edit 3/3) | SVG rendering, avatar composition, circle crop and alpha blending were inline | whole responsibility moved verbatim to sibling `document/pixels.rs` with its 3 tests; `svg_image`/`avatar_runtime` are `pub(super)` for the facade | cross-module `super::wallpaper::cover_rgba` call; no cargo | UNBUILT |

Measured: `wc -l` of the named file 1399 → 845 (−554 lines, −39.6%), above the 30% target. Test inventory preserved: 26 `#[test]` before and after (14 kept in the facade, 9 moved with wallpaper code, 3 moved with pixel code). No gate loosened and visuals stay pixel-identical because production code moved verbatim; one transcription slip in `Recorder::size` parameter order was corrected inside the same facade edit before verification. Verification was static (`rg`, `wc -l`, Reads) only: `cargo` was forbidden by the brief.

PASS — the split meets the ≥30% shrink through two whole-responsibility sibling modules behind a `pub use` facade modelled on the cited smithay precedent, and all tests moved with their code. Every edit above is UNBUILT because the brief forbade cargo; compile and test confirmation is left to the orchestrator.
