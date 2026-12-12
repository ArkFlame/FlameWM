//! Pure systemd resource-control D-Bus messages and decoders.

use dbus::arg::{PropMap, RefArg, Variant};
use dbus::{Message, MessageType, Path};

const SERVICE: &str = "org.freedesktop.systemd1";
const MANAGER_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER_INTERFACE: &str = "org.freedesktop.systemd1.Manager";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";

type Property = (String, Variant<Box<dyn RefArg>>);

/// A supported runtime CPU property change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prop {
    /// Set CPU weight.
    CpuWeight(u16),
    /// Reset CPU weight to its unset value.
    ClearCpuWeight,
    /// Set CPU quota in microseconds per second.
    CpuQuotaPerSecUsec(u64),
    /// Reset CPU quota to unlimited.
    ClearCpuQuota,
}

/// The job path, unit and result from a manager job completion signal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobRemoved {
    /// Object path of the completed job.
    pub job: String,
    /// Unit associated with the job.
    pub unit: String,
    /// Systemd job result.
    pub result: String,
}

/// Raw CPU property values, including systemd's unset sentinels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnitCpuProps {
    /// Raw CPU weight.
    pub cpu_weight: Option<u64>,
    /// Raw CPU quota in microseconds per second.
    pub cpu_quota_per_sec_usec: Option<u64>,
    /// Raw CPU quota period in microseconds.
    pub cpu_quota_period_usec: Option<u64>,
}

/// Accepts only bounded, application-owned scope names.
pub fn validate_scope_name(name: &str) -> Result<(), String> {
    let Some(body) = name
        .strip_prefix("flamewm-app-")
        .and_then(|s| s.strip_suffix(".scope"))
    else {
        return Err("not an application-owned scope name".into());
    };
    let Some((token, number)) = body.rsplit_once('-') else {
        return Err("scope name requires a token and number".into());
    };
    if name.len() > 255
        || token.is_empty()
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || number.is_empty()
        || !number.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("invalid scope name".into());
    }
    Ok(())
}

/// Builds a transient scope request for the supplied nonzero process IDs.
pub fn start_transient_scope_message(name: &str, pids: &[u32]) -> Result<Message, String> {
    validate_scope_name(name)?;
    if pids.is_empty() || pids.contains(&0) {
        return Err("scope requires nonzero process IDs".into());
    }
    let properties: Vec<Property> = vec![
        ("PIDs".into(), Variant(Box::new(pids.to_vec()))),
        ("Delegate".into(), Variant(Box::new(false))),
        ("CPUAccounting".into(), Variant(Box::new(true))),
        (
            "Description".into(),
            Variant(Box::new("FlameWM application scope".to_owned())),
        ),
    ];
    let aux: Vec<(String, Vec<Property>)> = Vec::new();
    Ok(Message::new_method_call(
        SERVICE,
        MANAGER_PATH,
        MANAGER_INTERFACE,
        "StartTransientUnit",
    )?
    .append3(name, "fail", properties)
    .append1(aux))
}

/// Builds a runtime-only property update for an application-owned scope.
pub fn set_unit_properties_message(unit: &str, props: &[Prop]) -> Result<Message, String> {
    validate_scope_name(unit)?;
    let mut properties: Vec<Property> = Vec::with_capacity(props.len());
    for prop in props {
        let (name, value) = match *prop {
            Prop::CpuWeight(value) if (1..=10_000).contains(&value) => {
                ("CPUWeight", u64::from(value))
            }
            Prop::CpuWeight(_) => return Err("CPU weight must be in 1..=10000".into()),
            Prop::ClearCpuWeight => ("CPUWeight", u64::MAX),
            Prop::CpuQuotaPerSecUsec(value) if (1_000..u64::MAX).contains(&value) => {
                ("CPUQuotaPerSecUSec", value)
            }
            Prop::CpuQuotaPerSecUsec(_) => return Err("invalid CPU quota".into()),
            Prop::ClearCpuQuota => ("CPUQuotaPerSecUSec", u64::MAX),
        };
        properties.push((name.into(), Variant(Box::new(value))));
    }
    Ok(Message::new_method_call(
        SERVICE,
        MANAGER_PATH,
        MANAGER_INTERFACE,
        "SetUnitProperties",
    )?
    .append3(unit, true, properties))
}

/// Builds a standard property read for a systemd unit object.
pub fn get_property_message(
    path: &str,
    interface: &str,
    property: &str,
) -> Result<Message, String> {
    if path.contains('\0') || interface.contains('\0') || property.contains('\0') {
        return Err("path and property names cannot contain NUL".into());
    }
    let path = Path::new(path)?;
    Ok(
        Message::new_method_call(SERVICE, path, PROPERTIES_INTERFACE, "Get")?
            .append2(interface, property),
    )
}

/// Decodes a manager `JobRemoved` signal.
#[must_use]
pub fn parse_job_removed(message: &Message) -> Option<JobRemoved> {
    if message.msg_type() != MessageType::Signal
        || message.path().as_deref() != Some(MANAGER_PATH)
        || message.interface().as_deref() != Some(MANAGER_INTERFACE)
        || message.member().as_deref() != Some("JobRemoved")
    {
        return None;
    }
    let (_, job, unit, result): (u32, Path<'_>, &str, &str) = message.read4().ok()?;
    Some(JobRemoved {
        job: job.to_string(),
        unit: unit.to_owned(),
        result: result.to_owned(),
    })
}

/// Extracts exact unsigned 64-bit CPU values from a D-Bus variant map.
#[must_use]
pub fn parse_cpu_props(properties: &PropMap) -> UnitCpuProps {
    let value = |name: &str| {
        properties
            .get(name)?
            .0
            .as_any()
            .downcast_ref::<u64>()
            .copied()
    };
    UnitCpuProps {
        cpu_weight: value("CPUWeight"),
        cpu_quota_per_sec_usec: value("CPUQuotaPerSecUSec"),
        cpu_quota_period_usec: value("CPUQuotaPeriodUSec"),
    }
}
