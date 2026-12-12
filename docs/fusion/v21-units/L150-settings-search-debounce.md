V21-OPEN
# L150-settings-search-debounce

## Ownership
May edit crates/flamewm-settings/src/search_field.rs and app_impl_*.rs after re-reading (others edit these). Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Settings search typing: one projection per input burst, cache lowercase haystacks per field.

## Evidence
