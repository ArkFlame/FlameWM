//! Display snapshots and connector identities for the control service.

use super::*;

#[cfg(test)]
fn slot_id(slot: usize) -> OutputId {
    OutputId::new(format!("wayland-{slot}"))
}

/// The primary Settings is told about: the saved one while it is connected, else the origin output.
fn reported_primary(state: &State) -> &str {
    state
        .preferred_primary
        .as_ref()
        .filter(|name| state.layout_outputs.contains(name))
        .unwrap_or(&state.primary_name)
}

/// Nested backend with debug virtual outputs: the host window is row 0 (no handle), each extra
/// output is a row with its own handle, as on DRM. Both stacks see the same output list.
fn nested_multi(state: &State) -> bool {
    !state.drm_layout_initialized && !state.output_handles.is_empty()
}

/// One output row built from its layout name and live handle. `None` when the handle has no mode.
fn handle_snapshot(
    state: &State,
    name: &str,
    output: &smithay::output::Output,
    primary: bool,
) -> Option<OutputSnapshot> {
    let mode = output.current_mode()?;
    Some(OutputSnapshot {
        id: OutputId::new(crate::output_layout::connector_output_key(name)),
        connector: name.to_owned(),
        edid_identity: String::new(),
        connected: true,
        primary,
        geometry: to_api_rect(state.output_rect_on(name)),
        current_mode: ModeId(1),
        modes: vec![DisplayMode {
            id: ModeId(1),
            resolution: Size::new(mode.size.w, mode.size.h),
            refresh_millihz: mode.refresh,
            preferred: true,
        }],
        shell_scale_percent: (output.current_scale().fractional_scale() * 100.0).round() as u16,
        rotation: flamewm_api::display::Rotation::Normal,
    })
}

/// Nested output keeps its historical ID. DRM outputs use connector names.
pub(super) fn display_outputs(state: &State) -> Vec<OutputSnapshot> {
    if nested_multi(state) {
        let geometry = to_api_rect(state.output_rect());
        let host = OutputSnapshot {
            id: WaylandDesktop::output_id(),
            connector: state.primary_name.clone(),
            edid_identity: String::new(),
            connected: true,
            primary: true,
            geometry,
            current_mode: ModeId(1),
            modes: vec![DisplayMode {
                id: ModeId(1),
                resolution: Size::new(geometry.width, geometry.height),
                refresh_millihz: 60_000,
                preferred: true,
            }],
            shell_scale_percent: (state.output_scale() * 100.0).round() as u16,
            rotation: flamewm_api::display::Rotation::Normal,
        };
        return std::iter::once(host)
            .chain(
                state
                    .layout_outputs
                    .iter()
                    .skip(1)
                    .zip(&state.output_handles)
                    .filter_map(|(name, output)| handle_snapshot(state, name, output, false)),
            )
            .collect();
    }
    if !state.drm_layout_initialized {
        let geometry = to_api_rect(state.output_rect());
        return vec![OutputSnapshot {
            id: WaylandDesktop::output_id(),
            connector: OUTPUT_NAME.to_owned(),
            edid_identity: String::new(),
            connected: true,
            primary: true,
            geometry,
            current_mode: ModeId(1),
            modes: vec![DisplayMode {
                id: ModeId(1),
                resolution: Size::new(geometry.width, geometry.height),
                refresh_millihz: 60_000,
                preferred: true,
            }],
            shell_scale_percent: (state.output_scale() * 100.0).round() as u16,
            rotation: flamewm_api::display::Rotation::Normal,
        }];
    }
    let primary = reported_primary(state);
    let primary_present = state.layout_outputs.iter().any(|name| name == primary);
    state
        .layout_outputs
        .iter()
        .zip(&state.output_handles)
        .enumerate()
        .filter_map(|(index, (name, output))| {
            let is_primary = if primary_present {
                name == primary
            } else {
                index == 0
            };
            handle_snapshot(state, name, output, is_primary)
        })
        .collect()
}

/// Checks the live display state without allocating snapshots on every pointer event.
pub(super) fn displays_match(outputs: &[OutputSnapshot], state: &State) -> bool {
    if nested_multi(state) {
        // Debug-only path (virtual outputs on the host window): rebuilding the list is cheap enough.
        return outputs == display_outputs(state).as_slice();
    }
    if !state.drm_layout_initialized {
        return outputs.len() == 1
            && outputs[0].id.as_str() == OUTPUT_NAME
            && outputs[0].geometry == to_api_rect(state.output_rect())
            && outputs[0].shell_scale_percent == (state.output_scale() * 100.0).round() as u16;
    }
    if outputs.len() != state.layout_outputs.len() || outputs.len() != state.output_handles.len() {
        return false;
    }
    let primary = reported_primary(state);
    let primary_present = state.layout_outputs.iter().any(|name| name == primary);
    outputs
        .iter()
        .zip(&state.layout_outputs)
        .zip(&state.output_handles)
        .enumerate()
        .all(|(index, ((snapshot, name), output))| {
            let mode = output.current_mode();
            snapshot.id.as_str().strip_prefix("wayland-") == Some(name.as_str())
                && snapshot.connector == *name
                && snapshot.primary
                    == (if primary_present {
                        name == primary
                    } else {
                        index == 0
                    })
                && snapshot.geometry == to_api_rect(state.output_rect_on(name))
                && snapshot.shell_scale_percent
                    == (output.current_scale().fractional_scale() * 100.0).round() as u16
                && mode.is_some_and(|mode| {
                    snapshot.modes.len() == 1
                        && snapshot.modes[0].resolution == Size::new(mode.size.w, mode.size.h)
                        && snapshot.modes[0].refresh_millihz == mode.refresh
                })
        })
}

fn work_area_for_output(state: &State, output: &OutputSnapshot) -> Rect {
    if state.drm_layout_initialized || nested_multi(state) {
        to_api_rect(state.work_area_on(&output.connector))
    } else {
        to_api_rect(state.work_area())
    }
}

pub(super) fn display_work_areas(
    state: &State,
    outputs: &[OutputSnapshot],
) -> Vec<(OutputId, Rect)> {
    outputs
        .iter()
        .map(|output| (output.id.clone(), work_area_for_output(state, output)))
        .collect()
}

pub(super) fn work_areas_match(
    state: &State,
    outputs: &[OutputSnapshot],
    areas: &[(OutputId, Rect)],
) -> bool {
    outputs.len() == areas.len()
        && outputs.iter().zip(areas).all(|(output, (id, area))| {
            output.id == *id && work_area_for_output(state, output) == *area
        })
}

pub(super) fn work_area_for_id(areas: &[(OutputId, Rect)], output: &OutputId) -> Option<Rect> {
    areas
        .iter()
        .find(|(id, _)| id == output)
        .map(|(_, area)| *area)
}

pub(super) fn output_for_name<'a>(
    outputs: &'a [OutputSnapshot],
    name: &str,
) -> Option<&'a OutputId> {
    outputs
        .iter()
        .find(|output| output.connector == name)
        .or_else(|| outputs.iter().find(|output| output.primary))
        .map(|output| &output.id)
}

/// Only live output IDs may be written. These IDs are the same keys the DRM reader uses.
pub(super) fn scale_keys_for_output(outputs: &[OutputSnapshot], id: &OutputId) -> Vec<String> {
    outputs
        .iter()
        .find(|output| &output.id == id)
        .map_or_else(Vec::new, |output| vec![output.id.as_str().to_owned()])
}

pub(super) fn output_at_point(
    outputs: &[OutputSnapshot],
    point: (i32, i32),
) -> Option<&OutputSnapshot> {
    outputs
        .iter()
        .find(|output| {
            let rect = output.geometry;
            point.0 >= rect.x
                && point.0 < rect.x.saturating_add(rect.width)
                && point.1 >= rect.y
                && point.1 < rect.y.saturating_add(rect.height)
        })
        .or_else(|| outputs.iter().find(|output| output.primary))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(slot: usize, x: i32, primary: bool) -> OutputSnapshot {
        OutputSnapshot {
            id: OutputId::new(crate::output_layout::connector_output_key(&format!(
                "connector-{slot}"
            ))),
            connector: format!("connector-{slot}"),
            edid_identity: String::new(),
            connected: true,
            primary,
            geometry: Rect {
                x,
                y: 0,
                width: 100,
                height: 80,
            },
            current_mode: ModeId(1),
            modes: Vec::new(),
            shell_scale_percent: 100,
            rotation: flamewm_api::display::Rotation::Normal,
        }
    }

    #[test]
    fn scale_writer_uses_connectors_after_reordering_and_replug() {
        let outputs = vec![
            output(2, 0, false),
            output(0, 100, true),
            output(1, 200, false),
        ];
        assert_eq!(
            scale_keys_for_output(&outputs, &OutputId::new("wayland-connector-0")),
            vec!["wayland-connector-0"]
        );
        assert_eq!(
            scale_keys_for_output(&outputs, &OutputId::new("wayland-connector-2")),
            vec!["wayland-connector-2"]
        );
        assert_eq!(
            scale_keys_for_output(&outputs, &OutputId::new("wayland-3")),
            Vec::<String>::new()
        );
        assert_eq!(
            output_at_point(&outputs, (25, 10)).unwrap().id.as_str(),
            "wayland-connector-2"
        );
        assert_eq!(
            output_at_point(&outputs, (150, 10)).unwrap().id.as_str(),
            "wayland-connector-0"
        );
        let scales = BTreeMap::from([
            ("wayland-connector-0".to_owned(), 150),
            ("wayland-connector-2".to_owned(), 125),
        ]);
        for (slot, percent) in [(2, 125), (0, 150), (1, 100)] {
            let connector = format!("connector-{slot}");
            let id = OutputId::new(crate::output_layout::connector_output_key(&connector));
            assert_eq!(
                scale_keys_for_output(&outputs, &id),
                vec![id.as_str().to_owned()]
            );
            assert_eq!(
                crate::output_layout::output_scale_percent(&scales, &connector),
                percent
            );
        }
    }

    #[test]
    fn work_area_follows_window_output() {
        let first = Rect::new(0, 0, 100, 70);
        let second = Rect::new(100, 0, 100, 65);
        let areas = vec![(slot_id(0), first), (slot_id(2), second)];
        assert_eq!(work_area_for_id(&areas, &slot_id(2)), Some(second));
        assert_eq!(work_area_for_id(&areas, &slot_id(0)), Some(first));
        assert_eq!(work_area_for_id(&areas, &slot_id(1)), None);
    }
}
