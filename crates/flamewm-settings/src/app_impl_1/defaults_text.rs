use super::*;
use crate::default_apps_page::{EffectiveHandler, MimeSelector};

/// Opens the XDG application facade for one Default Applications action.
pub(super) fn application_settings()
-> Result<flamewm_settings_core::xdg_applications::ApplicationSettings, String> {
    flamewm_settings_core::xdg_applications::ApplicationSettings::from_environment()
        .map_err(|error| error.to_string())
}

/// Desktop ID of a group's primary MIME handler, or why a group action cannot run.
pub(super) fn primary_handler_id(
    selector: &crate::default_apps_page::GroupSelector,
) -> Result<String, String> {
    match selector.mimes.first().map(|mime| &mime.current) {
        Some(EffectiveHandler::Handler { id, .. }) => Ok(id.clone()),
        Some(EffectiveHandler::NotSet) | None => {
            Err("Choose a handler for this MIME type first".to_owned())
        }
        Some(EffectiveHandler::Unavailable(error)) => Err(error.clone()),
    }
}

/// Desktop ID of one MIME type's effective handler, or `None` when it is unset or unavailable.
pub(super) fn effective_handler_id(current: &EffectiveHandler) -> Option<&str> {
    match current {
        EffectiveHandler::Handler { id, .. } => Some(id.as_str()),
        EffectiveHandler::NotSet | EffectiveHandler::Unavailable(_) => None,
    }
}

/// Human text for one MIME type's effective handler, keeping read failures visible.
pub(super) fn effective_handler_text(current: &EffectiveHandler) -> String {
    match current {
        EffectiveHandler::Handler { name, .. } => name.clone(),
        EffectiveHandler::NotSet => "Not set".to_owned(),
        EffectiveHandler::Unavailable(error) => format!("Unavailable: {error}"),
    }
}

/// Text for one MIME row. With no installed handler for the type the group's notice replaces
/// the value, so a default that names an absent application is never shown as a handler. A read
/// failure stays visible as `Unavailable`.
pub(super) fn mime_value_text(mime: &MimeSelector, none_installed: &str) -> String {
    match &mime.current {
        EffectiveHandler::Unavailable(_) => effective_handler_text(&mime.current),
        _ if mime.choices.is_empty() => none_installed.to_owned(),
        current => effective_handler_text(current),
    }
}

/// Comma-separated MIME list, or `none` when the scope changes nothing.
pub(super) fn mime_list(mimes: &[&'static str]) -> String {
    if mimes.is_empty() {
        "none".to_owned()
    } else {
        mimes.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::default_apps_page::{EffectiveHandler, MimeSelector};

    #[test]
    fn row_without_an_installed_handler_shows_the_group_notice() {
        let row = MimeSelector {
            mime: "text/plain",
            current: EffectiveHandler::NotSet,
            choices: Vec::new(),
        };
        assert_eq!(
            mime_value_text(&row, "No text editor installed"),
            "No text editor installed"
        );
    }

    #[test]
    fn dangling_default_without_an_installed_handler_shows_the_group_notice() {
        let row = MimeSelector {
            mime: "text/plain",
            current: EffectiveHandler::Handler {
                id: "org.gnome.TextEditor.desktop".to_owned(),
                name: "org.gnome.TextEditor.desktop".to_owned(),
            },
            choices: Vec::new(),
        };
        assert_eq!(
            mime_value_text(&row, "No text editor installed"),
            "No text editor installed"
        );
    }

    #[test]
    fn read_failure_stays_visible_over_the_group_notice() {
        let row = MimeSelector {
            mime: "text/plain",
            current: EffectiveHandler::Unavailable("bad mimeapps.list".to_owned()),
            choices: Vec::new(),
        };
        assert_eq!(
            mime_value_text(&row, "No text editor installed"),
            "Unavailable: bad mimeapps.list"
        );
    }
}
