use super::*;
use crate::async_projection::tests::*;

use crate::projection::{start_application_name_for_slot, start_scroll_max, start_scroll_step};

fn numbered_apps(count: usize, category: &str) -> StartModel {
    StartModel::new(
        (1..=count)
            .map(|n| {
                start_test_app(
                    &format!("org.example.app{n:02}"),
                    &format!("App{n:02}"),
                    category,
                )
            })
            .collect(),
    )
}

#[test]
fn scroll_offset_clamps_to_row_range() {
    assert_eq!(start_scroll_max(0), 0);
    assert_eq!(start_scroll_max(8), 0);
    assert_eq!(start_scroll_max(11), 3);
    assert_eq!(start_scroll_step(0, -3, 3), 0, "wheel up at top stays at 0");
    assert_eq!(start_scroll_step(1, 3, 3), 3, "wheel down clamps to max");
    assert_eq!(
        start_scroll_step(3, 3, 3),
        3,
        "wheel down at bottom stays at max"
    );
    assert_eq!(
        start_scroll_step(5, 0, 2),
        2,
        "stale offset after list shrinks"
    );
}

#[test]
fn projected_rows_and_slot_mapping_follow_the_offset() {
    let _guard = icon_test_lock().lock();
    let model = numbered_apps(12, "Utility");
    let doc = {
        let mut doc = FakeDoc::default();
        project_start_unified(
            &mut doc,
            &model,
            StartCategory::Utilities,
            "",
            &SessionCapabilities::default(),
            false,
            false,
            None,
            3,
        )
        .expect("projects");
        doc
    };
    for slot in 0..START_APP_SLOT_COUNT {
        let label = format!("start-app-slot-{}-label", slot + 1);
        let expected =
            start_application_name_for_slot(&model, StartCategory::Utilities, "", slot + 3);
        assert_eq!(
            doc.texts.get(&label).cloned(),
            expected,
            "slot {slot} at offset 3"
        );
    }
    assert_eq!(
        start_application_name_for_slot(&model, StartCategory::Utilities, "", 3).as_deref(),
        Some("App04")
    );
}

#[test]
fn oversized_offset_is_clamped_when_projected() {
    let _guard = icon_test_lock().lock();
    let model = numbered_apps(12, "Utility");
    let mut doc = FakeDoc::default();
    project_start_unified(
        &mut doc,
        &model,
        StartCategory::Utilities,
        "",
        &SessionCapabilities::default(),
        false,
        false,
        None,
        99,
    )
    .expect("projects");
    assert_eq!(
        doc.texts.get("start-app-slot-1-label").map(String::as_str),
        Some("App05"),
        "offset 99 clamps to 12 - 8 = 4 rows"
    );
    assert_eq!(
        doc.texts.get("start-app-slot-8-label").map(String::as_str),
        Some("App12")
    );
}

#[test]
fn favorites_offset_maps_to_the_favorite_row() {
    let _guard = icon_test_lock().lock();
    let mut model = numbered_apps(12, "Utility");
    model.set_favorites((1..=10).map(|n| format!("org.example.app{n:02}")).collect());
    let mut doc = FakeDoc::default();
    project_start_unified(
        &mut doc,
        &model,
        StartCategory::Favorites,
        "",
        &SessionCapabilities::default(),
        false,
        false,
        None,
        2,
    )
    .expect("projects");
    let projected = doc.texts.get("start-app-slot-1-label").cloned();
    assert_eq!(
        start_application_name_for_slot(&model, StartCategory::Favorites, "", 2),
        projected
    );
    let app =
        crate::projection::start_application_for_slot(&model, StartCategory::Favorites, "", 2)
            .expect("third favorite");
    assert!(model.favorites().iter().any(|id| id == app.as_str()));
    assert_ne!(
        projected.as_deref(),
        Some("App01"),
        "offset skips the first favorite"
    );
}

#[test]
fn favorite_rows_have_no_star_slot_and_keep_their_launch_action() {
    const FLYOUT_HTML: &str = include_str!("../../../../../ui/shell/start-flyout.html");
    let _guard = icon_test_lock().lock();
    let mut model = StartModel::new(vec![
        start_test_app("org.example.calc", "Calculator", "Utility"),
        start_test_app("org.example.chess", "Chess", "Game"),
    ]);
    model.set_favorites(vec!["org.example.chess".into()]);
    let doc = project_start_doc(&model, StartCategory::All, "c");
    assert_eq!(doc.visible.get("start-app-slot-1"), Some(&true));
    assert_eq!(doc.visible.get("start-app-slot-2"), Some(&true));
    assert!(!doc.visible.contains_key("start-fav-slot-1"));
    assert!(!FLYOUT_HTML.contains("start-fav-"));
    assert!(FLYOUT_HTML.contains("data-action=\"start.app.1\""));
}

#[test]
fn favorites_category_is_listed_only_while_it_has_favorites() {
    let _guard = icon_test_lock().lock();
    let mut model = StartModel::new(vec![start_test_app(
        "org.example.calc",
        "Calculator",
        "Utility",
    )]);
    let doc = project_start_doc(&model, StartCategory::All, "");
    assert_eq!(doc.visible.get("start-category-favorites"), Some(&false));
    model.set_favorites(vec!["org.example.calc".into()]);
    let doc = project_start_doc(&model, StartCategory::All, "");
    assert_eq!(doc.visible.get("start-category-favorites"), Some(&true));
}
