use super::*;
use flamewm_api::session::SessionCapabilities;
use flamewm_api::DesktopAppId;

fn application(categories: &[&str]) -> DesktopApplication {
    DesktopApplication {
        id: DesktopAppId::new("org.example.app"),
        name: "App".to_owned(),
        generic_name: String::new(),
        comment: String::new(),
        startup_wm_class: String::new(),
        argv: Vec::new(),
        keywords: Vec::new(),
        icon_name: String::new(),
        categories: categories.iter().map(|value| (*value).to_owned()).collect(),
    }
}

/// Literal oracle: the presentation bucket each application set must land in.
/// Unmatched or empty category sets fall to Utilities.
const ORACLE: &[(&[&str], StartCategory)] = &[
    (&["Accessories"], StartCategory::Utilities),
    (&["utility"], StartCategory::Utilities),
    (&["Education"], StartCategory::Utilities),
    (&["Game"], StartCategory::Games),
    (&["GAMES"], StartCategory::Games),
    (&["Graphics"], StartCategory::Graphics),
    (&["Network"], StartCategory::Internet),
    (&["Internet"], StartCategory::Internet),
    (&["AudioVideo"], StartCategory::Multimedia),
    (&["Audio"], StartCategory::Multimedia),
    (&["Video"], StartCategory::Multimedia),
    (&["Multimedia"], StartCategory::Multimedia),
    (&["Development"], StartCategory::Development),
    (&["Office"], StartCategory::Utilities),
    (&["Science"], StartCategory::Utilities),
    (&["Settings"], StartCategory::System),
    (&["System"], StartCategory::System),
    (&["Unknown"], StartCategory::Utilities),
    (&[""], StartCategory::Utilities),
    (&[], StartCategory::Utilities),
    (&["Unknown", "Games"], StartCategory::Games),
    (&["Office", "Games"], StartCategory::Utilities),
    (&["Unknown", "Development"], StartCategory::Development),
    (&["TextEditor"], StartCategory::Utilities),
    (&["FileManager"], StartCategory::Utilities),
    (&["WebBrowser"], StartCategory::Internet),
    (&["AudioVideoEditing"], StartCategory::Multimedia),
    (&["StrategyGame"], StartCategory::Games),
    (&["RevisionControl"], StartCategory::Development),
    (&["2DGraphics"], StartCategory::Graphics),
    (&["PackageManager"], StartCategory::System),
    (&["TerminalEmulator"], StartCategory::System),
    (&["Multimedia-Tools"], StartCategory::Multimedia),
    (&["System-Tools"], StartCategory::System),
    (&["KDE-Services"], StartCategory::System),
    (&["Android-Tools"], StartCategory::System),
    (&["Dropbox-Tools"], StartCategory::Internet),
    (&["SSH-Tools"], StartCategory::Internet),
    (&["Unknown-Tools"], StartCategory::Utilities),
    (&["KDE-Services", "Development"], StartCategory::Development),
];

#[test]
fn application_matches_category_is_the_oracle_table_for_every_selectable_category() {
    let rows = [
        (StartCategory::Development, StartCategory::Development),
        (StartCategory::Games, StartCategory::Games),
        (StartCategory::Graphics, StartCategory::Graphics),
        (StartCategory::Internet, StartCategory::Internet),
        (StartCategory::Multimedia, StartCategory::Multimedia),
        (StartCategory::System, StartCategory::System),
        (StartCategory::Utilities, StartCategory::Utilities),
    ];
    for (categories, bucket) in ORACLE {
        let app = application(categories);
        for (selected, expected_bucket) in rows {
            assert_eq!(
                application_matches_category(&app, selected),
                expected_bucket == *bucket,
                "categories {categories:?} vs {selected:?}"
            );
        }
        assert!(application_matches_category(&app, StartCategory::All));
        assert!(!application_matches_category(&app, StartCategory::Power));
    }
}

fn named(id: &str, name: &str) -> DesktopApplication {
    let mut app = application(&["Utility"]);
    app.id = DesktopAppId::new(id);
    app.name = name.to_owned();
    app
}

fn catalog(entries: &[(&str, &str, &[&str])]) -> StartModel {
    StartModel::new(
        entries
            .iter()
            .map(|(id, name, categories)| {
                let mut app = application(categories);
                app.id = DesktopAppId::new(*id);
                app.name = (*name).to_owned();
                app
            })
            .collect(),
    )
}

#[test]
fn rail_lists_only_categories_with_matching_applications() {
    let model = catalog(&[
        ("gimp.desktop", "GIMP", &["Graphics"]),
        ("chess.desktop", "Chess", &["Game"]),
        ("calc.desktop", "Calculator", &["Utility"]),
    ]);
    let session = SessionCapabilities::default();
    assert_eq!(
        start_visible_categories(&model, &session),
        [
            StartCategory::Games,
            StartCategory::Graphics,
            StartCategory::Utilities
        ],
        "empty categories are hidden and the rest keep presentation order"
    );
    assert!(!start_category_visible(
        StartCategory::Development,
        &model,
        &session
    ));
    assert!(start_category_visible(
        StartCategory::Games,
        &model,
        &session
    ));
}

#[test]
fn rail_order_is_stable_regardless_of_catalog_order() {
    let first = catalog(&[
        ("a.desktop", "A", &["Graphics"]),
        ("b.desktop", "B", &["Game"]),
    ]);
    let second = catalog(&[
        ("b.desktop", "B", &["Game"]),
        ("a.desktop", "A", &["Graphics"]),
    ]);
    let session = SessionCapabilities::default();
    assert_eq!(
        start_visible_categories(&first, &session),
        start_visible_categories(&second, &session)
    );
}

#[test]
fn rail_favorites_and_power_follow_stars_and_capabilities() {
    let mut model = catalog(&[("calc.desktop", "Calculator", &["Utility"])]);
    let session = SessionCapabilities::default();
    assert!(
        !start_visible_categories(&model, &session).contains(&StartCategory::Favorites),
        "Favorites is hidden without stars"
    );
    assert!(
        !start_visible_categories(&model, &session).contains(&StartCategory::Power),
        "Power is hidden without a session action"
    );
    model.set_favorites(vec!["calc.desktop".into()]);
    let session = SessionCapabilities {
        lock: true,
        ..SessionCapabilities::default()
    };
    assert_eq!(
        start_visible_categories(&model, &session),
        [
            StartCategory::Favorites,
            StartCategory::Utilities,
            StartCategory::Power
        ]
    );
}

#[test]
fn favorites_entry_is_empty_without_favorites_and_ignores_unknown_ids() {
    let mut model = StartModel::new(vec![named("calc.desktop", "Calculator")]);
    assert_eq!(
        start_visible_results(&model, StartCategory::Favorites, "").len(),
        0
    );
    model.set_favorites(vec!["ghost.desktop".to_owned()]);
    assert_eq!(
        start_visible_results(&model, StartCategory::Favorites, "").len(),
        0
    );
    model.set_favorites(vec!["ghost.desktop".to_owned(), "calc.desktop".to_owned()]);
    let names: Vec<&str> = start_visible_results(&model, StartCategory::Favorites, "")
        .iter()
        .map(|app| app.name.as_str())
        .collect();
    assert_eq!(names, ["Calculator"]);
}

#[test]
#[allow(clippy::assert_is_empty)]
fn favorites_round_trip_through_settings_snapshot() {
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};
    let ids = vec!["gimp.desktop".to_owned(), "calc.desktop".to_owned()];
    let mut snapshot = SettingsSnapshot::new(7);
    snapshot.values.insert(
        flamewm_platform::settings::START_FAVORITES_KEY.to_owned(),
        SettingValue::Text(flamewm_shell_core::start_menu::encode_favorites(&ids)),
    );
    let read = crate::settings_projection::start_favorites(Some(&snapshot));
    assert_eq!(read, ids);
    assert_eq!(crate::settings_projection::start_favorites(None).len(), 0);
    assert!(
        crate::settings_projection::start_favorites(Some(&SettingsSnapshot::new(1))).is_empty()
    );
    let mut model = StartModel::new(vec![named("calc.desktop", "Calculator")]);
    model.set_favorites(read);
    assert_eq!(model.favorites(), ["calc.desktop"]);
}
