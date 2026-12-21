//! Pure range (slider/spin) model. Renderer-neutral; native adapters map
//! pointer/keyboard input to [`RangeAction`] and apply the returned value.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RangeSpec {
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub value: f32,
}

impl RangeSpec {
    #[must_use]
    pub fn new(min: f32, max: f32, step: f32, value: f32) -> Self {
        // `f32::clamp` panics on a NaN bound: a NaN bound degrades to 0 / the other bound, and a NaN
        // value to the low bound, so a bad settings or layout number cannot take the UI down.
        let min = if min.is_nan() { 0.0 } else { min };
        let max = if max.is_nan() { min } else { max };
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        let mut spec = Self {
            min: lo,
            max: hi,
            step: step.max(0.0),
            value: if value.is_nan() { lo } else { value },
        };
        spec.value = spec.clamp_value(value);
        spec
    }

    #[must_use]
    pub fn clamp_value(self, value: f32) -> f32 {
        if !value.is_finite() {
            return self.value.clamp(self.min, self.max);
        }
        value.clamp(self.min, self.max)
    }

    #[must_use]
    pub fn snap(self, value: f32) -> f32 {
        let clamped = self.clamp_value(value);
        // An infinite step would make `0 * step` NaN; a NaN result falls back to the clamped value.
        if !(self.step > 0.0 && self.step.is_finite()) {
            return clamped;
        }
        let steps = ((clamped - self.min) / self.step).round();
        let snapped = self.min + steps * self.step;
        if snapped.is_finite() {
            self.clamp_value(snapped)
        } else {
            clamped
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RangeState {
    pub value: f32,
    pub dragging: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RangeAction {
    SetValue(f32),
    StepUp,
    StepDown,
    BeginDrag,
    EndDrag,
}

impl RangeState {
    #[must_use]
    pub fn apply(self, spec: RangeSpec, action: RangeAction) -> Self {
        match action {
            RangeAction::SetValue(value) => Self {
                value: spec.snap(value),
                ..self
            },
            RangeAction::StepUp => Self {
                value: spec.snap(self.value + spec.step.max(f32::EPSILON)),
                ..self
            },
            RangeAction::StepDown => Self {
                value: spec.snap(self.value - spec.step.max(f32::EPSILON)),
                ..self
            },
            RangeAction::BeginDrag => Self {
                dragging: true,
                ..self
            },
            RangeAction::EndDrag => Self {
                dragging: false,
                ..self
            },
        }
    }

    /// Map a pointer coordinate on a [`track_start`, `track_start+track_len`]
    /// track to a snapped range value.
    #[must_use]
    pub fn value_from_pointer(
        spec: RangeSpec,
        track_start: f32,
        track_len: f32,
        pointer: f32,
    ) -> f32 {
        // `!(x > 0)` also catches a NaN track length, which would otherwise propagate into the value.
        if track_len.is_nan() || track_len <= 0.0 {
            return spec.clamp_value(spec.value);
        }
        let ratio = ((pointer - track_start) / track_len).clamp(0.0, 1.0);
        spec.snap(spec.min + ratio * (spec.max - spec.min))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infinite_step_does_not_produce_nan() {
        let spec = RangeSpec::new(0.0, 10.0, f32::INFINITY, 4.0);
        assert_eq!(spec.snap(7.0), 7.0);
        assert!(spec.value.is_finite());
    }

    #[test]
    fn nan_track_length_keeps_current_value() {
        let spec = RangeSpec::new(0.0, 10.0, 1.0, 3.0);
        let value = RangeState::value_from_pointer(spec, 0.0, f32::NAN, 5.0);
        assert_eq!(value, 3.0);
    }
}
