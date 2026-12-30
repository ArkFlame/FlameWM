//! Split from `lib.rs` (`actions`); see crate docs.

use super::*;

/// Presentation sub-pages that the Appearance nav rows open. They share the core
/// `SettingsPage::Appearance` and are local to this window, never WM state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppearanceTab {
    Theme,
    StartMenu,
    Surfaces,
    Animations,
    LockScreen,
    Screensaver,
}

impl AppearanceTab {
    pub(crate) const ALL: [Self; 6] = [
        Self::Theme,
        Self::StartMenu,
        Self::Surfaces,
        Self::Animations,
        Self::LockScreen,
        Self::Screensaver,
    ];

    /// The markup suffix: nav action `settings.page.<node>` and section `page-<node>`.
    pub(crate) fn node(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::StartMenu => "start-menu",
            Self::Surfaces => "surfaces",
            Self::Animations => "animations",
            Self::LockScreen => "lock-screen",
            Self::Screensaver => "screensaver",
        }
    }

    fn parse(node: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tab| tab.node() == node)
    }
}

/// Every control action the Settings markup may emit. Parsing is pure, so the
/// markup coverage test can check each `data-action` without side effects.
pub(crate) enum SettingsAction {
    /// The disabled Vulkan segment: names why nothing changes, never stores a value.
    RenderBackendUnavailable,
    /// Runs the GPU probe in a child process; the Settings process never loads GL.
    RenderBackendCheck,
    FileManagerCycle,
    StartupToggle(usize),
    StartupRemove(usize),
    StartupDelay(usize),
    StartupPick,
    StartupAddPicked,
    StartupCommandFocus,
    DefaultCycle(usize),
    /// Opens or closes group `slot`'s application dropdown.
    DefaultMenuToggle(usize),
    /// Confirms choice `choice` for group `slot`'s selected MIME type.
    DefaultMimeConfirm {
        slot: usize,
        choice: usize,
    },
    /// Retargets group `slot`'s choice list and confirm at MIME row `mime_slot`.
    DefaultMimeSelect {
        slot: usize,
        mime_slot: usize,
    },
    /// Previews applying the current primary handler to every MIME type of `slot`.
    DefaultGroupScope(usize),
    /// Applies the current primary handler to every MIME type of `slot` that declares it.
    DefaultGroupConfirm(usize),
    Page(SettingsPage),
    AccentSwatch(&'static str),
    /// Shows one Appearance sub-page from the nav.
    AppearanceTab(AppearanceTab),
    /// Opens the Start icon chooser. Import is not wired yet (see `execute`).
    StartIconChoose,
    /// Clears the Start icon and removes its managed copy.
    StartIconClear,
    /// Opens the icon or cursor theme picker.
    ThemePickerOpen(theme_picker::PickerKind),
    ThemePickerClose,
    /// Row `slot` of the open picker.
    ThemePickerSelect(theme_picker::PickerKind, usize),
    /// Opens the portal chooser for one archive, or one folder when `folder` is set.
    ThemeInstallChoose {
        folder: bool,
    },
    WallpaperChoose,
    /// Shows the bundled wallpaper; the saved custom path is kept.
    WallpaperDefault,
    /// Shows the solid wallpaper colour; the saved custom path is kept.
    WallpaperClear,
    /// Opens the shared file chooser for the lock-screen background image.
    LockBackgroundChoose,
    /// Shows the solid lock colour; the saved custom path is kept.
    LockBackgroundClear,
    /// Shows the bundled lock background; the saved custom path is kept.
    LockBackgroundDefault,
    /// Opens the shared file chooser for the lock-screen profile picture.
    AvatarChoose,
    AvatarClear,
    /// Starts the lock screen in preview mode through the desktop control bus.
    LockPreview,
    /// Starts the screensaver in preview mode through the desktop control bus.
    ScreensaverPreview,
    /// Writes one fixed integer value to a setting, from an explicit option button.
    IntegerSelect {
        key: &'static str,
        value: i64,
    },
    /// Writes one fixed boolean to a setting, from an explicit option button (not a flip).
    BooleanSelect {
        key: &'static str,
        value: bool,
    },
    /// Drag-only stepped integer slider in `INTEGER_SLIDERS`; the value arrives as event text.
    IntegerSlider,
    Toggle(&'static str),
    SelectionOpacity(i8),
    SnapOpacity(i8),
    DesktopEntrySize(i8),
    FontSize(i8),
    DockIconSize(i8),
    TaskbarEdgeCycle,
    TaskbarEdge(PanelEdge),
    TaskbarSizeCycle,
    FontFamilyStep(i8),
    /// Focuses the Fonts search field so typed text filters the installed-font list.
    FontSearchFocus,
    /// Runs a fresh bounded font scan (fontconfig, then the font folders).
    FontRescan,
    /// Pages the installed-font list by one page; -1 = previous, 1 = next.
    FontPage(i8),
    /// Applies the family shown in picker row `slot` of the current page.
    FontPick(usize),
    Hotkey(&'static str, HotkeyOperation),
    /// Output row `slot` on the current output page.
    DisplaySelect(usize),
    /// Canvas node; pointer press, move and release are routed to `handle_canvas_pointer`.
    DisplayCanvasNode,
    DisplayArrange(display_layout::Side),
    /// Mode row `slot` on the current mode page.
    DisplaySlot(usize),
    OutputPage(PageStep),
    ModePage(PageStep),
    DisplayResolutionStep(PageStep),
    DisplayRefreshStep(PageStep),
    DisplayBegin(ModeId),
    DisplayScale(u16),
    /// Makes the selected output primary, as a revertible WM transaction.
    DisplayPrimary,
    /// Rotates the selected output, as a revertible WM transaction.
    DisplayRotation(flamewm_api::display::Rotation),
    DisplayKeep,
    DisplayRevert,
    OpenUri(&'static str),
    UpdateCheck,
    /// Opens the shared colour picker for one `#RRGGBB` setting.
    ColorPickerOpen(&'static str),
    ColorPickerClose,
    /// Focuses the picker's hex field so typed keys edit its buffer.
    ColorPickerFocus,
    /// Applies one palette cell (`#RRGGBB`) to the picker's setting at once.
    ColorPickerPick(String),
    /// Validates the hex buffer and applies it; an invalid buffer writes nothing.
    ColorPickerApply,
    /// Opens the API key draft (seeded from the saved key) so typed keys edit it.
    ApiKeyFocus,
    /// Clears `assistant.apiKey` so the assistant uses the built-in default key.
    ApiKeyReset,
    /// Opens the exclusions draft (seeded from the saved list) so typed keys edit it.
    ExclusionsFocus,
    /// Spawns `flamewm-assistant`, which toggles its own window.
    AssistantOpen,
    /// Sets a `#RRGGBB` setting to one fixed preset value in one transaction.
    ColorSwatch {
        key: &'static str,
        value: &'static str,
    },
    /// Steps a percent setting by 5 within 0..=100.
    PercentStep(&'static str, i8),
    /// Writes every surface glass option of one preset in one transaction.
    GlassPreset(glass::GlassPreset),
    /// Resets the `glass` settings section only; surface and window keys are kept.
    ResetGlass,
    /// Focuses the sidebar search field so typed text filters the page list.
    SearchFocus,
    /// Adds `delta` to an integer setting and clamps the result to `minimum..=maximum`.
    IntegerStep {
        key: &'static str,
        delta: i64,
        minimum: i64,
        maximum: i64,
    },
    /// Adds `delta` hundredths to a decimal setting stored as text (`zoomLevel`) and clamps the
    /// result to `minimum..=maximum`, both in hundredths.
    DecimalStep {
        key: &'static str,
        delta: i64,
        minimum: i64,
        maximum: i64,
    },
    /// Drag-only slider; the value arrives as event text, see `handle_animation_speed_drag`.
    AnimationSpeedSlider,
    /// Drag-only selected output scale slider; only Release changes runtime scale.
    DisplayScaleSlider,
    /// Drag-only brightness slider of the selected external output; only Release writes the level.
    DisplayBrightnessSlider,
    /// Drag-only glass slider in `GLASS_SLIDERS`; the value arrives as event text, see
    /// `handle_glass_slider_drag`.
    GlassSlider,
    /// Advances a text setting through `values`, wrapping.
    TextCycle {
        key: &'static str,
        values: &'static [&'static str],
    },
    /// Writes one fixed text value to a setting, from an explicit option button.
    TextSelect {
        key: &'static str,
        value: &'static str,
    },
    /// A native `keyboard.*` id from the X11 key source. It is not markup, so
    /// it never edits a row; hotkey capture is driven by the key-event path.
    NativeKeyEvent,
}
pub(crate) fn accent_color(value: &str) -> Result<UiColor, String> {
    let (r, g, b) = flamewm_api::color::parse_hex_rgb(value)
        .ok_or_else(|| format!("accent is not a #RRGGBB value: '{value}'"))?;
    Ok(UiColor { r, g, b, a: 56 })
}

/// Every non-Appearance page by its `--page` / node slug: the one name table (Appearance has tabs).
pub(crate) const PAGE_NAMES: [(&str, SettingsPage); 14] = [
    ("desktop", SettingsPage::Desktop),
    ("taskbar", SettingsPage::Taskbar),
    ("dock", SettingsPage::Dock),
    ("displays", SettingsPage::Displays),
    ("mouse", SettingsPage::Mouse),
    ("fonts", SettingsPage::Fonts),
    ("accessibility", SettingsPage::Accessibility),
    ("hotkeys", SettingsPage::Hotkeys),
    ("startup", SettingsPage::Startup),
    ("defaults", SettingsPage::Defaults),
    ("assistant", SettingsPage::Assistant),
    ("usage", SettingsPage::Usage),
    ("performance", SettingsPage::Performance),
    ("about", SettingsPage::About),
];

pub(crate) fn page(value: &str) -> Option<SettingsPage> {
    if value == "appearance" {
        return Some(SettingsPage::Appearance);
    }
    PAGE_NAMES
        .iter()
        .find_map(|(name, page)| (*name == value).then_some(*page))
}

pub(crate) fn control_error(error: ControlError) -> String {
    format!("{}: {}", error.name, error.message)
}

/// Asks the desktop to start a preview over the control bus.
/// The desktop owns the preview process; Settings only sends the typed request.
pub(crate) fn start_session_preview(action: SessionAction) -> Result<(), String> {
    let mut control = control::SettingsControl::connect_session()
        .map_err(|error| format!("could not reach the desktop: {error}"))?;
    control
        .call(ControlRequest::SessionAction(action))
        .map(|_| ())
        .map_err(control_error)
}

pub(crate) fn about_uri(action: &str) -> Option<&'static str> {
    match action {
        "about.donate" => Some(DONATE_URI),
        "about.source" => Some(SOURCE_URI),
        "about.website" => Some(WEBSITE_URI),
        _ => None,
    }
}

/// Row action prefixes, one per picker; a row's action is `<prefix><slot>`.
const THEME_ROW_ACTIONS: [(&str, theme_picker::PickerKind); 2] = [
    (
        "settings.theme.icon.select.",
        theme_picker::PickerKind::Icon,
    ),
    (
        "settings.theme.cursor.select.",
        theme_picker::PickerKind::Cursor,
    ),
];

/// Parses the rest after `settings.theme.`: `close`, `install`, `<icon|cursor>.open`,
/// or a row `<icon|cursor>.select.<slot>`.
pub(crate) fn parse_theme_action(rest: &str) -> Result<SettingsAction, String> {
    match rest {
        "close" => return Ok(SettingsAction::ThemePickerClose),
        "install" => return Ok(SettingsAction::ThemeInstallChoose { folder: false }),
        "install-folder" => return Ok(SettingsAction::ThemeInstallChoose { folder: true }),
        _ => {}
    }
    let action = format!("settings.theme.{rest}");
    if let Some((prefix, kind)) = THEME_ROW_ACTIONS
        .iter()
        .find(|(prefix, _)| action.starts_with(prefix))
    {
        let slot = action[prefix.len()..]
            .parse::<usize>()
            .ok()
            .filter(|slot| *slot < theme_picker::THEME_ROW_SLOTS)
            .ok_or_else(|| format!("unknown theme row '{action}'"))?;
        return Ok(SettingsAction::ThemePickerSelect(*kind, slot));
    }
    let (target, operation) = rest
        .split_once('.')
        .ok_or_else(|| format!("unknown theme action '{rest}'"))?;
    let kind = theme_picker::PickerKind::parse(target)
        .ok_or_else(|| format!("unknown theme target '{target}'"))?;
    match operation {
        "open" => Ok(SettingsAction::ThemePickerOpen(kind)),
        _ => Err(format!("unknown theme operation '{operation}'")),
    }
}

/// Parses a numeric action suffix that must be one of `choices`; `label` names the setting in errors.
pub(crate) fn integer_choice_action(
    key: &'static str,
    choices: &[i64],
    raw: &str,
    label: &str,
) -> Result<SettingsAction, String> {
    raw.parse::<i64>()
        .ok()
        .filter(|value| choices.contains(value))
        .map(|value| SettingsAction::IntegerSelect { key, value })
        .ok_or_else(|| format!("unknown {label} '{raw}'"))
}

/// Keys that `settings.toggle.<key>` may flip, in no particular order.
pub(crate) const TOGGLE_KEYS: [&str; 100] = [
    "adaptivePriorityEnabled",
    "launchFeedback",
    "gameModeQuotasEnabled",
    "taskbar.enabled",
    "dock.enabled",
    "dock.reserveSpace",
    "dock.surfaceCustom",
    "dock.showRunning",
    "dock.showTrash",
    "dock.hoverScale",
    "dock.autoHideCovered",
    "dock.launchBounce",
    "dock.autoHide",
    "highContrast",
    "reducedMotion",
    "stickyKeys",
    "shakeToLocate",
    "reduceTransparency",
    "showContentWhileDragging",
    "windowShadows",
    "stickyNotesEnabled",
    "showDesktopIcons",
    "organizeDownloads",
    "fontBold",
    "textShadow",
    "lockShowDate",
    "lockShowUsername",
    "lockOnSleep",
    "taskbarShowSeconds",
    "taskbarShowDate",
    "taskbarShowWeather",
    "taskbarShowVolume",
    "taskbarShowNetwork",
    "taskbarShowBattery",
    "taskbarShowMedia",
    "taskbarShowBluetooth",
    "taskbarShowNotifications",
    "taskbarNotificationsOnlyWhenRelevant",
    "taskbarShowUsage",
    "taskbarBatteryOnlyWhenRelevant",
    "taskbarHideBatteryPercentageWhenIdle",
    "taskbarShowClock",
    "taskbarShowWorkspaces",
    "taskbarShowStartButton",
    "taskbarShowPinnedApps",
    "taskbarShowWindowTitle",
    "taskbarSingleRowWorkspaces",
    "workspaceOsd",
    "switcherAllWorkspaces",
    "taskbarTasksAllScreens",
    "workspaceWrap",
    "switchWorkspaceOnEdgeDrag",
    "taskbarShowDesktopButton",
    "customWindowOutline",
    "weatherEnabled",
    "weatherTint",
    "usage.enabled",
    "usage.claude",
    "usage.commandCode",
    "usage.codex",
    "usage.openCodeGo",
    "usage.openDesign",
    "autoLocationEnabled",
    "autoTimeZoneEnabled",
    "snapPreviewEnabled",
    "showAllProgramsByDefault",
    "start.showAllProgramsButton",
    "start.startInAllPrograms",
    "start.showSearchBox",
    "start.confirmSessionActions",
    "focusFollowsMouse",
    "pointerRawInput",
    "pointerNaturalScroll",
    "pointerLeftHanded",
    "pointerMiddleEmulation",
    "pointerTapToClick",
    "pointerTwoFingerScroll",
    "pointerDisableWhileTyping",
    "outlines",
    "shareWallpaper",
    "titlebars",
    "taskbarActivities",
    "taskbarSeparate",
    "assistant.enabled",
    "assistant.taskbarIcon",
    "assistant.speechToText",
    "assistant.textToSpeech",
    "nightShift",
    "nightShiftSchedule",
    "surfaceCustom",
    "glassCustom",
    "cursorCustom",
    "lockBackgroundCustom",
    "lockClockCustom",
    "automount",
    "screensaverEnabled",
    "windowsCustom",
    "panelCustom",
    "itemsCustom",
    "fontsCustom",
];

/// Speech toggles whose turn-on starts the background voice setup (models download once).
pub(crate) const SPEECH_TOGGLES: [&str; 2] = ["assistant.speechToText", "assistant.textToSpeech"];

/// Starts `flamewm-assistant --voice-setup` without waiting for it. A waiter thread reaps the child.
/// The setup is idempotent: a finished or already running setup makes the new process exit at once.
pub(crate) fn start_voice_setup() -> Result<(), String> {
    let mut child = std::process::Command::new("flamewm-assistant")
        .arg("--voice-setup")
        .spawn()
        .map_err(|error| format!("Could not start the voice setup: {error}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Parses a Default Applications row index and rejects rows the page does not declare.
fn defaults_slot(slot: &str) -> Result<usize, String> {
    let slot: usize = slot
        .parse()
        .map_err(|_| format!("unknown defaults row '{slot}'"))?;
    if slot >= crate::default_apps_page::GROUPS.len() {
        return Err(format!("defaults row {slot} is out of range"));
    }
    Ok(slot)
}

/// Parses one `data-action` value. Unknown IDs are errors, never silent no-ops.
pub(crate) fn parse_action(action: &str) -> Result<SettingsAction, String> {
    if let Some(layout) = action.strip_prefix("settings.keyboard.layout.") {
        // Only a layout the platform would accept becomes a transaction: the segment list and
        // `KEYBOARD_LAYOUTS` are the same set, and a mismatch is an error, never a silent no-op.
        return flamewm_api::settings::KEYBOARD_LAYOUTS
            .iter()
            .copied()
            .find(|allowed| *allowed == layout)
            .map(|allowed| SettingsAction::TextSelect {
                key: "keyboardLayout",
                value: allowed,
            })
            .ok_or_else(|| format!("unknown keyboard layout '{layout}'"));
    }
    if let Some(rest) = action.strip_prefix("settings.startup.") {
        match rest {
            "pick" => return Ok(SettingsAction::StartupPick),
            "add" => return Ok(SettingsAction::StartupAddPicked),
            "command" => return Ok(SettingsAction::StartupCommandFocus),
            _ => {}
        }
        let (verb, slot) = rest
            .split_once('.')
            .ok_or_else(|| format!("unknown startup action '{action}'"))?;
        let slot: usize = slot
            .parse()
            .map_err(|_| format!("unknown startup row '{slot}'"))?;
        if slot >= crate::startup_page::SLOTS {
            return Err(format!("startup row {slot} is out of range"));
        }
        return match verb {
            "toggle" => Ok(SettingsAction::StartupToggle(slot)),
            "remove" => Ok(SettingsAction::StartupRemove(slot)),
            "delay" => Ok(SettingsAction::StartupDelay(slot)),
            _ => Err(format!("unknown startup action '{action}'")),
        };
    }
    if let Some(slot) = action.strip_prefix("settings.defaults.cycle.") {
        let slot: usize = slot
            .parse()
            .map_err(|_| format!("unknown defaults row '{slot}'"))?;
        if slot >= crate::default_apps_page::GROUPS.len() {
            return Err(format!("defaults row {slot} is out of range"));
        }
        return Ok(SettingsAction::DefaultCycle(slot));
    }
    if let Some(slot) = action.strip_prefix("settings.defaults.menu.") {
        return Ok(SettingsAction::DefaultMenuToggle(defaults_slot(slot)?));
    }
    if let Some(rest) = action.strip_prefix("settings.defaults.mime.") {
        let (slot, choice) = rest
            .split_once('.')
            .ok_or_else(|| format!("unknown defaults action '{action}'"))?;
        let slot = defaults_slot(slot)?;
        let choice: usize = choice
            .parse()
            .map_err(|_| format!("unknown defaults choice '{choice}'"))?;
        return Ok(SettingsAction::DefaultMimeConfirm { slot, choice });
    }
    if let Some(rest) = action.strip_prefix("settings.defaults.select.") {
        let (slot, mime_slot) = rest
            .split_once('.')
            .ok_or_else(|| format!("unknown defaults action '{action}'"))?;
        let mime_slot: usize = mime_slot
            .parse()
            .map_err(|_| format!("unknown defaults MIME row '{mime_slot}'"))?;
        return Ok(SettingsAction::DefaultMimeSelect {
            slot: defaults_slot(slot)?,
            mime_slot,
        });
    }
    if let Some(slot) = action.strip_prefix("settings.defaults.scope.") {
        return Ok(SettingsAction::DefaultGroupScope(defaults_slot(slot)?));
    }
    if let Some(slot) = action.strip_prefix("settings.defaults.group.") {
        return Ok(SettingsAction::DefaultGroupConfirm(defaults_slot(slot)?));
    }
    if action == "settings.default-file-manager.cycle" {
        return Ok(SettingsAction::FileManagerCycle);
    }
    if action.starts_with("keyboard.") {
        return Ok(SettingsAction::NativeKeyEvent);
    }
    if let Some(tab) = action
        .strip_prefix("settings.page.")
        .and_then(AppearanceTab::parse)
    {
        return Ok(SettingsAction::AppearanceTab(tab));
    }
    if let Some(page) = action.strip_prefix("settings.page.").and_then(page) {
        return Ok(SettingsAction::Page(page));
    }
    if let Some(name) = action.strip_prefix("settings.accent.") {
        return accent_for_swatch(name)
            .map(SettingsAction::AccentSwatch)
            .ok_or_else(|| format!("unknown accent '{name}'"));
    }
    if let Some(edge) = action.strip_prefix("settings.taskbar.position.") {
        return match edge {
            "bottom" => Ok(SettingsAction::TaskbarEdge(PanelEdge::Bottom)),
            "top" => Ok(SettingsAction::TaskbarEdge(PanelEdge::Top)),
            "left" => Ok(SettingsAction::TaskbarEdge(PanelEdge::Left)),
            "right" => Ok(SettingsAction::TaskbarEdge(PanelEdge::Right)),
            _ => Err(format!("unknown panel edge '{edge}'")),
        };
    }
    if let Some(key) = action.strip_prefix("settings.toggle.") {
        return TOGGLE_KEYS
            .into_iter()
            .find(|known| *known == key)
            .map(SettingsAction::Toggle)
            .ok_or_else(|| format!("unknown toggle '{key}'"));
    }
    if let Some(rest) = action.strip_prefix("settings.color.") {
        return parse_color_preset(rest);
    }
    if let Some(rest) = action.strip_prefix("settings.picker.") {
        return parse_color_picker(rest);
    }
    if let Some(direction) = action
        .strip_prefix("settings.surface-outline-opacity.")
        .and_then(step)
    {
        return Ok(SettingsAction::PercentStep(
            "surfaceOutlineOpacity",
            direction,
        ));
    }
    if let Some(direction) = action
        .strip_prefix("settings.window-outline-opacity.")
        .and_then(step)
    {
        return Ok(SettingsAction::PercentStep(
            "windowOutlineOpacity",
            direction,
        ));
    }
    if let Some(direction) = action.strip_prefix("settings.surface-blur.").and_then(step) {
        return Ok(SettingsAction::PercentStep("surfaceBlurPercent", direction));
    }
    for (slug, key) in GLASS_STEP_KEYS {
        if let Some(direction) = action.strip_prefix(slug).and_then(step) {
            return Ok(SettingsAction::PercentStep(key, direction));
        }
    }
    match action {
        "settings.glass.dark" => return Ok(SettingsAction::GlassPreset(glass::DARK)),
        "settings.glass.light" => return Ok(SettingsAction::GlassPreset(glass::LIGHT)),
        "settings.glass.reset" => return Ok(SettingsAction::ResetGlass),
        "settings.search.focus" => return Ok(SettingsAction::SearchFocus),
        _ => {}
    }
    if let Some(direction) = action
        .strip_prefix("settings.surface-opacity.")
        .and_then(step)
    {
        return Ok(SettingsAction::PercentStep("surfaceOpacity", direction));
    }
    if let Some((slug, direction)) = action
        .strip_prefix("settings.")
        .and_then(|rest| rest.rsplit_once('.'))
        .filter(|(slug, _)| INTEGER_STEPPERS.iter().any(|row| row.slug == *slug))
    {
        let row = INTEGER_STEPPERS
            .iter()
            .find(|row| row.slug == slug)
            .ok_or_else(|| format!("unknown stepper '{slug}'"))?;
        let direction =
            step(direction).ok_or_else(|| format!("unknown step '{direction}' for {slug}"))?;
        return Ok(SettingsAction::IntegerStep {
            key: row.key,
            delta: i64::from(direction) * row.step,
            minimum: row.minimum,
            maximum: row.maximum,
        });
    }
    if let Some((slug, direction)) = action
        .strip_prefix("settings.")
        .and_then(|rest| rest.rsplit_once('.'))
        .filter(|(slug, _)| DECIMAL_STEPPERS.iter().any(|row| row.slug == *slug))
    {
        let row = DECIMAL_STEPPERS
            .iter()
            .find(|row| row.slug == slug)
            .ok_or_else(|| format!("unknown stepper '{slug}'"))?;
        let direction =
            step(direction).ok_or_else(|| format!("unknown step '{direction}' for {slug}"))?;
        return Ok(SettingsAction::DecimalStep {
            key: row.key,
            delta: i64::from(direction) * row.step,
            minimum: row.minimum,
            maximum: row.maximum,
        });
    }
    if let Some(mode) = action.strip_prefix("settings.zoom-follow.") {
        return ZOOM_FOLLOW_MODES
            .iter()
            .copied()
            .find(|allowed| *allowed == mode)
            .map(|allowed| SettingsAction::TextSelect {
                key: "zoomFollowMode",
                value: allowed,
            })
            .ok_or_else(|| format!("unknown zoom follow mode '{mode}'"));
    }
    if let Some(mode) = action.strip_prefix("settings.launch-feedback.animation.") {
        return LAUNCH_FEEDBACK_ANIMATIONS
            .iter()
            .copied()
            .find(|allowed| *allowed == mode)
            .map(|allowed| SettingsAction::TextSelect {
                key: "launchFeedbackAnimation",
                value: allowed,
            })
            .ok_or_else(|| format!("unknown launch feedback animation '{mode}'"));
    }
    if let Some(direction) = action
        .strip_prefix("settings.accent-opacity.")
        .and_then(step)
    {
        return Ok(SettingsAction::PercentStep("accentOpacity", direction));
    }
    if action == ANIMATION_SPEED_SLIDER {
        return Ok(SettingsAction::AnimationSpeedSlider);
    }
    if glass_slider(action).is_some() {
        return Ok(SettingsAction::GlassSlider);
    }
    if integer_slider(action).is_some() {
        return Ok(SettingsAction::IntegerSlider);
    }
    if action == DISPLAY_SCALE_SLIDER {
        return Ok(SettingsAction::DisplayScaleSlider);
    }
    if action == DISPLAY_BRIGHTNESS_SLIDER {
        return Ok(SettingsAction::DisplayBrightnessSlider);
    }
    if let Some(direction) = action
        .strip_prefix("settings.selection-opacity.")
        .and_then(step)
    {
        return Ok(SettingsAction::SelectionOpacity(direction));
    }
    if let Some(direction) = action.strip_prefix("settings.snap-opacity.").and_then(step) {
        return Ok(SettingsAction::SnapOpacity(direction));
    }
    if let Some(direction) = action
        .strip_prefix("settings.desktop-entry-size.")
        .and_then(step)
    {
        return Ok(SettingsAction::DesktopEntrySize(direction));
    }
    if let Some(direction) = action
        .strip_prefix("settings.dock.icon-size.")
        .and_then(step)
    {
        return Ok(SettingsAction::DockIconSize(direction));
    }
    if let Some(direction) = action.strip_prefix("settings.font-size.").and_then(step) {
        return Ok(SettingsAction::FontSize(direction));
    }
    if action == "settings.display.arrange.left" {
        return Ok(SettingsAction::DisplayArrange(display_layout::Side::Left));
    }
    if action == "settings.display.arrange.right" {
        return Ok(SettingsAction::DisplayArrange(display_layout::Side::Right));
    }
    if let Some(index) = action.strip_prefix("settings.display.canvas.") {
        return index
            .parse::<usize>()
            .map(|_| SettingsAction::DisplayCanvasNode)
            .map_err(|_| format!("invalid canvas node '{index}'"));
    }
    if let Some(slot) = action.strip_prefix("settings.font.pick.") {
        return match slot.parse::<usize>() {
            Ok(slot) if slot < crate::installed_fonts::FONT_ROW_SLOTS => {
                Ok(SettingsAction::FontPick(slot))
            }
            _ => Err(format!("invalid font row '{slot}'")),
        };
    }
    if let Some(slot) = action.strip_prefix("settings.display.select.") {
        return slot
            .parse::<usize>()
            .map(SettingsAction::DisplaySelect)
            .map_err(|_| format!("invalid display slot '{slot}'"));
    }
    if let Some(slot) = action.strip_prefix("settings.display.slot.") {
        return slot
            .parse::<usize>()
            .map(SettingsAction::DisplaySlot)
            .map_err(|_| format!("invalid display mode slot '{slot}'"));
    }
    if let Some(raw_mode) = action
        .strip_prefix("settings.display.begin.")
        .or_else(|| action.strip_prefix("settings.display.mode."))
    {
        return raw_mode
            .parse::<u64>()
            .map(|mode| SettingsAction::DisplayBegin(ModeId(mode)))
            .map_err(|_| format!("invalid display mode '{raw_mode}'"));
    }
    if action == "settings.display.primary" {
        return Ok(SettingsAction::DisplayPrimary);
    }
    if let Some(name) = action.strip_prefix("settings.display.rotation.") {
        return rotation_from_name(name)
            .map(SettingsAction::DisplayRotation)
            .ok_or_else(|| format!("invalid display rotation '{name}'"));
    }
    if let Some(percent) = action.strip_prefix("settings.display.scale.") {
        return percent
            .parse::<u16>()
            .map(SettingsAction::DisplayScale)
            .map_err(|_| format!("invalid display scale '{percent}'"));
    }
    if let Some(rest) = action.strip_prefix("settings.hotkey.") {
        let (slot, operation) = match rest.split_once('.') {
            Some((slot, "clear")) => (slot, HotkeyOperation::Clear),
            Some((slot, "reset")) => (slot, HotkeyOperation::Reset),
            Some(_) => return Err(format!("unknown hotkey operation '{rest}'")),
            None => (rest, HotkeyOperation::Capture),
        };
        let row = hotkey_row(slot).ok_or_else(|| format!("unknown hotkey row '{slot}'"))?;
        return Ok(SettingsAction::Hotkey(row.action, operation));
    }
    if let Some(uri) = about_uri(action) {
        return Ok(SettingsAction::OpenUri(uri));
    }
    if action == "about.updates" {
        return Ok(SettingsAction::UpdateCheck);
    }
    if let Some(rest) = action.strip_prefix("settings.theme.") {
        return parse_theme_action(rest);
    }
    if let Some((key, value)) = action
        .strip_prefix("settings.")
        .and_then(|rest| rest.split_once('.'))
        && let Some((row, values)) = ANIMATION_STYLE_ROWS.iter().find(|(row, _)| *row == key)
    {
        return values
            .iter()
            .find(|allowed| **allowed == value)
            .map(|allowed| SettingsAction::TextSelect {
                key: row,
                value: allowed,
            })
            .ok_or_else(|| format!("unknown animation style '{value}' for {key}"));
    }
    if let Some(size) = action.strip_prefix("settings.cursor.size.") {
        return integer_choice_action("cursorSize", &CURSOR_SIZE_CHOICES, size, "cursor size");
    }
    // Explicit choices, not a flip: a click on the active profile leaves it as it is.
    if action == "settings.pointer.profile.flat" {
        return Ok(SettingsAction::BooleanSelect {
            key: "pointerRawInput",
            value: true,
        });
    }
    if action == "settings.pointer.profile.adaptive" {
        return Ok(SettingsAction::BooleanSelect {
            key: "pointerRawInput",
            value: false,
        });
    }
    if let Some(ms) = action.strip_prefix("settings.pointer.doubleClick.") {
        return integer_choice_action(
            "pointerDoubleClickMs",
            &flamewm_api::settings::DOUBLE_CLICK_MS_CHOICES.map(i64::from),
            ms,
            "double-click time",
        );
    }
    if let Some(minutes) = action.strip_prefix("settings.lock.timeout.") {
        return integer_choice_action(
            "lockTimeoutMinutes",
            &LOCK_TIMEOUT_CHOICES,
            minutes,
            "lock timeout",
        );
    }
    match action {
        "settings.lock.clock.24h" => Ok(SettingsAction::TextSelect {
            key: "lockClockFormat",
            value: "24h",
        }),
        "settings.lock.clock.12h" => Ok(SettingsAction::TextSelect {
            key: "lockClockFormat",
            value: "12h",
        }),
        "settings.night-shift.mode.manual" => Ok(SettingsAction::TextSelect {
            key: "nightShiftMode",
            value: "manual",
        }),
        "settings.night-shift.mode.sunset" => Ok(SettingsAction::TextSelect {
            key: "nightShiftMode",
            value: "sunset",
        }),
        "settings.fullscreen.scaling.stretch" => Ok(SettingsAction::TextSelect {
            key: "fullscreenScaling",
            value: "stretch",
        }),
        "settings.fullscreen.scaling.fit" => Ok(SettingsAction::TextSelect {
            key: "fullscreenScaling",
            value: "fit",
        }),
        "settings.fullscreen.scaling.integer" => Ok(SettingsAction::TextSelect {
            key: "fullscreenScaling",
            value: "integer",
        }),
        "settings.taskbar.fill.solid" => Ok(SettingsAction::TextSelect {
            key: "taskbar.fill",
            value: "solid",
        }),
        "settings.taskbar.fill.gradient" => Ok(SettingsAction::TextSelect {
            key: "taskbar.fill",
            value: "gradient",
        }),
        "settings.taskbar.gradient-edge.auto" => Ok(SettingsAction::TextSelect {
            key: "taskbar.gradientEdge",
            value: "auto",
        }),
        "settings.taskbar.gradient-edge.top" => Ok(SettingsAction::TextSelect {
            key: "taskbar.gradientEdge",
            value: "top",
        }),
        "settings.taskbar.gradient-edge.bottom" => Ok(SettingsAction::TextSelect {
            key: "taskbar.gradientEdge",
            value: "bottom",
        }),
        "settings.taskbar.gradient-edge.left" => Ok(SettingsAction::TextSelect {
            key: "taskbar.gradientEdge",
            value: "left",
        }),
        "settings.taskbar.gradient-edge.right" => Ok(SettingsAction::TextSelect {
            key: "taskbar.gradientEdge",
            value: "right",
        }),
        "settings.dock.corner.rounded" => Ok(SettingsAction::TextSelect {
            key: "dock.cornerStyle",
            value: "rounded",
        }),
        "settings.dock.corner.squared" => Ok(SettingsAction::TextSelect {
            key: "dock.cornerStyle",
            value: "squared",
        }),
        "settings.dock.position.bottom" => Ok(SettingsAction::TextSelect {
            key: "dock.position",
            value: "bottom",
        }),
        "settings.dock.position.left" => Ok(SettingsAction::TextSelect {
            key: "dock.position",
            value: "left",
        }),
        "settings.dock.position.right" => Ok(SettingsAction::TextSelect {
            key: "dock.position",
            value: "right",
        }),
        "settings.dock.position.top" => Ok(SettingsAction::TextSelect {
            key: "dock.position",
            value: "top",
        }),
        "settings.dock.pinned.clear" => Ok(SettingsAction::TextSelect {
            key: "dock.pinned",
            value: "",
        }),
        "settings.taskbar.style.classic" => Ok(SettingsAction::TextSelect {
            key: "taskbarStyle",
            value: "classic",
        }),
        "settings.taskbar.style.floating" => Ok(SettingsAction::TextSelect {
            key: "taskbarStyle",
            value: "floating",
        }),
        "settings.taskbar.clock.24h" => Ok(SettingsAction::TextSelect {
            key: "taskbarClockFormat",
            value: "24h",
        }),
        "settings.taskbar.clock.12h" => Ok(SettingsAction::TextSelect {
            key: "taskbarClockFormat",
            value: "12h",
        }),
        "settings.taskbar.middleClick.none" => Ok(SettingsAction::TextSelect {
            key: "taskbarMiddleClickAction",
            value: "none",
        }),
        "settings.taskbar.middleClick.close" => Ok(SettingsAction::TextSelect {
            key: "taskbarMiddleClickAction",
            value: "close",
        }),
        "settings.taskbar.middleClick.newInstance" => Ok(SettingsAction::TextSelect {
            key: "taskbarMiddleClickAction",
            value: "newInstance",
        }),
        "settings.taskbar.middleClick.toggleMinimized" => Ok(SettingsAction::TextSelect {
            key: "taskbarMiddleClickAction",
            value: "toggleMinimized",
        }),
        "settings.weather.units.celsius" => Ok(SettingsAction::TextSelect {
            key: "weatherUnits",
            value: "celsius",
        }),
        "settings.weather.units.fahrenheit" => Ok(SettingsAction::TextSelect {
            key: "weatherUnits",
            value: "fahrenheit",
        }),
        "settings.weather.license" => Ok(SettingsAction::OpenUri(
            "https://creativecommons.org/licenses/by/4.0/",
        )),
        "settings.assistant.key.focus" => Ok(SettingsAction::ApiKeyFocus),
        "settings.assistant.key.reset" => Ok(SettingsAction::ApiKeyReset),
        "settings.exclusions.focus" => Ok(SettingsAction::ExclusionsFocus),
        "settings.assistant.open" => Ok(SettingsAction::AssistantOpen),
        value if value.starts_with("settings.usage.refresh.") => integer_choice_action(
            "usage.refreshSeconds",
            &[60, 300, 900, 1800],
            &value["settings.usage.refresh.".len()..],
            "usage refresh interval",
        ),
        "settings.weather.location.clear" => Ok(SettingsAction::TextSelect {
            key: "weatherLocation",
            value: "",
        }),
        "settings.wallpaper.fit" => Ok(SettingsAction::TextCycle {
            key: "wallpaperFit",
            values: &WALLPAPER_FITS,
        }),
        "settings.screensaver.mode.ribbons" => Ok(SettingsAction::TextSelect {
            key: "screensaverMode",
            value: "ribbons",
        }),
        "settings.screensaver.mode.off" => Ok(SettingsAction::TextSelect {
            key: "screensaverMode",
            value: "off",
        }),
        "settings.lock.background.choose" => Ok(SettingsAction::LockBackgroundChoose),
        "settings.lock.background.clear" => Ok(SettingsAction::LockBackgroundClear),
        "settings.lock.background.default" => Ok(SettingsAction::LockBackgroundDefault),
        "settings.avatar.choose" => Ok(SettingsAction::AvatarChoose),
        "settings.avatar.clear" => Ok(SettingsAction::AvatarClear),
        "settings.lock.preview" => Ok(SettingsAction::LockPreview),
        "settings.screensaver.preview" => Ok(SettingsAction::ScreensaverPreview),
        "settings.wallpaper.choose" => Ok(SettingsAction::WallpaperChoose),
        "settings.wallpaper.default" => Ok(SettingsAction::WallpaperDefault),
        "settings.wallpaper.clear" => Ok(SettingsAction::WallpaperClear),
        "settings.taskbar.position" => Ok(SettingsAction::TaskbarEdgeCycle),
        "settings.taskbar.size" => Ok(SettingsAction::TaskbarSizeCycle),
        "settings.font.family" => Ok(SettingsAction::FontFamilyStep(1)),
        "settings.font.family.prev" => Ok(SettingsAction::FontFamilyStep(-1)),
        "settings.font.search.focus" => Ok(SettingsAction::FontSearchFocus),
        "settings.font.rescan" => Ok(SettingsAction::FontRescan),
        "settings.font.page.prev" => Ok(SettingsAction::FontPage(-1)),
        "settings.font.page.next" => Ok(SettingsAction::FontPage(1)),
        "settings.decoration.rounded" => Ok(SettingsAction::TextSelect {
            key: "decoration",
            value: "rounded",
        }),
        "settings.appearance.apps.dark" => Ok(SettingsAction::TextSelect {
            key: "appearance",
            value: "dark",
        }),
        "settings.appearance.apps.light" => Ok(SettingsAction::TextSelect {
            key: "appearance",
            value: "light",
        }),
        "settings.decoration.squared" => Ok(SettingsAction::TextSelect {
            key: "decoration",
            value: "squared",
        }),
        "settings.appearance-style.default" => Ok(SettingsAction::TextSelect {
            key: "appearanceStyle",
            value: "default",
        }),
        "settings.appearance-style.inir" => Ok(SettingsAction::TextSelect {
            key: "appearanceStyle",
            value: "inir",
        }),
        "settings.taskbar.material.blur-only" => Ok(SettingsAction::TextSelect {
            key: "taskbarMaterialMode",
            value: "blur-only",
        }),
        "settings.taskbar.material.inherit" => Ok(SettingsAction::TextSelect {
            key: "taskbarMaterialMode",
            value: "inherit",
        }),
        "settings.taskbar.material.custom-tint" => Ok(SettingsAction::TextSelect {
            key: "taskbarMaterialMode",
            value: "custom-tint",
        }),
        "settings.render-backend.cpu" => Ok(SettingsAction::TextSelect {
            key: "renderBackend",
            value: "cpu",
        }),
        // Disabled in the markup until Vulkan is built (phase 4).
        "settings.render-backend.vulkan" => Ok(SettingsAction::RenderBackendUnavailable),
        "settings.render-backend.check" => Ok(SettingsAction::RenderBackendCheck),
        "settings.render-backend.opengl" => Ok(SettingsAction::TextSelect {
            key: "renderBackend",
            value: "opengl",
        }),
        "settings.start-icon.choose" => Ok(SettingsAction::StartIconChoose),
        "settings.start-icon.clear" => Ok(SettingsAction::StartIconClear),
        "settings.titlebar.button-style.circle" => Ok(SettingsAction::TextSelect {
            key: "titlebarButtonStyle",
            value: "circle",
        }),
        "settings.titlebar.button-style.square" => Ok(SettingsAction::TextSelect {
            key: "titlebarButtonStyle",
            value: "square",
        }),
        "settings.display.keep" => Ok(SettingsAction::DisplayKeep),
        "settings.display.revert" => Ok(SettingsAction::DisplayRevert),
        // The Taskbar output pager shares the Displays output cursor.
        "settings.display.outputs.prev" => Ok(SettingsAction::OutputPage(PageStep::Prev)),
        "settings.display.outputs.next" => Ok(SettingsAction::OutputPage(PageStep::Next)),
        "settings.display.modes.prev" => Ok(SettingsAction::ModePage(PageStep::Prev)),
        "settings.display.modes.next" => Ok(SettingsAction::ModePage(PageStep::Next)),
        "settings.display.resolution.prev" => {
            Ok(SettingsAction::DisplayResolutionStep(PageStep::Prev))
        }
        "settings.display.resolution.next" => {
            Ok(SettingsAction::DisplayResolutionStep(PageStep::Next))
        }
        "settings.display.refresh.prev" => Ok(SettingsAction::DisplayRefreshStep(PageStep::Prev)),
        "settings.display.refresh.next" => Ok(SettingsAction::DisplayRefreshStep(PageStep::Next)),
        _ => Err(format!("unknown settings action '{action}'")),
    }
}

fn rotation_from_name(name: &str) -> Option<flamewm_api::display::Rotation> {
    use flamewm_api::display::Rotation;
    Some(match name {
        "normal" => Rotation::Normal,
        "left" => Rotation::Left,
        "right" => Rotation::Right,
        "inverted" => Rotation::Inverted,
        _ => return None,
    })
}
