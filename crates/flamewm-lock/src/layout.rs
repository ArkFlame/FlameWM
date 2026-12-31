//! Lock screen geometry: the SDDM Breeze password page on a 1600x900 reference canvas, mapped
//! onto any output.
//!
//! The numbers come from the Breeze SDDM theme (`/usr/share/sddm/themes/breeze/` and its
//! `org.kde.breeze.components` QML) at 96 dpi with Kirigami's grid unit of 18 px. The reference
//! frame, `FlameDM/docs/sddm-reference.png`, is 1600x900, so the fit is the identity there. Each
//! constant names the Breeze rule it comes from.

/// Reference canvas width: the SDDM greeter's own size.
pub const REF_W: f64 = 1600.0;
/// Reference canvas height.
pub const REF_H: f64 = 900.0;
/// Largest scale applied, so 4K outputs do not blow up the layout.
pub const MAX_SCALE: f64 = 2.5;
/// Smallest font size in output pixels.
pub const MIN_FONT_PX: u32 = 8;

/// `Kirigami.Units.gridUnit` at the reference size.
pub const GRID_UNIT: f64 = 18.0;
/// `Kirigami.Units.smallSpacing`: a quarter of the grid unit, rounded down.
pub const SMALL_SPACING: f64 = 4.0;
/// `Kirigami.Units.largeSpacing`: twice the small spacing.
pub const LARGE_SPACING: f64 = 8.0;

/// Pixels of a point size at 96 dpi (the SDDM greeter's density).
const fn pt(points: f64) -> f64 {
    points * 96.0 / 72.0
}

/// Rectangle in reference-canvas units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RefRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl RefRect {
    const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    /// Rectangle of size `w`x`h` whose centre is at (`cx`, `cy`).
    const fn centred(cx: f64, cy: f64, w: f64, h: f64) -> Self {
        Self::new(cx - w / 2.0, cy - h / 2.0, w, h)
    }

    fn bottom(self) -> f64 {
        self.y + self.h
    }
}

/// Uniform scale and centring offset that maps the reference canvas onto an output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    pub s: f64,
    pub ox: f64,
    pub oy: f64,
}

impl Fit {
    #[must_use]
    pub fn map_point(&self, x: f64, y: f64) -> (f64, f64) {
        (self.ox + x * self.s, self.oy + y * self.s)
    }

    #[must_use]
    pub fn map_rect(&self, rect: RefRect) -> RefRect {
        let (x, y) = self.map_point(rect.x, rect.y);
        RefRect::new(x, y, rect.w * self.s, rect.h * self.s)
    }
}

/// Scales the reference canvas to fit `out_w` x `out_h`, centred, clamped to [`MAX_SCALE`].
#[must_use]
pub fn fit(out_w: u32, out_h: u32) -> Fit {
    let (w, h) = (f64::from(out_w), f64::from(out_h));
    let s = (w / REF_W).min(h / REF_H).min(MAX_SCALE);
    Fit {
        s,
        ox: (w - REF_W * s) / 2.0,
        oy: (h - REF_H * s) / 2.0,
    }
}

/// A placed element in output pixels. `font_px` is zero for non-text elements.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub rect: RefRect,
    pub font_px: u32,
}

/// Clock: `defaultFont.pointSize * 7.2` with Breeze's default 10 pt.
const CLOCK_FONT: f64 = pt(72.0);
/// Date: `defaultFont.pointSize * 2.4`.
const DATE_FONT: f64 = pt(24.0);
/// Username: the login screen's `fontSize + 4`, where `fontSize` is the default font plus 2.
const USERNAME_FONT: f64 = pt(16.0);
/// Notification line above the password field: the login screen's `fontSize`, default plus 2.
const NOTIFICATION_FONT: f64 = pt(12.0);
/// Password text and placeholder: the default font plus 1.
pub const INPUT_FONT: f64 = pt(11.0);
/// Power labels, confirm strip and Other list: the `ActionButton` font, default plus 1.
pub const LABEL_FONT: f64 = pt(11.0);
/// Footer selector: the default font.
const FOOTER_FONT: f64 = pt(10.0);

/// The clock text sits low in its box: the renderer has no line-height control, so the
/// digits' centre lands about 0.17 em under the line box centre (measured, LK12). The text
/// box is lifted by this share of the font size; the reference anchor itself is unchanged.
pub const CLOCK_TEXT_LIFT_EM: f64 = 0.17;
/// The clock digits also sit right of the box centre: the ink centre of "HH:MM" measured
/// +5.9..6.4 px at scale 1.826 across five timezone samples (LK12, 4 different hours), so the
/// box moves left by this share of the font size. Digit-to-digit spread is under 0.5 px.
pub const CLOCK_TEXT_SHIFT_X_EM: f64 = -0.106;

/// Reference-canvas geometry of every lock screen element.
///
/// Vertical stack, from `Login.qml` and `Main.qml`: the clock is centred between the top of the
/// (hidden) user list and the screen centre, so its line box starts at y 70 and the date
/// follows it directly. The avatar is 7 grid units (126 px) with its top at y 315, the user
/// list's top. The username sits one grid unit under the avatar.
pub const CLOCK: RefRect = RefRect::new(500.0, 70.0, 600.0, 131.0);
pub const DATE: RefRect = RefRect::new(500.0, 201.0, 600.0, 44.0);
pub const AVATAR: RefRect = RefRect::centred(800.0, 378.0, 126.0, 126.0);
pub const USERNAME: RefRect = RefRect::new(500.0, 459.0, 600.0, 29.0);
/// Notification line: 288 px (16 grid units) wide, above the password row.
pub const NOTIFICATION: RefRect = RefRect::new(656.0, 485.0, 288.0, 22.0);
/// Password row: the field and the submit button together are 288 px wide, centred.
pub const PASSWORD: RefRect = RefRect::new(656.0, 512.0, 250.0, 34.0);
pub const SUBMIT: RefRect = RefRect::new(910.0, 512.0, 34.0, 34.0);

/// Power row: four actions, each a 120 px column with 8 px between columns (`largeSpacing`),
/// so the centres are 128 px apart. Breeze's fifth action (Hibernate) has no `FlameWM` backend
/// and is left out, so the four columns centre on x 800.
pub const POWER_CENTRES_X: [f64; 4] = [608.0, 736.0, 864.0, 992.0];
/// Icon box: 48 px, the `iconSizes.large` of the Breeze buttons. Its top is at y 702.
pub const POWER_ICON: f64 = 48.0;
pub const POWER_ICON_CENTRE_Y: f64 = 726.0;
/// Label line: 8 px (`smallSpacing` + padding) under the icon, 20 px tall.
pub const POWER_LABEL_TOP: f64 = 758.0;
pub const POWER_LABEL_H: f64 = 20.0;
pub const POWER_LABEL_W: f64 = 120.0;
/// Confirm strip under the power row (Restart / Shut Down): container, prompt, and buttons.
pub const CONFIRM: RefRect = RefRect::new(656.0, 792.0, 288.0, 34.0);
pub const CONFIRM_TEXT: RefRect = RefRect::new(668.0, 792.0, 112.0, 34.0);
pub const CONFIRM_OK: RefRect = RefRect::new(790.0, 796.0, 84.0, 26.0);
pub const CONFIRM_CANCEL: RefRect = RefRect::new(880.0, 796.0, 56.0, 26.0);
/// Other list above the Other column (Log out, Cancel).
pub const OTHER_LIST: RefRect = RefRect::new(912.0, 598.0, 160.0, 88.0);
pub const OTHER_LOGOUT: RefRect = RefRect::new(916.0, 602.0, 152.0, 36.0);
pub const OTHER_CANCEL: RefRect = RefRect::new(916.0, 644.0, 152.0, 36.0);
/// Footer row, 868..892 (the Breeze footer is centred on y 880). The lock screen has no
/// footer action that works, so this slot stays empty there.
pub const FOOTER: RefRect = RefRect::new(8.0, 868.0, 260.0, 24.0);

/// `FlameGreet` user selector: chevrons either side of the username (same box as [`USERNAME`]).
pub const USER_PREV: RefRect = RefRect::new(668.0, 459.0, 16.0, 29.0);
pub const USER_NAME: RefRect = USERNAME;
pub const USER_NEXT: RefRect = RefRect::new(916.0, 459.0, 16.0, 29.0);
/// On-screen keyboard button, bottom-left in the footer row where Breeze shows "Virtual Keyboard":
/// the icon and the label sit inside the box, and the whole box is the hit area.
pub const OSK_BUTTON: RefRect = RefRect::new(8.0, 868.0, 136.0, 24.0);
pub const OSK_ICON: RefRect = RefRect::new(10.0, 872.0, 16.0, 16.0);
pub const OSK_LABEL: RefRect = RefRect::new(30.0, 868.0, 112.0, 24.0);
/// On-screen keyboard panel: bottom centre, above the footer. It is drawn over the power row,
/// which the keyboard hides from view while it is up.
pub const OSK_PANEL: RefRect = RefRect::new(320.0, 584.0, 960.0, 248.0);
/// `FlameGreet` session selector: in the footer row, after the keyboard button (Breeze shows its session
/// button there).
pub const SESSION_PREV: RefRect = RefRect::new(150.0, 868.0, 12.0, 24.0);
pub const SESSION_NAME: RefRect = RefRect::new(164.0, 868.0, 262.0, 24.0);
pub const SESSION_NEXT: RefRect = RefRect::new(428.0, 868.0, 12.0, 24.0);

/// The chevron glyph's ink centre sits 0.17 em below and 0.07 em left of its line box centre
/// (measured on the submit circle, LK12, scale 1.826): the glyph box moves up and right by these.
pub const CHEVRON_LIFT_EM: f64 = 0.17;
pub const CHEVRON_SHIFT_X_EM: f64 = 0.07;

/// The chevron glyph box: the submit button moved so the glyph ink centre lands on its centre.
#[must_use]
pub fn chevron_box(circle: RefRect, font_px: f64) -> RefRect {
    shifted_x(
        lifted(circle, font_px * CHEVRON_LIFT_EM),
        font_px * CHEVRON_SHIFT_X_EM,
    )
}

/// The clock text box: the reference box moved by the measured lift and horizontal bias.
fn clock_text_box() -> RefRect {
    shifted_x(
        lifted(CLOCK, CLOCK_FONT * CLOCK_TEXT_LIFT_EM),
        CLOCK_FONT * CLOCK_TEXT_SHIFT_X_EM,
    )
}

/// Lock screen elements in output pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct LockLayout {
    pub fit: Fit,
    pub clock: Placed,
    pub date: Placed,
    pub avatar: Placed,
    pub username: Placed,
    pub message: Placed,
    pub password: Placed,
    pub submit: Placed,
    pub power_icons: [Placed; 4],
    pub power_labels: [Placed; 4],
    pub footer: Placed,
    pub osk_button: Placed,
    pub osk_icon: Placed,
    pub osk_label: Placed,
    pub osk_panel: Placed,
}

impl LockLayout {
    #[must_use]
    pub fn for_output(out_w: u32, out_h: u32) -> Self {
        let fit = fit(out_w, out_h);
        let place = |rect: RefRect, font: f64| Placed {
            rect: fit.map_rect(rect),
            font_px: scaled_font(font, fit.s),
        };
        let icon = |cx: f64| RefRect::centred(cx, POWER_ICON_CENTRE_Y, POWER_ICON, POWER_ICON);
        let label = |cx: f64| {
            RefRect::new(
                cx - POWER_LABEL_W / 2.0,
                POWER_LABEL_TOP,
                POWER_LABEL_W,
                POWER_LABEL_H,
            )
        };
        Self {
            fit,
            clock: place(clock_text_box(), CLOCK_FONT),
            date: place(DATE, DATE_FONT),
            avatar: place(AVATAR, 0.0),
            username: place(USERNAME, USERNAME_FONT),
            message: place(NOTIFICATION, NOTIFICATION_FONT),
            password: place(PASSWORD, INPUT_FONT),
            submit: place(SUBMIT, 0.0),
            power_icons: POWER_CENTRES_X.map(|cx| place(icon(cx), 0.0)),
            power_labels: POWER_CENTRES_X.map(|cx| place(label(cx), LABEL_FONT)),
            footer: place(FOOTER, FOOTER_FONT),
            osk_button: place(OSK_BUTTON, 0.0),
            osk_icon: place(OSK_ICON, 0.0),
            osk_label: place(OSK_LABEL, FOOTER_FONT),
            osk_panel: place(OSK_PANEL, 0.0),
        }
    }
}

/// `rect` moved up by `dy` reference px.
#[must_use]
pub fn lifted(rect: RefRect, dy: f64) -> RefRect {
    RefRect {
        y: rect.y - dy,
        ..rect
    }
}

/// Moves a rect horizontally by `dx` output pixels.
#[must_use]
pub fn shifted_x(rect: RefRect, dx: f64) -> RefRect {
    RefRect {
        x: rect.x + dx,
        ..rect
    }
}

fn scaled_font(reference_px: f64, s: f64) -> u32 {
    if reference_px == 0.0 {
        return 0;
    }
    let px = (reference_px * s).round();
    px.max(f64::from(MIN_FONT_PX)) as u32
}

/// Vertical gaps (reference px) between stacked elements, for layout checks.
#[must_use]
pub fn gap_time_to_date() -> f64 {
    DATE.y - CLOCK.bottom()
}

#[must_use]
pub fn gap_date_to_avatar() -> f64 {
    AVATAR.y - DATE.bottom()
}

#[must_use]
pub fn gap_avatar_to_username() -> f64 {
    USERNAME.y - AVATAR.bottom()
}

#[must_use]
pub fn gap_username_to_password() -> f64 {
    PASSWORD.y - USERNAME.bottom()
}

#[must_use]
pub fn gap_password_to_power_row() -> f64 {
    POWER_ICON_CENTRE_Y - POWER_ICON / 2.0 - PASSWORD.bottom()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inside(p: &Placed, w: u32, h: u32) -> bool {
        let r = p.rect;
        let eps = 1e-6;
        r.x >= -eps
            && r.y >= -eps
            && r.x + r.w <= f64::from(w) + eps
            && r.bottom() <= f64::from(h) + eps
    }

    fn all(l: &LockLayout) -> Vec<Placed> {
        let mut v = vec![
            l.clock, l.date, l.avatar, l.username, l.message, l.password, l.submit, l.footer,
        ];
        v.extend(l.power_icons);
        v.extend(l.power_labels);
        v
    }

    #[test]
    fn identity_at_reference_size() {
        let f = fit(1600, 900);
        assert_eq!(f.s, 1.0);
        assert_eq!((f.ox, f.oy), (0.0, 0.0));
        let l = LockLayout::for_output(1600, 900);
        assert_eq!(l.clock.rect, clock_text_box());
        assert_eq!(l.password.rect, PASSWORD);
        assert_eq!(l.clock.font_px, 96);
        assert_eq!(l.date.font_px, 32);
        assert_eq!(l.username.font_px, 21);
        assert_eq!(l.message.font_px, 16);
        assert_eq!(l.password.font_px, 15);
        assert_eq!(l.power_labels[0].font_px, 15);
        assert_eq!(l.footer.font_px, 13);
    }

    #[test]
    fn scale_follows_limiting_axis() {
        let f = fit(1280, 720);
        assert!((f.s - 0.8).abs() < 1e-9);
        let f = fit(760, 500);
        assert!((f.s - 760.0 / 1600.0).abs() < 1e-9);
        let f = fit(320, 240);
        assert!((f.s - 0.2).abs() < 1e-9);
    }

    #[test]
    fn scale_is_clamped_at_4k_and_centred() {
        assert_eq!(fit(4800, 2700).s, 2.5);
        let f = fit(1920, 1080);
        assert!((f.s - 1.2).abs() < 1e-9);
        assert!((f.oy - 0.0).abs() < 1e-9);
    }

    #[test]
    fn fonts_scale_and_never_drop_below_minimum() {
        let l = LockLayout::for_output(3200, 1800);
        assert_eq!(l.clock.font_px, 192);
        let tiny = LockLayout::for_output(320, 240);
        assert_eq!(tiny.footer.font_px, MIN_FONT_PX);
        assert_eq!(tiny.power_labels[0].font_px, MIN_FONT_PX);
        assert_eq!(tiny.avatar.font_px, 0);
    }

    #[test]
    fn every_element_is_inside_the_output() {
        for (w, h) in [
            (1600, 900),
            (1280, 720),
            (1920, 1080),
            (3840, 2160),
            (760, 500),
            (320, 240),
        ] {
            let l = LockLayout::for_output(w, h);
            for p in all(&l) {
                assert!(inside(&p, w, h), "{p:?} outside {w}x{h}");
            }
        }
    }

    #[test]
    fn anchors_are_centred_on_the_output() {
        for (w, h) in [(1280, 720), (1920, 1080), (760, 500), (320, 240)] {
            let l = LockLayout::for_output(w, h);
            let centre = f64::from(w) / 2.0;
            let tolerance = l.fit.s; // one reference pixel
            for p in [l.date, l.avatar, l.username, l.message] {
                let cx = p.rect.x + p.rect.w / 2.0;
                assert!(
                    (cx - centre).abs() <= tolerance + 1e-6,
                    "{cx} vs {centre} at {w}x{h}"
                );
            }
            let row = (l.password.rect.x + l.submit.rect.x + l.submit.rect.w) / 2.0;
            assert!(
                (row - centre).abs() <= tolerance + 1e-6,
                "{row} vs {centre} at {w}x{h}"
            );
            // The clock box carries the measured horizontal bias, scaled with the output.
            let clock_cx = l.clock.rect.x + l.clock.rect.w / 2.0;
            let bias = CLOCK_FONT * CLOCK_TEXT_SHIFT_X_EM * l.fit.s;
            assert!(
                (clock_cx - centre - bias).abs() <= tolerance + 1e-6,
                "{clock_cx} vs {centre} at {w}x{h}"
            );
        }
    }

    #[test]
    fn spacing_matches_the_breeze_stack() {
        assert_eq!(gap_time_to_date(), 0.0, "clock and date share a stack");
        assert_eq!(gap_date_to_avatar(), 70.0);
        assert_eq!(gap_avatar_to_username(), GRID_UNIT);
        assert_eq!(gap_username_to_password(), 24.0);
        assert_eq!(gap_password_to_power_row(), 156.0);
        // The password row is 288 px (16 grid units) wide and centred: field, 4 px
        // (`smallSpacing`), then the square submit button.
        assert_eq!(PASSWORD.x, 800.0 - 144.0);
        assert_eq!(SUBMIT.x, PASSWORD.x + PASSWORD.w + SMALL_SPACING);
        assert_eq!(SUBMIT.x + SUBMIT.w, 800.0 + 144.0);
        assert_eq!(SUBMIT.bottom(), PASSWORD.bottom());
    }

    #[test]
    fn chevron_box_moves_the_glyph_onto_the_circle_centre() {
        let circle = RefRect::new(10.0, 20.0, 17.0, 17.0);
        let font = 16.0;
        let b = chevron_box(circle, font);
        assert!(
            ((b.x - circle.x) - 0.07 * font).abs() < 1e-9,
            "shift right by 0.07 em"
        );
        assert!(
            ((circle.y - b.y) - 0.17 * font).abs() < 1e-9,
            "lift up by 0.17 em"
        );
        assert_eq!((b.w, b.h), (circle.w, circle.h), "only the position moves");
        // The circle centre is unchanged; the glyph box is the one that moves.
        assert_eq!(chevron_box(circle, 0.0), circle);
    }

    #[test]
    fn clock_text_box_is_lifted_and_shifted_by_the_measured_bias() {
        let lift = CLOCK_FONT * CLOCK_TEXT_LIFT_EM;
        assert!((lift - 16.32).abs() < 0.01, "0.17 em of 96 px");
        let shift = CLOCK_FONT * CLOCK_TEXT_SHIFT_X_EM;
        assert!((shift + 10.176).abs() < 0.01, "-0.106 em of 96 px");
        let l = LockLayout::for_output(1600, 900);
        assert!((l.clock.rect.y - (CLOCK.y - lift)).abs() < 1e-9);
        assert!((l.clock.rect.x - (CLOCK.x + shift)).abs() < 1e-9);
        assert_eq!(
            l.clock.rect.h, CLOCK.h,
            "only the position moves, not the size"
        );
        // The reference anchor and the spacing invariants still use the unlifted CLOCK.
        assert_eq!(CLOCK.y, 70.0);
    }

    #[test]
    fn power_row_is_evenly_spaced_centred_and_labels_sit_below_icons() {
        let l = LockLayout::for_output(1600, 900);
        let centres: Vec<f64> = l
            .power_icons
            .iter()
            .map(|p| p.rect.x + p.rect.w / 2.0)
            .collect();
        assert_eq!(centres, vec![608.0, 736.0, 864.0, 992.0]);
        assert_eq!(centres.iter().sum::<f64>() / 4.0, 800.0);
        for (icon, label) in l.power_icons.iter().zip(l.power_labels.iter()) {
            assert!(label.rect.y >= icon.rect.bottom());
        }
    }

    #[test]
    fn selectors_and_dialogs_stay_on_the_canvas() {
        for rect in [
            USER_PREV,
            USER_NAME,
            USER_NEXT,
            SESSION_PREV,
            SESSION_NAME,
            SESSION_NEXT,
            CONFIRM,
            OTHER_LIST,
        ] {
            assert!(rect.x >= 0.0 && rect.y >= 0.0);
            assert!(rect.x + rect.w <= REF_W && rect.bottom() <= REF_H);
        }
        // The footer selector sits below the power row and the confirm strip.
        assert!(SESSION_PREV.y > CONFIRM.bottom());
    }

    #[test]
    fn keyboard_button_and_panel_stay_on_the_canvas() {
        for rect in [OSK_BUTTON, OSK_ICON, OSK_LABEL, OSK_PANEL] {
            assert!(rect.x >= 0.0 && rect.y >= 0.0);
            assert!(rect.x + rect.w <= REF_W && rect.bottom() <= REF_H);
        }
        // The button shares the footer row with the session selector and must not cover it.
        const { assert!(OSK_BUTTON.x + OSK_BUTTON.w <= SESSION_PREV.x) };
    }
}
