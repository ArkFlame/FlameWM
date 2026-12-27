//! Desktop-layer source for translucent shell surfaces (taskbar, Start, popups).
//!
//! The shell never reads the root for a backdrop: every translucent surface blends over the
//! desktop layer the render owner builds from the wallpaper settings, the same layer the WM
//! titlebars and app windows use. The rule lives in the shared `desktop_source`.

pub use flamewm_ui_x11::backdrop::{desktop_source, DesktopSource};

/// Debug trace for taskbar pseudo-transparency, enabled by `FLAMEWM_DEBUG_BACKDROP=1` (stderr).
pub fn backdrop_trace(message: std::fmt::Arguments<'_>) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var_os("FLAMEWM_DEBUG_BACKDROP").is_some_and(|v| v == "1"))
    {
        flamewm_api::diag_eprintln!("debug backdrop {message}");
    }
}
