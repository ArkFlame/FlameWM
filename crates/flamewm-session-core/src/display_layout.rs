//! Persistent per-output display layout, keyed by the set of connected outputs.
//!
//! Format v3 stores one block per connected output set, separated by a blank line:
//!
//! ```text
//! layout=3
//! DP-1 mode=2560x1440 rate=143981 pos=0x0
//! HDMI-1 mode=1920x1080 rate=60000 pos=2560x0 primary
//!
//! eDP-1 mode=1920x1200 rate=60000 pos=0x0 primary
//! ```
//!
//! The block key is the set of connectors, so a layout saved with two monitors is
//! restored when exactly those two are present and adapted when only a subset is.
//! Files written before v3 ([`super::display_order`] `left=`/`right=` pairs and the
//! `order=` list) still load as one order-only layout, which restores the old
//! left-to-right chain.
//!
//! This module is pure except for [`preference_path`], [`load_store`],
//! [`save_store`] and [`store_layout`]; planning and argument construction never touch the X
//! server. The lid is an input: callers pass the `UPower` reading through [`lid_state_from`].

use std::collections::BTreeSet;

use flamewm_api::display::Rotation;

pub use super::display_order::{MAX_OUTPUTS, connector_safe, preference_path};

/// Remembered output sets. Enough for dock, home and lid-closed variants of one machine.
pub const MAX_LAYOUTS: usize = 8;
/// Largest accepted layout file; a valid file with every block full stays far below.
pub const MAX_FILE_BYTES: u64 = 64 * 1024;
/// Accepted modes are XRandR modes, which never exceed this dimension.
const MAX_MODE_DIMENSION: u16 = 16_384;
/// Positions are non-negative `xrandr --pos` values.
const MAX_POSITION: i32 = 32_767;
/// Upper bound on a stored refresh rate (1 kHz), so a corrupt file cannot reach xrandr.
pub const MAX_REFRESH_MILLIHZ: u32 = 1_000_000;
/// A saved rate may differ from the server's by rounding only.
const REFRESH_TOLERANCE_MILLIHZ: u32 = 500;
/// Modes remembered per output while parsing `xrandr` output.
const MAX_MODES_PER_OUTPUT: usize = 256;
/// Refresh rates remembered per mode.
const MAX_REFRESHES_PER_MODE: usize = 32;

/// One XRandR mode size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeSize {
    pub width: u16,
    pub height: u16,
}

impl ModeSize {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (width, height) = text.split_once('x')?;
        let dimension = |value: &str| {
            (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
                .then(|| value.parse::<u16>().ok())
                .flatten()
                .filter(|value| (1..=MAX_MODE_DIMENSION).contains(value))
        };
        Some(Self {
            width: dimension(width)?,
            height: dimension(height)?,
        })
    }

    #[must_use]
    pub fn argument(self) -> String {
        format!("{}x{}", self.width, self.height)
    }

    /// Mode size from authoritative pixels, bounded like the parsed format.
    #[must_use]
    pub fn from_pixels(width: i32, height: i32) -> Option<Self> {
        let axis = |value: i32| {
            u16::try_from(value)
                .ok()
                .filter(|value| (1..=MAX_MODE_DIMENSION).contains(value))
        };
        Some(Self {
            width: axis(width)?,
            height: axis(height)?,
        })
    }
}

/// One output in a saved layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedOutput {
    pub connector: String,
    pub mode: Option<ModeSize>,
    pub refresh_millihz: Option<u32>,
    pub rotation: Rotation,
    /// Absolute top-left in the desktop. `None` in order-only layouts, which chain instead.
    pub position: Option<(i32, i32)>,
    pub primary: bool,
}

impl SavedOutput {
    /// The bounds `parse_record` enforces, checked on the writer side too.
    fn in_bounds(&self) -> bool {
        let mode_ok = self.mode.is_none_or(|mode| {
            (1..=MAX_MODE_DIMENSION).contains(&mode.width)
                && (1..=MAX_MODE_DIMENSION).contains(&mode.height)
        });
        let rate_ok = self
            .refresh_millihz
            .is_none_or(|rate| (1..=MAX_REFRESH_MILLIHZ).contains(&rate));
        let position_ok = self.position.is_none_or(|(x, y)| {
            (0..=MAX_POSITION).contains(&x) && (0..=MAX_POSITION).contains(&y)
        });
        connector_safe(&self.connector) && mode_ok && rate_ok && position_ok
    }

    fn line(&self) -> String {
        let mut line = self.connector.clone();
        if let Some(mode) = self.mode {
            line.push_str(" mode=");
            line.push_str(&mode.argument());
        }
        if let Some(refresh) = self.refresh_millihz {
            line.push_str(&format!(" rate={refresh}"));
        }
        if self.rotation != Rotation::Normal {
            line.push_str(" rotate=");
            line.push_str(rotation_word(self.rotation));
        }
        if let Some((x, y)) = self.position {
            line.push_str(&format!(" pos={x}x{y}"));
        }
        if self.primary {
            line.push_str(" primary");
        }
        line
    }
}

/// Saved outputs for one connected output set, in left-to-right order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SavedLayout {
    pub outputs: Vec<SavedOutput>,
}

impl SavedLayout {
    /// Set of connectors; this is the key that chooses a layout for the current outputs.
    #[must_use]
    pub fn key(&self) -> Vec<String> {
        let mut connectors: Vec<String> = self
            .outputs
            .iter()
            .map(|output| output.connector.clone())
            .collect();
        connectors.sort();
        connectors
    }

    /// Order-only layout written before v3: no mode, rotation or explicit position.
    #[must_use]
    pub fn is_order_only(&self) -> bool {
        self.outputs
            .iter()
            .all(|output| output.mode.is_none() && output.position.is_none())
    }

    /// Layout for a legacy connector order, chained left to right like the old restore.
    #[must_use]
    pub fn from_order(order: &[String]) -> Option<Self> {
        if order.is_empty() || order.len() > MAX_OUTPUTS {
            return None;
        }
        let mut connectors = BTreeSet::new();
        if !order
            .iter()
            .all(|connector| connector_safe(connector) && connectors.insert(connector))
        {
            return None;
        }
        Some(Self {
            outputs: order
                .iter()
                .map(|connector| SavedOutput {
                    connector: connector.clone(),
                    mode: None,
                    refresh_millihz: None,
                    rotation: Rotation::Normal,
                    position: None,
                    primary: false,
                })
                .collect(),
        })
    }

    fn primary_connector(&self) -> Option<&str> {
        self.outputs
            .iter()
            .find(|output| output.primary)
            .map(|output| output.connector.as_str())
    }

    /// True when every field is within the format bounds and connectors are unique. A value
    /// outside the bounds would be written but then rejected by the parser, dropping the block.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.outputs.iter().all(SavedOutput::in_bounds)
            && layout_from_records(self.outputs.clone()).is_some()
    }
}

/// Every saved layout, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LayoutStore {
    pub layouts: Vec<SavedLayout>,
}

impl LayoutStore {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.layouts.is_empty()
    }

    /// Reads v3, and falls back to the legacy order formats when the header is absent.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let first = text.lines().map(str::trim).find(|line| !line.is_empty());
        if !first.is_some_and(|line| line.starts_with("layout=")) {
            return super::display_order::parse_order(text)
                .and_then(|order| SavedLayout::from_order(&order))
                .map(|layout| Self {
                    layouts: vec![layout],
                })
                .unwrap_or_default();
        }
        let mut store = Self::default();
        let mut records: Vec<SavedOutput> = Vec::new();
        let mut block_invalid = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with("layout=") {
                continue;
            }
            if line.is_empty() || line.starts_with('#') {
                if !block_invalid
                    && let Some(layout) = layout_from_records(std::mem::take(&mut records))
                {
                    store.remember(layout);
                }
                records.clear();
                block_invalid = false;
                continue;
            }
            if block_invalid {
                continue;
            }
            match parse_record(line) {
                Some(record) if records.len() < MAX_OUTPUTS => records.push(record),
                _ => block_invalid = true,
            }
        }
        if !block_invalid && let Some(layout) = layout_from_records(records) {
            store.remember(layout);
        }
        store
    }

    /// Replaces the layout for the same connector set, keeping the newest last.
    pub fn remember(&mut self, layout: SavedLayout) {
        let key = layout.key();
        if let Some(index) = self
            .layouts
            .iter()
            .position(|existing| existing.key() == key)
        {
            self.layouts.remove(index);
        }
        self.layouts.push(layout);
        if self.layouts.len() > MAX_LAYOUTS {
            let excess = self.layouts.len() - MAX_LAYOUTS;
            self.layouts.drain(..excess);
        }
    }

    #[must_use]
    pub fn serialized(&self) -> String {
        let mut text = String::from("layout=3\n");
        for (index, layout) in self.layouts.iter().enumerate() {
            if index > 0 {
                text.push('\n');
            }
            for output in &layout.outputs {
                text.push_str(&output.line());
                text.push('\n');
            }
        }
        text
    }
}

fn layout_from_records(records: Vec<SavedOutput>) -> Option<SavedLayout> {
    if records.is_empty() || records.len() > MAX_OUTPUTS {
        return None;
    }
    let mut connectors = BTreeSet::new();
    let mut primaries = 0;
    for record in &records {
        if !connectors.insert(record.connector.as_str()) {
            return None;
        }
        primaries += u32::from(record.primary);
    }
    (primaries <= 1).then_some(SavedLayout { outputs: records })
}

fn parse_record(line: &str) -> Option<SavedOutput> {
    let mut tokens = line.split_whitespace();
    let connector = tokens.next()?;
    if !connector_safe(connector) {
        return None;
    }
    let mut output = SavedOutput {
        connector: connector.to_owned(),
        mode: None,
        refresh_millihz: None,
        rotation: Rotation::Normal,
        position: None,
        primary: false,
    };
    for token in tokens {
        if token == "primary" {
            output.primary = true;
            continue;
        }
        // Unknown keys stay forward compatible: a newer writer must not invalidate the file.
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        match key {
            "mode" => output.mode = Some(ModeSize::parse(value)?),
            "rate" => {
                output.refresh_millihz = Some(
                    value
                        .parse::<u32>()
                        .ok()
                        .filter(|rate| (1..=MAX_REFRESH_MILLIHZ).contains(rate))?,
                );
            }
            "rotate" => output.rotation = parse_rotation(value)?,
            "pos" => output.position = Some(parse_position(value)?),
            _ => {}
        }
    }
    if output.refresh_millihz.is_some() && output.mode.is_none() {
        output.refresh_millihz = None;
    }
    Some(output)
}

fn parse_rotation(value: &str) -> Option<Rotation> {
    match value {
        "normal" => Some(Rotation::Normal),
        "left" => Some(Rotation::Left),
        "right" => Some(Rotation::Right),
        "inverted" => Some(Rotation::Inverted),
        _ => None,
    }
}

fn rotation_word(rotation: Rotation) -> &'static str {
    match rotation {
        Rotation::Normal => "normal",
        Rotation::Left => "left",
        Rotation::Right => "right",
        Rotation::Inverted => "inverted",
    }
}

fn parse_position(value: &str) -> Option<(i32, i32)> {
    let (x, y) = value.split_once('x')?;
    let axis = |value: &str| {
        (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
            .then(|| value.parse::<i32>().ok())
            .flatten()
            .filter(|value| (0..=MAX_POSITION).contains(value))
    };
    Some((axis(x)?, axis(y)?))
}

/// Lid state at restore time. Unknown still restores the saved layout unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LidState {
    Unknown,
    Open,
    Closed,
}

/// Maps the `UPower` `LidIsClosed` reading. No reading yet (or no `UPower`) is `Unknown`.
#[must_use]
pub const fn lid_state_from(closed: Option<bool>) -> LidState {
    match closed {
        Some(true) => LidState::Closed,
        Some(false) => LidState::Open,
        None => LidState::Unknown,
    }
}

/// Internal panels are the outputs a closed lid hides. XRandR names them by prefix.
#[must_use]
pub fn internal_connector(connector: &str) -> bool {
    const PREFIXES: [&str; 4] = ["eDP", "EDP", "LVDS", "DSI"];
    PREFIXES.iter().any(|prefix| connector.starts_with(prefix))
}

/// One mode the server lists for an output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueriedMode {
    pub size: ModeSize,
    pub refresh_millihz: Vec<u32>,
}

/// One output from `xrandr` output, with the state needed to validate a saved mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueriedOutput {
    pub connector: String,
    pub connected: bool,
    pub active: bool,
    pub modes: Vec<QueriedMode>,
}

/// Snapshot of `xrandr` output: connectors, their state and their modes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DisplayQuery {
    pub outputs: Vec<QueriedOutput>,
}

impl DisplayQuery {
    /// Reads the plain `xrandr` listing (no `--query`, which omits modes).
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut outputs: Vec<QueriedOutput> = Vec::new();
        let mut current: Option<usize> = None;
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if line.starts_with(' ') || line.starts_with('\t') {
                let Some(index) = current else {
                    continue;
                };
                let Some(mode) = QueriedMode::parse(line) else {
                    continue;
                };
                if let Some(output) = outputs.get_mut(index)
                    && output.modes.len() < MAX_MODES_PER_OUTPUT
                {
                    output.modes.push(mode);
                }
                continue;
            }
            current = None;
            let mut tokens = line.split_whitespace();
            let Some(connector) = tokens.next() else {
                continue;
            };
            let Some(state) = tokens.next() else {
                continue;
            };
            let connected = match state {
                "connected" => true,
                "disconnected" | "unknown" => false,
                _ => continue,
            };
            if !connector_safe(connector) {
                continue;
            }
            // A CRTC geometry token follows the optional `primary` marker; a disabled output
            // prints its rotation flags instead. Only a geometry means the output is active.
            let active = tokens
                .find(|token| token.starts_with('(') || token.contains('+'))
                .is_some_and(|token| {
                    token
                        .bytes()
                        .next()
                        .is_some_and(|first| first.is_ascii_digit())
                });
            current = Some(outputs.len());
            outputs.push(QueriedOutput {
                connector: connector.to_owned(),
                connected,
                active,
                modes: Vec::new(),
            });
        }
        Self { outputs }
    }

    #[must_use]
    pub fn output(&self, connector: &str) -> Option<&QueriedOutput> {
        self.outputs
            .iter()
            .find(|output| output.connector == connector)
    }

    #[must_use]
    pub fn connected_connectors(&self) -> Vec<String> {
        self.outputs
            .iter()
            .filter(|output| output.connected)
            .map(|output| output.connector.clone())
            .collect()
    }

    #[must_use]
    pub fn internal_connectors(&self) -> Vec<String> {
        self.outputs
            .iter()
            .filter(|output| output.connected && internal_connector(&output.connector))
            .map(|output| output.connector.clone())
            .collect()
    }

    #[must_use]
    pub fn is_active(&self, connector: &str) -> bool {
        self.output(connector).is_some_and(|output| output.active)
    }

    #[must_use]
    pub fn supports_mode(&self, connector: &str, size: ModeSize) -> bool {
        self.output(connector)
            .is_some_and(|output| output.modes.iter().any(|mode| mode.size == size))
    }

    /// Closest listed rate for `size` within rounding tolerance; this is the value to pass.
    #[must_use]
    pub fn matched_rate(&self, connector: &str, size: ModeSize, wanted: u32) -> Option<u32> {
        let output = self.output(connector)?;
        let mode = output.modes.iter().find(|mode| mode.size == size)?;
        mode.refresh_millihz
            .iter()
            .copied()
            .filter(|rate| rate.abs_diff(wanted) <= REFRESH_TOLERANCE_MILLIHZ)
            .min_by_key(|rate| rate.abs_diff(wanted))
    }
}

impl QueriedMode {
    fn parse(line: &str) -> Option<Self> {
        let mut tokens = line.split_whitespace();
        let size = ModeSize::parse(tokens.next()?)?;
        let mut refresh_millihz = Vec::new();
        for token in tokens {
            let Some(rate) = parse_refresh_hz(token) else {
                continue;
            };
            if !refresh_millihz.contains(&rate) && refresh_millihz.len() < MAX_REFRESHES_PER_MODE {
                refresh_millihz.push(rate);
            }
        }
        Some(Self {
            size,
            refresh_millihz,
        })
    }
}

/// `60.00*+` from the mode list to millihertz, rejecting anything that is not a rate.
fn parse_refresh_hz(token: &str) -> Option<u32> {
    let trimmed = token.trim_end_matches(['*', '+', '!', 'R', 'i']);
    let (whole, fraction) = trimmed.split_once('.')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || !digits(fraction) || fraction.len() > 3 {
        return None;
    }
    // Scale the fraction to thousandths: "5" is 500, "94" is 940, "981" is 981.
    let scale = match fraction.len() {
        1 => 100,
        2 => 10,
        _ => 1,
    };
    let millihz = whole
        .parse::<u32>()
        .ok()?
        .checked_mul(1000)?
        .checked_add(fraction.parse::<u32>().ok()? * scale)?;
    (1..=MAX_REFRESH_MILLIHZ)
        .contains(&millihz)
        .then_some(millihz)
}

/// One output of a restore plan, already reduced to what the server accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedOutput {
    pub connector: String,
    pub mode: Option<ModeSize>,
    pub refresh_millihz: Option<u32>,
    pub rotation: Rotation,
    pub position: Option<(i32, i32)>,
    pub primary: bool,
}

/// Outputs to configure, outputs to switch off (a shut internal panel) and internal panels the
/// saved layout does not list, to switch on when they are off.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestorePlan {
    pub outputs: Vec<PlannedOutput>,
    pub disable: Vec<String>,
    pub enable: Vec<String>,
}

impl RestorePlan {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.outputs.is_empty() && self.disable.is_empty() && self.enable.is_empty()
    }
}

/// Chooses the saved layout with the most connected outputs, preferring an exact set, and
/// drops outputs that are no longer present. A closed lid removes the internal panel and
/// switches it off whenever an external output remains, then normalizes the group origin. An
/// internal panel the layout does not list is planned under `enable`, unless the lid hides it.
#[must_use]
pub fn plan_restore(
    store: &LayoutStore,
    connected: &[String],
    lid: LidState,
    internal: &[String],
) -> Option<RestorePlan> {
    let available: BTreeSet<&str> = connected.iter().map(String::as_str).collect();
    let internal: BTreeSet<&str> = internal.iter().map(String::as_str).collect();
    let mut best: Option<(usize, usize, &SavedLayout)> = None;
    for layout in &store.layouts {
        let present = layout
            .outputs
            .iter()
            .filter(|output| available.contains(output.connector.as_str()))
            .count();
        if present == 0 {
            continue;
        }
        let exact = usize::from(present == layout.outputs.len() && present == available.len());
        if best.is_none_or(|(best_exact, best_present, _)| {
            (exact, present) >= (best_exact, best_present)
        }) {
            best = Some((exact, present, layout));
        }
    }
    let mut outputs: Vec<PlannedOutput> = best.map_or_else(Vec::new, |(_, _, layout)| {
        layout
            .outputs
            .iter()
            .filter(|saved| available.contains(saved.connector.as_str()))
            .map(|saved| PlannedOutput {
                connector: saved.connector.clone(),
                mode: saved.mode,
                refresh_millihz: saved.refresh_millihz,
                rotation: saved.rotation,
                position: saved.position,
                primary: saved.primary,
            })
            .collect()
    });
    let saved_primary = best.is_some_and(|(_, _, layout)| layout.primary_connector().is_some());
    let listed: BTreeSet<&str> = outputs
        .iter()
        .map(|output| output.connector.as_str())
        .collect();
    let enable: Vec<String> = connected
        .iter()
        .filter(|connector| {
            internal.contains(connector.as_str()) && !listed.contains(connector.as_str())
        })
        .cloned()
        .collect();
    // A shut lid hides every built-in panel while any other output is connected. `arguments_for`
    // keeps the panel on when nothing else would stay lit, so the desktop is never dark.
    let mut disable: Vec<String> = Vec::new();
    if lid == LidState::Closed
        && connected
            .iter()
            .any(|connector| !internal.contains(connector.as_str()))
    {
        disable = connected
            .iter()
            .filter(|connector| internal.contains(connector.as_str()))
            .cloned()
            .collect();
        outputs.retain(|output| !internal.contains(output.connector.as_str()));
    }
    let enable: Vec<String> = enable
        .into_iter()
        .filter(|connector| !disable.contains(connector))
        .collect();
    if outputs.is_empty() && enable.is_empty() && disable.is_empty() {
        return None;
    }
    // The saved primary may be the panel switched off above; promote the first remaining
    // output so windows keep following a visible primary.
    if saved_primary
        && !outputs.iter().any(|output| output.primary)
        && let Some(first) = outputs.first_mut()
    {
        first.primary = true;
    }
    // Drop the gap the excluded output left: positions are relative to the group origin.
    if outputs.iter().all(|output| output.position.is_some()) {
        let min_x = outputs
            .iter()
            .filter_map(|output| output.position.map(|position| position.0))
            .min()
            .unwrap_or(0);
        let min_y = outputs
            .iter()
            .filter_map(|output| output.position.map(|position| position.1))
            .min()
            .unwrap_or(0);
        for output in &mut outputs {
            if let Some((x, y)) = output.position {
                output.position = Some((x - min_x, y - min_y));
            }
        }
    } else {
        for output in &mut outputs {
            output.position = None;
        }
    }
    Some(RestorePlan {
        outputs,
        disable,
        enable,
    })
}

/// The complete `xrandr` argument list for a plan, or `None` when nothing would change.
/// A saved mode is applied only when the server lists it; an unknown rate falls back to the
/// saved size alone. An order-only plan keeps the old left-to-right chain and needs every
/// output active, exactly like the restore it replaces.
#[must_use]
pub fn arguments_for(plan: &RestorePlan, query: &DisplayQuery) -> Option<Vec<String>> {
    let chain = plan.outputs.iter().all(|output| output.position.is_none());
    if chain
        && plan
            .outputs
            .iter()
            .any(|output| !query.is_active(&output.connector))
    {
        return None;
    }
    let mut arguments: Vec<String> = Vec::new();
    let mut lit = false;
    let mut previous: Option<&str> = None;
    for output in &plan.outputs {
        let mode = output
            .mode
            .filter(|size| query.supports_mode(&output.connector, *size));
        let active = query.is_active(&output.connector);
        if mode.is_none() && !active {
            // Neither a listed mode nor a live CRTC: xrandr cannot address this output.
            continue;
        }
        lit = true;
        let mut options: Vec<String> = Vec::new();
        if let Some(size) = mode {
            options.push("--mode".to_owned());
            options.push(size.argument());
            if let Some(rate) = output.refresh_millihz
                && let Some(actual) = query.matched_rate(&output.connector, size, rate)
            {
                options.push("--rate".to_owned());
                options.push(rate_argument(actual));
            }
        }
        if output.rotation != Rotation::Normal {
            options.push("--rotate".to_owned());
            options.push(rotation_word(output.rotation).to_owned());
        }
        match output.position {
            Some((x, y)) => {
                options.push("--pos".to_owned());
                options.push(format!("{x}x{y}"));
            }
            None => {
                if let Some(previous) = previous {
                    options.push("--right-of".to_owned());
                    options.push(previous.to_owned());
                }
            }
        }
        if output.primary {
            options.push("--primary".to_owned());
        }
        if !options.is_empty() {
            arguments.push("--output".to_owned());
            arguments.push(output.connector.clone());
            arguments.extend(options);
        }
        previous = Some(output.connector.as_str());
    }
    // An internal panel the layout does not list comes on only while it is off: a live output
    // the user arranged is never moved by a restore.
    for connector in &plan.enable {
        if query.is_active(connector) {
            continue;
        }
        arguments.extend([
            "--output".to_owned(),
            connector.clone(),
            "--auto".to_owned(),
        ]);
        if let Some(previous) = previous {
            arguments.extend(["--right-of".to_owned(), previous.to_owned()]);
        }
        previous = Some(connector.as_str());
        lit = true;
    }
    // xrandr applies one call atomically: switching a panel off is only safe while another
    // output stays lit, otherwise the whole desktop goes dark. A live output the plan does not
    // switch off counts as lit.
    let stays_lit = query
        .connected_connectors()
        .iter()
        .any(|connector| query.is_active(connector) && !plan.disable.contains(connector));
    if !lit && !stays_lit {
        return None;
    }
    let mut disables: Vec<String> = Vec::new();
    for connector in &plan.disable {
        if !query.is_active(connector) {
            continue;
        }
        disables.extend(["--output".to_owned(), connector.clone(), "--off".to_owned()]);
    }
    disables.extend(arguments);
    (!disables.is_empty()).then_some(disables)
}

/// Everything the login path needs: pick the saved layout, adapt it, and build the argv.
#[must_use]
pub fn restore_arguments(
    store: &LayoutStore,
    query: &DisplayQuery,
    lid: LidState,
) -> Option<Vec<String>> {
    let plan = plan_restore(
        store,
        &query.connected_connectors(),
        lid,
        &query.internal_connectors(),
    )?;
    arguments_for(&plan, query)
}

fn rate_argument(millihz: u32) -> String {
    let whole = millihz / 1000;
    let fraction = millihz % 1000;
    if fraction == 0 {
        format!("{whole}")
    } else if fraction % 100 == 0 {
        format!("{whole}.{}", fraction / 100)
    } else if fraction % 10 == 0 {
        format!("{whole}.{:02}", fraction / 10)
    } else {
        format!("{whole}.{fraction:03}")
    }
}

/// Replaces the saved layout for the same output set, keeping every other set. The load and the
/// save run under one exclusive lock, so two writers cannot each save a store that lacks the
/// other's layout.
pub fn store_layout(layout: SavedLayout) -> Result<(), String> {
    if !layout.is_valid() {
        return Err("invalid display layout".to_owned());
    }
    let _lock = lock_store()?;
    let mut store = load_store();
    store.remember(layout);
    save_store(&store)
}

/// Exclusive lock on the sibling `display-order.lock`; released when the returned file drops.
/// Blocking is bounded by one load-modify-save, so waiting here is brief.
fn lock_store() -> Result<std::fs::File, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let dest = preference_path().ok_or("XDG config directory unavailable")?;
    let parent = dest.parent().ok_or("invalid config directory")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(dest.with_extension("lock"))
        .map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    Ok(lock)
}

/// Saved layouts, or an empty store when the file is absent or unreadable.
#[must_use]
pub fn load_store() -> LayoutStore {
    super::display_order::read_preference(MAX_FILE_BYTES)
        .map(|text| LayoutStore::parse(&text))
        .unwrap_or_default()
}

pub fn save_store(store: &LayoutStore) -> Result<(), String> {
    let dest = preference_path().ok_or("XDG config directory unavailable")?;
    super::display_order::write_preference_atomic("display-layout", &dest, &store.serialized())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    fn output(connector: &str, size: (u16, u16), position: (i32, i32)) -> SavedOutput {
        SavedOutput {
            connector: connector.to_owned(),
            mode: Some(ModeSize {
                width: size.0,
                height: size.1,
            }),
            refresh_millihz: Some(60_000),
            rotation: Rotation::Normal,
            position: Some(position),
            primary: connector == "eDP-1",
        }
    }

    #[test]
    fn legacy_order_file_with_leading_blank_line_still_loads() {
        let store = LayoutStore::parse("\norder=DP-1,HDMI-1\n");
        assert_eq!(store.layouts.len(), 1);
        assert_eq!(store.layouts[0].key(), names(&["DP-1", "HDMI-1"]));
    }

    const QUERY: &str = "Screen 0: minimum 8 x 8, current 3840 x 1080, maximum 32767 x 32767\n\
        eDP-1 connected primary 1920x1080+0+0 (normal left inverted right x axis y axis) 344mm x 194mm\n\
        \x201920x1080     60.00*+  59.93\n\
        \x201280x720     60.00\n\
        HDMI-1 connected 1920x1080+1920+0 (normal left inverted) 527mm x 296mm\n\
        \x201920x1080     60.00*+  59.94    50.00\n\
        DP-1 disconnected (normal left inverted)\n";

    #[test]
    fn legacy_two_output_and_ordered_files_still_load() {
        for text in ["left=DP-1\nright=HDMI-1\n", "order=DP-1,HDMI-1\n"] {
            let store = LayoutStore::parse(text);
            assert_eq!(store.layouts.len(), 1);
            let layout = &store.layouts[0];
            assert_eq!(layout.key(), names(&["DP-1", "HDMI-1"]));
            assert!(layout.is_order_only());
        }
        assert!(LayoutStore::parse("order=DP-1,DP-1\n").is_empty());
    }

    #[test]
    fn v3_round_trips_every_field_and_keeps_one_layout_per_set() {
        let mut store = LayoutStore {
            layouts: vec![SavedLayout {
                outputs: vec![
                    output("eDP-1", (1920, 1200), (0, 0)),
                    output("HDMI-1", (2560, 1440), (1920, 0)),
                ],
            }],
        };
        store.layouts[0].outputs[1].rotation = Rotation::Left;
        store.layouts[0].outputs[1].primary = false;
        let text = store.serialized();
        assert_eq!(LayoutStore::parse(&text), store);

        let replacement = SavedLayout {
            outputs: vec![output("HDMI-1", (2560, 1440), (0, 0))],
        };
        store.remember(replacement);
        assert_eq!(store.layouts.len(), 2);
        assert_eq!(store.layouts[1].key(), names(&["HDMI-1"]));
    }

    #[test]
    fn corrupt_blocks_are_dropped_and_the_valid_block_stays() {
        let text = "layout=3\n\
            DP-1 mode=1920x1080 pos=0x0\n\
            HDMI-1 mode=99999x1080\n\
            \n\
            eDP-1 mode=1920x1200 pos=0x0 primary\n";
        let store = LayoutStore::parse(text);
        assert_eq!(store.layouts.len(), 1);
        assert_eq!(store.layouts[0].key(), names(&["eDP-1"]));
    }

    #[test]
    fn duplicate_or_multiple_primary_records_are_rejected() {
        for text in [
            "layout=3\nDP-1 pos=0x0\nDP-1 pos=1920x0\n",
            "layout=3\nDP-1 primary pos=0x0\nHDMI-1 primary pos=1920x0\n",
        ] {
            assert!(LayoutStore::parse(text).is_empty(), "accepted {text:?}");
        }
    }

    #[test]
    fn query_parses_connectors_state_modes_and_rates() {
        let query = DisplayQuery::parse(QUERY);
        assert_eq!(query.connected_connectors(), names(&["eDP-1", "HDMI-1"]));
        assert_eq!(query.internal_connectors(), names(&["eDP-1"]));
        assert!(query.is_active("HDMI-1"));
        assert!(!query.is_active("DP-1"));
        let hdmi = query.output("HDMI-1").expect("HDMI-1 listed");
        assert_eq!(hdmi.modes.len(), 1);
        assert_eq!(
            hdmi.modes[0].size,
            ModeSize {
                width: 1920,
                height: 1080
            }
        );
        assert_eq!(hdmi.modes[0].refresh_millihz, vec![60_000, 59_940, 50_000]);
    }

    #[test]
    fn exact_set_is_preferred_over_a_larger_saved_set() {
        let broad = SavedLayout {
            outputs: vec![
                output("DP-1", (1920, 1080), (0, 0)),
                output("HDMI-1", (1920, 1080), (1920, 0)),
                output("eDP-1", (1920, 1080), (3840, 0)),
            ],
        };
        let narrow = SavedLayout {
            outputs: vec![output("DP-1", (2560, 1440), (0, 0))],
        };
        let store = LayoutStore {
            layouts: vec![broad, narrow],
        };
        let plan = plan_restore(
            &store,
            &names(&["DP-1"]),
            LidState::Open,
            &names(&["eDP-1"]),
        )
        .expect("a plan for DP-1");
        assert_eq!(plan.outputs.len(), 1);
        assert_eq!(
            plan.outputs[0].mode,
            Some(ModeSize {
                width: 2560,
                height: 1440
            })
        );
    }

    #[test]
    fn unplugged_output_is_dropped_and_the_group_reflows_to_the_origin() {
        let layout = SavedLayout {
            outputs: vec![
                output("eDP-1", (1920, 1200), (0, 0)),
                output("DP-1", (2560, 1440), (1920, 0)),
            ],
        };
        let store = LayoutStore {
            layouts: vec![layout],
        };
        let plan = plan_restore(
            &store,
            &names(&["eDP-1"]),
            LidState::Open,
            &names(&["eDP-1"]),
        )
        .expect("a plan for the internal panel");
        assert_eq!(plan.outputs.len(), 1);
        assert_eq!(plan.outputs[0].position, Some((0, 0)));
    }

    #[test]
    fn closed_lid_switches_the_internal_panel_off_and_promotes_an_external_output() {
        let layout = SavedLayout {
            outputs: vec![
                output("eDP-1", (1920, 1200), (0, 0)),
                output("DP-1", (2560, 1440), (1920, 0)),
            ],
        };
        let store = LayoutStore {
            layouts: vec![layout],
        };
        let plan = plan_restore(
            &store,
            &names(&["eDP-1", "DP-1"]),
            LidState::Closed,
            &names(&["eDP-1"]),
        )
        .expect("a plan for the external panel");
        assert_eq!(plan.outputs.len(), 1);
        assert_eq!(plan.outputs[0].connector, "DP-1");
        assert_eq!(plan.outputs[0].position, Some((0, 0)));
        assert!(plan.outputs[0].primary);
        assert_eq!(plan.disable, names(&["eDP-1"]));
    }

    #[test]
    fn closed_lid_with_only_the_panel_keeps_it_enabled() {
        let store = LayoutStore {
            layouts: vec![SavedLayout {
                outputs: vec![output("eDP-1", (1920, 1200), (0, 0))],
            }],
        };
        let plan = plan_restore(
            &store,
            &names(&["eDP-1"]),
            LidState::Closed,
            &names(&["eDP-1"]),
        )
        .expect("a plan for the panel");
        assert_eq!(plan.outputs.len(), 1);
        assert_eq!(plan.disable.len(), 0);
    }

    #[test]
    fn arguments_carry_mode_rate_rotation_position_and_primary() {
        let layout = SavedLayout {
            outputs: vec![
                output("eDP-1", (1920, 1080), (0, 0)),
                output("HDMI-1", (1920, 1080), (1920, 0)),
            ],
        };
        let query = DisplayQuery::parse(QUERY);
        let mut plan = plan_restore(
            &LayoutStore {
                layouts: vec![layout],
            },
            &query.connected_connectors(),
            LidState::Open,
            &query.internal_connectors(),
        )
        .expect("a plan");
        plan.outputs[1].rotation = Rotation::Left;
        plan.outputs[0].refresh_millihz = Some(59_930);
        assert_eq!(
            arguments_for(&plan, &query),
            Some(names(&[
                "--output",
                "eDP-1",
                "--mode",
                "1920x1080",
                "--rate",
                "59.93",
                "--pos",
                "0x0",
                "--primary",
                "--output",
                "HDMI-1",
                "--mode",
                "1920x1080",
                "--rate",
                "60",
                "--rotate",
                "left",
                "--pos",
                "1920x0",
            ]))
        );
    }

    #[test]
    fn unknown_mode_is_not_applied_but_the_rest_of_the_output_still_is() {
        let layout = SavedLayout {
            outputs: vec![output("HDMI-1", (3440, 1440), (0, 0))],
        };
        let query = DisplayQuery::parse(QUERY);
        let plan = plan_restore(
            &LayoutStore {
                layouts: vec![layout],
            },
            &query.connected_connectors(),
            LidState::Open,
            &query.internal_connectors(),
        )
        .expect("a plan");
        assert_eq!(
            arguments_for(&plan, &query),
            Some(names(&["--output", "HDMI-1", "--pos", "0x0"]))
        );
    }

    #[test]
    fn legacy_order_still_chains_left_to_right_and_needs_active_outputs() {
        let query = DisplayQuery::parse(QUERY);
        let store = LayoutStore::parse("order=eDP-1,HDMI-1\n");
        assert_eq!(
            restore_arguments(&store, &query, LidState::Open),
            Some(names(&["--output", "HDMI-1", "--right-of", "eDP-1"]))
        );
        let single = LayoutStore::parse("order=eDP-1\n");
        assert!(restore_arguments(&single, &query, LidState::Open).is_none());
    }

    #[test]
    fn disabled_output_cannot_be_restored_without_a_listed_mode() {
        let query = DisplayQuery::parse(QUERY);
        let store = LayoutStore::parse("layout=3\nDP-1 pos=0x0\n");
        assert!(restore_arguments(&store, &query, LidState::Open).is_none());
    }

    #[test]
    fn refresh_rates_render_without_float_drift() {
        assert_eq!(rate_argument(60_000), "60");
        assert_eq!(rate_argument(59_930), "59.93");
        assert_eq!(rate_argument(143_981), "143.981");
        assert_eq!(rate_argument(60_050), "60.05");
    }

    #[test]
    fn upower_lid_reading_maps_to_the_lid_state() {
        assert_eq!(lid_state_from(Some(true)), LidState::Closed);
        assert_eq!(lid_state_from(Some(false)), LidState::Open);
        assert_eq!(lid_state_from(None), LidState::Unknown);
    }

    #[test]
    fn reopened_lid_switches_on_an_internal_panel_the_layout_does_not_list() {
        // eDP-1 is connected but off (no live CRTC) and the saved layout only lists HDMI-1.
        let query = DisplayQuery::parse(
            "Screen 0: minimum 8 x 8, current 1920 x 1080, maximum 32767 x 32767\n\
             eDP-1 connected (normal left inverted right x axis y axis) 344mm x 194mm\n\
             \x201920x1080     60.00 +\n\
             HDMI-1 connected 1920x1080+0+0 (normal left inverted) 527mm x 296mm\n\
             \x201920x1080     60.00*+\n",
        );
        let store = LayoutStore::parse("layout=3\nHDMI-1 mode=1920x1080 pos=0x0\n");
        assert_eq!(
            restore_arguments(&store, &query, LidState::Open),
            Some(names(&[
                "--output",
                "HDMI-1",
                "--mode",
                "1920x1080",
                "--pos",
                "0x0",
                "--output",
                "eDP-1",
                "--auto",
                "--right-of",
                "HDMI-1",
            ]))
        );
    }

    #[test]
    fn closed_lid_hides_the_panel_even_without_a_saved_layout() {
        let query = DisplayQuery::parse(
            "eDP-1 connected primary 1920x1080+0+0 (normal left inverted) 344mm x 194mm\n\
             \x201920x1080     60.00*+\n\
             DP-1 connected 2560x1440+1920+0 (normal left inverted) 597mm x 336mm\n\
             \x202560x1440     60.00*+\n",
        );
        assert_eq!(
            restore_arguments(&LayoutStore::default(), &query, LidState::Closed),
            Some(names(&["--output", "eDP-1", "--off"]))
        );
    }

    #[test]
    fn closed_lid_keeps_the_panel_when_the_external_output_is_dark() {
        // DP-1 is connected but has no live CRTC: hiding the panel would blank the desktop.
        let query = DisplayQuery::parse(
            "eDP-1 connected primary 1920x1080+0+0 (normal left inverted) 344mm x 194mm\n\
             \x201920x1080     60.00*+\n\
             DP-1 connected (normal left inverted) 597mm x 336mm\n\
             \x202560x1440     60.00\n",
        );
        assert_eq!(
            restore_arguments(&LayoutStore::default(), &query, LidState::Closed),
            None
        );
    }

    #[test]
    fn open_lid_leaves_a_live_or_unlisted_external_output_alone() {
        let query = DisplayQuery::parse(
            "eDP-1 connected primary 1920x1080+0+0 (normal left inverted) 344mm x 194mm\n\
             \x201920x1080     60.00*+\n\
             DP-1 connected (normal left inverted) 597mm x 336mm\n\
             \x202560x1440     60.00\n",
        );
        assert_eq!(
            restore_arguments(&LayoutStore::default(), &query, LidState::Open),
            None
        );
    }

    #[test]
    fn closed_lid_never_switches_off_the_last_lit_output() {
        // DP-2 is saved and connected, but its saved mode is not listed and it has no live CRTC,
        // so nothing would stay lit once the panel goes off. The plan must not be applied.
        let query = DisplayQuery::parse(
            "eDP-1 connected primary 1920x1080+0+0 (normal left inverted) 344mm x 194mm\n\
             \x201920x1080     60.00*+\n\
             DP-2 connected (normal left inverted)\n\
             \x202560x1440     60.00\n",
        );
        let store = LayoutStore::parse(
            "layout=3\neDP-1 mode=1920x1080 pos=0x0 primary\nDP-2 mode=3840x2160 pos=1920x0\n",
        );
        assert_eq!(
            restore_arguments(&store, &query, LidState::Closed),
            None,
            "an --off without a lit output would blank the desktop"
        );
    }

    #[test]
    fn closed_lid_switches_off_a_connected_panel_the_saved_set_never_listed() {
        let query = DisplayQuery::parse(QUERY);
        let store = LayoutStore::parse("layout=3\nHDMI-1 mode=1920x1080 pos=0x0\n");
        assert_eq!(
            restore_arguments(&store, &query, LidState::Closed),
            Some(names(&[
                "--output",
                "eDP-1",
                "--off",
                "--output",
                "HDMI-1",
                "--mode",
                "1920x1080",
                "--pos",
                "0x0",
            ]))
        );
    }

    #[test]
    fn writer_rejects_values_the_parser_would_drop() {
        let negative = SavedLayout {
            outputs: vec![output("DP-1", (1920, 1080), (-1920, 0))],
        };
        assert!(!negative.is_valid());
        let positive = SavedLayout {
            outputs: vec![output("DP-1", (1920, 1080), (0, 0))],
        };
        assert!(positive.is_valid());
    }

    #[test]
    fn refresh_fractions_scale_to_millihertz() {
        assert_eq!(parse_refresh_hz("59.94*+"), Some(59_940));
        assert_eq!(parse_refresh_hz("60.5"), Some(60_500));
        assert_eq!(parse_refresh_hz("143.981"), Some(143_981));
        assert_eq!(parse_refresh_hz("60"), None);
        assert_eq!(parse_refresh_hz("60.0000"), None);
    }

    #[test]
    fn internal_panels_are_recognised_by_connector_prefix() {
        for connector in ["eDP-1", "LVDS-1", "DSI-1"] {
            assert!(internal_connector(connector), "{connector}");
        }
        for connector in ["HDMI-1", "DP-1", "DP-2-1"] {
            assert!(!internal_connector(connector), "{connector}");
        }
    }
}
