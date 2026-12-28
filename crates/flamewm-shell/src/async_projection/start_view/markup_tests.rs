const START_HTML: &str = include_str!("../../../../../ui/shell/start.html");
const FLYOUT_HTML: &str = include_str!("../../../../../ui/shell/start-flyout.html");

/// Every node the All Programs projection writes by name must exist in the markup, or the
/// projection fails at runtime with a missing-node error.
#[test]
fn start_markup_declares_all_programs_nodes_by_projected_name() {
    let names = [
        "start-view-toggle-label",
        "start-view-chevron-left",
        "start-view-chevron-right",
        "start-view-toggle",
        "start-categories",
        "start-search-results",
        "start-scroll-thumb",
    ];
    for name in names {
        assert!(
            START_HTML.contains(&format!("id=\"{name}\"")),
            "missing node {name}"
        );
    }
    for name in ["start-applications", "start-list", "start-flyout"] {
        assert!(
            FLYOUT_HTML.contains(&format!("id=\"{name}\"")),
            "missing flyout node {name}"
        );
    }
    // Search rows are drawn in the rail document with the same slot ids as the flyout.
    for slot in 1..=crate::async_projection::START_APP_SLOT_COUNT {
        for suffix in ["", "-label", "-icon"] {
            let id = format!("id=\"start-app-slot-{slot}{suffix}\"");
            assert!(FLYOUT_HTML.contains(&id), "missing flyout {id}");
            assert!(START_HTML.contains(&id), "missing rail search {id}");
        }
    }
    assert!(START_HTML.contains("data-action=\"start.view.toggle\""));
    assert!(START_HTML.contains("data-action=\"start.app.1\""));
}

/// The static rail markup must list categories in the same order as the computed
/// presentation table, so hiding empty rows leaves the computed order.
#[test]
fn start_markup_lists_categories_in_presentation_order() {
    let mut last = 0;
    for (name, _) in crate::start::PRESENTATION_CATEGORIES {
        let id = format!("id=\"start-category-{name}\"");
        let at = START_HTML
            .find(&id)
            .unwrap_or_else(|| panic!("missing {id}"));
        assert!(at >= last, "category {name} is out of presentation order");
        last = at;
    }
}
