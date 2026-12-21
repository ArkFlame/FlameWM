//! AI usage card projection: one row per provider with name, percent bar and reset text.

use chrono::{Local, TimeZone};
use flamewm_ui_x11::UiDocumentAccess;
use flamewm_usage::{reset_countdown, ProviderSnapshot, ProviderState, UsageProvider};

/// Usable track width in px: `.usage-popup` (ui/shell/flamewm.css) is
/// `width:300px; box-sizing:border-box; padding:17px`, and the shared
/// `.tray-popup` rule adds `border:1px`; `.usage-track` is `width:100%`, so
/// content width = 300 - 2*17 - 2*1 = 264.
const USAGE_TRACK_WIDTH: f32 = 264.0;
const USAGE_FILL_HEIGHT: f32 = 6.0;

/// Element-id slug for a provider row (`usage-<slug>-*`), matching `ui/shell/usage.html`.
fn slug(provider: UsageProvider) -> &'static str {
    match provider {
        UsageProvider::Codex => "codex",
        UsageProvider::Claude => "claude",
        UsageProvider::OpenCodeGo => "opencode-go",
        UsageProvider::CommandCode => "command-code",
        UsageProvider::OpenDesign => "opendesign",
    }
}

/// Percent (clamped, `None` when unavailable) and reset caption for one provider state.
#[must_use]
pub fn row_values(state: Option<&ProviderState>, now: i64) -> (Option<f64>, String) {
    match state {
        // Always the busiest window (e.g. 5 h vs 7 d), with that window's own reset.
        Some(ProviderState::Ready(windows)) => match windows
            .iter()
            .max_by(|a, b| a.used_percent.total_cmp(&b.used_percent))
        {
            Some(window) => {
                let percent = window.used_percent.clamp(0.0, 100.0);
                let lane = window.lane_name();
                let caption = match reset_countdown(now, window.resets_at) {
                    Some(text) => format!("{lane}: {text}"),
                    None => lane.to_owned(),
                };
                (Some(percent), caption)
            }
            None => (None, "No usage reported".to_owned()),
        },
        Some(ProviderState::Failed(reason)) => (None, (*reason).to_owned()),
        Some(ProviderState::NotConfigured) | None => (None, "Not configured".to_owned()),
    }
}

/// Projects every configured provider row and the footer timestamp. A provider that is disabled
/// in settings (never fetched) or reports `NotConfigured` has its row hidden until configured.
pub fn project_usage(
    document: &mut impl UiDocumentAccess,
    snapshots: &[ProviderSnapshot],
    now: i64,
) -> Result<(), String> {
    use std::fmt::Write as _;
    // One id and one value buffer for the whole row loop: the fixed per-provider node ids and
    // the percent text are rewritten in place instead of allocating a String per node.
    let mut id = String::with_capacity(32);
    let mut number = String::new();
    let mut any_shown = false;
    for provider in UsageProvider::ALL {
        let slug = slug(provider);
        let state = snapshots
            .iter()
            .find(|snapshot| snapshot.provider == provider)
            .map(|snapshot| &snapshot.state);
        let shown = matches!(state, Some(s) if !matches!(s, ProviderState::NotConfigured));
        id.clear();
        let _ = write!(id, "usage-row-{slug}");
        document.visible(&id, shown)?;
        any_shown |= shown;
        let (percent, caption) = row_values(state, now);
        let value = percent.unwrap_or(0.0);
        id.clear();
        let _ = write!(id, "usage-{slug}-percent");
        number.clear();
        match percent {
            Some(p) => {
                let _ = write!(number, "{p:.0}%");
            }
            None => number.push_str("--"),
        }
        document.text_ref(&id, &number)?;
        id.clear();
        let _ = write!(id, "usage-{slug}-fill");
        document.size(
            &id,
            USAGE_TRACK_WIDTH * (value as f32) / 100.0,
            USAGE_FILL_HEIGHT,
        )?;
        id.clear();
        let _ = write!(id, "usage-{slug}-track");
        number.clear();
        let _ = write!(number, "{value:.0}");
        document.attribute(&id, "aria-valuenow", &number)?;
        id.clear();
        let _ = write!(id, "usage-{slug}-reset");
        document.text(&id, caption)?;
    }
    let updated = snapshots.iter().filter_map(|s| s.updated_at).max();
    let line = match updated.and_then(|t| Local.timestamp_opt(t, 0).single()) {
        Some(time) => format!("Updated {}", time.format("%H:%M")),
        None => "Not updated yet".to_owned(),
    };
    document.text(
        "usage-title",
        if any_shown || snapshots.is_empty() {
            "AI usage".to_owned()
        } else {
            "AI usage: no provider configured".to_owned()
        },
    )?;
    document.text("usage-updated", line)
}

/// Keyboard focus ring on the Close button: delegates to the shared `paint_focus_ring`, the one
/// owner of the popup focus outline.
pub fn project_usage_focus(
    document: &mut impl UiDocumentAccess,
    focused: bool,
) -> Result<(), String> {
    super::paint_focus_ring(document, "usage-close", focused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_usage::UsageWindow;

    #[test]
    fn row_values_clamp_and_describe_each_state() {
        let ready = ProviderState::Ready(vec![UsageWindow {
            used_percent: 140.0,
            window_seconds: Some(5 * 3600),
            resets_at: Some(1_000 + 90),
        }]);
        let (percent, caption) = row_values(Some(&ready), 1_000);
        assert_eq!(percent, Some(100.0));
        assert!(caption.starts_with("session"), "{caption}");
        assert_eq!(
            row_values(Some(&ProviderState::Failed("HTTP 500")), 0),
            (None, "HTTP 500".to_owned())
        );
        assert_eq!(row_values(None, 0), (None, "Not configured".to_owned()));
    }
}
