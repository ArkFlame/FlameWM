//! Lock screen: PAM authentication, settings, lock state, and the native
//! override-redirect surface with keyboard and pointer grabs.
pub mod background;
pub mod backoff;
pub mod clock;
pub mod document;
pub mod fail_safe;
pub mod greeter;
pub mod greeter_login;
pub mod instance;
#[cfg(feature = "wayland")]
pub mod keys;
pub mod layout;
pub mod native_time;
pub mod osk;
pub mod pam;
pub mod power;
pub mod present;
#[cfg(feature = "x11")]
pub mod preview;
#[cfg(any(feature = "x11", feature = "wayland"))]
pub mod ribbons;
#[cfg(feature = "x11")]
pub mod run;
pub mod screensaver;
#[cfg(feature = "wayland")]
pub mod seat;
pub mod secret;
pub mod session;
pub mod settings;
pub mod signals;
pub mod state;
pub mod view;
pub mod wake;
#[cfg(feature = "wayland")]
pub mod wayland;
#[cfg(feature = "wayland")]
pub mod wayland_preview;
#[cfg(feature = "x11")]
pub mod x11;

/// What the lock UI is for. `Lock` is the session lock; `Greeter` is `FlameGreet`, the login
/// screen, which adds the user and session selectors and never touches PAM.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LockMode {
    #[default]
    Lock,
    Greeter,
}
pub mod osk_paint;
