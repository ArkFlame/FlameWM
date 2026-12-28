//! The calculator window: a keypad and an expression line over `flamewm-calculator`. `flamewm-apps`
//! starts it under the `flamewm-calculator` name, so the window shares the multi-call executable.

mod pad;
mod window;

pub use window::run;
