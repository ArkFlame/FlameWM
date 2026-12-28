use super::*;
use flamewm_api::system::{
    AudioDefaultInputAction, AudioDefaultOutputAction, BluetoothDeviceAction, BluetoothDeviceOp,
    VpnConnectionAction, VpnConnectionOp, VpnConnectionUuid,
};

pub(crate) fn workspace_index_request(
    call: &WireCall,
    build: impl FnOnce(usize, u64) -> ControlRequest,
) -> Result<ControlRequest, ControlError> {
    expect_arity(call, 2)?;
    let index = usize::try_from(required_u32(&call.args[0], "index")?)
        .map_err(|_| invalid("index does not fit usize"))?;
    Ok(build(
        index,
        required_u64(&call.args[1], "expectedRevision")?,
    ))
}

pub(crate) fn shortcut_action_request(
    call: &WireCall,
    build: impl FnOnce(String, u64) -> ControlRequest,
) -> Result<ControlRequest, ControlError> {
    expect_arity(call, 2)?;
    Ok(build(
        required_string(&call.args[0], "action")?.to_owned(),
        required_u64(&call.args[1], "expectedRevision")?,
    ))
}

pub(crate) fn panel_app_request(
    call: &WireCall,
    build: impl FnOnce(DesktopAppId, u64) -> ControlRequest,
) -> Result<ControlRequest, ControlError> {
    expect_arity(call, 2)?;
    Ok(build(
        DesktopAppId::new(required_string(&call.args[0], "appId")?),
        required_u64(&call.args[1], "expectedRevision")?,
    ))
}

pub(crate) fn session_action(
    call: &WireCall,
    action: SessionAction,
) -> Result<ControlRequest, ControlError> {
    expect_arity(call, 0)?;
    Ok(ControlRequest::SessionAction(action))
}

pub(crate) fn system_action_request(
    call: &WireCall,
    member: &str,
) -> Result<ControlRequest, ControlError> {
    let (action, expected_revision) = match member {
        "SetWifiEnabled" => {
            expect_arity(call, 2)?;
            (
                SystemAction::SetWifiEnabled(
                    call.args[0]
                        .as_bool()
                        .ok_or_else(|| invalid("enabled must be bool"))?,
                ),
                required_u64(&call.args[1], "expectedRevision")?,
            )
        }
        "SetBluetoothPowered" => {
            expect_arity(call, 2)?;
            (
                SystemAction::SetBluetoothPowered {
                    powered: call.args[0]
                        .as_bool()
                        .ok_or_else(|| invalid("powered must be bool"))?,
                },
                required_u64(&call.args[1], "expectedRevision")?,
            )
        }
        "SetBluetoothDiscovering" => {
            expect_arity(call, 2)?;
            (
                SystemAction::SetBluetoothDiscovering {
                    discovering: call.args[0]
                        .as_bool()
                        .ok_or_else(|| invalid("discovering must be bool"))?,
                },
                required_u64(&call.args[1], "expectedRevision")?,
            )
        }
        "SetAirplaneMode" => {
            expect_arity(call, 2)?;
            (
                SystemAction::SetAirplaneMode(
                    call.args[0]
                        .as_bool()
                        .ok_or_else(|| invalid("enabled must be bool"))?,
                ),
                required_u64(&call.args[1], "expectedRevision")?,
            )
        }
        "ConnectKnown" => {
            expect_arity(call, 2)?;
            (
                SystemAction::ConnectKnown {
                    access_point_path: required_string(&call.args[0], "accessPointPath")?
                        .to_owned(),
                },
                required_u64(&call.args[1], "expectedRevision")?,
            )
        }
        "ConnectWifi" => {
            expect_arity(call, 3)?;
            (
                SystemAction::ConnectWifi {
                    access_point_path: required_string(&call.args[0], "accessPointPath")?
                        .to_owned(),
                    generation: required_u64(&call.args[1], "generation")?,
                },
                required_u64(&call.args[2], "expectedRevision")?,
            )
        }
        "JoinHiddenWifi" => {
            // Args: ssid, hasSecret, secret, generation, expectedRevision. The flag keeps an empty
            // passphrase distinct from an open network.
            expect_arity(call, 5)?;
            let secret = required_string(&call.args[2], "secret")?;
            let has_secret = required_bool(&call.args[1], "hasSecret")?;
            (
                SystemAction::JoinHiddenWifi {
                    ssid: required_string(&call.args[0], "ssid")?.to_owned(),
                    secret: has_secret.then(|| secret.to_owned()),
                    generation: required_u64(&call.args[3], "generation")?,
                },
                required_u64(&call.args[4], "expectedRevision")?,
            )
        }
        "SubmitNetworkSecret" => {
            expect_arity(call, 4)?;
            (
                SystemAction::SubmitNetworkSecret {
                    request_id: required_u64(&call.args[0], "requestId")?,
                    generation: required_u64(&call.args[1], "generation")?,
                    secret: required_string(&call.args[2], "secret")?.to_owned(),
                },
                required_u64(&call.args[3], "expectedRevision")?,
            )
        }
        "CancelNetworkSecret" => {
            expect_arity(call, 3)?;
            (
                SystemAction::CancelNetworkSecret {
                    request_id: required_u64(&call.args[0], "requestId")?,
                    generation: required_u64(&call.args[1], "generation")?,
                },
                required_u64(&call.args[2], "expectedRevision")?,
            )
        }
        "Disconnect" => system_simple_action(call, SystemAction::Disconnect)?,
        "Scan" => system_simple_action(call, SystemAction::Scan)?,
        "BatteryMenuOpened" => system_simple_action(call, SystemAction::BatteryMenuOpened)?,
        "BatteryMenuClosed" => system_simple_action(call, SystemAction::BatteryMenuClosed)?,
        "Play" => system_media_action(call, |bus_name| SystemAction::Play { bus_name })?,
        "Pause" => system_media_action(call, |bus_name| SystemAction::Pause { bus_name })?,
        "PlayPause" => system_media_action(call, |bus_name| SystemAction::PlayPause { bus_name })?,
        "Next" => system_media_action(call, |bus_name| SystemAction::Next { bus_name })?,
        "Previous" => system_media_action(call, |bus_name| SystemAction::Previous { bus_name })?,
        "SetVolume" => {
            expect_arity(call, 7)?;
            let percent = u8::try_from(required_u32(&call.args[3], "percent")?)
                .map_err(|_| invalid("percent exceeds u8"))?;
            if percent > 150 {
                return Err(invalid("percent must be in 0..=150"));
            }
            (
                SystemAction::SetVolume(AudioVolumeAction {
                    target: audio_target(
                        required_string(&call.args[0], "targetKind")?,
                        required_string(&call.args[1], "endpointKind")?,
                        required_u32(&call.args[2], "id")?,
                    )?,
                    percent,
                    generation: required_u64(&call.args[4], "generation")?,
                    server_generation: required_u64(&call.args[5], "serverGeneration")?,
                }),
                required_u64(&call.args[6], "expectedRevision")?,
            )
        }
        "SetMute" => {
            expect_arity(call, 7)?;
            (
                SystemAction::SetMute(AudioMuteAction {
                    target: audio_target(
                        required_string(&call.args[0], "targetKind")?,
                        required_string(&call.args[1], "endpointKind")?,
                        required_u32(&call.args[2], "id")?,
                    )?,
                    muted: call.args[3]
                        .as_bool()
                        .ok_or_else(|| invalid("muted must be bool"))?,
                    generation: required_u64(&call.args[4], "generation")?,
                    server_generation: required_u64(&call.args[5], "serverGeneration")?,
                }),
                required_u64(&call.args[6], "expectedRevision")?,
            )
        }
        "SetDefaultOutput" => {
            expect_arity(call, 4)?;
            (
                SystemAction::SetDefaultOutput(AudioDefaultOutputAction {
                    endpoint_id: required_u32(&call.args[0], "endpointId")?,
                    generation: required_u64(&call.args[1], "generation")?,
                    server_generation: required_u64(&call.args[2], "serverGeneration")?,
                }),
                required_u64(&call.args[3], "expectedRevision")?,
            )
        }
        "SetDefaultInput" => {
            expect_arity(call, 4)?;
            (
                SystemAction::SetDefaultInput(AudioDefaultInputAction {
                    endpoint_id: required_u32(&call.args[0], "endpointId")?,
                    generation: required_u64(&call.args[1], "generation")?,
                    server_generation: required_u64(&call.args[2], "serverGeneration")?,
                }),
                required_u64(&call.args[3], "expectedRevision")?,
            )
        }
        "SetPowerProfile" => {
            expect_arity(call, 2)?;
            let name = required_string(&call.args[0], "profile")?;
            let profile = flamewm_api::system::PowerProfile::from_wire(name)
                .ok_or_else(|| invalid("unknown power profile"))?;
            (
                SystemAction::SetPowerProfile(profile),
                required_u64(&call.args[1], "expectedRevision")?,
            )
        }
        "BluetoothDevice" => {
            // Additive: legacy [op, address, expectedRevision]; adapter form inserts
            // `adapter` before `expectedRevision`. Missing adapter decodes as empty.
            if call.args.len() != 3 && call.args.len() != 4 {
                return Err(invalid(&format!(
                    "{} expects 3 or 4 arguments",
                    call.member
                )));
            }
            let op = match required_string(&call.args[0], "op")? {
                "pair" => BluetoothDeviceOp::Pair,
                "connect" => BluetoothDeviceOp::Connect,
                "disconnect" => BluetoothDeviceOp::Disconnect,
                "trust" => BluetoothDeviceOp::SetTrusted(true),
                "untrust" => BluetoothDeviceOp::SetTrusted(false),
                "remove" => BluetoothDeviceOp::Remove,
                _ => return Err(invalid("unknown bluetooth device operation")),
            };
            let address = required_string(&call.args[1], "address")?;
            let (adapter, revision_index) = if call.args.len() == 4 {
                (required_string(&call.args[2], "adapter")?, 3)
            } else {
                ("", 2)
            };
            let action = BluetoothDeviceAction::new_on_adapter(op, address, adapter)
                .ok_or_else(|| invalid("bluetooth device address"))?;
            (
                SystemAction::BluetoothDevice(action),
                required_u64(&call.args[revision_index], "expectedRevision")?,
            )
        }
        "VpnConnection" => {
            expect_arity(call, 3)?;
            let op = match required_string(&call.args[0], "op")? {
                "activate" => VpnConnectionOp::Activate,
                "deactivate" => VpnConnectionOp::Deactivate,
                _ => return Err(invalid("unknown vpn connection operation")),
            };
            let uuid = VpnConnectionUuid::new(required_string(&call.args[1], "uuid")?)
                .ok_or_else(|| invalid("vpn connection uuid"))?;
            (
                SystemAction::VpnConnection(VpnConnectionAction { op, uuid }),
                required_u64(&call.args[2], "expectedRevision")?,
            )
        }
        "ForgetWifiProfile" => {
            expect_arity(call, 3)?;
            (
                SystemAction::ForgetWifiProfile {
                    profile_path: required_string(&call.args[0], "profilePath")?.to_owned(),
                    generation: required_u64(&call.args[1], "generation")?,
                },
                required_u64(&call.args[2], "expectedRevision")?,
            )
        }
        "SetWifiProfileAutoconnect" => {
            expect_arity(call, 4)?;
            (
                SystemAction::SetWifiProfileAutoconnect {
                    profile_path: required_string(&call.args[0], "profilePath")?.to_owned(),
                    autoconnect: call.args[1]
                        .as_bool()
                        .ok_or_else(|| invalid("autoconnect must be bool"))?,
                    generation: required_u64(&call.args[2], "generation")?,
                },
                required_u64(&call.args[3], "expectedRevision")?,
            )
        }
        "SetBrightness" => {
            expect_arity(call, 3)?;
            let percent = u8::try_from(required_u32(&call.args[0], "percent")?)
                .map_err(|_| invalid("percent exceeds u8"))?;
            if percent > 100 {
                return Err(invalid("percent must be in 0..=100"));
            }
            (
                SystemAction::SetBrightness(BrightnessAction {
                    percent,
                    generation: required_u64(&call.args[1], "generation")?,
                }),
                required_u64(&call.args[2], "expectedRevision")?,
            )
        }
        "SetOutputBrightness" => {
            expect_arity(call, 3)?;
            let percent = u8::try_from(required_u32(&call.args[1], "percent")?)
                .map_err(|_| invalid("percent exceeds u8"))?;
            if percent > 100 {
                return Err(invalid("percent must be in 0..=100"));
            }
            (
                SystemAction::SetOutputBrightness(OutputBrightnessAction {
                    connector: required_string(&call.args[0], "connector")?.to_owned(),
                    percent,
                }),
                required_u64(&call.args[2], "expectedRevision")?,
            )
        }
        _ => {
            return Err(ControlError {
                name: flamewm_control_core::error_name(ErrorCode::NotFound),
                code: ErrorCode::NotFound,
                message: format!("unknown Flame Control system method {member}"),
            });
        }
    };
    Ok(ControlRequest::SystemAction {
        action,
        expected_revision,
    })
}

pub(crate) fn system_simple_action(
    call: &WireCall,
    action: SystemAction,
) -> Result<(SystemAction, u64), ControlError> {
    expect_arity(call, 1)?;
    Ok((action, required_u64(&call.args[0], "expectedRevision")?))
}

pub(crate) fn system_media_action(
    call: &WireCall,
    action: impl FnOnce(String) -> SystemAction,
) -> Result<(SystemAction, u64), ControlError> {
    expect_arity(call, 2)?;
    Ok((
        action(required_string(&call.args[0], "busName")?.to_owned()),
        required_u64(&call.args[1], "expectedRevision")?,
    ))
}

pub(crate) fn system_action_call(action: &SystemAction, expected_revision: u64) -> WireCall {
    let (member, mut args) = match action {
        SystemAction::SetWifiEnabled(enabled) => {
            ("SetWifiEnabled", vec![WireValue::Bool(*enabled)])
        }
        SystemAction::SetBluetoothPowered { powered } => {
            ("SetBluetoothPowered", vec![WireValue::Bool(*powered)])
        }
        SystemAction::SetBluetoothDiscovering { discovering } => (
            "SetBluetoothDiscovering",
            vec![WireValue::Bool(*discovering)],
        ),
        SystemAction::SetAirplaneMode(enabled) => {
            ("SetAirplaneMode", vec![WireValue::Bool(*enabled)])
        }
        SystemAction::ConnectKnown { access_point_path } => (
            "ConnectKnown",
            vec![WireValue::String(access_point_path.clone())],
        ),
        SystemAction::ConnectWifi {
            access_point_path,
            generation,
        } => (
            "ConnectWifi",
            vec![
                WireValue::String(access_point_path.clone()),
                WireValue::U64(*generation),
            ],
        ),
        SystemAction::JoinHiddenWifi {
            ssid,
            secret,
            generation,
        } => (
            "JoinHiddenWifi",
            vec![
                WireValue::String(ssid.clone()),
                WireValue::Bool(secret.is_some()),
                WireValue::String(secret.clone().unwrap_or_default()),
                WireValue::U64(*generation),
            ],
        ),
        SystemAction::SubmitNetworkSecret {
            request_id,
            generation,
            secret,
        } => (
            "SubmitNetworkSecret",
            vec![
                WireValue::U64(*request_id),
                WireValue::U64(*generation),
                WireValue::String(secret.clone()),
            ],
        ),
        SystemAction::CancelNetworkSecret {
            request_id,
            generation,
        } => (
            "CancelNetworkSecret",
            vec![WireValue::U64(*request_id), WireValue::U64(*generation)],
        ),
        SystemAction::Disconnect => ("Disconnect", Vec::new()),
        SystemAction::Scan => ("Scan", Vec::new()),
        SystemAction::BatteryMenuOpened => ("BatteryMenuOpened", Vec::new()),
        SystemAction::BatteryMenuClosed => ("BatteryMenuClosed", Vec::new()),
        SystemAction::Play { bus_name } => ("Play", vec![WireValue::String(bus_name.clone())]),
        SystemAction::Pause { bus_name } => ("Pause", vec![WireValue::String(bus_name.clone())]),
        SystemAction::PlayPause { bus_name } => {
            ("PlayPause", vec![WireValue::String(bus_name.clone())])
        }
        SystemAction::Next { bus_name } => ("Next", vec![WireValue::String(bus_name.clone())]),
        SystemAction::Previous { bus_name } => {
            ("Previous", vec![WireValue::String(bus_name.clone())])
        }
        SystemAction::SetVolume(action) => (
            "SetVolume",
            audio_action_args(
                action.target,
                Some(action.percent),
                None,
                action.generation,
                action.server_generation,
            ),
        ),
        SystemAction::SetMute(action) => (
            "SetMute",
            audio_action_args(
                action.target,
                None,
                Some(action.muted),
                action.generation,
                action.server_generation,
            ),
        ),
        SystemAction::SetDefaultOutput(action) => (
            "SetDefaultOutput",
            vec![
                WireValue::U32(action.endpoint_id),
                WireValue::U64(action.generation),
                WireValue::U64(action.server_generation),
            ],
        ),
        SystemAction::SetDefaultInput(action) => (
            "SetDefaultInput",
            vec![
                WireValue::U32(action.endpoint_id),
                WireValue::U64(action.generation),
                WireValue::U64(action.server_generation),
            ],
        ),
        SystemAction::SetPowerProfile(profile) => (
            "SetPowerProfile",
            vec![WireValue::String(profile.wire().to_owned())],
        ),
        SystemAction::BluetoothDevice(action) => {
            let op = match action.op {
                BluetoothDeviceOp::Pair => "pair",
                BluetoothDeviceOp::Connect => "connect",
                BluetoothDeviceOp::Disconnect => "disconnect",
                BluetoothDeviceOp::SetTrusted(true) => "trust",
                BluetoothDeviceOp::SetTrusted(false) => "untrust",
                BluetoothDeviceOp::Remove => "remove",
            };
            // Additive: emit `adapter` only when non-empty so empty stays legacy-shaped.
            let mut args = vec![
                WireValue::String(op.to_owned()),
                WireValue::String(action.address.clone()),
            ];
            if !action.adapter.is_empty() {
                args.push(WireValue::String(action.adapter.clone()));
            }
            ("BluetoothDevice", args)
        }
        SystemAction::VpnConnection(action) => {
            let op = match action.op {
                VpnConnectionOp::Activate => "activate",
                VpnConnectionOp::Deactivate => "deactivate",
            };
            (
                "VpnConnection",
                vec![
                    WireValue::String(op.to_owned()),
                    WireValue::String(action.uuid.as_str().to_owned()),
                ],
            )
        }
        SystemAction::ForgetWifiProfile {
            profile_path,
            generation,
        } => (
            "ForgetWifiProfile",
            vec![
                WireValue::String(profile_path.clone()),
                WireValue::U64(*generation),
            ],
        ),
        SystemAction::SetWifiProfileAutoconnect {
            profile_path,
            autoconnect,
            generation,
        } => (
            "SetWifiProfileAutoconnect",
            vec![
                WireValue::String(profile_path.clone()),
                WireValue::Bool(*autoconnect),
                WireValue::U64(*generation),
            ],
        ),
        SystemAction::SetBrightness(action) => (
            "SetBrightness",
            vec![
                WireValue::U32(u32::from(action.percent)),
                WireValue::U64(action.generation),
            ],
        ),
        SystemAction::SetOutputBrightness(action) => (
            "SetOutputBrightness",
            vec![
                WireValue::String(action.connector.clone()),
                WireValue::U32(u32::from(action.percent)),
            ],
        ),
    };
    args.push(WireValue::U64(expected_revision));
    WireCall::new(IFACE_SYSTEM, member, args)
}

pub(crate) fn audio_action_args(
    target: AudioTarget,
    percent: Option<u8>,
    muted: Option<bool>,
    generation: u64,
    server_generation: u64,
) -> Vec<WireValue> {
    let (target_kind, endpoint_kind, id) = match target {
        AudioTarget::Endpoint { id, kind } => ("endpoint", audio_endpoint_kind_name(kind), id),
        AudioTarget::Stream { id } => ("stream", "", id),
    };
    let mut args = vec![
        WireValue::String(target_kind.to_owned()),
        WireValue::String(endpoint_kind.to_owned()),
        WireValue::U32(id),
    ];
    if let Some(percent) = percent {
        args.push(WireValue::U32(u32::from(percent)));
    }
    if let Some(muted) = muted {
        args.push(WireValue::Bool(muted));
    }
    args.push(WireValue::U64(generation));
    args.push(WireValue::U64(server_generation));
    args
}

pub(crate) fn expect_arity(call: &WireCall, expected: usize) -> Result<(), ControlError> {
    if call.args.len() == expected {
        Ok(())
    } else {
        Err(invalid(&format!(
            "{} expects {expected} arguments",
            call.member
        )))
    }
}

pub(crate) fn required_u64(value: &WireValue, name: &str) -> Result<u64, ControlError> {
    value
        .as_u64()
        .ok_or_else(|| invalid(&format!("{name} must be uint64")))
}

pub(crate) fn required_u32(value: &WireValue, name: &str) -> Result<u32, ControlError> {
    value
        .as_u32()
        .ok_or_else(|| invalid(&format!("{name} must be uint32")))
}

pub(crate) fn required_bool(value: &WireValue, name: &str) -> Result<bool, ControlError> {
    value
        .as_bool()
        .ok_or_else(|| invalid(&format!("{name} must be bool")))
}

pub(crate) fn required_string<'a>(
    value: &'a WireValue,
    name: &str,
) -> Result<&'a str, ControlError> {
    value
        .as_str()
        .ok_or_else(|| invalid(&format!("{name} must be string")))
}

pub(crate) fn required_dict<'a>(
    value: &'a WireValue,
    name: &str,
) -> Result<&'a WireDict, ControlError> {
    value
        .as_dict()
        .ok_or_else(|| invalid(&format!("{name} must be a{{sv}}")))
}

pub(crate) fn parse_edge(value: &str) -> Result<PanelEdge, ControlError> {
    match value.to_ascii_lowercase().as_str() {
        "bottom" => Ok(PanelEdge::Bottom),
        "top" => Ok(PanelEdge::Top),
        "left" => Ok(PanelEdge::Left),
        "right" => Ok(PanelEdge::Right),
        _ => Err(invalid("edge must be bottom/top/left/right")),
    }
}

pub(crate) fn nullary(
    call: &WireCall,
    request: ControlRequest,
) -> Result<ControlRequest, ControlError> {
    expect_arity(call, 0).map(|()| request)
}

pub(crate) fn nullary_call(interface: &str, member: &str) -> WireCall {
    WireCall::new(interface, member, Vec::new())
}

pub(crate) fn invalid(message: &str) -> ControlError {
    ControlError {
        name: flamewm_control_core::error_name(ErrorCode::InvalidArgument),
        code: ErrorCode::InvalidArgument,
        message: message.to_owned(),
    }
}

pub(crate) fn u32_saturating(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

pub(crate) fn i32_saturating(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}
