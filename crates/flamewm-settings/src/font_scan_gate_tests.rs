//! The installed-font scan is started only while the Fonts page is shown.

use flamewm_settings_core::SettingsPage;

use super::test_transport::ScriptedTransport;
use super::*;

#[test]
fn font_scan_does_not_start_while_another_page_is_shown() {
    let mut app = SettingsApplication::new(ScriptedTransport::default());
    app.client_mut().set_page(SettingsPage::Appearance);

    app.prepare_font_scan_if_shown();

    assert!(app.font_scan.is_none());
    assert!(app.font_scan_job.is_none());
}

#[test]
fn font_scan_starts_once_the_fonts_page_is_shown() {
    let mut app = SettingsApplication::new(ScriptedTransport::default());
    app.client_mut().set_page(SettingsPage::Fonts);

    app.prepare_font_scan_if_shown();

    assert!(app.font_scan.is_some() || app.font_scan_job.is_some());
}
