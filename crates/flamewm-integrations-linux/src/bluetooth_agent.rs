//! `BlueZ` pairing agent core: `org.bluez.Agent1` handlers and `org.bluez.AgentManager1`
//! registration. No UI and no event source of its own. The caller owns the system-bus pump
//! (`flamewm_dbus_reactor::BusPump`), registers `watch()` with the reactor and calls `on_ready`.
//!
//! Precedent: `.vendor/vela-main/bluetooth/src/agent.c` registers through `RegisterAgent` and then
//! `RequestDefaultAgent`, and unregisters on teardown. Standard: the `BlueZ` agent API
//! (`org.bluez.Agent1`, capabilities `NoInputNoOutput`, `DisplayOnly`, `KeyboardDisplay`).
//! Choice: a decision request is queued as a `PromptKind` and its reply is deferred until a
//! `Decision` arrives from the prompt UI, or until `PROMPT_TIMEOUT` expires it to `Rejected`
//! (D-bt fail-fast: a pairing never hangs). Capability `KeyboardDisplay` is announced because the
//! queue can answer PIN, passkey and confirmation prompts. Registration stays behind
//! `BLUETOOTH_AGENT_CAN_ANSWER`, which is true because the pairing card drives `decide`.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::time::{Duration, Instant};

use dbus::arg::messageitem::MessageItem;
use dbus::strings::ErrorName;
use dbus::{Message, MessageType, Path};
use flamewm_api::{FlameError, FlameResult};
use flamewm_dbus_reactor::{BusKind, BusPump, BusWatch, MessageDisposition};

use crate::agent_registration::OnRegisterFailure;
use crate::bluetooth::{
    BLUEZ_SERVICE, MATCH_OWNER, add_match_message, address_from_path, bluez_owner_change,
    device_name, device_props_message,
};
use crate::sender_pin::{OwnerPin, access_denied, name_owner, reply_from_owner};

pub const AGENT_MANAGER_IFACE: &str = "org.bluez.AgentManager1";
pub const AGENT_MANAGER_PATH: &str = "/org/bluez";
pub const AGENT_IFACE: &str = "org.bluez.Agent1";
/// Exported object path for the agent callbacks; `BlueZ` calls back on the unique bus name.
pub const AGENT_PATH: &str = "/org/flamewm/BluetoothAgent";
pub const AGENT_CAPABILITY: &str = "KeyboardDisplay";
pub const REJECTED_ERR: &str = "org.bluez.Error.Rejected";
pub const REJECTED_TEXT: &str = "pairing request declined";
pub const CANCELED_ERR: &str = "org.bluez.Error.Canceled";
pub const CANCELED_TEXT: &str = "pairing request cancelled";
/// Longest a prompt may stay unanswered before it is rejected (D-bt fail-fast).
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(30);
/// Prompts held at once; a call beyond this is rejected at once.
pub const MAX_PENDING: usize = 8;
/// `BlueZ` PIN codes are 1 to 16 characters; passkeys are 0 to 999999.
const MAX_PIN_LEN: usize = 16;
const MAX_PASSKEY: u32 = 999_999;
/// Registration gate, mirroring `POLKIT_AGENT_CAN_ANSWER`. True: the pairing card answers every prompt
/// through `BluetoothAgent::decide`. The shell does not register the agent while it is false.
pub const BLUETOOTH_AGENT_CAN_ANSWER: bool = true;
const REGISTER: &str = "RegisterAgent";
const REQUEST_DEFAULT: &str = "RequestDefaultAgent";
const UNREGISTER: &str = "UnregisterAgent";
/// Longest a registration step waits for its reply, and the bound on the shutdown flush.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

/// Agent methods that carry no decision (display notices, cancel, release). They get an empty
/// reply; `Cancel` and `Release` also retire every pending request.
pub const ACKNOWLEDGED_METHODS: [&str; 4] =
    ["DisplayPinCode", "DisplayPasskey", "Cancel", "Release"];

/// A decision the agent is waiting for, shown to the user by the prompt UI. `Debug` is manual: see
/// the impl below, which keeps typed secrets out of logs.
#[derive(Clone, PartialEq, Eq)]
pub enum PromptKind {
    /// `RequestConfirmation`: confirm that `passkey` is shown on the device.
    Confirm { device: String, passkey: u32 },
    /// `RequestAuthorization`: allow the device to pair.
    Authorize { device: String },
    /// `AuthorizeService`: allow the device to use the service with this UUID.
    AuthorizeService { device: String, uuid: String },
    /// `RequestPinCode`: the user types the PIN.
    PinCode { device: String },
    /// `RequestPasskey`: the user types the passkey.
    Passkey { device: String },
    /// `DisplayPasskey`: type `passkey` on the device; `entered` digits are typed so far. A notice
    /// that is acknowledged at once, never queued.
    DisplayPasskey {
        device: String,
        passkey: u32,
        entered: u16,
    },
    /// `DisplayPinCode`: type `pin` on the device. A notice that is acknowledged at once.
    DisplayPinCode { device: String, pin: String },
}

impl PromptKind {
    /// Device object path the request is about.
    #[must_use]
    pub fn device(&self) -> &str {
        match self {
            Self::Confirm { device, .. }
            | Self::Authorize { device }
            | Self::AuthorizeService { device, .. }
            | Self::PinCode { device }
            | Self::Passkey { device }
            | Self::DisplayPasskey { device, .. }
            | Self::DisplayPinCode { device, .. } => device,
        }
    }

    /// The same request with its device replaced by the label the card shows.
    #[must_use]
    pub fn with_device(mut self, label: String) -> Self {
        let device = match &mut self {
            Self::Confirm { device, .. }
            | Self::Authorize { device }
            | Self::AuthorizeService { device, .. }
            | Self::PinCode { device }
            | Self::Passkey { device }
            | Self::DisplayPasskey { device, .. }
            | Self::DisplayPinCode { device, .. } => device,
        };
        *device = label;
        self
    }
}

impl core::fmt::Debug for PromptKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // The PIN and the display passkey are typed on the device, so neither value is printed.
        // The confirmation passkey is compared on screen rather than typed, so it stays visible.
        const REDACTED: &str = "<redacted>";
        match self {
            Self::Confirm { device, passkey } => f
                .debug_struct("Confirm")
                .field("device", device)
                .field("passkey", passkey)
                .finish(),
            Self::Authorize { device } => {
                f.debug_struct("Authorize").field("device", device).finish()
            }
            Self::AuthorizeService { device, uuid } => f
                .debug_struct("AuthorizeService")
                .field("device", device)
                .field("uuid", uuid)
                .finish(),
            Self::PinCode { device } => f.debug_struct("PinCode").field("device", device).finish(),
            Self::Passkey { device } => f.debug_struct("Passkey").field("device", device).finish(),
            Self::DisplayPasskey {
                device, entered, ..
            } => f
                .debug_struct("DisplayPasskey")
                .field("device", device)
                .field("passkey", &REDACTED)
                .field("entered", entered)
                .finish(),
            Self::DisplayPinCode { device, .. } => f
                .debug_struct("DisplayPinCode")
                .field("device", device)
                .field("pin", &REDACTED)
                .finish(),
        }
    }
}

/// The answer chosen by the prompt UI. `Accept` carries the typed value for PIN and passkey
/// prompts, and `None` for confirmations and authorizations.
#[derive(Clone, PartialEq, Eq)]
pub enum Decision {
    Accept(Option<String>),
    Reject,
    Cancel,
}

impl core::fmt::Debug for Decision {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            // The typed PIN or passkey is a secret: `Debug` shows only whether one was given.
            Self::Accept(value) => f
                .debug_tuple("Accept")
                .field(&value.as_ref().map(|_| "<redacted>"))
                .finish(),
            Self::Reject => f.write_str("Reject"),
            Self::Cancel => f.write_str("Cancel"),
        }
    }
}

/// One queued call with its three prepared replies, built from the call while it is borrowed.
struct Pending {
    kind: PromptKind,
    accept: Message,
    reject: Message,
    cancel: Message,
    since: Instant,
}

/// Decision requests waiting for a UI answer. UI-agnostic: a prompt card lists `prompts`, answers
/// with `decide`, and the owner sends `take_outbox`. Replies are queued in the order decided.
pub struct PromptQueue {
    next_id: u64,
    pending: BTreeMap<u64, Pending>,
    outbox: Vec<Message>,
    /// Latest display notice. Each notice replaces the last: `BlueZ` resends passkeys as digits are
    /// typed on the device.
    notice: Option<PromptKind>,
    /// How long a prompt waits before `expire` rejects it. Tests inject a shorter one.
    timeout: Duration,
}

impl Default for PromptQueue {
    fn default() -> Self {
        Self::new(PROMPT_TIMEOUT)
    }
}

impl PromptQueue {
    #[must_use]
    pub fn new(timeout: Duration) -> Self {
        Self {
            next_id: 0,
            pending: BTreeMap::new(),
            outbox: Vec::new(),
            notice: None,
            timeout,
        }
    }

    #[must_use]
    pub fn is_full(&self) -> bool {
        self.pending.len() >= MAX_PENDING
    }

    /// Holds one decision request. The reply is sent only after `decide` or `expire`.
    pub fn enqueue(&mut self, call: &Message, kind: PromptKind, now: Instant) -> u64 {
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        while self.pending.contains_key(&self.next_id) {
            self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        }
        // A decision request supersedes a display notice: the card now needs an answer.
        self.notice = None;
        let pending = Pending {
            kind,
            accept: call.method_return(),
            reject: error_reply(call, REJECTED_ERR, REJECTED_TEXT),
            cancel: error_reply(call, CANCELED_ERR, CANCELED_TEXT),
            since: now,
        };
        self.pending.insert(self.next_id, pending);
        self.next_id
    }

    /// Pending prompts, oldest first, for the UI to show.
    pub fn prompts(&self) -> impl Iterator<Item = (u64, &PromptKind)> + '_ {
        self.pending
            .iter()
            .map(|(id, pending)| (*id, &pending.kind))
    }

    /// Answers prompt `id`. Returns `false` for unknown or already answered ids.
    pub fn decide(&mut self, id: u64, decision: Decision) -> bool {
        let Some(pending) = self.pending.remove(&id) else {
            return false;
        };
        self.outbox.push(finish(pending, decision));
        true
    }

    /// Rejects every prompt pending for at least the queue timeout. Returns how many expired.
    pub fn expire(&mut self, now: Instant) -> usize {
        let stale: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, p)| now.saturating_duration_since(p.since) >= self.timeout)
            .map(|(id, _)| *id)
            .collect();
        for id in &stale {
            self.decide(*id, Decision::Reject);
        }
        stale.len()
    }

    /// When the oldest pending prompt expires, so the shell can wake then.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending.values().map(|p| p.since + self.timeout).min()
    }

    /// Rejects every pending prompt, for orderly shutdown.
    pub fn reject_all(&mut self) {
        let ids: Vec<u64> = self.pending.keys().copied().collect();
        for id in ids {
            self.decide(id, Decision::Reject);
        }
    }

    /// Answers every pending prompt with `Canceled` and hides the notice, for a service-side
    /// cancel, a release, or a `BlueZ` restart.
    pub fn cancel_all(&mut self) {
        let ids: Vec<u64> = self.pending.keys().copied().collect();
        for id in ids {
            self.decide(id, Decision::Cancel);
        }
        self.notice = None;
    }

    /// Takes the replies to send on the bus, in the order they were decided.
    pub fn take_outbox(&mut self) -> Vec<Message> {
        std::mem::take(&mut self.outbox)
    }
}

/// Checks a typed PIN or passkey before the UI sends `Accept`, so the card can keep the prompt open
/// and say why. Same rule `finish` applies to the reply: PIN 1 to 16 characters, passkey a number
/// up to 999999. Other kinds carry no typed value and always pass.
///
/// # Errors
/// Returns the message to show when the text is not a valid PIN or passkey.
pub fn check_typed(kind: &PromptKind, text: &str) -> Result<(), &'static str> {
    match kind {
        PromptKind::PinCode { .. } if (1..=MAX_PIN_LEN).contains(&text.len()) => Ok(()),
        PromptKind::PinCode { .. } => Err("PIN is 1 to 16 characters"),
        PromptKind::Passkey { .. } => match text.parse::<u32>() {
            Ok(passkey) if passkey <= MAX_PASSKEY => Ok(()),
            _ => Err("Passkey is a number up to 999999"),
        },
        _ => Ok(()),
    }
}

/// Picks the reply for a decided prompt. Invalid typed values (empty or over-long PIN, passkey that
/// is not a number up to 999999) are refused, as `BlueZ` expects a value or an error.
fn finish(pending: Pending, decision: Decision) -> Message {
    let Pending {
        kind,
        mut accept,
        reject,
        cancel,
        ..
    } = pending;
    match decision {
        Decision::Reject => reject,
        Decision::Cancel => cancel,
        Decision::Accept(value) => match (&kind, value) {
            (PromptKind::PinCode { .. }, Some(pin)) if (1..=MAX_PIN_LEN).contains(&pin.len()) => {
                accept.append_items(&[MessageItem::Str(pin)]);
                accept
            }
            (PromptKind::Passkey { .. }, Some(text)) => match text.parse::<u32>() {
                Ok(passkey) if passkey <= MAX_PASSKEY => {
                    accept.append_items(&[MessageItem::UInt32(passkey)]);
                    accept
                }
                _ => reject,
            },
            (PromptKind::PinCode { .. } | PromptKind::Passkey { .. }, _) => reject,
            _ => accept,
        },
    }
}

fn manager_call(member: &str, object: &'static str) -> FlameResult<Message> {
    let mut call = Message::new_method_call(
        BLUEZ_SERVICE,
        AGENT_MANAGER_PATH,
        AGENT_MANAGER_IFACE,
        member,
    )
    .map_err(|error| FlameError::invalid(format!("bluez agent message: {error}")))?;
    call.append_items(&[MessageItem::ObjectPath(Path::from(object))]);
    Ok(call)
}

/// `RegisterAgent(object_path, capability)` for this agent. Pure: no bus required.
pub fn register_message() -> FlameResult<Message> {
    let mut call = manager_call(REGISTER, AGENT_PATH)?;
    call.append_items(&[MessageItem::Str(AGENT_CAPABILITY.to_owned())]);
    Ok(call)
}

/// `RequestDefaultAgent(object_path)`. Pure: no bus required.
pub fn request_default_message() -> FlameResult<Message> {
    manager_call(REQUEST_DEFAULT, AGENT_PATH)
}

/// `UnregisterAgent(object_path)`. Pure: no bus required.
pub fn unregister_message() -> FlameResult<Message> {
    manager_call(UNREGISTER, AGENT_PATH)
}

/// Subscribes the agent connection to `BlueZ` owner changes, so a restart can cancel prompts and
/// register again. Best effort: a failure only loses that recovery.
fn watch_owner(pump: &BusPump) -> FlameResult<()> {
    pump.send(add_match_message(MATCH_OWNER)?)?;
    Ok(())
}

fn error_reply(call: &Message, name: &str, text: &str) -> Message {
    let text = CString::new(text).unwrap_or_default();
    // The name is a constant that is always a valid D-Bus error name.
    let name = ErrorName::new(name).expect("constant BlueZ error name");
    call.error(&name, &text)
}

/// The decision request `BlueZ` sent with `member`, or `None` when the arguments do not match.
fn prompt_kind(message: &Message, member: &str) -> Option<PromptKind> {
    let items = message.get_items();
    let device = |path: &Path| path.to_string();
    match (member, items.as_slice()) {
        ("RequestConfirmation", [MessageItem::ObjectPath(path), MessageItem::UInt32(passkey)]) => {
            Some(PromptKind::Confirm {
                device: device(path),
                passkey: *passkey,
            })
        }
        ("RequestAuthorization", [MessageItem::ObjectPath(path)]) => Some(PromptKind::Authorize {
            device: device(path),
        }),
        ("AuthorizeService", [MessageItem::ObjectPath(path), MessageItem::Str(uuid)]) => {
            Some(PromptKind::AuthorizeService {
                device: device(path),
                uuid: crate::bluetooth::sanitize_device_name(uuid),
            })
        }
        ("RequestPinCode", [MessageItem::ObjectPath(path)]) => Some(PromptKind::PinCode {
            device: device(path),
        }),
        ("RequestPasskey", [MessageItem::ObjectPath(path)]) => Some(PromptKind::Passkey {
            device: device(path),
        }),
        _ => None,
    }
}

/// Routes one incoming call on `AGENT_PATH`. Decision requests are queued and answered later
/// (`Handled` now), notices are acknowledged, and anything else falls through as `Unhandled` so the
/// pump sends the standard D-Bus error reply.
#[must_use]
pub fn handle_agent_call(
    message: &Message,
    queue: &mut PromptQueue,
    now: Instant,
) -> MessageDisposition {
    if message.msg_type() != MessageType::MethodCall {
        return MessageDisposition::Unhandled;
    }
    let (Some(iface), Some(member), Some(path)) =
        (message.interface(), message.member(), message.path())
    else {
        return MessageDisposition::Unhandled;
    };
    let (iface, path) = (iface.to_string(), path.to_string());
    if iface != AGENT_IFACE || path != AGENT_PATH {
        return MessageDisposition::Unhandled;
    }
    let member = member.to_string();
    if member == "Cancel" || member == "Release" {
        // BlueZ withdrew the pairing (cancel) or the agent (release): no request may stay open.
        queue.cancel_all();
        return MessageDisposition::Reply(message.method_return());
    }
    if let Some(kind) = prompt_kind(message, &member) {
        if queue.is_full() {
            let refused = error_reply(message, REJECTED_ERR, REJECTED_TEXT);
            return MessageDisposition::Reply(refused);
        }
        queue.enqueue(message, kind, now);
        return MessageDisposition::Handled;
    }
    if let Some(kind) = notice_kind(message, &member) {
        queue.notice = Some(kind);
        return MessageDisposition::Reply(message.method_return());
    }
    if ACKNOWLEDGED_METHODS.contains(&member.as_str()) {
        return MessageDisposition::Reply(message.method_return());
    }
    MessageDisposition::Unhandled
}

/// The display notice `BlueZ` sent with `member`, or `None` when the arguments do not match.
fn notice_kind(message: &Message, member: &str) -> Option<PromptKind> {
    let items = message.get_items();
    match (member, items.as_slice()) {
        (
            "DisplayPasskey",
            [
                MessageItem::ObjectPath(path),
                MessageItem::UInt32(passkey),
                MessageItem::UInt16(entered),
            ],
        ) => Some(PromptKind::DisplayPasskey {
            device: path.to_string(),
            passkey: *passkey,
            entered: *entered,
        }),
        ("DisplayPinCode", [MessageItem::ObjectPath(path), MessageItem::Str(pin)]) => {
            Some(PromptKind::DisplayPinCode {
                device: path.to_string(),
                // BlueZ PINs are short; a longer value from a peer is cut, not stored whole.
                pin: crate::bluetooth::sanitize_device_name(pin)
                    .chars()
                    .take(MAX_PIN_CHARS)
                    .collect(),
            })
        }
        _ => None,
    }
}

/// Most resolved `Device1` names cached at once.
const MAX_DEVICE_NAMES: usize = 64;
/// Longest passkey text stored for a `DisplayPinCode` prompt, in characters.
const MAX_PIN_CHARS: usize = 32;

/// Name the card shows for `path`: the cached `Device1` name, else the address, else the path.
/// An empty cached name means `BlueZ` answered with none, or with an error.
fn label_for(names: &BTreeMap<String, String>, path: &str) -> String {
    if let Some(name) = names.get(path).filter(|name| !name.is_empty()) {
        return name.clone();
    }
    let address = address_from_path(path);
    if address.is_empty() {
        path.to_owned()
    } else {
        address
    }
}

/// Stores the `Device1` name from a reply to a `resolve_names` call. An error reply stores no name,
/// so the card falls back to the address and the device is not asked again.
fn take_name_reply(
    message: &Message,
    names: &mut BTreeMap<String, String>,
    lookups: &mut BTreeMap<u32, String>,
) -> MessageDisposition {
    let Some(device) = message
        .get_reply_serial()
        .and_then(|serial| lookups.remove(&serial))
    else {
        return MessageDisposition::Unhandled;
    };
    let name = match message.msg_type() {
        MessageType::MethodReturn => device_name(&message.get_items()),
        _ => None,
    };
    // The cache is capped: drop the first path to make room. Refusing to store the name instead
    // would leave it out of the cache, and `resolve_names` would ask for it again every turn.
    if !names.contains_key(&device)
        && names.len() >= MAX_DEVICE_NAMES
        && let Some(evicted) = names.keys().next().cloned()
    {
        names.remove(&evicted);
    }
    names.insert(device, name.unwrap_or_default());
    MessageDisposition::Handled
}

/// One registration call, in the order `BlueZ` requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// `RegisterAgent`. Only its success lets the default request go out.
    Register,
    /// `RequestDefaultAgent`. Its success makes this agent the one that answers prompts.
    Default,
}

impl Step {
    fn name(self) -> &'static str {
        match self {
            Self::Register => "RegisterAgent",
            Self::Default => "RequestDefaultAgent",
        }
    }

    /// Whether `BlueZ` may hold the registration once this step has failed, so it must be
    /// withdrawn. Only the default step runs after a successful register.
    fn bluez_may_hold(self) -> bool {
        matches!(self, Self::Default)
    }
}

/// What a reply or a missed deadline means for the registration. Pure: no bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    /// `RegisterAgent` succeeded: `RequestDefaultAgent` goes out now.
    RequestDefault,
    /// `RequestDefaultAgent` succeeded: this agent answers prompts.
    Active,
    /// The awaited step was refused by `BlueZ`.
    Failed(Step),
    /// The awaited step got no reply in time. `BlueZ` may still accept it late, so it is withdrawn.
    TimedOut(Step),
}

/// Where the registration stands. Each reply is matched by its serial, and each step has a
/// deadline. The agent performs the sends; this only records what is awaited. Pure: no bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Registration {
    /// A step is in flight, sent at `since`.
    Awaiting {
        step: Step,
        serial: u32,
        since: Instant,
    },
    /// The default request succeeded.
    Active,
    /// A step failed or timed out, and nothing is in flight.
    Failed,
}

impl Registration {
    /// Whether `serial` is the reply the awaited step waits for.
    fn awaits(&self, serial: u32) -> bool {
        matches!(*self, Self::Awaiting { serial: awaited, .. } if awaited == serial)
    }

    /// Applies the reply `serial` to the step awaited. `None` when the reply is not the awaited one.
    /// A successful register leaves the state awaiting it: the caller sends the default request and
    /// records that as the new step.
    fn answer(&mut self, serial: u32, accepted: bool) -> Option<Next> {
        let Self::Awaiting {
            step,
            serial: awaited,
            ..
        } = *self
        else {
            return None;
        };
        if awaited != serial {
            return None;
        }
        Some(match (step, accepted) {
            (Step::Register, true) => Next::RequestDefault,
            (Step::Default, true) => {
                *self = Self::Active;
                Next::Active
            }
            (step, false) => {
                *self = Self::Failed;
                Next::Failed(step)
            }
        })
    }

    /// Fails the awaited step once its reply is `REPLY_TIMEOUT` overdue.
    fn expire(&mut self, now: Instant) -> Option<Next> {
        let Self::Awaiting { step, since, .. } = *self else {
            return None;
        };
        if now.saturating_duration_since(since) < REPLY_TIMEOUT {
            return None;
        }
        *self = Self::Failed;
        Some(Next::TimedOut(step))
    }

    /// When the awaited step times out. `None` once the registration is settled either way.
    fn deadline(&self) -> Option<Instant> {
        match *self {
            Self::Awaiting { since, .. } => Some(since + REPLY_TIMEOUT),
            Self::Active | Self::Failed => None,
        }
    }

    /// Whether an owner gain starts a new registration. Not while a call is in flight: when that call
    /// activated `BlueZ`, the owner is announced before its reply, and a second `RegisterAgent` would be
    /// refused as a duplicate and mark the working registration failed. The reply settles it.
    fn reregisters_on_owner_gain(self) -> bool {
        !matches!(self, Self::Awaiting { .. })
    }
}

/// Sends one registration call and returns the state that awaits its reply.
fn send_step(bus: &BusPump, step: Step, now: Instant) -> FlameResult<Registration> {
    let call = match step {
        Step::Register => register_message()?,
        Step::Default => request_default_message()?,
    };
    let serial = bus.send(call)?;
    Ok(Registration::Awaiting {
        step,
        serial,
        since: now,
    })
}

/// Withdraws the registration after a failure. A failed withdrawal is logged, not returned: the
/// registration is already marked failed.
fn withdraw(bus: &BusPump) {
    if let Err(error) = unregister_message().and_then(|call| bus.send(call)) {
        eprintln!("flamewm-integrations-linux: bluetooth agent withdraw failed: {error}");
    }
}

/// Carries out what `next` means: sends the default request after a successful register, or
/// records the failure, withdraws when `BlueZ` may hold the registration, and reports it.
fn advance_registration(
    bus: &BusPump,
    registration: &mut Registration,
    on_failure: OnRegisterFailure,
    next: Next,
    now: Instant,
) -> FlameResult<()> {
    // `withdraw` says whether BlueZ may hold the registration: after a timeout it may accept late,
    // and after a failed default request a successful register is still held.
    let (step, cause, withdraw_now) = match next {
        Next::Active => return Ok(()),
        Next::RequestDefault => match send_step(bus, Step::Default, now) {
            Ok(awaiting) => {
                *registration = awaiting;
                return Ok(());
            }
            Err(error) => (Step::Default, error.message, true),
        },
        Next::Failed(step) => (step, "refused".to_owned(), step.bluez_may_hold()),
        Next::TimedOut(step) => (step, "timed out".to_owned(), true),
    };
    *registration = Registration::Failed;
    if withdraw_now {
        withdraw(bus);
    }
    on_failure.report("bluetooth agent", format!("{}: {cause}", step.name()))
}

/// Registered `BlueZ` pairing agent on a system-bus pump the caller owns.
pub struct BluetoothAgent {
    pump: BusPump,
    prompts: PromptQueue,
    /// Resolved `Device1` names by device path; empty when `BlueZ` gave none.
    names: BTreeMap<String, String>,
    /// In-flight `GetAll` calls: reply serial to device path.
    lookups: BTreeMap<u32, String>,
    /// The `BlueZ` daemon's unique name. Only it may call the agent object.
    bluez: OwnerPin,
    /// Progress of the registration; see [`Registration`].
    registration: Registration,
    /// A step that `expire_due` failed at its deadline, held until `on_ready` settles it. The bus
    /// source must settle it: only its callback can retire the source before a redial.
    lapsed: Option<Next>,
    on_failure: OnRegisterFailure,
}

impl BluetoothAgent {
    /// Starts registration over an open bus and returns at once: `RegisterAgent` is queued, and
    /// `RequestDefaultAgent` goes out only after its success. Nothing here waits for a reply. The
    /// owner watches the agent and drives `on_ready` until [`Self::is_registered`] is true. A failed
    /// step is withdrawn when `BlueZ` may hold it, then reported as `on_failure` says.
    ///
    /// # Errors
    /// Returns the encoding or send error of the first registration call.
    pub fn begin(pump: BusPump, on_failure: OnRegisterFailure) -> FlameResult<Self> {
        if let Err(error) = watch_owner(&pump) {
            eprintln!("flamewm-integrations-linux: bluetooth agent match failed: {error}");
        }
        let registration = send_step(&pump, Step::Register, Instant::now())?;
        Ok(Self {
            pump,
            prompts: PromptQueue::default(),
            names: BTreeMap::new(),
            lookups: BTreeMap::new(),
            bluez: OwnerPin::default(),
            registration,
            lapsed: None,
            on_failure,
        })
    }

    /// Opens the system bus and starts the registration; see [`Self::begin`]. Blocks on the connect,
    /// so a reactor thread must not call it.
    ///
    /// # Errors
    /// Returns the bus error, or the send error of the first registration call.
    pub fn connect_system(on_failure: OnRegisterFailure) -> FlameResult<Self> {
        Self::begin(BusPump::connect(BusKind::System)?, on_failure)
    }

    /// Unique bus name the agent calls are sent to, once connected.
    #[must_use]
    pub fn unique_name(&self) -> Option<&str> {
        self.pump.unique_name()
    }

    /// True once `RequestDefaultAgent` has succeeded: the agent is the default and answers prompts.
    #[must_use]
    pub fn is_registered(&self) -> bool {
        matches!(self.registration, Registration::Active)
    }

    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.pump.watch_or_quiet()
    }

    /// Changes how long an unanswered prompt waits before it is rejected.
    pub fn set_prompt_timeout(&mut self, timeout: Duration) {
        self.prompts.timeout = timeout;
    }

    /// Name the card shows for device `path`. See `label_for`.
    #[must_use]
    pub fn device_label(&self, path: &str) -> String {
        label_for(&self.names, path)
    }

    /// When the next prompt or registration step expires. The shell wakes then to call `expire_due`.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        [self.prompts.next_deadline(), self.registration.deadline()]
            .into_iter()
            .flatten()
            .min()
    }

    /// Pending decision requests for the prompt UI.
    pub fn prompts(&self) -> impl Iterator<Item = (u64, &PromptKind)> + '_ {
        self.prompts.prompts()
    }

    /// The display notice to type on the device, if one is showing.
    #[must_use]
    pub fn notice(&self) -> Option<&PromptKind> {
        self.prompts.notice.as_ref()
    }

    /// Hides the display notice. Its reply was already sent when it arrived.
    pub fn dismiss_notice(&mut self) {
        self.prompts.notice = None;
    }

    /// Answers prompt `id` from the UI and sends its reply. Returns `false` for unknown ids.
    ///
    /// # Errors
    /// Returns the bus error when the reply cannot be sent.
    pub fn decide(&mut self, id: u64, decision: Decision) -> FlameResult<bool> {
        let decided = self.prompts.decide(id, decision);
        self.flush()?;
        Ok(decided)
    }

    /// Dispatches incoming calls on `AGENT_PATH`, advances the registration on its replies, rejects
    /// prompts past their timeout, and sends the replies that are ready. Other messages get the
    /// default handling.
    ///
    /// # Errors
    /// Returns the bus error from the pump turn.
    pub fn on_ready(&mut self) -> FlameResult<usize> {
        let now = Instant::now();
        let Self {
            pump,
            prompts,
            names,
            lookups,
            bluez,
            registration,
            on_failure,
            ..
        } = self;
        let bus: &BusPump = pump;
        let on_failure = *on_failure;
        let mut owner_lost = false;
        let mut owner_gained = false;
        let mut registration_result: FlameResult<()> = Ok(());
        let visited = bus.on_ready_with_object_path(
            AGENT_PATH,
            |message| {
                let sender = message.sender().map(|value| value.to_string());
                if !bluez.allows(sender.as_deref(), now, || name_owner(bus, BLUEZ_SERVICE)) {
                    return MessageDisposition::Reply(access_denied(message));
                }
                handle_agent_call(message, prompts, now)
            },
            |message| {
                if let Some(serial) = message.get_reply_serial() {
                    let awaited = registration.awaits(serial);
                    let named = lookups.contains_key(&serial);
                    if awaited || named {
                        // Matched by serial and by sender. A reply with an awaited serial from any
                        // other sender is dropped here, so it cannot consume the pending entry.
                        let sender = message.sender().map(|value| value.to_string());
                        if !reply_from_owner(bus, BLUEZ_SERVICE, sender.as_deref()) {
                            return MessageDisposition::Unhandled;
                        }
                        if awaited
                            && let Some(next) = registration
                                .answer(serial, message.msg_type() == MessageType::MethodReturn)
                        {
                            let outcome = advance_registration(
                                bus,
                                &mut *registration,
                                on_failure,
                                next,
                                now,
                            );
                            if registration_result.is_ok() {
                                registration_result = outcome;
                            }
                            return MessageDisposition::Handled;
                        }
                        return take_name_reply(message, names, lookups);
                    }
                }
                if let Some(lost) = bluez_owner_change(message) {
                    if lost {
                        owner_lost = true;
                        // Cached names and lookups belong to the daemon that just left.
                        names.clear();
                        lookups.clear();
                    } else {
                        owner_gained = true;
                    }
                    return MessageDisposition::Handled;
                }
                take_name_reply(message, names, lookups)
            },
        )?;
        if owner_lost {
            self.prompts.cancel_all();
            if let Err(error) = self.flush() {
                eprintln!("flamewm-integrations-linux: bluetooth agent cancel failed: {error}");
            }
        }
        if owner_gained {
            // A restarted daemon forgot the agent and the pinned owner name.
            self.bluez = OwnerPin::default();
            if let Err(error) = self.reregister(now) {
                eprintln!(
                    "flamewm-integrations-linux: bluetooth agent re-register failed: {error}"
                );
            }
        }
        self.resolve_names()?;
        self.prompts.expire(now);
        let settled = self.settle_registration(now);
        self.flush().and(settled)?;
        registration_result.map(|()| visited)
    }

    /// Registers again after a `BlueZ` restart, which forgets every agent. The owner-change match
    /// rule stays installed on the bus daemon, so no new subscription is needed. The reply is
    /// handled by `on_ready`, as for the first registration. Skipped while a call is in flight, see
    /// `Registration::reregisters_on_owner_gain`.
    fn reregister(&mut self, now: Instant) -> FlameResult<()> {
        if !self.registration.reregisters_on_owner_gain() {
            return Ok(());
        }
        self.lapsed = None;
        match send_step(&self.pump, Step::Register, now) {
            Ok(registration) => {
                self.registration = registration;
                Ok(())
            }
            Err(error) => {
                self.registration = Registration::Failed;
                Err(error)
            }
        }
    }

    /// Rejects prompts past their timeout, sends the replies, and lapses a registration step past its
    /// deadline. The shell calls this on every tick so a prompt expires even when no bus traffic
    /// arrives. A lapsed step is settled by `on_ready`, so a redial retires the bus source through
    /// its own callback: this wakes that source.
    ///
    /// # Errors
    /// Returns the bus error when a reply cannot be sent or the wake cannot be queued.
    pub fn expire_due(&mut self) -> FlameResult<()> {
        let now = Instant::now();
        self.prompts.expire(now);
        let woken = match self.registration.expire(now) {
            Some(next) => {
                self.lapsed = Some(next);
                self.pump.wake()
            }
            None => Ok(()),
        };
        self.flush().and(woken)
    }

    /// Settles a lapsed registration step, or one whose deadline passed before the tick saw it. A
    /// failure returns the error the redial policy needs; `Stay` only logs it.
    fn settle_registration(&mut self, now: Instant) -> FlameResult<()> {
        let next = self.lapsed.take().or_else(|| self.registration.expire(now));
        match next {
            Some(next) => advance_registration(
                &self.pump,
                &mut self.registration,
                self.on_failure,
                next,
                now,
            ),
            None => Ok(()),
        }
    }

    /// Asks `BlueZ` for the `Device1` name of each device the card may show, once per device, on this
    /// connection. The reply is stored by `take_name_reply` on a later turn, so nothing waits on it.
    fn resolve_names(&mut self) -> FlameResult<()> {
        let mut devices: Vec<String> = self
            .prompts
            .prompts()
            .map(|(_, kind)| kind.device().to_owned())
            .collect();
        devices.extend(self.notice().map(|kind| kind.device().to_owned()));
        for device in devices {
            if self.names.contains_key(&device) || self.lookups.values().any(|d| *d == device) {
                continue;
            }
            let serial = self.pump.send(device_props_message(&device)?)?;
            self.lookups.insert(serial, device);
        }
        Ok(())
    }

    /// Rejects pending prompts and unregisters the agent. Call only on orderly exit.
    ///
    /// # Errors
    /// Returns the encoding or bus error of the unregister call.
    pub fn shutdown(&mut self) -> FlameResult<()> {
        self.prompts.reject_all();
        self.flush()?;
        self.pump.send(unregister_message()?)?;
        // The exit path does not wait for BlueZ's reply. It waits only until the call has left.
        if self.pump.flush_outgoing(REPLY_TIMEOUT)? {
            Ok(())
        } else {
            Err(FlameError::unavailable(
                "D-Bus unregister not sent before the deadline",
            ))
        }
    }

    fn flush(&mut self) -> FlameResult<()> {
        for reply in self.prompts.take_outbox() {
            self.pump.send(reply)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF";
    const UUID: &str = "0000110b-0000-1000-8000-00805f9b34fb";

    /// A call as if it arrived from the bus. Replies need a nonzero serial, which libdbus asserts.
    fn call_with(member: &str, items: &[MessageItem]) -> Message {
        let mut message =
            Message::new_method_call(BLUEZ_SERVICE, AGENT_PATH, AGENT_IFACE, member).expect("call");
        message.append_items(items);
        message.set_serial(1);
        message
    }

    fn call(member: &str) -> Message {
        call_with(member, &[])
    }

    fn device() -> MessageItem {
        MessageItem::ObjectPath(Path::new(DEVICE).expect("device path"))
    }

    /// The five decision calls, with the arguments `BlueZ` sends.
    fn prompt_calls() -> Vec<Message> {
        vec![
            call_with(
                "RequestConfirmation",
                &[device(), MessageItem::UInt32(123_456)],
            ),
            call_with("RequestAuthorization", &[device()]),
            call_with(
                "AuthorizeService",
                &[device(), MessageItem::Str(UUID.into())],
            ),
            call_with("RequestPinCode", &[device()]),
            call_with("RequestPasskey", &[device()]),
        ]
    }

    fn error_name(reply: &mut Message) -> Option<String> {
        reply
            .as_result()
            .err()
            .and_then(|error| error.name().map(str::to_owned))
    }

    /// Queues one decision call, answers it, and returns the reply.
    fn answer(message: &Message, decision: Decision) -> Message {
        let mut queue = PromptQueue::default();
        let disposition = handle_agent_call(message, &mut queue, Instant::now());
        assert!(matches!(disposition, MessageDisposition::Handled));
        let (id, _) = queue.prompts().next().expect("queued prompt");
        assert!(queue.decide(id, decision));
        queue.take_outbox().pop().expect("reply")
    }

    #[test]
    fn decision_debug_redacts_typed_value() {
        let typed = format!("{:?}", Decision::Accept(Some("123456".to_owned())));
        assert_eq!(typed, "Accept(Some(\"<redacted>\"))");
        assert!(!typed.contains("123456"));
        assert_eq!(format!("{:?}", Decision::Accept(None)), "Accept(None)");
        assert_eq!(format!("{:?}", Decision::Reject), "Reject");
        assert_eq!(format!("{:?}", Decision::Cancel), "Cancel");
    }

    #[test]
    fn pin_text_is_capped_at_parse_time() {
        let long = "1".repeat(MAX_PIN_CHARS + 10);
        let message = call_with("DisplayPinCode", &[device(), MessageItem::Str(long)]);
        let kind = notice_kind(&message, "DisplayPinCode").expect("pin notice");
        assert!(matches!(
            kind,
            PromptKind::DisplayPinCode { ref pin, .. } if pin.chars().count() == MAX_PIN_CHARS
        ));
    }

    #[test]
    fn decision_requests_wait_for_an_answer() {
        let mut queue = PromptQueue::default();
        for message in prompt_calls() {
            let disposition = handle_agent_call(&message, &mut queue, Instant::now());
            assert!(matches!(disposition, MessageDisposition::Handled));
        }
        assert_eq!(queue.prompts().count(), 5);
        assert!(queue.take_outbox().is_empty(), "no reply before a decision");
    }

    #[test]
    fn decisions_map_to_bluez_replies() {
        let [confirm, authorize, service, pin, passkey] = prompt_calls().try_into().expect("five");
        assert_eq!(
            error_name(&mut answer(&confirm, Decision::Accept(None))),
            None
        );
        assert_eq!(
            error_name(&mut answer(&authorize, Decision::Reject)).as_deref(),
            Some(REJECTED_ERR)
        );
        assert_eq!(
            error_name(&mut answer(&service, Decision::Cancel)).as_deref(),
            Some(CANCELED_ERR)
        );
        let mut pin_reply = answer(&pin, Decision::Accept(Some("0000".to_owned())));
        assert_eq!(error_name(&mut pin_reply), None);
        assert_eq!(pin_reply.get_items(), [MessageItem::Str("0000".to_owned())]);
        assert_eq!(
            error_name(&mut answer(&pin, Decision::Accept(None))).as_deref(),
            Some(REJECTED_ERR)
        );
        let mut passkey_reply = answer(&passkey, Decision::Accept(Some("123456".to_owned())));
        assert_eq!(passkey_reply.get_items(), [MessageItem::UInt32(123_456)]);
        assert_eq!(error_name(&mut passkey_reply), None);
        for invalid in ["abc", "1000000"] {
            let mut refused = answer(&passkey, Decision::Accept(Some(invalid.to_owned())));
            assert_eq!(
                error_name(&mut refused).as_deref(),
                Some(REJECTED_ERR),
                "passkey {invalid}"
            );
        }
    }

    #[test]
    fn unanswered_prompt_expires_to_rejected() {
        let mut queue = PromptQueue::default();
        let now = Instant::now();
        let _ = handle_agent_call(&prompt_calls()[1], &mut queue, now);
        assert_eq!(
            queue.expire(now + (PROMPT_TIMEOUT.checked_sub(Duration::from_secs(1)).unwrap())),
            0
        );
        assert_eq!(queue.next_deadline(), Some(now + PROMPT_TIMEOUT));
        assert_eq!(queue.expire(now + PROMPT_TIMEOUT), 1);
        let mut reply = queue.take_outbox().pop().expect("expired reply");
        assert_eq!(error_name(&mut reply).as_deref(), Some(REJECTED_ERR));
        assert_eq!(queue.prompts().count(), 0);
        assert_eq!(queue.next_deadline(), None);
    }

    #[test]
    fn injected_queue_timeout_drives_expiry() {
        let mut queue = PromptQueue::new(Duration::from_millis(200));
        let now = Instant::now();
        let _ = handle_agent_call(&prompt_calls()[1], &mut queue, now);
        assert_eq!(queue.expire(now + Duration::from_millis(199)), 0);
        assert_eq!(queue.expire(now + Duration::from_millis(200)), 1);
    }

    #[test]
    fn device_label_prefers_name_then_address_then_path() {
        let mut names = BTreeMap::new();
        names.insert(DEVICE.to_owned(), "Keyboard".to_owned());
        names.insert(
            "/org/bluez/hci0/dev_11_22_33_44_55_66".to_owned(),
            String::new(),
        );
        assert_eq!(label_for(&names, DEVICE), "Keyboard");
        assert_eq!(
            label_for(&names, "/org/bluez/hci0/dev_11_22_33_44_55_66"),
            "11:22:33:44:55:66"
        );
        assert_eq!(label_for(&names, "/org/bluez/odd"), "/org/bluez/odd");
    }

    #[test]
    fn full_queue_and_shutdown_reject_at_once() {
        let mut queue = PromptQueue::default();
        for _ in 0..MAX_PENDING {
            let _ = handle_agent_call(
                &call_with("RequestPinCode", &[device()]),
                &mut queue,
                Instant::now(),
            );
        }
        let refused = handle_agent_call(
            &call_with("RequestPinCode", &[device()]),
            &mut queue,
            Instant::now(),
        );
        let MessageDisposition::Reply(mut reply) = refused else {
            panic!("full queue must reply");
        };
        assert_eq!(error_name(&mut reply).as_deref(), Some(REJECTED_ERR));
        queue.reject_all();
        assert_eq!(queue.take_outbox().len(), MAX_PENDING);
        assert_eq!(queue.prompts().count(), 0);
    }

    #[test]
    fn notices_and_lifecycle_calls_get_an_empty_reply() {
        for member in ACKNOWLEDGED_METHODS {
            let mut queue = PromptQueue::default();
            let MessageDisposition::Reply(mut reply) =
                handle_agent_call(&call(member), &mut queue, Instant::now())
            else {
                panic!("{member} must be acknowledged");
            };
            assert_eq!(error_name(&mut reply), None, "{member}");
        }
    }

    #[test]
    fn unknown_or_foreign_calls_fall_through() {
        let mut queue = PromptQueue::default();
        let now = Instant::now();
        assert!(matches!(
            handle_agent_call(&call("Bogus"), &mut queue, now),
            MessageDisposition::Unhandled
        ));
        let other_path =
            Message::new_method_call(BLUEZ_SERVICE, DEVICE, AGENT_IFACE, "Release").expect("call");
        assert!(matches!(
            handle_agent_call(&other_path, &mut queue, now),
            MessageDisposition::Unhandled
        ));
        let other_iface =
            Message::new_method_call(BLUEZ_SERVICE, AGENT_PATH, "org.bluez.Other", "Release")
                .expect("call");
        assert!(matches!(
            handle_agent_call(&other_iface, &mut queue, now),
            MessageDisposition::Unhandled
        ));
    }

    #[test]
    fn display_notices_are_acknowledged_and_shown_not_queued() {
        let mut queue = PromptQueue::default();
        let now = Instant::now();
        let passkey = call_with(
            "DisplayPasskey",
            &[
                device(),
                MessageItem::UInt32(123_456),
                MessageItem::UInt16(2),
            ],
        );
        assert!(matches!(
            handle_agent_call(&passkey, &mut queue, now),
            MessageDisposition::Reply(_)
        ));
        assert_eq!(queue.prompts().count(), 0);
        assert!(matches!(
            queue.notice,
            Some(PromptKind::DisplayPasskey {
                passkey: 123_456,
                entered: 2,
                ..
            })
        ));
        let pin = call_with(
            "DisplayPinCode",
            &[device(), MessageItem::Str("0000".into())],
        );
        assert!(matches!(
            handle_agent_call(&pin, &mut queue, now),
            MessageDisposition::Reply(_)
        ));
        assert!(matches!(
            &queue.notice,
            Some(PromptKind::DisplayPinCode { pin, .. }) if pin == "0000"
        ));
    }

    #[test]
    fn typed_pin_and_passkey_are_checked_before_accept() {
        let device = DEVICE.to_owned();
        let pin = PromptKind::PinCode {
            device: device.clone(),
        };
        assert!(check_typed(&pin, "1234").is_ok());
        assert!(check_typed(&pin, "").is_err());
        assert!(check_typed(&pin, &"1".repeat(17)).is_err());
        let passkey = PromptKind::Passkey {
            device: device.clone(),
        };
        assert!(check_typed(&passkey, "999999").is_ok());
        assert!(check_typed(&passkey, "1000000").is_err());
        assert!(check_typed(&passkey, "12a").is_err());
        let authorize = PromptKind::Authorize { device };
        assert!(check_typed(&authorize, "").is_ok());
    }

    #[test]
    fn register_message_carries_path_and_capability() {
        let message = register_message().expect("register");
        assert_eq!(message.member().expect("member").to_string(), REGISTER);
        let expected = Path::from(AGENT_PATH);
        assert!(matches!(
            message.get_items().as_slice(),
            [MessageItem::ObjectPath(path), MessageItem::Str(capability)]
                if *path == expected && capability == AGENT_CAPABILITY
        ));
    }

    #[test]
    fn default_and_unregister_name_the_agent_path() {
        for message in [
            request_default_message().expect("default"),
            unregister_message().expect("unregister"),
        ] {
            let expected = Path::from(AGENT_PATH);
            assert!(matches!(
                message.get_items().as_slice(),
                [MessageItem::ObjectPath(path)] if *path == expected
            ));
        }
    }

    #[test]
    fn debug_hides_the_typed_pin_and_display_passkey() {
        let pin = PromptKind::DisplayPinCode {
            device: DEVICE.to_owned(),
            pin: "4831".to_owned(),
        };
        let text = format!("{pin:?}");
        assert!(
            text.contains("<redacted>") && !text.contains("4831"),
            "{text}"
        );

        let passkey = PromptKind::DisplayPasskey {
            device: DEVICE.to_owned(),
            passkey: 482_931,
            entered: 2,
        };
        let text = format!("{passkey:?}");
        assert!(
            text.contains("<redacted>") && !text.contains("482931"),
            "{text}"
        );
        assert!(text.contains("entered: 2"), "{text}");

        // A confirmation passkey is compared on screen, not typed, so it stays visible.
        let confirm = PromptKind::Confirm {
            device: DEVICE.to_owned(),
            passkey: 123_456,
        };
        assert!(format!("{confirm:?}").contains("123456"));
    }

    fn awaiting(step: Step, serial: u32, since: Instant) -> Registration {
        Registration::Awaiting {
            step,
            serial,
            since,
        }
    }

    #[test]
    fn default_request_follows_only_an_accepted_register() {
        let since = Instant::now();
        let mut state = awaiting(Step::Register, 7, since);
        assert_eq!(
            state.answer(8, true),
            None,
            "another serial is not the reply"
        );
        assert_eq!(state, awaiting(Step::Register, 7, since));

        // A refused register ends the registration; nothing is requested as default.
        assert_eq!(state.answer(7, false), Some(Next::Failed(Step::Register)));
        assert_eq!(state, Registration::Failed);

        // An accepted register asks for the default next, and stays awaiting it until the caller
        // records that request as sent.
        let mut state = awaiting(Step::Register, 7, since);
        assert_eq!(state.answer(7, true), Some(Next::RequestDefault));
        assert_eq!(state, awaiting(Step::Register, 7, since));
    }

    #[test]
    fn default_reply_activates_or_fails_the_agent() {
        let since = Instant::now();
        let mut state = awaiting(Step::Default, 9, since);
        assert_eq!(state.answer(9, true), Some(Next::Active));
        assert!(matches!(state, Registration::Active));
        assert_eq!(state.deadline(), None);

        let mut state = awaiting(Step::Default, 9, since);
        assert_eq!(state.answer(9, false), Some(Next::Failed(Step::Default)));
        assert_eq!(state, Registration::Failed);
    }

    #[test]
    fn a_step_fails_only_at_its_deadline() {
        let since = Instant::now();
        let mut state = awaiting(Step::Register, 3, since);
        assert_eq!(state.deadline(), Some(since + REPLY_TIMEOUT));
        let just_before = (since + REPLY_TIMEOUT)
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        assert_eq!(state.expire(just_before), None);
        assert_eq!(
            state.expire(since + REPLY_TIMEOUT),
            Some(Next::TimedOut(Step::Register))
        );
        assert_eq!(state, Registration::Failed);
        assert_eq!(state.deadline(), None);
    }

    #[test]
    fn only_a_failed_default_step_can_leave_bluez_holding_the_registration() {
        assert!(!Step::Register.bluez_may_hold());
        assert!(Step::Default.bluez_may_hold());
    }

    #[test]
    fn owner_gain_reregisters_only_when_no_call_is_in_flight() {
        let since = Instant::now();
        // BlueZ activated by our own RegisterAgent: the owner is announced before the reply. Keep it.
        assert!(!awaiting(Step::Register, 4, since).reregisters_on_owner_gain());
        assert!(!awaiting(Step::Default, 5, since).reregisters_on_owner_gain());
        // The registration settled, then BlueZ restarted and forgot the agent: register again.
        assert!(Registration::Active.reregisters_on_owner_gain());
        assert!(Registration::Failed.reregisters_on_owner_gain());
    }
}

#[cfg(test)]
mod e2e_tests;
