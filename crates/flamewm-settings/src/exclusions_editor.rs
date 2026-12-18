//! Game-mode exclusions editor: typed, comma-separated desktop-entry ids saved to
//! `performance.gameModeExclusions`. Kept apart from `app_impl_3` so the page projection stays
//! within its size budget.

use super::*;

/// Bounds of `GameModeExclusions` (flamewm-platform `settings/slots.rs`): at most 64 ids,
/// each at most 128 bytes. The platform slot re-checks both on every write.
const EXCLUSIONS_MAX_IDS: usize = 64;
const EXCLUSION_ID_MAX_BYTES: usize = 128;
/// Longest buffer the keyboard can type: every id at its byte cap, joined by single commas.
const EXCLUSIONS_MAX_CHARS: usize = EXCLUSIONS_MAX_IDS * (EXCLUSION_ID_MAX_BYTES + 1) - 1;

/// Typed exclusions text not yet saved, with the inline message for the last rejected Enter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExclusionsDraft {
    pub(crate) buffer: String,
    pub(crate) error: Option<String>,
}

impl<T: ControlTransport> SettingsApplication<T> {
    /// Edits the exclusions draft from typed text: printable characters (commas included)
    /// append, Backspace deletes, Escape discards the draft, Enter saves. A rejected list stays
    /// in the field with its inline message and writes nothing.
    pub(crate) fn exclusions_text(&mut self, text: &str) {
        // Enter submits only as its own key event. A line break inside pasted text is wrapped text:
        // submitting there would save the truncated head and silently drop the rest.
        let whole_key = text.chars().nth(1).is_none();
        for ch in text.chars() {
            match ch {
                '\u{1b}' => {
                    self.exclusions_draft = None;
                    return;
                }
                '\n' | '\r' if whole_key => {
                    self.apply_exclusions_draft();
                    if self.exclusions_draft.is_none() {
                        return;
                    }
                }
                '\u{8}' => {
                    if let Some(draft) = self.exclusions_draft.as_mut() {
                        draft.buffer.pop();
                        draft.error = None;
                    }
                }
                ch if !ch.is_control() => {
                    if let Some(draft) = self.exclusions_draft.as_mut()
                        && draft.buffer.chars().count() < EXCLUSIONS_MAX_CHARS
                    {
                        draft.buffer.push(ch);
                        draft.error = None;
                    }
                }
                _ => {}
            }
        }
    }

    /// Saves the draft: split on commas, trim each id, drop empty entries, then write the list.
    /// An empty list clears the setting. On success the draft closes; on a rejected write the
    /// platform message stays inline and the draft remains open.
    pub(crate) fn apply_exclusions_draft(&mut self) {
        let Some(draft) = self.exclusions_draft.as_ref() else {
            return;
        };
        let value = draft
            .buffer
            .split(',')
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .collect::<Vec<_>>()
            .join(",");
        match self.apply_text("gameModeExclusions", value) {
            Ok(()) => self.exclusions_draft = None,
            Err(error) => {
                if let Some(draft) = self.exclusions_draft.as_mut() {
                    draft.error = Some(error);
                }
            }
        }
    }

    /// Projects the exclusions field: the draft with a caret while editing, else the saved list,
    /// plus the inline message (a zero-width space keeps the row height when there is none).
    pub(crate) fn sync_exclusions(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let (text, error) = if let Some(draft) = &self.exclusions_draft {
            (format!("{}|", draft.buffer), draft.error.clone())
        } else {
            (
                self.text_setting("gameModeExclusions").unwrap_or_default(),
                None,
            )
        };
        document.text("game-mode-exclusions", text)?;
        optional_text(
            document,
            "game-mode-exclusions-error",
            error.unwrap_or_else(|| "\u{200b}".to_owned()),
        );
        Ok(())
    }
}
