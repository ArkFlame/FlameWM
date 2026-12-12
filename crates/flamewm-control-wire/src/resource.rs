//! Read-only `com.arkflame.FlameWM1.ResourceScheduler.Status` snapshot: DTO fields only, fixed
//! enum names, bounded strings and collections. Raw scheduler state is never serialized.

use super::*;
use flamewm_api::resource_policy::PriorityClass;
use flamewm_api::resource_status::{
    Availability, BoostApp, BoostReason, CapGroup, CapabilitiesSummary, MAX_CAP_GROUPS,
    MAX_ID_BYTES, ResourceStatus, RestoreHealth,
};

pub(crate) fn resource_status_dict(status: &ResourceStatus) -> WireDict {
    let capabilities = &status.capabilities;
    let mut out = dict_of([
        ("generation", WireValue::U64(status.generation)),
        (
            "weights",
            WireValue::String(resource_availability_name(capabilities.weights).to_owned()),
        ),
        (
            "quotas",
            WireValue::String(resource_availability_name(capabilities.quotas).to_owned()),
        ),
        (
            "recovery",
            WireValue::String(resource_availability_name(capabilities.recovery).to_owned()),
        ),
        ("conflict", WireValue::Bool(status.conflict)),
        (
            "restoreHealth",
            WireValue::String(resource_restore_health_name(status.restore_health).to_owned()),
        ),
        (
            "fullscreenActive",
            WireValue::Bool(status.fullscreen_active()),
        ),
        (
            "capGroups",
            WireValue::Array(
                status
                    .cap_groups()
                    .iter()
                    .map(resource_cap_group_value)
                    .collect(),
            ),
        ),
    ]);
    if let Some(boost) = status.boost_app() {
        out.insert(
            "boost".to_owned(),
            WireValue::Dict(resource_boost_dict(boost)),
        );
    }
    out
}

/// Decodes the reply body. The peer already redacted the snapshot, so it is rebuilt unlocked and
/// bounds are re-checked here: a malformed or oversize payload is an error, never clipped.
pub(crate) fn resource_status_snapshot(dict: &WireDict) -> Result<ResourceStatus, ControlError> {
    let groups = required_array(dict_value(dict, "capGroups")?, "capGroups")?;
    if groups.len() > MAX_CAP_GROUPS {
        return Err(invalid("capGroups exceeds the design bound"));
    }
    let cap_groups = groups
        .iter()
        .map(resource_cap_group_snapshot)
        .collect::<Result<Vec<_>, _>>()?;
    let boost_app = dict.get("boost").map(resource_boost_snapshot).transpose()?;
    Ok(ResourceStatus::new(
        dict_u64(dict, "generation")?,
        CapabilitiesSummary {
            weights: parse_resource_availability(dict_string(dict, "weights")?)?,
            quotas: parse_resource_availability(dict_string(dict, "quotas")?)?,
            recovery: parse_resource_availability(dict_string(dict, "recovery")?)?,
        },
        dict_bool(dict, "conflict")?,
        parse_resource_restore_health(dict_string(dict, "restoreHealth")?)?,
        false,
        dict_bool(dict, "fullscreenActive")?,
        boost_app,
        cap_groups,
    ))
}

fn resource_boost_dict(boost: &BoostApp) -> WireDict {
    dict_of([
        ("displayName", WireValue::String(boost.display_name.clone())),
        (
            "class",
            WireValue::String(resource_priority_class_name(boost.class).to_owned()),
        ),
        (
            "reason",
            WireValue::String(resource_boost_reason_name(boost.reason).to_owned()),
        ),
    ])
}

fn resource_boost_snapshot(value: &WireValue) -> Result<BoostApp, ControlError> {
    let dict = value
        .as_dict()
        .ok_or_else(|| invalid("boost must be a{sv}"))?;
    Ok(BoostApp {
        display_name: bounded_resource_string(dict, "displayName")?,
        class: parse_resource_priority_class(dict_string(dict, "class")?)?,
        reason: parse_resource_boost_reason(dict_string(dict, "reason")?)?,
    })
}

fn resource_cap_group_value(group: &CapGroup) -> WireValue {
    let mut out = dict_of([("appId", WireValue::String(group.app_id.clone()))]);
    if let Some(value) = group.cpu_percent {
        out.insert("cpuPercent".to_owned(), WireValue::Double(value));
    }
    if let Some(value) = group.budget_percent {
        out.insert("budgetPercent".to_owned(), WireValue::Double(value));
    }
    WireValue::Dict(out)
}

fn resource_cap_group_snapshot(value: &WireValue) -> Result<CapGroup, ControlError> {
    let dict = value
        .as_dict()
        .ok_or_else(|| invalid("cap group must be a{sv}"))?;
    Ok(CapGroup {
        app_id: bounded_resource_string(dict, "appId")?,
        cpu_percent: optional_finite_double(dict, "cpuPercent")?,
        budget_percent: optional_finite_double(dict, "budgetPercent")?,
    })
}

/// Absent key means `None`; a present key must be a finite double.
fn optional_finite_double(dict: &WireDict, key: &str) -> Result<Option<f64>, ControlError> {
    dict.get(key)
        .map(|value| {
            let number = value
                .as_f64()
                .ok_or_else(|| invalid(&format!("{key} must be double")))?;
            if number.is_finite() {
                Ok(number)
            } else {
                Err(invalid(&format!("{key} must be finite")))
            }
        })
        .transpose()
}

fn bounded_resource_string(dict: &WireDict, key: &str) -> Result<String, ControlError> {
    let value = dict_string(dict, key)?;
    if value.len() > MAX_ID_BYTES {
        return Err(invalid(&format!("{key} exceeds the design bound")));
    }
    Ok(value.to_owned())
}

const fn resource_availability_name(value: Availability) -> &'static str {
    match value {
        Availability::Unknown => "unknown",
        Availability::Unsupported => "unsupported",
        Availability::Unavailable => "unavailable",
        Availability::Available => "available",
    }
}

fn parse_resource_availability(value: &str) -> Result<Availability, ControlError> {
    match value {
        "unknown" => Ok(Availability::Unknown),
        "unsupported" => Ok(Availability::Unsupported),
        "unavailable" => Ok(Availability::Unavailable),
        "available" => Ok(Availability::Available),
        _ => Err(invalid("unknown resource availability")),
    }
}

const fn resource_restore_health_name(value: RestoreHealth) -> &'static str {
    match value {
        RestoreHealth::Unknown => "unknown",
        RestoreHealth::Healthy => "healthy",
        RestoreHealth::Recovering => "recovering",
        RestoreHealth::Failed => "failed",
    }
}

fn parse_resource_restore_health(value: &str) -> Result<RestoreHealth, ControlError> {
    match value {
        "unknown" => Ok(RestoreHealth::Unknown),
        "healthy" => Ok(RestoreHealth::Healthy),
        "recovering" => Ok(RestoreHealth::Recovering),
        "failed" => Ok(RestoreHealth::Failed),
        _ => Err(invalid("unknown restore health")),
    }
}

const fn resource_priority_class_name(value: PriorityClass) -> &'static str {
    match value {
        PriorityClass::Background => "background",
        PriorityClass::Visible => "visible",
        PriorityClass::Foreground => "foreground",
        PriorityClass::FullscreenBoost => "fullscreenBoost",
        PriorityClass::Critical => "critical",
    }
}

fn parse_resource_priority_class(value: &str) -> Result<PriorityClass, ControlError> {
    match value {
        "background" => Ok(PriorityClass::Background),
        "visible" => Ok(PriorityClass::Visible),
        "foreground" => Ok(PriorityClass::Foreground),
        "fullscreenBoost" => Ok(PriorityClass::FullscreenBoost),
        "critical" => Ok(PriorityClass::Critical),
        _ => Err(invalid("unknown priority class")),
    }
}

const fn resource_boost_reason_name(value: BoostReason) -> &'static str {
    match value {
        BoostReason::Fullscreen => "fullscreen",
        BoostReason::Unknown => "unknown",
    }
}

fn parse_resource_boost_reason(value: &str) -> Result<BoostReason, ControlError> {
    match value {
        "fullscreen" => Ok(BoostReason::Fullscreen),
        "unknown" => Ok(BoostReason::Unknown),
        _ => Err(invalid("unknown boost reason")),
    }
}
