//! Default Applications page: one row per MIME group with an explicit handler selector.
//!
//! A group's handlers are the visible desktop entries that declare its first MIME type. The
//! explicit selector ([`selector_with`]) lists every installed, eligible handler for each MIME
//! type in the group, reports the effective handler honestly, and confirms a choice for exactly
//! one MIME type ([`confirm_mime_with`]) or for the MIME types a chosen handler supports
//! ([`confirm_group_with`]) through the shared `mimeapps.list` facade. Unrelated defaults are
//! never rewritten and selecting a default never launches a file.
//!
//! [`cycle`] is the legacy opaque action still used by the current callers; it is kept until the
//! page is wired to the explicit selector.
use flamewm_settings_core::xdg_applications::ApplicationSettings;

/// One Default Applications row: its label and the MIME types it governs, primary first.
pub struct Group {
    pub label: &'static str,
    pub mimes: &'static [&'static str],
    /// Shown in place of a handler while no installed application opens the group's primary type.
    pub none_installed: &'static str,
}

/// Rows on the page; `ui/settings.html` declares one slot per group. The file manager is not a
/// row: the Desktop page's "Default file manager" control is its single source of truth.
pub const GROUPS: [Group; 7] = [
    Group {
        label: "Browser",
        mimes: &[
            "x-scheme-handler/http",
            "x-scheme-handler/https",
            "text/html",
        ],
        none_installed: "No browser installed",
    },
    Group {
        label: "Mail",
        mimes: &["x-scheme-handler/mailto"],
        none_installed: "No mail app installed",
    },
    Group {
        label: "Terminal",
        mimes: &[
            "x-scheme-handler/terminal",
            "application/x-terminal-emulator",
        ],
        none_installed: "No terminal installed",
    },
    Group {
        label: "Image viewer",
        mimes: &[
            "image/png",
            "image/jpeg",
            "image/webp",
            "image/gif",
            "image/svg+xml",
            "image/x-portable-pixmap",
        ],
        none_installed: "No image viewer installed",
    },
    Group {
        label: "Video",
        mimes: &["video/mp4", "video/x-matroska", "video/webm"],
        none_installed: "No video player installed",
    },
    Group {
        label: "Audio",
        mimes: &["audio/mpeg", "audio/flac", "audio/ogg"],
        none_installed: "No audio player installed",
    },
    Group {
        label: "Text editor",
        mimes: &["text/plain"],
        none_installed: "No text editor installed",
    },
];

/// One installed, eligible application offered for a MIME type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandlerChoice {
    pub id: String,
    pub name: String,
}

/// How a MIME type's effective default resolves, with failures kept visible to the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectiveHandler {
    Handler { id: String, name: String },
    NotSet,
    Unavailable(String),
}

/// One MIME type row of a group's explicit selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MimeSelector {
    pub mime: &'static str,
    pub current: EffectiveHandler,
    pub choices: Vec<HandlerChoice>,
}

/// Explicit selector for one Default Applications group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupSelector {
    pub label: &'static str,
    pub none_installed: &'static str,
    pub mimes: Vec<MimeSelector>,
}

/// What a group-level choice changes, stated before and after confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupScope {
    pub handler_id: String,
    pub handler_name: String,
    /// Group MIME types this handler opens and that are written.
    pub changes: Vec<&'static str>,
    /// Group MIME types this handler does not open; left untouched.
    pub unsupported: Vec<&'static str>,
}

/// Build the explicit selector for `slot` from the current environment.
///
/// Each MIME type reads its installed handlers and effective default independently, so a read
/// failure is shown on that row as [`EffectiveHandler::Unavailable`] instead of hiding the group.
pub fn selector_with(settings: &ApplicationSettings, slot: usize) -> Result<GroupSelector, String> {
    let group = GROUPS.get(slot).ok_or("unknown defaults row")?;
    let mut mimes = Vec::with_capacity(group.mimes.len());
    for &mime in group.mimes {
        let choices: Vec<HandlerChoice> = match settings.installed_handlers(mime) {
            Ok(handlers) => handlers
                .into_iter()
                .map(|handler| HandlerChoice {
                    id: handler.id,
                    name: handler.name,
                })
                .collect(),
            Err(error) => {
                mimes.push(MimeSelector {
                    mime,
                    current: EffectiveHandler::Unavailable(error.to_string()),
                    choices: Vec::new(),
                });
                continue;
            }
        };
        let current = match settings.default_application(mime) {
            Ok(None) => EffectiveHandler::NotSet,
            Ok(Some(id)) => {
                let name = choices
                    .iter()
                    .find(|choice| choice.id == id)
                    .map_or_else(|| id.clone(), |choice| choice.name.clone());
                EffectiveHandler::Handler { id, name }
            }
            Err(error) => EffectiveHandler::Unavailable(error.to_string()),
        };
        mimes.push(MimeSelector {
            mime,
            current,
            choices,
        });
    }
    Ok(GroupSelector {
        label: group.label,
        none_installed: group.none_installed,
        mimes,
    })
}

/// Selector for every group, read fresh so external `mimeapps.list` edits are reflected.
pub fn selectors_with(settings: &ApplicationSettings) -> Vec<Result<GroupSelector, String>> {
    (0..GROUPS.len())
        .map(|slot| selector_with(settings, slot))
        .collect()
}

/// Set the default handler for exactly one MIME type in `slot` and return its new state.
///
/// The MIME type must belong to the group and the handler must be installed for it. No file is
/// opened; only the shared `mimeapps.list` facade is written.
pub fn confirm_mime_with(
    settings: &ApplicationSettings,
    slot: usize,
    mime: &str,
    handler_id: &str,
) -> Result<EffectiveHandler, String> {
    let group = GROUPS.get(slot).ok_or("unknown defaults row")?;
    if !group.mimes.contains(&mime) {
        return Err(format!("{mime} is not part of {}", group.label));
    }
    let handler = settings
        .installed_handlers(mime)
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|handler| handler.id == handler_id)
        .ok_or_else(|| format!("{handler_id} is not an installed handler for {mime}"))?;
    settings
        .set_default_application(mime, &handler.id)
        .map_err(|error| error.to_string())?;
    Ok(EffectiveHandler::Handler {
        id: handler.id,
        name: handler.name,
    })
}

fn scope_with(
    settings: &ApplicationSettings,
    slot: usize,
    handler_id: &str,
) -> Result<GroupScope, String> {
    let group = GROUPS.get(slot).ok_or("unknown defaults row")?;
    let mut handler_name = None;
    let mut changes = Vec::new();
    let mut unsupported = Vec::new();
    for &mime in group.mimes {
        let handlers = settings
            .installed_handlers(mime)
            .map_err(|error| error.to_string())?;
        match handlers
            .into_iter()
            .find(|handler| handler.id == handler_id)
        {
            Some(handler) => {
                handler_name.get_or_insert(handler.name);
                changes.push(mime);
            }
            None => unsupported.push(mime),
        }
    }
    let handler_name = handler_name
        .ok_or_else(|| format!("{handler_id} does not open any {} MIME type", group.label))?;
    Ok(GroupScope {
        handler_id: handler_id.to_owned(),
        handler_name,
        changes,
        unsupported,
    })
}

/// Preview a group-level choice: which MIME types it writes and which it leaves alone.
pub fn group_scope_with(
    settings: &ApplicationSettings,
    slot: usize,
    handler_id: &str,
) -> Result<GroupScope, String> {
    scope_with(settings, slot, handler_id)
}

/// Apply a group-level choice to only the MIME types the handler opens.
///
/// Mixed existing defaults are narrowed per MIME type: types the handler does not declare keep
/// their current association. A later write failure reports what was already applied.
pub fn confirm_group_with(
    settings: &ApplicationSettings,
    slot: usize,
    handler_id: &str,
) -> Result<GroupScope, String> {
    let scope = scope_with(settings, slot, handler_id)?;
    let mut applied = Vec::new();
    for &mime in &scope.changes {
        match settings.set_default_application(mime, &scope.handler_id) {
            Ok(()) => applied.push(mime),
            Err(error) => {
                return Err(format!(
                    "applied {applied:?} but failed to set {mime}: {error}"
                ));
            }
        }
    }
    Ok(scope)
}

/// The handler's display name when it is installed, otherwise the raw desktop ID.
#[cfg(test)]
fn label_for(
    handlers: &[flamewm_settings_core::xdg_applications::InstalledHandler],
    id: Option<&str>,
) -> String {
    match id {
        None => "Not set".to_owned(),
        Some(id) => handlers
            .iter()
            .find(|handler| handler.id == id)
            .map_or_else(|| id.to_owned(), |handler| handler.name.clone()),
    }
}

#[cfg(test)]
fn current_label_with(settings: &ApplicationSettings, slot: usize) -> Result<String, String> {
    let group = GROUPS.get(slot).ok_or("unknown defaults row")?;
    let primary = group.mimes[0];
    let handlers = settings
        .installed_handlers(primary)
        .map_err(|e| e.to_string())?;
    let current = settings
        .default_application(primary)
        .map_err(|e| e.to_string())?;
    Ok(label_for(&handlers, current.as_deref()))
}

/// Advance `slot` to the next installed handler and persist it. Returns the new handler name.
pub fn cycle(slot: usize) -> Result<String, String> {
    let settings = ApplicationSettings::from_environment().map_err(|e| e.to_string())?;
    cycle_with(&settings, slot)
}

fn cycle_with(settings: &ApplicationSettings, slot: usize) -> Result<String, String> {
    let group = GROUPS.get(slot).ok_or("unknown defaults row")?;
    let primary = group.mimes[0];
    let handlers = settings
        .installed_handlers(primary)
        .map_err(|e| e.to_string())?;
    if handlers.is_empty() {
        return Err(format!("No installed application opens {}", group.label));
    }
    let current = settings
        .default_application(primary)
        .map_err(|e| e.to_string())?;
    let next_index = handlers
        .iter()
        .position(|handler| Some(handler.id.as_str()) == current.as_deref())
        .map_or(0, |index| (index + 1) % handlers.len());
    let next = &handlers[next_index];
    for mime in group
        .mimes
        .iter()
        .filter(|mime| next.mimes.iter().any(|declared| declared == *mime))
    {
        settings
            .set_default_application(mime, &next.id)
            .map_err(|e| e.to_string())?;
    }
    Ok(next.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture(tag: &str) -> (PathBuf, ApplicationSettings) {
        let root = std::env::temp_dir().join(format!(
            "flamewm-defaults-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let config = root.join("config");
        let data = root.join("data");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::create_dir_all(data.join("applications")).unwrap();
        let settings = ApplicationSettings {
            config_dirs: vec![config],
            data_dirs: vec![data],
            desktops: vec![],
        };
        (root, settings)
    }

    fn desktop(settings: &ApplicationSettings, id: &str, body: &str) {
        std::fs::write(settings.data_dirs[0].join("applications").join(id), body).unwrap();
    }

    #[test]
    fn cycle_walks_installed_handlers_and_writes_only_declared_mimes() {
        let (root, settings) = fixture("cycle");
        std::fs::write(
            settings.config_dirs[0].join("mimeapps.list"),
            "[Default Applications]\ntext/plain=editor.desktop;\nimage/png=old.desktop;\n",
        )
        .unwrap();
        desktop(
            &settings,
            "viewer-a.desktop",
            "[Desktop Entry]\nType=Application\nName=Viewer A\nExec=/bin/true\nMimeType=image/png;image/jpeg;\n",
        );
        desktop(
            &settings,
            "viewer-b.desktop",
            "[Desktop Entry]\nType=Application\nName=Viewer B\nExec=/bin/true\nMimeType=image/png;\n",
        );
        desktop(
            &settings,
            "hidden.desktop",
            "[Desktop Entry]\nType=Application\nName=Hidden\nExec=/bin/true\nMimeType=image/png;\nHidden=true\n",
        );
        let image_slot = GROUPS
            .iter()
            .position(|g| g.label == "Image viewer")
            .unwrap();

        // No current default: the first handler is chosen; hidden entries never appear.
        assert_eq!(cycle_with(&settings, image_slot).unwrap(), "Viewer A");
        assert_eq!(
            current_label_with(&settings, image_slot).unwrap(),
            "Viewer A"
        );
        // Viewer A declares png and jpeg; the group's webp and gif lines stay untouched.
        let list = std::fs::read_to_string(settings.config_dirs[0].join("mimeapps.list")).unwrap();
        assert!(list.contains("image/jpeg=viewer-a.desktop;"));
        assert!(list.contains("text/plain=editor.desktop;"));
        assert!(!list.contains("image/webp="));

        assert_eq!(cycle_with(&settings, image_slot).unwrap(), "Viewer B");
        assert_eq!(cycle_with(&settings, image_slot).unwrap(), "Viewer A");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn empty_handler_list_is_a_visible_error_and_writes_nothing() {
        let (root, settings) = fixture("empty");
        let mail = GROUPS.iter().position(|g| g.label == "Mail").unwrap();
        let error = cycle_with(&settings, mail).unwrap_err();
        assert_eq!(error, "No installed application opens Mail");
        assert!(!settings.config_dirs[0].join("mimeapps.list").exists());
        assert_eq!(current_label_with(&settings, mail).unwrap(), "Not set");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unknown_slot_is_rejected() {
        let (root, settings) = fixture("slot");
        assert!(cycle_with(&settings, GROUPS.len()).is_err());
        assert!(current_label_with(&settings, GROUPS.len()).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn image_viewer_group_lists_every_mime_the_viewer_declares() {
        let desktop = include_str!("../../../packaging/flamewm-imageviewer.desktop");
        let declared: Vec<&str> = desktop
            .lines()
            .find_map(|line| line.strip_prefix("MimeType="))
            .expect("the viewer desktop entry declares MimeType")
            .split(';')
            .filter(|mime| !mime.is_empty())
            .collect();
        let group = GROUPS
            .iter()
            .find(|g| g.label == "Image viewer")
            .expect("Image viewer group");
        for mime in &declared {
            assert!(
                group.mimes.contains(mime),
                "{mime} is declared by flamewm-imageviewer.desktop but missing from the Image viewer group"
            );
        }
        assert!(group.mimes.contains(&"image/svg+xml"));
        assert!(group.mimes.contains(&"image/x-portable-pixmap"));
    }

    #[test]
    fn text_editor_group_without_an_installed_editor_has_no_choices() {
        let (root, settings) = fixture("editor-none");
        let slot = GROUPS
            .iter()
            .position(|g| g.label == "Text editor")
            .unwrap();
        // The packaged default names an editor that is not installed. The facade still reports it
        // as the configured fallback, so the page hides it behind the group notice (defaults_text).
        std::fs::write(
            settings.config_dirs[0].join("mimeapps.list"),
            "[Default Applications]\ntext/plain=org.gnome.TextEditor.desktop;\n",
        )
        .unwrap();
        let selector = selector_with(&settings, slot).unwrap();
        assert_eq!(selector.none_installed, "No text editor installed");
        assert!(selector.mimes[0].choices.is_empty());
        assert_eq!(
            selector.mimes[0].current,
            EffectiveHandler::Handler {
                id: "org.gnome.TextEditor.desktop".to_owned(),
                name: "org.gnome.TextEditor.desktop".to_owned(),
            }
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn text_editor_group_resolves_to_the_installed_packaged_default() {
        let (root, settings) = fixture("editor-one");
        let slot = GROUPS
            .iter()
            .position(|g| g.label == "Text editor")
            .unwrap();
        std::fs::write(
            settings.config_dirs[0].join("mimeapps.list"),
            "[Default Applications]\ntext/plain=org.gnome.TextEditor.desktop;\n",
        )
        .unwrap();
        desktop(
            &settings,
            "org.gnome.TextEditor.desktop",
            "[Desktop Entry]\nType=Application\nName=Text Editor\nExec=/bin/true\nMimeType=text/plain;\n",
        );
        let selector = selector_with(&settings, slot).unwrap();
        assert_eq!(
            selector.mimes[0].current,
            EffectiveHandler::Handler {
                id: "org.gnome.TextEditor.desktop".to_owned(),
                name: "Text Editor".to_owned(),
            }
        );
        assert_eq!(selector.mimes[0].choices.len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
