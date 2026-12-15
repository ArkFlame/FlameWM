# L162 shared hub request

`crates/flamewm-explorer/src/main.rs`: carry the breadcrumb hover action's current document
through the controller callback and apply a paint-only hover update to the old and new breadcrumb
segments. Keep segment content/layout unchanged; clear hover on leave and re-hit-test after geometry
changes. This is required because the callback owns the renderer document while `ExplorerApp::event`
does not receive it.
