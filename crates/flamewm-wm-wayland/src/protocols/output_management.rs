//! Pure plan validation behind `zwlr_output_manager_v1` (the manager global; its configurations are
//! `zwlr_output_configuration_v1`). The global is privileged: `security_context` hides it from
//! sandboxed clients.
//!
//! A client builds a configuration out of heads (connector names), each with an enable flag, a
//! mode, a position, a scale and a transform. Heads the plan leaves out keep their current
//! placement. [`evaluate`] checks the result as a whole and returns the layout it would produce;
//! `test` requests stop there, `apply` requests also commit that layout. [`decide`] adds the
//! serial rule: a configuration built against an outdated serial is `cancelled`, never applied.
//!
//! The lib target cannot name the binary's `model` or `output_layout` modules, so the small
//! geometry types and the scale policy are restated here. The wire adapter converts
//! `model::Rect` to [`Rect`] field by field, and the scale constants mirror
//! `output_layout::SCALE_MIN_PERCENT`, `SCALE_MAX_PERCENT` and `SCALE_STEP_PERCENT`; the tests pin
//! both sets to the same values.

/// Smallest accepted per-output scale, in percent. Mirrors `output_layout::SCALE_MIN_PERCENT`.
pub const SCALE_MIN_PERCENT: u16 = 100;
/// Largest accepted per-output scale, in percent. Mirrors `output_layout::SCALE_MAX_PERCENT`.
pub const SCALE_MAX_PERCENT: u16 = 200;
/// Scale step, in percent. Mirrors `output_layout::SCALE_STEP_PERCENT`.
pub const SCALE_STEP_PERCENT: u16 = 5;

/// A logical rectangle in layout space, the same shape as `model::Rect`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// `wl_output.transform`. The numbers match the protocol enum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transform {
    #[default]
    Normal,
    Rotate90,
    Rotate180,
    Rotate270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

impl Transform {
    /// Maps the wire value; `None` for anything outside `0..=7`, which the protocol forbids.
    #[must_use]
    pub fn from_wl(value: u32) -> Option<Self> {
        Some(match value {
            0 => Self::Normal,
            1 => Self::Rotate90,
            2 => Self::Rotate180,
            3 => Self::Rotate270,
            4 => Self::Flipped,
            5 => Self::Flipped90,
            6 => Self::Flipped180,
            7 => Self::Flipped270,
            _ => return None,
        })
    }

    /// Whether the transform turns the output a quarter turn, so width and height trade places.
    #[must_use]
    pub const fn swaps_axes(self) -> bool {
        matches!(
            self,
            Self::Rotate90 | Self::Rotate270 | Self::Flipped90 | Self::Flipped270
        )
    }
}

/// A connector mode in physical pixels. `refresh_mhz == 0` in a request means "any refresh rate".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: i32,
}

impl Mode {
    fn satisfies(self, requested: Mode) -> bool {
        self.width == requested.width
            && self.height == requested.height
            && (requested.refresh_mhz == 0 || self.refresh_mhz == requested.refresh_mhz)
    }
}

/// An output the compositor drives now, as the planner sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownHead {
    pub name: String,
    /// Modes the connector advertises; a request may only pick one of these.
    pub modes: Vec<Mode>,
    /// The mode in use now. `None` while the head is disabled and has never been given one.
    pub current_mode: Option<Mode>,
    /// Logical rectangle in layout space, or `None` when the output is disabled.
    pub placement: Option<Rect>,
}

/// One head of a configuration as the client requested it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadRequest {
    pub name: String,
    pub enabled: bool,
    /// `None` keeps the current mode. Custom modes are not offered, so every mode must be advertised.
    pub mode: Option<Mode>,
    pub position: (i32, i32),
    pub scale_percent: u16,
    pub transform: Transform,
}

/// Why a plan cannot be applied. Each variant maps to a `failed` outcome on the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    UnknownHead(String),
    DuplicateHead(String),
    UnknownMode { head: String },
    NoMode { head: String },
    ZeroSize { head: String },
    ScaleOutOfRange { head: String, percent: u16 },
    Overlap { first: String, second: String },
    NoEnabledOutput,
}

/// Whether `percent` is an accepted scale: 100..=200 in 5% steps.
#[must_use]
pub fn is_valid_scale_percent(percent: u16) -> bool {
    (SCALE_MIN_PERCENT..=SCALE_MAX_PERCENT).contains(&percent)
        && (percent - SCALE_MIN_PERCENT).is_multiple_of(SCALE_STEP_PERCENT)
}

/// Logical size of a physical size at `percent`, rounded to the nearest pixel. Mirrors
/// `output_layout::logical_size`.
#[must_use]
fn logical_size(physical: (i32, i32), percent: u16) -> (i32, i32) {
    let percent = i64::from(percent.max(1));
    let scale = |value: i32| {
        let value = i64::from(value.max(0));
        ((value * 100 + percent / 2) / percent).max(1) as i32
    };
    (scale(physical.0), scale(physical.1))
}

/// Resolves a plan against the known heads and returns the enabled layout as `(name, rect)` in
/// known-head order. Heads not named by the plan keep their current placement, so they take part in
/// the overlap and the no-enabled-output checks.
///
/// # Errors
///
/// Returns the first violated rule: an unknown or repeated head, a mode the head does not
/// advertise, a zero-sized or badly scaled output, two enabled outputs that overlap, or a plan that
/// leaves no output enabled.
pub fn evaluate(
    known: &[KnownHead],
    plan: &[HeadRequest],
) -> Result<Vec<(String, Rect)>, PlanError> {
    for (index, request) in plan.iter().enumerate() {
        if !known.iter().any(|head| head.name == request.name) {
            return Err(PlanError::UnknownHead(request.name.clone()));
        }
        if plan[..index]
            .iter()
            .any(|earlier| earlier.name == request.name)
        {
            return Err(PlanError::DuplicateHead(request.name.clone()));
        }
    }

    let mut layout = Vec::new();
    for head in known {
        match plan.iter().find(|request| request.name == head.name) {
            None => {
                if let Some(rect) = head.placement {
                    layout.push((head.name.clone(), rect));
                }
            }
            Some(request) if !request.enabled => {}
            Some(request) => layout.push((head.name.clone(), placed_rect(head, request)?)),
        }
    }

    if layout.is_empty() {
        return Err(PlanError::NoEnabledOutput);
    }
    check_overlaps(&layout)?;
    Ok(layout)
}

fn placed_rect(head: &KnownHead, request: &HeadRequest) -> Result<Rect, PlanError> {
    let mode = match request.mode {
        Some(requested) => {
            if !head
                .modes
                .iter()
                .any(|offered| offered.satisfies(requested))
            {
                return Err(PlanError::UnknownMode {
                    head: head.name.clone(),
                });
            }
            requested
        }
        None => head.current_mode.ok_or_else(|| PlanError::NoMode {
            head: head.name.clone(),
        })?,
    };
    if mode.width <= 0 || mode.height <= 0 {
        return Err(PlanError::ZeroSize {
            head: head.name.clone(),
        });
    }
    if !is_valid_scale_percent(request.scale_percent) {
        return Err(PlanError::ScaleOutOfRange {
            head: head.name.clone(),
            percent: request.scale_percent,
        });
    }
    let (w, h) = logical_size((mode.width, mode.height), request.scale_percent);
    let (w, h) = if request.transform.swaps_axes() {
        (h, w)
    } else {
        (w, h)
    };
    if w <= 0 || h <= 0 {
        return Err(PlanError::ZeroSize {
            head: head.name.clone(),
        });
    }
    Ok(Rect {
        x: request.position.0,
        y: request.position.1,
        w,
        h,
    })
}

/// Positive-area intersection only: outputs that merely touch along an edge do not overlap.
fn overlaps(a: Rect, b: Rect) -> bool {
    let (ax, ay) = (i64::from(a.x), i64::from(a.y));
    let (bx, by) = (i64::from(b.x), i64::from(b.y));
    ax < bx + i64::from(b.w)
        && bx < ax + i64::from(a.w)
        && ay < by + i64::from(b.h)
        && by < ay + i64::from(a.h)
}

fn check_overlaps(layout: &[(String, Rect)]) -> Result<(), PlanError> {
    for (index, (first, a)) in layout.iter().enumerate() {
        for (second, b) in &layout[index + 1..] {
            if overlaps(*a, *b) {
                return Err(PlanError::Overlap {
                    first: first.clone(),
                    second: second.clone(),
                });
            }
        }
    }
    Ok(())
}

/// Result of one configuration, as the wire adapter reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The plan is valid. Carries the layout an `apply` commits; a `test` discards it.
    Succeeded(Vec<(String, Rect)>),
    Failed(PlanError),
    /// The configuration was built against a serial the compositor has since moved past.
    Cancelled,
}

/// Decides one configuration. The serial check comes first: a stale configuration is `Cancelled`
/// whatever its contents, because the heads it was built from no longer exist in that form.
#[must_use]
pub fn decide(
    current_serial: u32,
    request_serial: u32,
    known: &[KnownHead],
    plan: &[HeadRequest],
) -> Outcome {
    if current_serial != request_serial {
        return Outcome::Cancelled;
    }
    match evaluate(known, plan) {
        Ok(layout) => Outcome::Succeeded(layout),
        Err(error) => Outcome::Failed(error),
    }
}

/// The serial after a change to the head set or to any head's state. Wraps like the wire counter.
#[must_use]
pub const fn next_serial(serial: u32) -> u32 {
    serial.wrapping_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FHD: Mode = Mode {
        width: 1920,
        height: 1080,
        refresh_mhz: 60_000,
    };
    const UHD: Mode = Mode {
        width: 3840,
        height: 2160,
        refresh_mhz: 60_000,
    };

    fn head(name: &str, modes: &[Mode], placement: Option<Rect>) -> KnownHead {
        KnownHead {
            name: name.to_owned(),
            modes: modes.to_vec(),
            current_mode: modes.first().copied(),
            placement,
        }
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    fn request(name: &str) -> HeadRequest {
        HeadRequest {
            name: name.to_owned(),
            enabled: true,
            mode: None,
            position: (0, 0),
            scale_percent: 100,
            transform: Transform::Normal,
        }
    }

    fn one_head() -> Vec<KnownHead> {
        vec![head("A", &[FHD, UHD], Some(rect(0, 0, 1920, 1080)))]
    }

    #[test]
    fn keeps_current_placement_when_plan_is_empty() {
        let layout = evaluate(&one_head(), &[]).expect("unchanged layout is valid");
        assert_eq!(layout, vec![("A".to_owned(), rect(0, 0, 1920, 1080))]);
    }

    #[test]
    fn scale_divides_the_mode_into_logical_pixels() {
        let known = vec![head("A", &[UHD], None)];
        let mut plan = request("A");
        plan.scale_percent = 150;
        let layout = evaluate(&known, &[plan]).expect("150% is valid");
        assert_eq!(layout[0].1, rect(0, 0, 2560, 1440));
    }

    #[test]
    fn quarter_turn_swaps_logical_width_and_height() {
        let known = vec![head("A", &[FHD], None)];
        let mut plan = request("A");
        plan.transform = Transform::Rotate90;
        let layout = evaluate(&known, &[plan]).expect("rotation is valid");
        assert_eq!(layout[0].1, rect(0, 0, 1080, 1920));
    }

    #[test]
    fn half_turn_keeps_the_axes() {
        let known = vec![head("A", &[FHD], None)];
        let mut plan = request("A");
        plan.transform = Transform::Rotate180;
        let layout = evaluate(&known, &[plan]).expect("half turn is valid");
        assert_eq!(layout[0].1, rect(0, 0, 1920, 1080));
    }

    #[test]
    fn unknown_head_is_rejected() {
        let plan = [request("B")];
        assert_eq!(
            evaluate(&one_head(), &plan),
            Err(PlanError::UnknownHead("B".to_owned()))
        );
    }

    #[test]
    fn repeated_head_is_rejected() {
        let plan = [request("A"), request("A")];
        assert_eq!(
            evaluate(&one_head(), &plan),
            Err(PlanError::DuplicateHead("A".to_owned()))
        );
    }

    #[test]
    fn mode_the_head_does_not_advertise_is_rejected() {
        let mut plan = request("A");
        plan.mode = Some(Mode {
            width: 1024,
            height: 768,
            refresh_mhz: 60_000,
        });
        assert_eq!(
            evaluate(&one_head(), &[plan]),
            Err(PlanError::UnknownMode {
                head: "A".to_owned()
            })
        );
    }

    #[test]
    fn zero_refresh_request_matches_any_advertised_rate() {
        let known = vec![head("A", &[FHD], None)];
        let mut plan = request("A");
        plan.mode = Some(Mode {
            width: 1920,
            height: 1080,
            refresh_mhz: 0,
        });
        assert!(evaluate(&known, &[plan]).is_ok());
    }

    #[test]
    fn zero_sized_mode_is_rejected() {
        let known = vec![head(
            "A",
            &[Mode {
                width: 0,
                height: 1080,
                refresh_mhz: 0,
            }],
            None,
        )];
        assert_eq!(
            evaluate(&known, &[request("A")]),
            Err(PlanError::ZeroSize {
                head: "A".to_owned()
            })
        );
    }

    #[test]
    fn enabling_a_head_without_any_mode_is_rejected() {
        let known = vec![KnownHead {
            name: "A".to_owned(),
            modes: vec![FHD],
            current_mode: None,
            placement: None,
        }];
        assert_eq!(
            evaluate(&known, &[request("A")]),
            Err(PlanError::NoMode {
                head: "A".to_owned()
            })
        );
    }

    #[test]
    fn scale_must_be_a_five_percent_step_inside_range() {
        for percent in [99, 103, 201, 210, 0] {
            let mut plan = request("A");
            plan.scale_percent = percent;
            assert_eq!(
                evaluate(&one_head(), &[plan]),
                Err(PlanError::ScaleOutOfRange {
                    head: "A".to_owned(),
                    percent
                }),
                "scale {percent} must be rejected"
            );
        }
        let mut plan = request("A");
        plan.scale_percent = 105;
        assert!(evaluate(&one_head(), &[plan]).is_ok());
    }

    #[test]
    fn scale_policy_matches_the_output_layout_constants() {
        assert!(is_valid_scale_percent(SCALE_MIN_PERCENT));
        assert!(is_valid_scale_percent(SCALE_MAX_PERCENT));
        assert!(!is_valid_scale_percent(
            SCALE_MAX_PERCENT + SCALE_STEP_PERCENT
        ));
        assert!(!is_valid_scale_percent(SCALE_MIN_PERCENT + 1));
    }

    #[test]
    fn overlapping_enabled_outputs_are_rejected() {
        let known = vec![
            head("A", &[FHD], Some(rect(0, 0, 1920, 1080))),
            head("B", &[FHD], None),
        ];
        let mut b = request("B");
        b.position = (1000, 0);
        assert_eq!(
            evaluate(&known, &[b]),
            Err(PlanError::Overlap {
                first: "A".to_owned(),
                second: "B".to_owned()
            })
        );
    }

    #[test]
    fn edge_touching_outputs_are_accepted() {
        let known = vec![
            head("A", &[FHD], Some(rect(0, 0, 1920, 1080))),
            head("B", &[FHD], None),
        ];
        let mut b = request("B");
        b.position = (1920, 0);
        let layout = evaluate(&known, &[b]).expect("touching is not overlapping");
        assert_eq!(layout.len(), 2);
    }

    #[test]
    fn unmentioned_head_still_counts_for_overlap() {
        let known = vec![
            head("A", &[FHD], Some(rect(1920, 0, 1920, 1080))),
            head("B", &[FHD], Some(rect(0, 0, 1920, 1080))),
        ];
        let mut a = request("A");
        a.position = (1000, 0);
        assert!(matches!(
            evaluate(&known, &[a]),
            Err(PlanError::Overlap { .. })
        ));
    }

    #[test]
    fn negative_origin_is_a_valid_position() {
        let known = vec![head("A", &[FHD], None)];
        let mut plan = request("A");
        plan.position = (-1920, -200);
        let layout = evaluate(&known, &[plan]).expect("negative origin is part of the layout");
        assert_eq!(layout[0].1, rect(-1920, -200, 1920, 1080));
    }

    #[test]
    fn disabling_every_output_is_rejected() {
        let mut plan = request("A");
        plan.enabled = false;
        assert_eq!(
            evaluate(&one_head(), &[plan]),
            Err(PlanError::NoEnabledOutput)
        );
    }

    #[test]
    fn disabling_one_of_two_keeps_the_other() {
        let known = vec![
            head("A", &[FHD], Some(rect(0, 0, 1920, 1080))),
            head("B", &[FHD], Some(rect(1920, 0, 1920, 1080))),
        ];
        let mut b = request("B");
        b.enabled = false;
        let layout = evaluate(&known, &[b]).expect("one output stays on");
        assert_eq!(layout, vec![("A".to_owned(), rect(0, 0, 1920, 1080))]);
    }

    #[test]
    fn stale_serial_cancels_whatever_the_plan_says() {
        let plan = [request("A")];
        assert_eq!(
            decide(5, 4, &one_head(), &plan),
            Outcome::Cancelled,
            "a valid plan on an outdated serial is still cancelled"
        );
    }

    #[test]
    fn current_serial_with_valid_plan_succeeds() {
        let outcome = decide(7, 7, &one_head(), &[request("A")]);
        assert!(matches!(outcome, Outcome::Succeeded(ref layout) if layout.len() == 1));
    }

    #[test]
    fn current_serial_with_invalid_plan_fails() {
        let mut plan = request("A");
        plan.enabled = false;
        assert_eq!(
            decide(7, 7, &one_head(), &[plan]),
            Outcome::Failed(PlanError::NoEnabledOutput)
        );
    }

    #[test]
    fn serial_wraps_without_panicking() {
        assert_eq!(next_serial(u32::MAX), 0);
        assert_eq!(next_serial(41), 42);
    }

    #[test]
    fn transform_wire_values_round_trip() {
        assert_eq!(Transform::from_wl(0), Some(Transform::Normal));
        assert_eq!(Transform::from_wl(5), Some(Transform::Flipped90));
        assert_eq!(Transform::from_wl(7), Some(Transform::Flipped270));
        assert_eq!(Transform::from_wl(8), None);
        assert!(Transform::Flipped90.swaps_axes());
        assert!(!Transform::Flipped180.swaps_axes());
    }
}
