//! Lock screen document: compiled template, layout-driven geometry, theme,
//! the per-output background, and the icon and avatar pixels.
use std::cell::RefCell;
use std::sync::Arc;

use flamewm_api::settings_groups::{DEFAULT_SURFACE_COLOR, DEFAULT_SURFACE_OPACITY};
use flamewm_ui_document::{RuntimeImage, UiColor, UiDocumentAccess, UiTemplate, decode_document};

mod pixels;
mod wallpaper;

pub use pixels::circle_crop;
pub use wallpaper::{
    background_for_output, background_image, cover_rgba, release_wallpaper_caches,
    shared_root_background,
};

use pixels::{avatar_runtime, svg_image};

use crate::greeter::GreeterModel;
use crate::layout::{self, LockLayout, Placed, RefRect};
use crate::osk::{self, Action, Osk};
use crate::power::{POWER_ORDER, PowerView};
use crate::settings::{LockSettings, accent_rgb, parse_hex_rgb};
use crate::view::LockView;

const LOCK_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-lock.rwr"));
const BACKGROUND_ID: &str = "lock-bg";
const POWER_ICONS: [&[u8]; 4] = [
    include_bytes!("../../../assets/web/breeze/lock/system-suspend.svg"),
    include_bytes!("../../../assets/web/breeze/lock/system-reboot.svg"),
    include_bytes!("../../../assets/web/breeze/lock/system-shutdown.svg"),
    include_bytes!("../../../assets/web/breeze/lock/system-switch-user.svg"),
];
const OSK_ICON_SVG: &[u8] = include_bytes!("../../../assets/web/breeze/lock/input-keyboard.svg");
/// Light rim of the dialog strips and the Other rows: the `FlameWM` rim at 38%.
const RIM: UiColor = UiColor {
    r: 255,
    g: 255,
    b: 255,
    a: 97,
};
const WHITE: UiColor = UiColor {
    r: 255,
    g: 255,
    b: 255,
    a: 255,
};
/// Breeze's placeholder is the text colour at half strength.
const PLACEHOLDER: UiColor = UiColor {
    r: 255,
    g: 255,
    b: 255,
    a: 128,
};
/// Shown in the empty password field, as Breeze does.
const PLACEHOLDER_TEXT: &str = "Password";
/// The error state keeps the glass but tints it red.
const FIELD_FAILED_GLASS: UiColor = UiColor {
    r: 255,
    g: 90,
    b: 90,
    a: 56,
};
const FIELD_FAILED_RIM: UiColor = UiColor {
    r: 255,
    g: 90,
    b: 90,
    a: 140,
};

/// The `FlameWM` surface: the default `surfaceColor` at its default `surfaceOpacity`, the owner in
/// `flamewm_api::settings_groups`. The password field, the strips and the Other rows take it.
fn surface() -> UiColor {
    let [r, g, b] = parse_hex_rgb(DEFAULT_SURFACE_COLOR).unwrap_or([0, 0, 0]);
    UiColor {
        r,
        g,
        b,
        a: (u16::from(DEFAULT_SURFACE_OPACITY) * 255 / 100) as u8,
    }
}

fn accent_colour(rgb: [u8; 3]) -> UiColor {
    UiColor {
        r: rgb[0],
        g: rgb[1],
        b: rgb[2],
        a: 255,
    }
}

/// The password field's fill and focus border: the `FlameWM` surface with the accent border, or
/// the red-tinted glass when the last attempt failed.
fn apply_field_colours<V: UiDocumentAccess>(
    view: &mut V,
    failed: bool,
    accent: [u8; 3],
) -> Result<(), String> {
    view.background(
        "lock-field",
        if failed {
            FIELD_FAILED_GLASS
        } else {
            surface()
        },
    )?;
    view.border(
        "lock-field",
        if failed {
            FIELD_FAILED_RIM
        } else {
            accent_colour(accent)
        },
    )
}

/// Reference-canvas font sizes for elements the shared layout does not size.
const INITIAL_FONT: f64 = 20.0;
/// The submit chevron: Breeze's go-next glyph at its icon size.
const CHEVRON_FONT: f64 = 18.0;
/// Reference-canvas inset of the text from the field edge: Breeze's `leftPadding`.
const FIELD_INSET: f64 = 7.0;
/// Reference-canvas height of one input text line (the 11 pt Noto Sans line box).
const INPUT_LINE_H: f64 = 20.0;
/// Opacity kept by a disabled power icon (the 38% dim).
const DISABLED_OPACITY: f64 = 0.38;
const CONFIRM_PROMPT: &str = "Are you sure?";
/// Masked dots are drawn at this multiple of the input size, as Breeze's password glyphs are.
const MASK_SCALE: f64 = 1.6;
/// The vertical text caret drawn after the masked dots.
const CARET_GLYPH: char = '|';
/// Breeze's keyboard button label, bottom-left in the footer row.
const OSK_LABEL: &str = "Virtual Keyboard";
/// Reference-canvas font of the on-screen keyboard keys.
const OSK_KEY_FONT: f64 = 14.0;
/// Key slots in the template: the largest `osk` page has 35 keys.
const OSK_SLOTS: usize = 36;
const KEY_FILL: UiColor = UiColor {
    r: 255,
    g: 255,
    b: 255,
    a: 36,
};
/// Modifier and page keys: a little brighter than the letters.
const KEY_SPECIAL_FILL: UiColor = UiColor {
    r: 255,
    g: 255,
    b: 255,
    a: 72,
};

/// Builds the compiled lock template.
pub fn template() -> Result<UiTemplate, String> {
    Ok(UiTemplate::new(decode_document(LOCK_ARTIFACT)?))
}

/// Headless check that the compiled document decodes and projects; no X.
pub fn self_test() -> Result<(), String> {
    template()?;
    let settings = LockSettings::default();
    let view = LockView::project(
        &settings,
        None,
        "self-test",
        &crate::secret::PasswordBuffer::default(),
        crate::state::Status::Idle,
        false,
    );
    if view.clock != "--:--" {
        return Err("lock view projection changed unexpectedly".to_string());
    }
    Ok(())
}

/// Applies the settings that do not change while the lock is shown: the
/// background, the reference-layout geometry and fonts, icons, labels, and theme.
/// The background is installed by shared handle: the document and the caller's `background`
/// hold one raster, so no pixels are copied per output.
pub fn apply_document<V: UiDocumentAccess>(
    view: &mut V,
    settings: &LockSettings,
    width: u32,
    height: u32,
    background: &SharedBackground,
) -> Result<(), String> {
    let layout = LockLayout::for_output(width, height);
    let s = layout.fit.s;
    let [r, g, b] = settings.background_color;
    view.background("lock-root", UiColor { r, g, b, a: 255 })?;
    apply_typography(view, settings)?;

    set_background_base(view, background)?;
    place(
        view,
        BACKGROUND_ID,
        Placed {
            rect: RefRect {
                x: 0.0,
                y: 0.0,
                w: f64::from(width),
                h: f64::from(height),
            },
            font_px: 0,
        },
    )?;

    place(view, "lock-clock", layout.clock)?;
    place(view, "lock-date", layout.date)?;
    place(view, "lock-username", layout.username)?;
    place(view, "lock-footer", layout.footer)?;

    let avatar = snapped(layout.avatar);
    view.image_rgba8("lock-avatar", avatar_runtime(settings, px(avatar))?)?;
    place(view, "lock-avatar", avatar)?;
    place(
        view,
        "lock-avatar-initial",
        Placed {
            rect: layout.avatar.rect,
            font_px: scaled(INITIAL_FONT, s),
        },
    )?;

    let field = layout.password.rect;
    let inset = FIELD_INSET * s;
    let caret_w = (1.5 * s).max(1.0);
    place(view, "lock-field", layout.password)?;
    let text_box = RefRect {
        x: field.x + inset,
        y: field.y,
        w: field.w - 2.0 * inset,
        h: field.h,
    };
    // The masked dots take the larger glyph size; the placeholder keeps the input size and
    // starts after the caret, which sits at the field's start while it is empty.
    place(
        view,
        "lock-dots",
        Placed {
            rect: text_box,
            font_px: scaled(layout::INPUT_FONT * MASK_SCALE, s),
        },
    )?;
    view.foreground("lock-dots", WHITE)?;
    place(
        view,
        "lock-placeholder",
        Placed {
            rect: RefRect {
                x: text_box.x + caret_w,
                ..text_box
            },
            font_px: scaled(layout::INPUT_FONT, s),
        },
    )?;
    view.foreground("lock-placeholder", PLACEHOLDER)?;
    view.text("lock-placeholder", PLACEHOLDER_TEXT.to_string())?;
    place(
        view,
        "lock-caret",
        Placed {
            rect: RefRect {
                x: text_box.x,
                y: field.y + (field.h - INPUT_LINE_H * s) / 2.0,
                w: caret_w,
                h: INPUT_LINE_H * s,
            },
            font_px: 0,
        },
    )?;
    place(view, "lock-submit", layout.submit)?;
    // The chevron is its own node so the button keeps its hit area; its box is centred on the circle.
    place(
        view,
        "lock-submit-glyph",
        Placed {
            rect: layout::chevron_box(layout.submit.rect, f64::from(scaled(CHEVRON_FONT, s))),
            font_px: scaled(CHEVRON_FONT, s),
        },
    )?;
    // The status line sits above the password row, where Breeze's notification label does.
    for id in ["lock-message", "lock-power-message"] {
        place(view, id, layout.message)?;
    }

    // The keyboard button: icon and label in the footer row, the whole box is the hit area in
    // `hit_test`. The panel and its keys start hidden; `apply_keyboard` shows them.
    let osk_icon = snapped(layout.osk_icon);
    view.image_rgba8("lock-osk-icon", svg_image(OSK_ICON_SVG, px(osk_icon))?)?;
    place(view, "lock-osk-icon", osk_icon)?;
    place(view, "lock-osk-label", layout.osk_label)?;
    view.text("lock-osk-label", OSK_LABEL.to_string())?;
    place(view, "lock-osk-panel", layout.osk_panel)?;
    view.background("lock-osk-panel", surface())?;
    view.border("lock-osk-panel", RIM)?;
    view.visible("lock-osk-panel", false)?;
    for index in 0..OSK_SLOTS {
        view.visible(&osk_key_id(index), false)?;
    }

    for (index, button) in POWER_ORDER.iter().enumerate() {
        let icon = snapped(layout.power_icons[index]);
        let icon_id = format!("lock-power-{index}");
        view.image_rgba8(&icon_id, svg_image(POWER_ICONS[index], px(icon))?)?;
        place(view, &icon_id, icon)?;
        let label_id = format!("lock-power-label-{index}");
        place(view, &label_id, layout.power_labels[index])?;
        view.text_ref(&label_id, button.label())?;
    }

    // Containers carry no text; the labelled children take the label font.
    let label_px = scaled(layout::LABEL_FONT, s);
    for (id, rect, font_px) in [
        ("lock-confirm", layout::CONFIRM, 0),
        ("lock-confirm-text", layout::CONFIRM_TEXT, label_px),
        ("lock-confirm-ok", layout::CONFIRM_OK, label_px),
        ("lock-confirm-cancel", layout::CONFIRM_CANCEL, label_px),
        ("lock-other", layout::OTHER_LIST, 0),
        ("lock-other-logout", layout::OTHER_LOGOUT, label_px),
        ("lock-other-cancel", layout::OTHER_CANCEL, label_px),
        ("lock-user-prev", layout::USER_PREV, label_px),
        ("lock-user-name", layout::USER_NAME, label_px),
        ("lock-user-next", layout::USER_NEXT, label_px),
        ("lock-session-prev", layout::SESSION_PREV, label_px),
        ("lock-session-name", layout::SESSION_NAME, label_px),
        ("lock-session-next", layout::SESSION_NEXT, label_px),
    ] {
        place(
            view,
            id,
            Placed {
                rect: layout.fit.map_rect(rect),
                font_px,
            },
        )?;
    }
    view.text("lock-confirm-text", CONFIRM_PROMPT.to_string())?;
    view.text("lock-confirm-cancel", "Cancel".to_string())?;
    view.text("lock-other-logout", "Log out".to_string())?;
    view.text("lock-other-cancel", "Cancel".to_string())?;

    // The FlameWM surface and rim take the dialog containers. The accent fills the two primary
    // buttons (submit and confirm), with white glyph and text on them.
    let accent = accent_colour(accent_rgb(settings));
    for id in ["lock-confirm", "lock-other"] {
        view.background(id, surface())?;
        view.border(id, RIM)?;
    }
    for id in ["lock-submit", "lock-confirm-ok"] {
        view.background(id, accent)?;
    }
    for id in ["lock-submit-glyph", "lock-confirm-ok"] {
        view.foreground(id, WHITE)?;
    }
    Ok(())
}

/// `FlameGreet` labels: fills the selector slots that `apply_document` placed. Call only in
/// `LockMode::Greeter`; in lock mode the slots stay empty and draw nothing.
pub fn apply_greeter<V: UiDocumentAccess>(
    view: &mut V,
    model: &GreeterModel,
) -> Result<(), String> {
    let user = model.user().map_or("", |user| user.display_name.as_str());
    let session = model.session().map_or("", |session| session.name.as_str());
    view.text("lock-user-prev", "\u{2039}".to_string())?;
    view.text("lock-user-next", "\u{203A}".to_string())?;
    view.text("lock-user-name", user.to_string())?;
    view.text("lock-session-prev", "\u{2039}".to_string())?;
    view.text("lock-session-next", "\u{203A}".to_string())?;
    view.text("lock-session-name", format!("Desktop Session: {session}"))?;
    Ok(())
}

pub fn apply_typography<V: UiDocumentAccess>(
    view: &mut V,
    settings: &LockSettings,
) -> Result<(), String> {
    view.font_family(settings.font_family.clone())?;
    view.ui_text_shadow(settings.text_shadow)?;
    view.ui_font_defaults(f32::from(settings.font_size_offset), settings.font_bold)
}

/// Shows the power row state: icons (disabled ones at 38% opacity), the confirm
/// strip for Restart or Shut Down, the Other list, and any power error message.
/// The status line and the error line share one place, so only one is visible.
pub fn apply_power<V: UiDocumentAccess>(
    view: &mut V,
    width: u32,
    height: u32,
    power: &PowerView,
) -> Result<(), String> {
    for (index, enabled) in power.enabled.iter().enumerate() {
        let icon = power_icon(width, height, index, *enabled)?;
        view.image_rgba8_shared(
            &format!("lock-power-{index}"),
            icon.source,
            icon.width,
            icon.height,
            icon.pixels,
        )?;
    }
    let confirming = power.confirm.is_some();
    for id in [
        "lock-confirm",
        "lock-confirm-text",
        "lock-confirm-ok",
        "lock-confirm-cancel",
    ] {
        view.visible(id, confirming)?;
    }
    if let Some(action) = power.confirm {
        view.text("lock-confirm-ok", action.label().to_string())?;
    }
    for id in ["lock-other", "lock-other-logout", "lock-other-cancel"] {
        view.visible(id, power.other_open)?;
    }
    let has_message = !power.message.is_empty();
    view.visible("lock-message", !has_message)?;
    view.visible("lock-power-message", has_message)?;
    view.text("lock-power-message", power.message.clone())
}

/// Multiplies each pixel's alpha by [`DISABLED_OPACITY`]: the icon is drawn dimmed.
fn dimmed(mut image: RuntimeImage) -> RuntimeImage {
    for pixel in image.pixels.as_chunks_mut::<4>().0 {
        pixel[3] = (f64::from(pixel[3]) * DISABLED_OPACITY).round() as u8;
    }
    image
}

/// A rasterised power icon with its pixels behind a shared handle, so a repaint re-installs it
/// without a copy and the document sees the same allocation (an unchanged image).
#[derive(Clone)]
struct PowerIcon {
    source: String,
    width: u32,
    height: u32,
    pixels: Arc<Vec<u8>>,
}

/// Power icons rasterised so far, keyed by `(width, height, index, enabled)`, oldest first. The icon
/// bytes are fixed and the output size fixes the box, so an entry never goes stale. Four output
/// sizes of four icons in two states fit.
const POWER_ICON_CACHE_LEN: usize = 32;

thread_local! {
    #[allow(clippy::type_complexity)]
    static POWER_ICON_CACHE: RefCell<Vec<((u32, u32, usize, bool), PowerIcon)>> =
        const { RefCell::new(Vec::new()) };
}

/// The power icon `index` for an output of `width` x `height`, dimmed when `enabled` is false.
/// Rasterised once per key; later repaints clone the cached handle.
fn power_icon(width: u32, height: u32, index: usize, enabled: bool) -> Result<PowerIcon, String> {
    let key = (width, height, index, enabled);
    if let Some(icon) = POWER_ICON_CACHE.with_borrow(|cache| {
        cache
            .iter()
            .find(|(cached, _)| *cached == key)
            .map(|(_, icon)| icon.clone())
    }) {
        return Ok(icon);
    }
    let layout = LockLayout::for_output(width, height);
    let icon = snapped(layout.power_icons[index]);
    let mut image = svg_image(POWER_ICONS[index], px(icon))?;
    if !enabled {
        image = dimmed(image);
    }
    let icon = PowerIcon {
        source: image.source,
        width: image.width,
        height: image.height,
        pixels: Arc::new(image.pixels),
    };
    POWER_ICON_CACHE.with_borrow_mut(|cache| {
        if cache.len() >= POWER_ICON_CACHE_LEN {
            cache.remove(0);
        }
        cache.push((key, icon.clone()));
    });
    Ok(icon)
}

/// Replaces the background picture with an owned image (solid colour or wallpaper).
pub fn set_background<V: UiDocumentAccess>(
    view: &mut V,
    image: RuntimeImage,
) -> Result<(), String> {
    view.image_rgba8(BACKGROUND_ID, image)
}

/// A cover raster held by handle. The wallpaper cache, each output surface and its document share
/// one allocation: cloning the handle bumps a count instead of copying pixels.
#[derive(Clone)]
pub struct SharedBackground {
    source: String,
    width: u32,
    height: u32,
    pixels: Arc<Vec<u8>>,
}

impl From<RuntimeImage> for SharedBackground {
    /// Moves the pixels into the handle; no copy.
    fn from(image: RuntimeImage) -> Self {
        Self {
            source: image.source,
            width: image.width,
            height: image.height,
            pixels: Arc::new(image.pixels),
        }
    }
}

impl From<SharedBackground> for RuntimeImage {
    /// Hands the pixels back as an owned image; copies only while another handle still shares them.
    fn from(base: SharedBackground) -> Self {
        Self {
            source: base.source,
            width: base.width,
            height: base.height,
            pixels: Arc::unwrap_or_clone(base.pixels),
        }
    }
}

/// Installs a [`SharedBackground`] by handle, with no pixel copy. A handle the document does not
/// already hold is a change; re-installing the same allocation is a no-op with no compare.
pub fn set_background_base<V: UiDocumentAccess>(
    view: &mut V,
    base: &SharedBackground,
) -> Result<(), String> {
    view.image_rgba8_fresh_shared(
        BACKGROUND_ID,
        base.source.clone(),
        base.width,
        base.height,
        Arc::clone(&base.pixels),
    )
}

/// Replaces the background with a Ribbons frame by shared handle: the document keeps the pooled
/// allocation and makes no pixel copy (the trait's `image_rgba8_fresh_shared` is overridden by the
/// document access macro). Each Ribbons frame is a fresh `Arc`, so the fresh variant treats it as a
/// change without a pixel compare. Installing the new handle drops the previous one, so the Ribbons
/// pool sees that slot as free again. `source` is the Ribbons source name (`ribbons::SOURCE`).
pub fn set_background_shared<V: UiDocumentAccess>(
    view: &mut V,
    source: &str,
    width: u32,
    height: u32,
    pixels: Arc<Vec<u8>>,
) -> Result<(), String> {
    view.image_rgba8_fresh_shared(BACKGROUND_ID, source.to_string(), width, height, pixels)
}

/// Every lock UI node except the root and the background. Hidden nodes are neither drawn
/// nor hit-testable, so the Ribbons screensaver shows no widget and takes no click.
const LOCK_UI_IDS: [&str; 37] = [
    "lock-avatar",
    "lock-avatar-initial",
    "lock-caret",
    "lock-clock",
    "lock-confirm",
    "lock-confirm-cancel",
    "lock-confirm-ok",
    "lock-confirm-text",
    "lock-date",
    "lock-dots",
    "lock-field",
    "lock-footer",
    "lock-message",
    "lock-other",
    "lock-other-cancel",
    "lock-other-logout",
    "lock-placeholder",
    "lock-power-0",
    "lock-power-1",
    "lock-power-2",
    "lock-power-3",
    "lock-power-label-0",
    "lock-power-label-1",
    "lock-power-label-2",
    "lock-power-label-3",
    "lock-power-message",
    "lock-submit",
    "lock-submit-glyph",
    "lock-osk-icon",
    "lock-osk-label",
    "lock-session-name",
    "lock-session-next",
    "lock-session-prev",
    "lock-user-name",
    "lock-user-next",
    "lock-user-prev",
    "lock-username",
];

/// The template's key slot for `index`, `lock-osk-key-0` to `lock-osk-key-35`.
fn osk_key_id(index: usize) -> String {
    format!("lock-osk-key-{index}")
}

/// Shows or hides every lock UI node. Restoring is followed by a full [`apply_view`],
/// [`apply_power`] and [`apply_keyboard`], which re-apply the per-state visibility of dates,
/// power rows, dialogs and the keyboard. The keyboard panel and keys are only hidden here, never
/// shown: `apply_keyboard` owns their visibility while the lock is shown.
pub fn set_lock_ui_shown<V: UiDocumentAccess>(view: &mut V, shown: bool) -> Result<(), String> {
    for id in LOCK_UI_IDS {
        view.visible(id, shown)?;
    }
    if !shown {
        view.visible("lock-osk-panel", false)?;
        for index in 0..OSK_SLOTS {
            view.visible(&osk_key_id(index), false)?;
        }
    }
    Ok(())
}

/// Writes the per-second content: clock, date, avatar, name, mask and status.
pub fn apply_view<V: UiDocumentAccess>(view: &mut V, lock: &LockView) -> Result<(), String> {
    view.text("lock-clock", lock.clock.clone())?;
    view.text("lock-date", lock.date.clone())?;
    view.visible("lock-date", lock.show_date)?;
    // The avatar shows the ring icon only; no initial letter is drawn.
    view.text("lock-avatar-initial", String::new())?;
    view.text("lock-username", lock.username.clone())?;
    view.visible("lock-username", lock.show_username)?;
    apply_field_colours(view, lock.failed, lock.accent)?;
    if lock.mask.is_empty() {
        view.text("lock-dots", String::new())?;
    } else {
        // The caret glyph follows the last dot, so it sits right after the typed characters.
        let mut text = lock.mask.clone();
        text.push(CARET_GLYPH);
        view.text("lock-dots", text)?;
    }
    view.visible("lock-placeholder", lock.mask.is_empty())?;
    view.visible("lock-caret", lock.mask.is_empty())?;
    view.text("lock-message", lock.status.to_string())?;
    Ok(())
}

/// What a click or touch on the lock screen landed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Submit,
    KeyboardButton,
    Key(Action),
}

/// Draws the on-screen keyboard from `lock.keyboard`: the panel, the keys of the current page
/// and shift state, and the power row, which the open panel covers. Call it after
/// [`apply_view`] and, when the power row is also applied, after [`apply_power`], so the
/// hidden row wins while the keyboard is open.
pub fn apply_keyboard<V: UiDocumentAccess>(
    view: &mut V,
    width: u32,
    height: u32,
    lock: &LockView,
) -> Result<(), String> {
    let layout = LockLayout::for_output(width, height);
    let keyboard = &lock.keyboard;
    let open = keyboard.is_visible();
    view.visible("lock-osk-panel", open)?;
    let keys = keyboard.keys(to_osk(layout.osk_panel.rect));
    let accent = accent_colour(lock.accent);
    let font_px = scaled(OSK_KEY_FONT, layout.fit.s);
    for index in 0..OSK_SLOTS {
        let id = osk_key_id(index);
        let Some(key) = keys.get(index) else {
            view.visible(&id, false)?;
            continue;
        };
        place(
            view,
            &id,
            Placed {
                rect: to_ref(key.rect),
                font_px,
            },
        )?;
        view.text(&id, key.label.clone())?;
        view.background(&id, key_fill(key.action, keyboard.shifted(), accent))?;
        view.foreground(&id, WHITE)?;
        view.visible(&id, true)?;
    }
    if open {
        for index in 0..POWER_ORDER.len() {
            view.visible(&format!("lock-power-{index}"), false)?;
            view.visible(&format!("lock-power-label-{index}"), false)?;
        }
    }
    Ok(())
}

/// Fill of one key: letters plain, Enter and an active Shift in the accent, the rest brighter.
fn key_fill(action: Action, shifted: bool, accent: UiColor) -> UiColor {
    match action {
        Action::Char(_) => KEY_FILL,
        Action::Enter => accent,
        Action::Shift if shifted => accent,
        Action::Shift | Action::Backspace | Action::Page(_) | Action::Hide => KEY_SPECIAL_FILL,
    }
}

/// The control under output pixel `(x, y)`, checked in draw order: a key of the open keyboard,
/// the keyboard button, then Submit. Pure geometry: the caller decides what the hit does.
#[must_use]
pub fn hit_test(keyboard: &Osk, width: u32, height: u32, x: f64, y: f64) -> Option<Hit> {
    let layout = LockLayout::for_output(width, height);
    if let Some(action) = keyboard.hit(to_osk(layout.osk_panel.rect), x, y) {
        return Some(Hit::Key(action));
    }
    if to_osk(layout.osk_button.rect).contains(x, y) {
        return Some(Hit::KeyboardButton);
    }
    if to_osk(layout.submit.rect).contains(x, y) {
        return Some(Hit::Submit);
    }
    None
}

fn to_osk(rect: RefRect) -> osk::Rect {
    osk::Rect {
        x: rect.x,
        y: rect.y,
        w: rect.w,
        h: rect.h,
    }
}

fn to_ref(rect: osk::Rect) -> RefRect {
    RefRect {
        x: rect.x,
        y: rect.y,
        w: rect.w,
        h: rect.h,
    }
}

/// Sets a node's absolute geometry and, for text, its font size.
fn place<V: UiDocumentAccess + ?Sized>(
    view: &mut V,
    id: &str,
    placed: Placed,
) -> Result<(), String> {
    let rect = placed.rect;
    view.position(id, rect.x as f32, rect.y as f32)?;
    view.size(id, rect.w as f32, rect.h as f32)?;
    if placed.font_px > 0 {
        view.font_size(id, placed.font_px as f32)?;
    }
    Ok(())
}

/// Rounds an image node's rectangle to whole pixels so the rendered image maps 1:1.
fn snapped(placed: Placed) -> Placed {
    let r = placed.rect;
    Placed {
        rect: RefRect {
            x: r.x.round(),
            y: r.y.round(),
            w: r.w.round(),
            h: r.h.round(),
        },
        font_px: 0,
    }
}

/// Square pixel size of a snapped image rectangle.
fn px(placed: Placed) -> u32 {
    placed.rect.w as u32
}

fn scaled(reference_px: f64, s: f64) -> u32 {
    (reference_px * s)
        .round()
        .max(f64::from(layout::MIN_FONT_PX)) as u32
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use flamewm_ui_core::style::UiLayer;
    use flamewm_ui_document::Overflow;
    use flamewm_ui_document::UiDocument;

    use super::*;
    use crate::background;
    use crate::clock::ClockFormat;
    use crate::native_time::LocalTime;
    use crate::power::Confirmable;
    use crate::secret::PasswordBuffer;
    use crate::state::Status;

    /// Records what the document layer writes, keyed by node id.
    #[derive(Default)]
    struct Recorder {
        text: HashMap<String, String>,
        visible: HashMap<String, bool>,
        position: HashMap<String, (f32, f32)>,
        size: HashMap<String, (f32, f32)>,
        font: HashMap<String, f32>,
        font_defaults: Option<(f32, bool)>,
        images: HashMap<String, (u32, u32)>,
        fills: HashMap<String, UiColor>,
        rims: HashMap<String, UiColor>,
        foregrounds: HashMap<String, UiColor>,
    }

    impl UiDocumentAccess for Recorder {
        fn text(&mut self, id: &str, text: String) -> Result<(), String> {
            self.text.insert(id.to_string(), text);
            Ok(())
        }
        fn image_rgb8(&mut self, id: &str, image: RuntimeImage) -> Result<(), String> {
            self.image_rgba8(id, image)
        }
        fn image_rgba8(&mut self, id: &str, image: RuntimeImage) -> Result<(), String> {
            self.images
                .insert(id.to_string(), (image.width, image.height));
            Ok(())
        }
        fn visible(&mut self, id: &str, visible: bool) -> Result<(), String> {
            self.visible.insert(id.to_string(), visible);
            Ok(())
        }
        fn toggle(&mut self, _: &str, _: &str, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn position(&mut self, id: &str, left: f32, top: f32) -> Result<(), String> {
            self.position.insert(id.to_string(), (left, top));
            Ok(())
        }
        fn size(&mut self, id: &str, width: f32, height: f32) -> Result<(), String> {
            self.size.insert(id.to_string(), (width, height));
            Ok(())
        }
        fn background(&mut self, id: &str, color: UiColor) -> Result<(), String> {
            self.fills.insert(id.to_string(), color);
            Ok(())
        }
        fn border(&mut self, id: &str, color: UiColor) -> Result<(), String> {
            self.rims.insert(id.to_string(), color);
            Ok(())
        }
        fn foreground(&mut self, id: &str, color: UiColor) -> Result<(), String> {
            self.foregrounds.insert(id.to_string(), color);
            Ok(())
        }
        fn background_clear(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn border_clear(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn foreground_clear(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn font_size(&mut self, id: &str, size_px: f32) -> Result<(), String> {
            self.font.insert(id.to_string(), size_px);
            Ok(())
        }
        fn font_weight(&mut self, _: &str, _: u16) -> Result<(), String> {
            Ok(())
        }
        fn ui_font_defaults(&mut self, size_offset: f32, bold: bool) -> Result<(), String> {
            self.font_defaults = Some((size_offset, bold));
            Ok(())
        }
        fn font_family(&mut self, _: String) -> Result<(), String> {
            Ok(())
        }
        fn overflow(&mut self, _: &str, _: Overflow, _: Overflow) -> Result<(), String> {
            Ok(())
        }
        fn layer(&mut self, _: &str, _: UiLayer) -> Result<(), String> {
            Ok(())
        }
    }

    fn background(width: u32, height: u32) -> SharedBackground {
        SharedBackground::from(RuntimeImage {
            source: "test".to_string(),
            width,
            height,
            pixels: background::flat(width, height, [0, 0, 0]),
        })
    }

    fn sample_time() -> LocalTime {
        LocalTime {
            year: 2026,
            month: 10,
            day: 12,
            hour: 13,
            minute: 7,
        }
    }

    /// A recorder after `apply_document` for a `width` x `height` output with the built-in background.
    fn applied(width: u32, height: u32) -> Recorder {
        let mut document = Recorder::default();
        apply_document(
            &mut document,
            &LockSettings::default(),
            width,
            height,
            &background(width, height),
        )
        .expect("apply document");
        document
    }

    fn project(settings: &LockSettings, password: &PasswordBuffer, status: Status) -> Recorder {
        let mut recorder = Recorder::default();
        // The static document first, as the paint paths do: it places the nodes and sets the
        // placeholder and the dots' colour that the view then shows or hides.
        apply_document(&mut recorder, settings, 1600, 900, &background(1600, 900))
            .expect("apply document");
        let view = LockView::project(
            settings,
            Some(sample_time()),
            "alice",
            password,
            status,
            false,
        );
        apply_view(&mut recorder, &view).expect("apply view");
        recorder
    }

    fn masked(count: usize) -> PasswordBuffer {
        let mut password = PasswordBuffer::default();
        for _ in 0..count {
            password.push('x');
        }
        password
    }

    #[test]
    fn default_projection_shows_24h_time_date_name_and_no_message() {
        let recorder = project(
            &LockSettings::default(),
            &PasswordBuffer::default(),
            Status::Idle,
        );
        assert_eq!(recorder.text["lock-clock"], "13:07");
        assert_eq!(recorder.text["lock-date"], "Monday, 12 October 2026");
        assert_eq!(recorder.text["lock-username"], "alice");
        assert_eq!(
            recorder.text["lock-avatar-initial"], "",
            "avatar shows no letter"
        );
        assert_eq!(recorder.text["lock-dots"], "", "no dots while empty");
        assert_eq!(
            recorder.text["lock-placeholder"], "Password",
            "Breeze placeholder"
        );
        assert_eq!(recorder.foregrounds["lock-placeholder"], PLACEHOLDER);
        assert!(recorder.visible["lock-placeholder"]);
        assert_eq!(recorder.text["lock-message"], "");
        assert!(recorder.visible["lock-date"] && recorder.visible["lock-username"]);
        assert!(
            recorder.visible["lock-caret"],
            "caret shows while the field is empty"
        );
        // Default accent #D32F2F sets the focus border; the surface is #000000 at 75% (191/255).
        assert_eq!(
            recorder.rims["lock-field"],
            UiColor {
                r: 0xD3,
                g: 0x2F,
                b: 0x2F,
                a: 255
            }
        );
        assert_eq!(
            recorder.fills["lock-field"],
            UiColor {
                r: 0,
                g: 0,
                b: 0,
                a: 191
            }
        );
    }

    #[test]
    fn twelve_hour_clock_with_date_and_name_hidden() {
        let settings = LockSettings {
            clock_format: ClockFormat::H12,
            show_date: false,
            show_username: false,
            ..LockSettings::default()
        };
        let recorder = project(&settings, &PasswordBuffer::default(), Status::Idle);
        assert_eq!(recorder.text["lock-clock"], "1:07 PM");
        assert!(!recorder.visible["lock-date"]);
        assert!(!recorder.visible["lock-username"]);
    }

    #[test]
    fn failure_message_and_masked_dots() {
        let recorder = project(&LockSettings::default(), &masked(3), Status::Failed);
        assert_eq!(recorder.text["lock-message"], "Authentication failed");
        // The error state keeps the glass but tints it red.
        assert_eq!(recorder.fills["lock-field"].r, 255);
        assert!(recorder.fills["lock-field"].g < 128 && recorder.rims["lock-field"].g < 128);
        assert_eq!(
            recorder.text["lock-dots"], "\u{2022}\u{2022}\u{2022}|",
            "the caret glyph follows the last dot"
        );
        assert_eq!(
            recorder.foregrounds["lock-dots"], WHITE,
            "typed dots are white"
        );
        assert!(!recorder.visible["lock-placeholder"]);
        assert!(
            !recorder.visible["lock-caret"],
            "caret hides once dots are shown"
        );
    }

    #[test]
    fn masked_dots_are_larger_than_the_placeholder() {
        let mut recorder = Recorder::default();
        apply_document(
            &mut recorder,
            &LockSettings::default(),
            1600,
            900,
            &background(1600, 900),
        )
        .expect("apply document");
        assert!(recorder.font["lock-dots"] > recorder.font["lock-placeholder"]);
    }

    #[test]
    fn hit_test_finds_submit_keyboard_button_and_open_keys() {
        let (width, height) = (1280, 720);
        let layout = LockLayout::for_output(width, height);
        let centre = |r: RefRect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let closed = Osk::new();
        let (sx, sy) = centre(layout.submit.rect);
        assert_eq!(hit_test(&closed, width, height, sx, sy), Some(Hit::Submit));
        let (bx, by) = centre(layout.osk_button.rect);
        assert_eq!(
            hit_test(&closed, width, height, bx, by),
            Some(Hit::KeyboardButton)
        );
        let mut open = Osk::new();
        open.toggle();
        let key = open.keys(to_osk(layout.osk_panel.rect))[0].rect;
        assert!(matches!(
            hit_test(
                &open,
                width,
                height,
                key.x + key.w / 2.0,
                key.y + key.h / 2.0
            ),
            Some(Hit::Key(_))
        ));
        assert_eq!(
            hit_test(
                &closed,
                width,
                height,
                key.x + key.w / 2.0,
                key.y + key.h / 2.0
            ),
            None,
            "a closed keyboard has no keys to hit"
        );
    }

    #[test]
    fn power_labels_come_from_the_power_buttons() {
        let document = applied(1280, 720);
        assert_eq!(document.text["lock-power-label-0"], "Sleep");
        assert_eq!(document.text["lock-power-label-1"], "Restart");
        assert_eq!(document.text["lock-power-label-2"], "Shut Down");
        assert_eq!(document.text["lock-power-label-3"], "Other\u{2026}");
    }

    #[test]
    fn document_geometry_equals_the_layout_for_the_output() {
        for (width, height) in [(1280, 720), (701, 438), (1920, 1080)] {
            let document = applied(width, height);
            let layout = LockLayout::for_output(width, height);
            let expect = |placed: Placed| (placed.rect.x as f32, placed.rect.y as f32);
            assert_eq!(document.position["lock-clock"], expect(layout.clock));
            assert_eq!(document.position["lock-username"], expect(layout.username));
            assert_eq!(document.font["lock-clock"], layout.clock.font_px as f32);
            assert_eq!(
                document.font["lock-power-label-3"],
                layout.power_labels[3].font_px as f32
            );
            let icon = snapped(layout.power_icons[0]);
            assert_eq!(
                document.size["lock-power-0"],
                (icon.rect.w as f32, icon.rect.h as f32)
            );
            assert_eq!(document.images["lock-bg"], (width, height));
        }
    }

    /// Every text target must carry a text child in the compiled document, or
    /// the per-second update fails.
    #[test]
    fn every_text_target_has_a_text_child() {
        const HTML: &str = include_str!("../../../ui/lock/lock.html");
        for id in [
            "lock-clock",
            "lock-date",
            "lock-avatar-initial",
            "lock-username",
            "lock-dots",
            "lock-placeholder",
            "lock-osk-label",
            "lock-message",
            "lock-submit",
            "lock-submit-glyph",
            "lock-footer",
            "lock-power-label-0",
            "lock-power-label-1",
            "lock-power-label-2",
            "lock-power-label-3",
            "lock-power-message",
            "lock-confirm-text",
            "lock-confirm-ok",
            "lock-confirm-cancel",
            "lock-other-logout",
            "lock-other-cancel",
        ] {
            let marker = format!("id=\"{id}\"");
            let start = HTML
                .find(&marker)
                .unwrap_or_else(|| panic!("missing #{id}"));
            let after_tag = start + HTML[start..].find('>').expect("tag end") + 1;
            let text = HTML[after_tag..].split('<').next().unwrap_or_default();
            assert!(!text.is_empty(), "#{id} has no text child in lock.html");
        }
    }

    /// The compiled CSS must place the nodes at the layout rectangles, not at
    /// their stacking position: this checks the real layout engine.
    #[test]
    fn compiled_nodes_land_on_layout_rects() {
        let mut document: UiDocument = decode_document(LOCK_ARTIFACT).expect("decode lock UI");
        let (width, height) = (1280, 720);
        apply_document(
            &mut document,
            &LockSettings::default(),
            width,
            height,
            &background(width, height),
        )
        .expect("apply document");
        let layout = LockLayout::for_output(width, height);
        for (id, placed) in [
            ("lock-clock", layout.clock),
            ("lock-username", layout.username),
            ("lock-field", layout.password),
            ("lock-submit", layout.submit),
            ("lock-power-label-0", layout.power_labels[0]),
            ("lock-footer", layout.footer),
            ("lock-osk-label", layout.osk_label),
        ] {
            let (x, y, w, h) = document
                .layout_box_by_id(id, (width as f32, height as f32))
                .unwrap_or_else(|| panic!("#{id} has no layout box"));
            let r = placed.rect;
            assert!(
                (x - r.x as f32).abs() < 0.5
                    && (y - r.y as f32).abs() < 0.5
                    && (w - r.w as f32).abs() < 0.5
                    && (h - r.h as f32).abs() < 0.5,
                "#{id} at ({x},{y},{w},{h}), layout wants {r:?}"
            );
        }
    }

    /// Every `lock-*` node in the template must be hidden by the saver, or a widget stays
    /// visible and clickable during Ribbons. Only the root and background stay shown.
    #[test]
    fn saver_hides_every_lock_widget_except_root_and_background() {
        let html = include_str!("../../../ui/lock/lock.html");
        let mut ids: Vec<String> = html
            .split("id=\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .filter(|id| id.starts_with("lock-") && *id != "lock-root" && *id != "lock-bg")
            .map(str::to_string)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        // The keyboard panel and its key slots are hidden by `set_lock_ui_shown(false)` too.
        let mut hidden: Vec<String> = LOCK_UI_IDS
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        hidden.push("lock-osk-panel".to_string());
        hidden.extend((0..OSK_SLOTS).map(osk_key_id));
        hidden.sort_unstable();
        assert_eq!(hidden, ids);
    }

    /// The action hit-test skips nodes that are not effectively visible, so hidden power
    /// and dialog actions cannot be clicked at their former centres.
    #[test]
    fn hidden_lock_ui_clears_every_power_and_dialog_action() {
        let mut recorder = Recorder::default();
        set_lock_ui_shown(&mut recorder, false).expect("hide lock UI");
        for id in [
            "lock-power-0",
            "lock-power-1",
            "lock-power-2",
            "lock-power-3",
            "lock-confirm-ok",
            "lock-confirm-cancel",
            "lock-other-logout",
            "lock-other-cancel",
        ] {
            assert_eq!(
                recorder.visible.get(id),
                Some(&false),
                "{id} must be hidden"
            );
        }
    }

    #[test]
    fn disabled_icons_keep_38_percent_of_their_alpha() {
        let image = RuntimeImage {
            source: "icon".to_string(),
            width: 2,
            height: 1,
            pixels: vec![255, 255, 255, 255, 9, 9, 9, 0],
        };
        let dim = dimmed(image);
        assert_eq!(dim.pixels, vec![255, 255, 255, 97, 9, 9, 9, 0]);
    }

    #[test]
    fn power_row_shows_only_the_open_strip_and_the_error_line() {
        let mut document = Recorder::default();
        let idle = PowerView {
            enabled: [true, false, true, true],
            confirm: None,
            other_open: false,
            message: String::new(),
        };
        apply_power(&mut document, 1280, 720, &idle).expect("apply power");
        assert!(!document.visible["lock-confirm"] && !document.visible["lock-other"]);
        assert!(document.visible["lock-message"] && !document.visible["lock-power-message"]);

        let restart = PowerView {
            confirm: Some(Confirmable::Restart),
            message: "control call failed".to_string(),
            ..idle
        };
        apply_power(&mut document, 1280, 720, &restart).expect("apply power");
        assert!(document.visible["lock-confirm"] && document.visible["lock-confirm-cancel"]);
        assert_eq!(document.text["lock-confirm-ok"], "Restart");
        assert!(!document.visible["lock-message"] && document.visible["lock-power-message"]);
        assert_eq!(document.text["lock-power-message"], "control call failed");
    }

    #[test]
    fn other_list_opens_with_log_out_and_cancel() {
        let mut document = applied(1280, 720);
        let open = PowerView {
            enabled: [true, true, true, true],
            confirm: None,
            other_open: true,
            message: String::new(),
        };
        apply_power(&mut document, 1280, 720, &open).expect("apply power");
        assert!(document.visible["lock-other"] && document.visible["lock-other-logout"]);
        assert!(document.visible["lock-other-cancel"]);
        assert_eq!(document.text["lock-other-logout"], "Log out");
    }

    #[test]
    fn self_test_document_decodes() {
        self_test().expect("compiled lock document decodes");
    }

    #[test]
    fn lock_document_applies_global_typography_defaults() {
        let settings = LockSettings {
            font_bold: true,
            text_shadow: true,
            font_size_offset: 3,
            ..LockSettings::default()
        };
        let mut document = Recorder::default();
        apply_document(&mut document, &settings, 1280, 720, &background(1280, 720))
            .expect("apply document");
        assert_eq!(document.font_defaults, Some((3.0, true)));
    }
}
