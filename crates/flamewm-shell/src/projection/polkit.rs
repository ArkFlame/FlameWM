use super::*;
use crate::polkit_dialog::DialogModel;

/// Number of identity buttons in the shipped template. Polkit normally offers one or two
/// (the calling user and root); extra slots stay hidden instead of inventing accounts.
pub const IDENTITY_SLOTS: usize = 4;

/// Projects the active prompt into `ui/shell/polkit.html`: message, detail rows, one button per
/// identity polkit actually offered, a masked password (asterisks per byte, never the text) and
/// the error line. The old `<select>` was label-only, so identity choice is now a set of real
/// buttons whose action name carries the index (`polkit.identity.0`, ...).
pub fn project_polkit(
    document: &mut impl UiDocumentAccess,
    model: &DialogModel,
) -> Result<(), String> {
    document.text_ref("polkit-message", &model.message)?;
    // One buffer for every detail row: no per-row String and no intermediate Vec to join.
    let mut details = String::new();
    for (key, value) in &model.details {
        if !details.is_empty() {
            details.push('\n');
        }
        let _ = write!(details, "{key}: {value}");
    }
    document.text("polkit-details", details)?;
    let mut id = String::with_capacity(24);
    for index in 0..IDENTITY_SLOTS {
        id.clear();
        let _ = write!(id, "polkit-identity-{index}");
        if let Some(choice) = model.identities.get(index) {
            document.text_ref(&id, &choice.label)?;
            document.visible(&id, true)?;
            paint_active_tab(document, &id, index == model.selected)?;
        } else {
            document.visible(&id, false)?;
        }
    }
    document.text("polkit-password", "*".repeat(model.password.len()))?;
    document.text_ref("polkit-error", model.error.as_deref().unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The card markup is shipped through include_str!, so this reads the production template.
    // Precedent: .vendor has no ARIA dialog code (grep hits were unrelated); WAI-ARIA 1.2 APG dialog.
    #[test]
    fn card_is_a_named_modal_dialog() {
        let html = include_str!("../../../../ui/shell/polkit.html");
        assert!(html.contains(
            r#"id="polkit" class="polkit-card glass-card" role="dialog" aria-modal="true" aria-labelledby="polkit-title""#
        ));
    }

    #[test]
    fn identity_slots_are_real_buttons_not_a_label_only_select() {
        let html = include_str!("../../../../ui/shell/polkit.html");
        for index in 0..IDENTITY_SLOTS {
            assert!(html.contains(&format!(r#"data-action="polkit.identity.{index}""#)));
        }
        assert!(!html.contains("<select"));
        assert!(html.contains("../base/components.css"));
    }
}
