use flamewm_api::applications::DesktopApplication;
use flamewm_shell_core::StartModel;

pub type StartState = StartModel;

/// Start list view event actions (`start.view.*`), routed by the event router.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartViewAction {
    Show(flamewm_shell_core::start_menu::StartView),
    Toggle,
}

#[must_use]
pub fn view_for_action(action: &str) -> Option<StartViewAction> {
    use flamewm_shell_core::start_menu::StartView;
    match action {
        "start.view.all" => Some(StartViewAction::Show(StartView::AllPrograms)),
        "start.view.categories" => Some(StartViewAction::Show(StartView::Categories)),
        "start.view.toggle" => Some(StartViewAction::Toggle),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartCategory {
    All,
    Favorites,
    Development,
    Games,
    Graphics,
    Internet,
    Multimedia,
    System,
    Utilities,
    Power,
}

pub const PRESENTATION_CATEGORIES: [(&str, StartCategory); 9] = [
    ("favorites", StartCategory::Favorites),
    ("development", StartCategory::Development),
    ("games", StartCategory::Games),
    ("graphics", StartCategory::Graphics),
    ("internet", StartCategory::Internet),
    ("multimedia", StartCategory::Multimedia),
    ("system", StartCategory::System),
    ("utilities", StartCategory::Utilities),
    ("power", StartCategory::Power),
];

#[must_use]
pub fn category_for_action(action: &str) -> Option<StartCategory> {
    let name = action.strip_prefix("start.category.")?;
    PRESENTATION_CATEGORIES
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, category)| *category)
}

/// One hover request on the category rail. Every observed hover and every cancel advances the
/// generation, so a projection prepared before the pointer moved or left cannot be presented
/// for the row the pointer finally rests on.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StartHoverGate {
    generation: u64,
    target: Option<StartCategory>,
    cancelled: bool,
}

impl StartHoverGate {
    /// Observes a hover on `category`; returns the generation of this request.
    pub fn hover(&mut self, category: StartCategory) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.target = Some(category);
        self.cancelled = false;
        self.generation
    }

    /// Cancels a pending hover (pointer left the rail or the popup closed). A later hover of
    /// the same row is a fresh request even though its category has not changed.
    pub fn cancel(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.target = None;
        self.cancelled = true;
        self.generation
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub fn target(&self) -> Option<StartCategory> {
        self.target
    }

    #[must_use]
    pub fn cancelled(&self) -> bool {
        self.cancelled
    }
}

/// Category to show after the Favorites list changed: with no favorites the Favorites entry is
/// hidden, so that view falls back to All.
#[must_use]
pub fn category_after_favorites(category: StartCategory, favorites_empty: bool) -> StartCategory {
    if category == StartCategory::Favorites && favorites_empty {
        StartCategory::All
    } else {
        category
    }
}

/// View Start opens in: `start.startInAllPrograms` wins, then the legacy
/// `showAllProgramsByDefault`, else the category rail.
#[must_use]
pub fn start_view_on_open(
    start_in_all_programs: bool,
    show_all_by_default: bool,
) -> flamewm_shell_core::start_menu::StartView {
    if start_in_all_programs || show_all_by_default {
        flamewm_shell_core::start_menu::StartView::AllPrograms
    } else {
        flamewm_shell_core::start_menu::StartView::Categories
    }
}

/// Start's application list: the catalog plus exactly one `FlameWM` Settings row. Every writer of
/// the model (startup, bootstrap, rescans) goes through this so the entry survives a refresh.
#[must_use]
pub fn with_settings_entry(mut applications: Vec<DesktopApplication>) -> Vec<DesktopApplication> {
    // One FlameWM Settings row: a real installed entry is reused (and filed under System when it
    // declares no System category); the built-in entry is added only when none is installed.
    match applications.iter().position(is_settings_application) {
        Some(index) => {
            // `StartCategory::from_categories` takes the first known category, so System must lead
            // or a Settings;System entry would file under the Settings rail row instead.
            let categories = &mut applications[index].categories;
            categories.retain(|category| category != "System");
            categories.insert(0, "System".to_owned());
        }
        None => applications.push(synthetic_settings_application()),
    }
    applications
}

#[must_use]
pub fn state(applications: Vec<DesktopApplication>) -> StartState {
    StartModel::new(with_settings_entry(applications))
}

fn is_settings_application(application: &DesktopApplication) -> bool {
    application.name == "FlameWM Settings" || application.id.as_str() == "flamewm-settings.desktop"
}

/// Built-in launch entry, identical in name, command and icon to the desktop context-menu row
/// (`flamewm_ui_core::context_menu::settings_row`).
fn synthetic_settings_application() -> DesktopApplication {
    DesktopApplication {
        id: flamewm_api::DesktopAppId::new("flamewm-settings.desktop"),
        name: "FlameWM Settings".to_owned(),
        generic_name: String::new(),
        comment: String::new(),
        startup_wm_class: String::new(),
        argv: vec!["flamewm-settings".to_owned()],
        keywords: Vec::new(),
        icon_name: "preferences-desktop".to_owned(),
        categories: vec!["System".to_owned()],
    }
}

/// Keyboard step over the rail's listed categories: `step` +1 moves down and -1 moves up, both
/// wrapping. `current` is the open category; `All` (the closed rail) is not listed, so the first
/// step down lands on the first category and the first step up on the last. `None` only when the
/// rail lists nothing.
#[must_use]
pub fn rail_step_category(
    visible: &[StartCategory],
    current: StartCategory,
    step: isize,
) -> Option<StartCategory> {
    if visible.is_empty() {
        return None;
    }
    let last = visible.len() - 1;
    let index = match visible.iter().position(|category| *category == current) {
        Some(index) => {
            let len = visible.len() as isize;
            (index as isize + step.signum()).rem_euclid(len) as usize
        }
        None if step > 0 => 0,
        None => last,
    };
    visible.get(index).copied()
}

#[cfg(test)]
mod rail_step_tests {
    use super::{rail_step_category, StartCategory};

    const RAIL: [StartCategory; 3] = [
        StartCategory::Favorites,
        StartCategory::Games,
        StartCategory::Power,
    ];

    #[test]
    fn closed_rail_enters_at_the_first_or_last_category() {
        assert_eq!(
            rail_step_category(&RAIL, StartCategory::All, 1),
            Some(StartCategory::Favorites)
        );
        assert_eq!(
            rail_step_category(&RAIL, StartCategory::All, -1),
            Some(StartCategory::Power)
        );
    }

    #[test]
    fn steps_move_one_category_and_wrap_at_both_ends() {
        assert_eq!(
            rail_step_category(&RAIL, StartCategory::Games, 1),
            Some(StartCategory::Power)
        );
        assert_eq!(
            rail_step_category(&RAIL, StartCategory::Power, 1),
            Some(StartCategory::Favorites)
        );
        assert_eq!(
            rail_step_category(&RAIL, StartCategory::Favorites, -1),
            Some(StartCategory::Power)
        );
    }

    #[test]
    fn empty_rail_and_single_category_are_handled() {
        assert_eq!(rail_step_category(&[], StartCategory::All, 1), None);
        assert_eq!(
            rail_step_category(&[StartCategory::Games], StartCategory::Games, 1),
            Some(StartCategory::Games)
        );
    }
}

#[cfg(test)]
mod category_fallback_tests {
    use super::{category_after_favorites, start_view_on_open, StartCategory};
    use flamewm_shell_core::start_menu::StartView;

    #[test]
    fn open_view_follows_the_all_programs_settings() {
        assert_eq!(start_view_on_open(false, false), StartView::Categories);
        assert_eq!(start_view_on_open(true, false), StartView::AllPrograms);
        assert_eq!(start_view_on_open(false, true), StartView::AllPrograms);
        assert_eq!(start_view_on_open(true, true), StartView::AllPrograms);
    }

    #[test]
    fn empty_favorites_view_falls_back_to_all() {
        assert_eq!(
            category_after_favorites(StartCategory::Favorites, true),
            StartCategory::All
        );
        assert_eq!(
            category_after_favorites(StartCategory::Favorites, false),
            StartCategory::Favorites
        );
        assert_eq!(
            category_after_favorites(StartCategory::Games, true),
            StartCategory::Games
        );
    }
}

#[cfg(test)]
mod settings_entry_tests {
    use super::state;
    use flamewm_api::applications::DesktopApplication;
    use flamewm_shell_core::start_menu::{StartCategory, StartModel};

    fn app(id: &str, name: &str, categories: &[&str]) -> DesktopApplication {
        DesktopApplication {
            id: flamewm_api::DesktopAppId::new(id),
            name: name.to_owned(),
            generic_name: String::new(),
            comment: String::new(),
            startup_wm_class: String::new(),
            argv: vec![id.trim_end_matches(".desktop").to_owned()],
            keywords: Vec::new(),
            icon_name: "app".to_owned(),
            categories: categories.iter().map(|c| (*c).to_owned()).collect(),
        }
    }

    fn settings_count(model: &StartModel) -> usize {
        model
            .applications()
            .iter()
            .filter(|a| a.name == "FlameWM Settings" || a.id.as_str() == "flamewm-settings.desktop")
            .count()
    }

    #[test]
    fn rescanned_catalog_keeps_one_settings_row_and_the_new_app() {
        let mut model = state(vec![app("a.desktop", "Alpha", &["Utility"])]);
        model.replace_applications(super::with_settings_entry(vec![
            app("a.desktop", "Alpha", &["Utility"]),
            app("new.desktop", "Newly Installed", &["Network"]),
        ]));
        assert_eq!(settings_count(&model), 1);
        assert!(model
            .applications()
            .iter()
            .any(|a| a.id.as_str() == "new.desktop"));
    }

    #[test]
    fn empty_catalog_gets_synthetic_settings_in_system() {
        let model = state(Vec::new());
        assert_eq!(settings_count(&model), 1);
        let entry = model
            .applications()
            .iter()
            .find(|a| a.name == "FlameWM Settings")
            .expect("synthetic entry");
        assert_eq!(entry.argv, vec!["flamewm-settings".to_owned()]);
        assert_eq!(entry.icon_name, "preferences-desktop");
        assert_eq!(
            StartCategory::from_application(entry),
            StartCategory::System
        );
        assert_eq!(model.category_view(StartCategory::System).len(), 1);
    }

    #[test]
    fn installed_entry_without_system_is_deduplicated_and_moved_to_system() {
        let model = state(vec![
            app(
                "flamewm-settings.desktop",
                "FlameWM Settings",
                &["Settings"],
            ),
            app("other.desktop", "Other", &["Utility"]),
        ]);
        assert_eq!(settings_count(&model), 1);
        let entry = model
            .applications()
            .iter()
            .find(|a| a.id.as_str() == "flamewm-settings.desktop")
            .expect("installed entry");
        assert!(entry.categories.iter().any(|c| c == "System"));
        assert_eq!(model.category_view(StartCategory::System).len(), 1);
    }

    #[test]
    fn installed_entry_already_in_system_is_kept_once_and_leads_with_system() {
        let model = state(vec![app(
            "flamewm-settings.desktop",
            "FlameWM Settings",
            &["Settings", "System"],
        )]);
        assert_eq!(settings_count(&model), 1);
        assert_eq!(
            model.applications()[0].categories,
            vec!["System", "Settings"]
        );
        assert_eq!(model.category_view(StartCategory::System).len(), 1);
    }
}

#[cfg(test)]
mod hover_gate_tests {
    use super::{StartCategory, StartHoverGate};

    #[test]
    fn hover_gate_fences_stale_requests_and_cancel() {
        let mut gate = StartHoverGate::default();
        let games = gate.hover(StartCategory::Games);
        assert_eq!(gate.target(), Some(StartCategory::Games));

        let graphics = gate.hover(StartCategory::Graphics);
        assert!(
            graphics > games,
            "a new category is a newer hover generation"
        );
        assert_eq!(gate.target(), Some(StartCategory::Graphics));

        let cancelled = gate.cancel();
        assert!(cancelled > graphics);
        assert_eq!(gate.target(), None, "cancel drops the pending row");
        assert!(gate.cancelled());

        let games_again = gate.hover(StartCategory::Games);
        assert!(games_again > cancelled);
        assert_eq!(gate.target(), Some(StartCategory::Games));
        assert!(!gate.cancelled(), "a new hover clears the cancel");
    }
}
