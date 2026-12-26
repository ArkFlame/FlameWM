//! Resolution and refresh-rate steppers for the selected output. Every step picks a mode the
//! output itself reports, so the Displays page never offers a value the panel cannot take. The
//! result goes through the normal begin-change path, so Keep and Revert still guard it.

use flamewm_api::display::DisplayMode;
use flamewm_api::{ModeId, Size};

use crate::pager::PageStep;

/// Label shown while the output has no current mode; keeps the row height like other pagers.
const BLANK_LABEL: &str = "\u{200b}";

/// Projection of one stepper: the current position, how many values exist, and its label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StepView {
    pub(crate) index: usize,
    pub(crate) count: usize,
    pub(crate) label: String,
}

impl StepView {
    /// No selected output or no current mode: both arrows hidden, label blank.
    pub(crate) fn blank() -> Self {
        Self {
            index: 0,
            count: 0,
            label: BLANK_LABEL.to_owned(),
        }
    }
}

/// Distinct resolutions the output reports, largest first (the order Plasma lists them).
pub(crate) fn resolutions(modes: &[DisplayMode]) -> Vec<Size> {
    let mut sizes: Vec<Size> = Vec::new();
    for mode in modes {
        if !sizes.contains(&mode.resolution) {
            sizes.push(mode.resolution);
        }
    }
    sizes.sort_by_key(|size| {
        std::cmp::Reverse((i64::from(size.width) * i64::from(size.height), size.width))
    });
    sizes
}

/// Distinct refresh rates (millihertz) the output reports at `resolution`, lowest first.
pub(crate) fn refresh_rates(modes: &[DisplayMode], resolution: Size) -> Vec<i32> {
    let mut rates: Vec<i32> = modes
        .iter()
        .filter(|mode| mode.resolution == resolution)
        .map(|mode| mode.refresh_millihz)
        .collect();
    rates.sort_unstable();
    rates.dedup();
    rates
}

/// The mode at exactly `resolution` and `refresh_millihz`, preferring the output's preferred mode.
pub(crate) fn mode_at(
    modes: &[DisplayMode],
    resolution: Size,
    refresh_millihz: i32,
) -> Option<&DisplayMode> {
    modes
        .iter()
        .filter(|mode| mode.resolution == resolution && mode.refresh_millihz == refresh_millihz)
        .min_by_key(|mode| !mode.preferred)
}

/// The output's current mode, if the snapshot lists it.
fn current_mode(modes: &[DisplayMode], current: ModeId) -> Option<&DisplayMode> {
    modes.iter().find(|mode| mode.id == current)
}

/// Index one step away from `index`, or `None` past either end.
fn neighbour(index: usize, len: usize, step: PageStep) -> Option<usize> {
    match step {
        PageStep::Prev => index.checked_sub(1),
        PageStep::Next => (index + 1 < len).then_some(index + 1),
    }
}

/// Position and label of the resolution stepper for the output's current mode.
pub(crate) fn resolution_view(modes: &[DisplayMode], current: ModeId) -> StepView {
    let sizes = resolutions(modes);
    let Some(mode) = current_mode(modes, current) else {
        return StepView::blank();
    };
    let index = sizes
        .iter()
        .position(|size| *size == mode.resolution)
        .unwrap_or(0);
    StepView {
        index,
        count: sizes.len(),
        label: format!("{} x {}", mode.resolution.width, mode.resolution.height),
    }
}

/// Position and label of the refresh-rate stepper, limited to the current resolution.
pub(crate) fn refresh_view(modes: &[DisplayMode], current: ModeId) -> StepView {
    let Some(mode) = current_mode(modes, current) else {
        return StepView::blank();
    };
    let rates = refresh_rates(modes, mode.resolution);
    let index = rates
        .iter()
        .position(|rate| *rate == mode.refresh_millihz)
        .unwrap_or(0);
    StepView {
        index,
        count: rates.len(),
        label: crate::labels::refresh_hz_label(mode.refresh_millihz),
    }
}

/// Mode to switch to when the resolution steps one place. The refresh rate closest to the
/// current one is kept when the new resolution offers it.
pub(crate) fn resolution_step(
    modes: &[DisplayMode],
    current: ModeId,
    step: PageStep,
) -> Option<ModeId> {
    let mode = current_mode(modes, current)?;
    let sizes = resolutions(modes);
    let index = sizes.iter().position(|size| *size == mode.resolution)?;
    let target = sizes[neighbour(index, sizes.len(), step)?];
    let rates = refresh_rates(modes, target);
    let rate = *rates
        .iter()
        .min_by_key(|rate| (i64::from(**rate) - i64::from(mode.refresh_millihz)).abs())?;
    mode_at(modes, target, rate).map(|mode| mode.id)
}

/// Mode to switch to when the refresh rate steps one place at the current resolution.
pub(crate) fn refresh_step(
    modes: &[DisplayMode],
    current: ModeId,
    step: PageStep,
) -> Option<ModeId> {
    let mode = current_mode(modes, current)?;
    let rates = refresh_rates(modes, mode.resolution);
    let index = rates
        .iter()
        .position(|rate| *rate == mode.refresh_millihz)?;
    let rate = rates[neighbour(index, rates.len(), step)?];
    mode_at(modes, mode.resolution, rate).map(|mode| mode.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(
        id: u64,
        width: i32,
        height: i32,
        refresh_millihz: i32,
        preferred: bool,
    ) -> DisplayMode {
        DisplayMode {
            id: ModeId(id),
            resolution: Size::new(width, height),
            refresh_millihz,
            preferred,
        }
    }

    /// 1920x1080 at 60 and 144 Hz, 1280x720 at 60 Hz, 3840x2160 at 60 Hz, all in one list.
    fn panel() -> Vec<DisplayMode> {
        vec![
            mode(1, 1920, 1080, 60_000, true),
            mode(2, 1280, 720, 60_000, false),
            mode(3, 1920, 1080, 144_000, false),
            mode(4, 3840, 2160, 60_000, false),
        ]
    }

    #[test]
    fn resolutions_are_distinct_and_largest_first() {
        let sizes = resolutions(&panel());
        assert_eq!(
            sizes,
            vec![
                Size::new(3840, 2160),
                Size::new(1920, 1080),
                Size::new(1280, 720)
            ]
        );
    }

    #[test]
    fn refresh_rates_are_limited_to_one_resolution() {
        assert_eq!(
            refresh_rates(&panel(), Size::new(1920, 1080)),
            vec![60_000, 144_000]
        );
        assert_eq!(refresh_rates(&panel(), Size::new(1280, 720)), vec![60_000]);
        assert_eq!(
            refresh_rates(&panel(), Size::new(800, 600)),
            Vec::<i32>::new()
        );
    }

    #[test]
    fn views_report_position_and_label() {
        let view = resolution_view(&panel(), ModeId(1));
        assert_eq!(
            view,
            StepView {
                index: 1,
                count: 3,
                label: "1920 x 1080".to_owned()
            }
        );
        let view = refresh_view(&panel(), ModeId(1));
        assert_eq!(view.index, 0);
        assert_eq!(view.count, 2);
        assert_eq!(view.label, crate::labels::refresh_hz_label(60_000));
    }

    #[test]
    fn unknown_current_mode_has_no_steps() {
        assert_eq!(resolution_view(&panel(), ModeId(99)).count, 0);
        assert_eq!(refresh_view(&panel(), ModeId(99)).count, 0);
        assert_eq!(resolution_step(&panel(), ModeId(99), PageStep::Next), None);
        assert_eq!(refresh_step(&panel(), ModeId(99), PageStep::Next), None);
    }

    #[test]
    fn refresh_step_moves_within_the_resolution_and_stops_at_the_ends() {
        assert_eq!(
            refresh_step(&panel(), ModeId(1), PageStep::Next),
            Some(ModeId(3))
        );
        assert_eq!(refresh_step(&panel(), ModeId(3), PageStep::Next), None);
        assert_eq!(
            refresh_step(&panel(), ModeId(3), PageStep::Prev),
            Some(ModeId(1))
        );
        assert_eq!(refresh_step(&panel(), ModeId(1), PageStep::Prev), None);
    }

    #[test]
    fn resolution_step_keeps_the_nearest_refresh_rate() {
        // From 1920x1080 @144 Hz, the next smaller size only offers 60 Hz.
        assert_eq!(
            resolution_step(&panel(), ModeId(3), PageStep::Next),
            Some(ModeId(2))
        );
        // Stepping up to 4K keeps 60 Hz, the only rate it offers.
        assert_eq!(
            resolution_step(&panel(), ModeId(1), PageStep::Prev),
            Some(ModeId(4))
        );
        assert_eq!(resolution_step(&panel(), ModeId(2), PageStep::Next), None);
    }

    #[test]
    fn single_mode_output_has_no_steps() {
        let modes = vec![mode(7, 1920, 1080, 60_000, true)];
        assert_eq!(resolution_view(&modes, ModeId(7)).count, 1);
        assert_eq!(refresh_step(&modes, ModeId(7), PageStep::Next), None);
        assert_eq!(resolution_step(&modes, ModeId(7), PageStep::Next), None);
    }

    #[test]
    fn mode_at_prefers_the_preferred_duplicate() {
        let modes = vec![
            mode(1, 1920, 1080, 60_000, false),
            mode(2, 1920, 1080, 60_000, true),
        ];
        assert_eq!(
            mode_at(&modes, Size::new(1920, 1080), 60_000).map(|m| m.id),
            Some(ModeId(2))
        );
    }
}
