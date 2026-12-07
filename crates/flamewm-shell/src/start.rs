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

#[must_use]
pub fn state(applications: Vec<DesktopApplication>) -> StartState {
    StartModel::new(applications)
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
