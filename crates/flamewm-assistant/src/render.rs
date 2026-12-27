//! Presentation of the assistant window: the only module that writes to the UI document.
//!
//! `lib.rs` keeps the public entry points and the assistant state machine; this module is a sibling
//! implementation behind that facade, the same pattern as
//! `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs` (`mod grab; pub use grab::*;`).

use super::*;

/// Element ids of the chat slots, formatted once. A streaming reply repaints the window per
/// token, and every slot used to build four ids with `format!` on every one of those paints.
struct ChatIds {
    user: String,
    assistant: String,
    user_text: String,
    assistant_text: String,
}
static CHAT_IDS: std::sync::LazyLock<Vec<ChatIds>> = std::sync::LazyLock::new(|| {
    (0..SLOTS)
        .map(|slot| ChatIds {
            user: format!("u-{slot}"),
            assistant: format!("a-{slot}"),
            user_text: format!("ut-{slot}"),
            assistant_text: format!("at-{slot}"),
        })
        .collect()
});

/// Element ids of the model-picker slots, formatted once for the same reason.
struct ModelIds {
    head: String,
    head_text: String,
    row: String,
    text: String,
    check: String,
}
static MODEL_IDS: std::sync::LazyLock<Vec<ModelIds>> = std::sync::LazyLock::new(|| {
    (0..MODEL_ROWS)
        .map(|slot| ModelIds {
            head: format!("mhead-{slot}"),
            head_text: format!("mhead-text-{slot}"),
            row: format!("mrow-{slot}"),
            text: format!("mtext-{slot}"),
            check: format!("mcheck-{slot}"),
        })
        .collect()
});

impl Assistant {
    pub(crate) fn paint(
        &mut self,
        doc: &mut impl UiDocumentAccess,
        viewport: (f32, f32),
    ) -> Result<(), String> {
        let surface = surface_fill(&self.theme);
        doc.background("assistant", UiColor::from_rgb(surface.rgb, surface.alpha))?;
        flamewm_ui_x11::surface_style::project_surface_outline(doc, "assistant", &self.theme)?;
        let accent_rgb = accent(&self.theme);
        doc.color_variable("--accent", UiColor::from_rgb(accent_rgb, 255))?;
        // Menu selected-row style (ui/shared/menu.css): the Start category wash and outline.
        doc.color_variable(
            "--accent-select",
            UiColor::from_rgb(
                accent_rgb,
                flamewm_ui_core::context_menu::MENU_SELECT_WASH_ALPHA,
            ),
        )?;
        doc.color_variable(
            "--accent-select-edge",
            UiColor::from_rgb(
                accent_rgb,
                flamewm_ui_core::context_menu::MENU_SELECT_EDGE_ALPHA,
            ),
        )?;
        self.paint_chat(doc, viewport)
    }

    fn paint_models(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let model = model_label(&pretty_model(&self.selection.model));
        doc.text("model", format!("Model: {model}"))?;
        let open = self.model_menu;
        doc.visible("model-menu", open)?;
        // Listing the picker filters and allocates every model id, so it is skipped while the
        // picker is closed, which is the normal state on each streaming repaint.
        let rows = if open { self.menu_rows() } else { Vec::new() };
        doc.visible("model-empty", open && rows.is_empty())?;
        doc.visible("model-hint", open && self.model_query.is_empty())?;
        doc.text_ref("model-query", &self.model_query)?;
        let pages = rows.len().div_ceil(MODEL_ROWS).max(1);
        doc.text("model-page", format!("{} / {}", self.model_page + 1, pages))?;
        let ids = &*MODEL_IDS;
        for (slot, id) in ids.iter().enumerate() {
            let row = rows.get(self.model_page * MODEL_ROWS + slot);
            let header = match row {
                Some(MenuRow::Header(provider)) => Some(*provider),
                _ => None,
            };
            doc.visible(&id.head, open && header.is_some())?;
            if let Some(provider) = header {
                doc.text_ref(&id.head_text, provider.title())?;
            }
            let model_row = match row {
                Some(MenuRow::Model {
                    provider,
                    id: model_id,
                }) => Some((*provider, model_id)),
                _ => None,
            };
            doc.visible(&id.row, open && model_row.is_some())?;
            if let Some((provider, model_id)) = model_row {
                let current =
                    provider == self.selection.provider && *model_id == self.selection.model;
                doc.text(&id.text, pretty_model(model_id))?;
                doc.visible(&id.check, current)?;
            }
        }
        Ok(())
    }

    fn paint_chat(
        &mut self,
        doc: &mut impl UiDocumentAccess,
        viewport: (f32, f32),
    ) -> Result<(), String> {
        let empty = self.input.is_empty();
        let no_rows = self.history.is_empty();
        let show_list = !no_rows && !self.model_menu;
        doc.visible("list", show_list)?;
        doc.visible("empty", no_rows && !self.model_menu)?;
        let working = self.working.then_some(self.phase);
        doc.text("subtitle", chat_header::subtitle(working))?;
        doc.text("working-text", chat_header::working_text(self.phase))?;
        let ark = self.selection.provider == Provider::Ark;
        doc.visible("powered-ark", ark)?;
        doc.visible("powered-hermes", !ark)?;
        let mic = self.speech_in && empty && !self.working;
        self.paint_models(doc)?;
        doc.visible("clear-confirm", self.clear_confirm)?;
        doc.visible("clear", !self.clear_confirm)?;
        doc.visible("working", self.working)?;
        doc.visible("speaking", self.speaking)?;
        doc.visible("placeholder", empty)?;
        doc.visible("input", !empty)?;
        doc.visible("caret-empty", empty)?;
        doc.visible("caret", !empty)?;
        doc.text_ref("input-text", &self.input)?;
        doc.visible("record", self.speech_in && !self.working)?;
        doc.visible("mic", mic)?;
        doc.visible("send", !self.working && !mic)?;
        doc.visible("stop", self.working)?;
        doc.visible("tts", self.speech_out)?;
        let tts = if self.tts_on {
            UiColor::from_rgb(accent(&self.theme), 255)
        } else {
            UiColor::from_rgb(KEY_TINT, 36)
        };
        doc.background("tts", tts)?;
        // Borrowed: a streaming repaint cloned the whole notice string only to hand it back.
        doc.text_ref("notice", or_blank(&self.notice))?;
        self.paint_composer(doc, viewport)?;
        if show_list {
            if let Some((_, _, width, height)) = doc.layout_box("list", viewport) {
                self.history.resize(width, height);
            }
            let rows = self.history.rows();
            for (slot, id) in CHAT_IDS.iter().enumerate() {
                let row = rows.get(slot);
                let user = row.filter(|row| row.role == Role::User);
                let other = row.filter(|row| row.role != Role::User);
                doc.visible(&id.user, user.is_some())?;
                doc.visible(&id.assistant, other.is_some())?;
                if let Some(row) = user {
                    doc.text_ref(&id.user_text, &row.text)?;
                }
                if let Some(row) = other {
                    doc.text_ref(&id.assistant_text, &row.text)?;
                }
            }
        }
        Ok(())
    }

    /// Sizes the composer box to its wrapped text and places the text and caret on the last line.
    /// Runs last so the box width reflects every button visibility change made above.
    fn paint_composer(
        &self,
        doc: &mut impl UiDocumentAccess,
        viewport: (f32, f32),
    ) -> Result<(), String> {
        let Some((_, _, box_w, _)) = doc.layout_box("input-area", viewport) else {
            return Ok(());
        };
        let c = model::composer(&self.input, box_w);
        doc.size("input-height", 0.0, c.box_h)?;
        doc.size("input", c.text_w, c.text_h)?;
        doc.size("input-text", c.text_w, c.text_h)?;
        doc.position("input", 0.0, c.text_top)?;
        doc.position("caret", c.caret.0, c.caret.1)?;
        doc.size("caret", 2.0, c.caret_h)?;
        Ok(())
    }
}

fn or_blank(text: &str) -> &str {
    if text.is_empty() { "\u{200b}" } else { text }
}

/// Display name for a model id: `solar-pro` -> `Solar Pro`.
fn pretty_model(id: &str) -> String {
    id.split(['-', '_'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Short header label for a model id: the part after the last `/`, cut to 18 characters.
fn model_label(id: &str) -> String {
    let name = id.rsplit('/').next().unwrap_or(id);
    if name.chars().count() > 18 {
        format!("{}...", name.chars().take(15).collect::<String>())
    } else {
        name.to_owned()
    }
}

fn accent(theme: &SettingsSnapshot) -> u32 {
    match theme.values.get("accent") {
        Some(SettingValue::Rgb(rgb)) => rgb & 0x00ff_ffff,
        Some(SettingValue::Text(hex)) => u32::from_str_radix(hex.trim_start_matches('#'), 16)
            .map_or(ACCENT_RGB, |rgb| rgb & 0x00ff_ffff),
        _ => ACCENT_RGB,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_follows_the_settings_key() {
        let mut theme = SettingsSnapshot::new(1);
        assert_eq!(accent(&theme), ACCENT_RGB);
        theme
            .values
            .insert("accent".into(), SettingValue::Rgb(0x00ef_4048));
        assert_eq!(accent(&theme), 0x00ef_4048);
    }

    #[test]
    fn blank_text_keeps_a_line_box() {
        assert_eq!(or_blank(""), "\u{200b}");
        assert_eq!(or_blank("x"), "x");
    }

    #[test]
    fn accent_reads_the_settings_hex_text() {
        let mut theme = SettingsSnapshot::new(1);
        theme.values.insert(
            "accent".to_owned(),
            SettingValue::Text("#EF4048".to_owned()),
        );
        assert_eq!(accent(&theme), 0x00ef_4048);
    }

    #[test]
    fn pretty_model_title_cases_words() {
        assert_eq!(pretty_model("solar-pro"), "Solar Pro");
        assert_eq!(pretty_model("pro"), "Pro");
    }

    #[test]
    fn model_label_and_fit_are_short_and_stable() {
        assert_eq!(model_label("pro"), "pro");
        assert_eq!(
            model_label("org/long-model-name-here-x"),
            "long-model-name..."
        );
    }
}
