//! The calculator window. Presses become `Pad` edits and the window paints what the pad reports.
//! The appearance comes from the session settings, which a worker fetches so the first frame never
//! waits for the bus.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::mpsc;

use flamewm_api::settings::SettingsSnapshot;
use flamewm_calculator::format_number;
use flamewm_control_dbus::initial_settings;
use flamewm_ui_core::glass;
use flamewm_ui_core::surface::surface_fill;
use flamewm_ui_x11::{
    UiActionEvent, UiActionPhase, UiColor, UiControllerEvent, UiDocumentAccess, UiKeyEvent,
    UiKeyPhase, UiWakeDrain, UiWindowConfig, UiWindowRole, X11WindowIdentity, decode_document,
    project_appearance_tokens, run_with_controller_events_role_and_two_readable_fds,
};

use crate::pad::Pad;

const UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-calculator.rwr"));
const WIDTH: u32 = 340;
const HEIGHT: u32 = 540;
/// `--error` for the dark and light appearances: the same error ink as the archiver.
const ERROR_DARK_RGB: u32 = 0x00ff_858d;
const ERROR_LIGHT_RGB: u32 = 0x00b3_261e;

/// What a keypad button does. `Text` types its characters; the others edit the pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    Text(&'static str),
    Backspace,
    Clear,
    Equals,
}

/// Every keypad button, by the `data-action` it carries in `ui/calculator/calculator.html`.
const KEYPAD: &[(&str, Press)] = &[
    ("calc.clear", Press::Clear),
    ("calc.open", Press::Text("(")),
    ("calc.close", Press::Text(")")),
    ("calc.back", Press::Backspace),
    ("calc.7", Press::Text("7")),
    ("calc.8", Press::Text("8")),
    ("calc.9", Press::Text("9")),
    ("calc.div", Press::Text("/")),
    ("calc.4", Press::Text("4")),
    ("calc.5", Press::Text("5")),
    ("calc.6", Press::Text("6")),
    ("calc.mul", Press::Text("*")),
    ("calc.1", Press::Text("1")),
    ("calc.2", Press::Text("2")),
    ("calc.3", Press::Text("3")),
    ("calc.sub", Press::Text("-")),
    ("calc.0", Press::Text("0")),
    ("calc.dot", Press::Text(".")),
    ("calc.percent", Press::Text("%")),
    ("calc.add", Press::Text("+")),
    ("calc.power", Press::Text("^")),
    ("calc.pi", Press::Text("pi")),
    ("calc.e", Press::Text("e")),
    ("calc.sqrt", Press::Text("sqrt(")),
    ("calc.sin", Press::Text("sin(")),
    ("calc.cos", Press::Text("cos(")),
    ("calc.tan", Press::Text("tan(")),
    ("calc.ln", Press::Text("ln(")),
    ("calc.log", Press::Text("log(")),
    ("calc.exp", Press::Text("exp(")),
    ("calc.abs", Press::Text("abs(")),
    ("calc.round", Press::Text("round(")),
    ("calc.equals", Press::Equals),
];

fn press_for(action: &str) -> Option<Press> {
    KEYPAD
        .iter()
        .find(|(name, _)| *name == action)
        .map(|&(_, press)| press)
}

fn apply_press(pad: &mut Pad, press: Press) {
    match press {
        Press::Text(text) => pad.insert(text),
        Press::Backspace => pad.backspace(),
        Press::Clear => pad.clear(),
        Press::Equals => pad.equals(),
    }
}

struct App {
    pad: Pad,
    settings: SettingsSnapshot,
    /// The session settings, sent by the worker and applied on the next wake.
    settings_rx: mpsc::Receiver<SettingsSnapshot>,
}

impl App {
    fn event(
        &mut self,
        event: &UiControllerEvent,
        doc: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        match event {
            UiControllerEvent::Action(action) => self.action(action, doc),
            UiControllerEvent::Key(key) => self.key(key, doc),
            UiControllerEvent::Drag(_)
            | UiControllerEvent::Resized { .. }
            | UiControllerEvent::Visibility { .. }
            | UiControllerEvent::FocusLost
            | UiControllerEvent::FocusGained => Ok(()),
        }
    }

    fn action(
        &mut self,
        event: &UiActionEvent,
        doc: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if event.phase != UiActionPhase::Press {
            return Ok(());
        }
        let Some(press) = press_for(&event.action) else {
            return Ok(());
        };
        apply_press(&mut self.pad, press);
        self.paint(doc)
    }

    /// Typed text goes straight into the pad, so every printable key the grammar uses works without
    /// a button. Enter and `=` evaluate, Backspace deletes, and Escape clears.
    fn key(&mut self, key: &UiKeyEvent, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        if key.phase != UiKeyPhase::Press {
            return Ok(());
        }
        let ctrl = key.modifiers.iter().any(|modifier| modifier == "ctrl");
        match key.key.as_str() {
            "return" | "enter" | "kp_enter" => self.pad.equals(),
            "backspace" => self.pad.backspace(),
            "escape" | "esc" => self.pad.clear(),
            _ if ctrl => return Ok(()),
            _ => match key.text.as_deref() {
                Some("=") => self.pad.equals(),
                Some(text) => self.pad.insert(text),
                None => return Ok(()),
            },
        }
        self.paint(doc)
    }

    /// Applies a settings reply, if one arrived. Other wakes carry nothing for the document.
    fn wake(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        if let Ok(settings) = self.settings_rx.try_recv() {
            self.settings = settings;
            self.paint_theme(doc)?;
            self.paint(doc)?;
        }
        Ok(())
    }

    /// The surface, the text and accent tokens, and the error ink for the session appearance.
    fn paint_theme(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let surface = surface_fill(&self.settings);
        doc.background("calculator", UiColor::from_rgb(surface.rgb, surface.alpha))?;
        project_appearance_tokens(doc, &self.settings)?;
        let error = if glass::appearance_is_light(&self.settings) {
            ERROR_LIGHT_RGB
        } else {
            ERROR_DARK_RGB
        };
        doc.color_variable("--error", UiColor::from_rgb(error, 255))
    }

    /// The expression line, the live preview and the error line. An empty expression shows `0`.
    fn paint(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let expression = self.pad.expression();
        doc.text_ref(
            "expression",
            if expression.is_empty() {
                "0"
            } else {
                expression
            },
        )?;
        // A value that is already the whole expression line, such as the result after `=`, is not
        // repeated as its own preview.
        let preview = self
            .pad
            .preview()
            .map(format_number)
            .filter(|text| text.as_str() != expression)
            .map(|text| format!("= {text}"))
            .unwrap_or_default();
        doc.text_ref("preview", &preview)?;
        let error = self
            .pad
            .error()
            .map(ToString::to_string)
            .unwrap_or_default();
        doc.text_ref("error", &error)
    }
}

/// Reads the wake socket until it is empty. Its bytes only say that the settings worker answered;
/// end of file means the worker has finished, so the socket is retired.
fn drain_wake(reader: &mut UnixStream) -> UiWakeDrain {
    let mut buffer = [0_u8; 16];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return UiWakeDrain::Retire,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                return UiWakeDrain::Keep;
            }
            Err(_) => return UiWakeDrain::Retire,
        }
    }
}

/// Opens the window and runs until it is closed.
pub fn run() -> Result<(), String> {
    let mut document = decode_document(UI)?.with_keyboard_focus();
    let (mut reader, mut writer) = UnixStream::pair().map_err(|error| error.to_string())?;
    reader
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    // The session settings are read on a worker, so the window paints its default appearance at
    // once and the live one follows. If the thread cannot start, the closure is dropped with the
    // writer, the socket reads end, and the defaults stay.
    let (settings_tx, settings_rx) = mpsc::channel::<SettingsSnapshot>();
    std::thread::Builder::new()
        .name("flamewm-calculator-settings".into())
        .spawn(move || {
            if settings_tx.send(initial_settings()).is_ok() {
                let _ = writer.write(&[1]);
            }
        })
        .map_err(|error| error.to_string())?;
    let app = App {
        pad: Pad::default(),
        settings: SettingsSnapshot::new(0),
        settings_rx,
    };
    app.paint_theme(&mut document)?;
    app.paint(&mut document)?;
    let window = Rc::new(RefCell::new(app));
    let event_window = Rc::clone(&window);
    let wake_window = Rc::clone(&window);
    let fd = reader.as_raw_fd();
    run_with_controller_events_role_and_two_readable_fds(
        document,
        UiWindowConfig {
            width: WIDTH,
            height: HEIGHT,
            x: 120,
            y: 80,
            title: "FlameWM Calculator".into(),
            identity: Some(X11WindowIdentity {
                instance: "flamewm-calculator".into(),
                class: "flamewm-calculator".into(),
            }),
        },
        UiWindowRole::Normal,
        fd,
        move || drain_wake(&mut reader),
        None,
        move |event, doc| event_window.borrow_mut().event(event, doc),
        move |doc| wake_window.borrow_mut().wake(doc),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &str = include_str!("../../../ui/calculator/calculator.html");

    #[test]
    fn every_button_in_the_document_has_a_keypad_entry() {
        for action in HTML.split("data-action=\"").skip(1) {
            let action = action.split('"').next().unwrap_or_default();
            assert!(
                press_for(action).is_some(),
                "{action} in calculator.html has no keypad entry"
            );
        }
    }

    #[test]
    fn every_keypad_entry_is_a_button_in_the_document() {
        for (action, _) in KEYPAD {
            let attribute = format!("data-action=\"{action}\"");
            assert!(
                HTML.contains(&attribute),
                "{action} has no button in calculator.html"
            );
        }
    }

    #[test]
    fn the_document_declares_every_node_the_window_writes() {
        for id in ["calculator", "expression", "preview", "error"] {
            let attribute = format!("id=\"{id}\"");
            assert!(
                HTML.contains(&attribute),
                "calculator.html has no {attribute}"
            );
        }
    }

    #[test]
    fn keypad_presses_type_and_edit_the_expression() {
        let mut pad = Pad::default();
        for action in ["calc.2", "calc.add", "calc.3", "calc.mul", "calc.2"] {
            apply_press(&mut pad, press_for(action).expect("keypad entry"));
        }
        assert_eq!(pad.preview(), Some(8.0));
        apply_press(&mut pad, press_for("calc.equals").expect("keypad entry"));
        assert_eq!(pad.expression(), "8");
        apply_press(&mut pad, press_for("calc.back").expect("keypad entry"));
        assert_eq!(pad.expression(), "");
        apply_press(&mut pad, press_for("calc.clear").expect("keypad entry"));
        assert_eq!(pad.expression(), "");
    }

    #[test]
    fn the_function_buttons_type_an_open_parenthesis() {
        assert_eq!(press_for("calc.sqrt"), Some(Press::Text("sqrt(")));
        assert_eq!(press_for("calc.nope"), None);
    }
}
