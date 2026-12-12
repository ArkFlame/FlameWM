V21-OPEN
# L91-start-hover-ghost-audit

## Ownership
Sole writer: crates/flamewm-shell/src/app/start_view.rs and ui/shell/flamewm.css start-menu rules. Re-read before each edit; land code; never stop for permission.

## Mission
Start menu hover: read FLAMEWM_V0.0.21_UI_REFERENCE.html start section, then audit that categories and apps each have exactly one semantic hover fill, no outline/ghost trail: clear previous hover bounds on enter, leave, query change, category change and scroll; keyboard focus ring separate from hover. Fix every path where hover state survives a row rebind (rg hover in start_view.rs and css :hover rules inside .start-*).

## Evidence
