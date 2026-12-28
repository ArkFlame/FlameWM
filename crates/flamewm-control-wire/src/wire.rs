use super::*;

pub type WireDict = BTreeMap<String, WireValue>;

#[derive(Debug, Clone, PartialEq)]
pub enum WireValue {
    Bool(bool),
    U32(u32),
    U64(u64),
    I32(i32),
    I64(i64),
    /// D-Bus `d`. Callers must only send finite values; the decoder rejects the rest.
    Double(f64),
    String(String),
    StringArray(Vec<String>),
    /// Raw byte blob (D-Bus `ay`): thumbnail pixels. Shared, so a producer that already owns an
    /// `Arc<Vec<u8>>` (the switcher thumbnail) hands it over with a reference-count bump, not a copy.
    Bytes(std::sync::Arc<Vec<u8>>),
    Array(Vec<WireValue>),
    Dict(WireDict),
    /// Same D-Bus `a{sv}` encoding as `Dict`, but the map is shared: a producer that holds the
    /// cached settings dict hands over an `Arc` clone instead of a deep copy of every row.
    SharedDict(std::sync::Arc<WireDict>),
}

impl WireValue {
    pub(crate) fn as_u64(&self) -> Option<u64> {
        match self {
            Self::U64(value) => Some(*value),
            Self::U32(value) => Some(u64::from(*value)),
            _ => None,
        }
    }

    pub(crate) fn as_u32(&self) -> Option<u32> {
        match self {
            Self::U32(value) => Some(*value),
            Self::U64(value) => u32::try_from(*value).ok(),
            _ => None,
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub(crate) fn as_i32(&self) -> Option<i32> {
        match self {
            Self::I32(value) => Some(*value),
            Self::I64(value) => i32::try_from(*value).ok(),
            _ => None,
        }
    }

    pub(crate) fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Double(value) => Some(*value),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[WireValue]> {
        match self {
            Self::Array(value) => Some(value),
            _ => None,
        }
    }

    pub(crate) fn as_string_array(&self) -> Option<&[String]> {
        match self {
            Self::StringArray(value) => Some(value),
            _ => None,
        }
    }

    pub(crate) fn as_dict(&self) -> Option<&WireDict> {
        match self {
            Self::Dict(value) => Some(value),
            Self::SharedDict(value) => Some(value.as_ref()),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct WireCall {
    pub interface: String,
    pub member: String,
    pub args: Vec<WireValue>,
    /// Monotonic clock supplied by the WM reactor; not part of the D-Bus ABI.
    pub now_ms: u64,
}

impl core::fmt::Debug for WireCall {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Both secret-bearing calls carry the secret at index 2.
        let args: Vec<_> = if self.interface == IFACE_SYSTEM
            && (self.member == "SubmitNetworkSecret" || self.member == "JoinHiddenWifi")
        {
            self.args
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    if index == 2 {
                        WireValue::String("<redacted>".to_owned())
                    } else {
                        value.clone()
                    }
                })
                .collect()
        } else {
            self.args.clone()
        };
        f.debug_struct("WireCall")
            .field("interface", &self.interface)
            .field("member", &self.member)
            .field("args", &args)
            .field("now_ms", &self.now_ms)
            .finish()
    }
}

impl WireCall {
    #[must_use]
    pub fn new(
        interface: impl Into<String>,
        member: impl Into<String>,
        args: Vec<WireValue>,
    ) -> Self {
        Self {
            interface: interface.into(),
            member: member.into(),
            args,
            now_ms: 0,
        }
    }

    #[must_use]
    pub fn with_now_ms(mut self, now_ms: u64) -> Self {
        self.now_ms = now_ms;
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WireReply {
    pub values: Vec<WireValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireError {
    pub name: String,
    pub message: String,
}

impl From<ControlError> for WireError {
    fn from(value: ControlError) -> Self {
        Self {
            name: value.name.to_owned(),
            message: value.message,
        }
    }
}
