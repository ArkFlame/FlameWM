//! Mouse and touchpad settings on X11.
//!
//! The DRM Wayland backend applies `PointerControls` through libinput when a device is added. On X11
//! the WM writes the same settings as libinput driver properties on every slave pointer, using the
//! names that xf86-input-libinput exports: `libinput Accel Speed` (one float, `percent / 100`),
//! `libinput Accel Profile Enabled` (adaptive, then flat), and one 8-bit property each for natural
//! scrolling, left-handed, middle emulation, tapping, disable-while-typing and scroll method.
//!
//! The `XInput2` requests are written by hand, as in `wm/raw_keys.rs`. The x11rb `xinput` feature
//! would also turn the raw key and motion records, which the WM reads as unknown events, into typed
//! variants, and that would stop the raw key feed.
//!
//! The settings are authoritative, as they are on Wayland: every settings change and every device
//! attach writes all the properties the device exposes. A property the device lacks is skipped.

use std::error::Error;
use std::io::IoSlice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use flamewm_api::pointer_controls::PointerControls;
use flamewm_api::settings::SettingsSnapshot;
use x11rb::connection::RequestConnection;
use x11rb::errors::{ParseError, ReplyError};
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::x11_utils::TryParse;

const XI_SELECT_EVENTS: u8 = 46;
const XI_QUERY_DEVICE: u8 = 48;
const XI_LIST_PROPERTIES: u8 = 56;
const XI_CHANGE_PROPERTY: u8 = 57;
/// Generic-event type of `XI_HierarchyChanged`.
const XI_HIERARCHY_EVENT: u16 = 11;
const GE_GENERIC_EVENT: u8 = 35;
/// `XIAllDevices`.
const ALL_DEVICES: u16 = 0;
/// `XISlavePointer`, the device type of a physical pointer.
const SLAVE_POINTER: u16 = 3;
/// `PropModeReplace`.
const PROP_MODE_REPLACE: u8 = 0;

/// The live settings. `None` until the first snapshot, which reads as the defaults.
static LIVE: Mutex<Option<PointerControls>> = Mutex::new(None);
/// A write is queued for the next turn: a live value changed, or a device arrived.
static DIRTY: AtomicBool = AtomicBool::new(false);

/// The live settings, or the defaults before the first snapshot.
fn live() -> PointerControls {
    LIVE.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .unwrap_or_default()
}

/// Publishes the pointer and touchpad settings from the settings snapshot. A changed value queues a
/// write for the next turn.
pub(crate) fn set_live(snapshot: &SettingsSnapshot) {
    let next = PointerControls::from_snapshot(snapshot);
    let mut guard = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
    if *guard != Some(next) {
        *guard = Some(next);
        DIRTY.store(true, Ordering::Relaxed);
    }
}

/// A device was attached or removed. The settings are written to every pointer, so a new device
/// is configured on the next turn.
pub(crate) fn note_devices_changed() {
    DIRTY.store(true, Ordering::Relaxed);
}

/// The live double-click window in milliseconds, for the title-bar double-click check.
#[must_use]
pub(crate) fn double_click_ms() -> u32 {
    u32::from(live().double_click_ms)
}

/// True for an `XI_HierarchyChanged` generic event from the `XInput` `opcode`.
pub(crate) fn is_hierarchy_event(bytes: &[u8], opcode: u8) -> bool {
    bytes.len() >= 10
        && bytes[0] & 0x7f == GE_GENERIC_EVENT
        && bytes[1] == opcode
        && u16::from_ne_bytes([bytes[8], bytes[9]]) == XI_HIERARCHY_EVENT
}

/// Selects `XI_HierarchyChanged` on all devices of `root`. It is its own `XISelectEvents` entry, so
/// the master-device raw-key selection in `wm/raw_keys.rs` is left as it is.
pub(crate) fn select_device_changes(
    conn: &impl RequestConnection,
    root: u32,
    opcode: u8,
) -> Result<(), ReplyError> {
    let mut body = root.to_ne_bytes().to_vec();
    body.extend_from_slice(&1u16.to_ne_bytes()); // num_masks
    body.extend_from_slice(&[0, 0]); // pad
    body.extend_from_slice(&ALL_DEVICES.to_ne_bytes());
    body.extend_from_slice(&1u16.to_ne_bytes()); // mask length in words
    body.extend_from_slice(&(1u32 << XI_HIERARCHY_EVENT).to_ne_bytes());
    let request = xi_request(opcode, XI_SELECT_EVENTS, &body);
    conn.send_request_without_reply(&[IoSlice::new(&request)], Vec::new())?
        .check()
}

/// Writes the live settings to every slave pointer when a write is queued. Free when nothing changed.
pub(crate) fn turn(conn: &impl RequestConnection) -> Result<(), Box<dyn Error>> {
    if !DIRTY.swap(false, Ordering::Relaxed) {
        return Ok(());
    }
    let Some(opcode) = xinput_opcode(conn)? else {
        return Ok(());
    };
    let properties = property_writes(&live());
    let float_atom = intern(conn, b"FLOAT")?;
    let integer_atom = intern(conn, b"INTEGER")?;
    let mut atoms = Vec::with_capacity(properties.len());
    for property in &properties {
        atoms.push(intern(conn, property.name)?);
    }
    let devices = slave_pointers(&xi_reply(
        conn,
        &xi_request(opcode, XI_QUERY_DEVICE, &[0; 4]),
    )?);
    for device in devices {
        // A device can be unplugged between the query and these requests. Its error is logged here,
        // so the remaining pointers still get their values.
        let written = (|| -> Result<(), ReplyError> {
            let present = property_atoms(&xi_reply(
                conn,
                &xi_request(opcode, XI_LIST_PROPERTIES, &device_body(device)),
            )?);
            for (property, atom) in properties.iter().zip(&atoms) {
                if !present.contains(atom) {
                    continue;
                }
                let type_ = if property.float {
                    float_atom
                } else {
                    integer_atom
                };
                change_property(
                    conn,
                    opcode,
                    device,
                    *atom,
                    type_,
                    property.format(),
                    &property.data,
                )?;
            }
            Ok(())
        })();
        if let Err(error) = written {
            eprintln!("flamewm: pointer settings not written to device {device}: {error}");
        }
    }
    Ok(())
}

/// One libinput driver property and its encoded value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Property {
    pub name: &'static [u8],
    /// `true` for the float `Accel Speed` property (format 32), `false` for the 8-bit integers.
    pub float: bool,
    pub data: Vec<u8>,
}

impl Property {
    fn format(&self) -> u8 {
        if self.float { 32 } else { 8 }
    }

    fn byte(name: &'static [u8], value: bool) -> Self {
        Self {
            name,
            float: false,
            data: vec![u8::from(value)],
        }
    }
}

/// Every property the WM writes for `controls`, in a fixed order.
#[must_use]
pub(crate) fn property_writes(controls: &PointerControls) -> Vec<Property> {
    vec![
        Property {
            name: b"libinput Accel Speed",
            float: true,
            data: libinput_speed(controls.speed)
                .to_bits()
                .to_ne_bytes()
                .to_vec(),
        },
        Property {
            name: b"libinput Accel Profile Enabled",
            float: false,
            data: profile_values(controls.raw_input).to_vec(),
        },
        Property::byte(
            b"libinput Natural Scrolling Enabled",
            controls.natural_scroll,
        ),
        Property::byte(b"libinput Left Handed Enabled", controls.left_handed),
        Property::byte(
            b"libinput Middle Emulation Enabled",
            controls.middle_emulation,
        ),
        Property::byte(b"libinput Tapping Enabled", controls.tap_to_click),
        Property {
            name: b"libinput Scroll Method Enabled",
            float: false,
            data: scroll_method_values(controls.two_finger_scroll).to_vec(),
        },
        Property::byte(
            b"libinput Disable While Typing Enabled",
            controls.disable_while_typing,
        ),
    ]
}

/// libinput's normalized acceleration speed for a `pointerSpeed` percent: `[-1.0, 1.0]`.
#[must_use]
pub(crate) fn libinput_speed(percent: i8) -> f32 {
    (f32::from(percent) / 100.0).clamp(-1.0, 1.0)
}

/// `libinput Accel Profile Enabled` values, adaptive first and flat second. `pointerRawInput`
/// selects flat, the constant-factor profile.
#[must_use]
pub(crate) fn profile_values(raw_input: bool) -> [u8; 2] {
    if raw_input { [0, 1] } else { [1, 0] }
}

/// `libinput Scroll Method Enabled` values: two-finger, edge, on-button. Two-finger scrolling
/// selects the two-finger method; turning it off selects edge scrolling, the same fallback the
/// Wayland path uses.
#[must_use]
pub(crate) fn scroll_method_values(two_finger: bool) -> [u8; 3] {
    if two_finger { [1, 0, 0] } else { [0, 1, 0] }
}

/// Slave pointer ids in an `XIQueryDevice` reply. The device count is at byte 8 and the device list
/// starts at byte 32. Each device is a 12-byte head (id, type, attachment, class count, name length,
/// enabled, pad), then its name padded to 4 bytes, then its classes. Each class is `len` 4-byte
/// words long.
#[must_use]
pub(crate) fn slave_pointers(reply: &[u8]) -> Vec<u16> {
    let mut pointers = Vec::new();
    let Some(count) = u16_at(reply, 8) else {
        return pointers;
    };
    let mut at = 32;
    for _ in 0..count {
        let (Some(id), Some(kind), Some(classes), Some(name_len)) = (
            u16_at(reply, at),
            u16_at(reply, at + 2),
            u16_at(reply, at + 6),
            u16_at(reply, at + 8),
        ) else {
            break;
        };
        let mut next = at + 12 + usize::from(name_len).next_multiple_of(4);
        for _ in 0..classes {
            let Some(words) = u16_at(reply, next + 2) else {
                return pointers;
            };
            next += usize::from(words) * 4;
        }
        if kind == SLAVE_POINTER {
            pointers.push(id);
        }
        at = next;
    }
    pointers
}

/// Property atoms in an `XIListProperties` reply: the count at byte 8, the atoms from byte 32.
#[must_use]
pub(crate) fn property_atoms(reply: &[u8]) -> Vec<u32> {
    let Some(count) = u16_at(reply, 8) else {
        return Vec::new();
    };
    (0..usize::from(count))
        .filter_map(|index| u32_at(reply, 32 + 4 * index))
        .collect()
}

/// Bytes of an `XIChangeProperty` request in replace mode. `data` is the item bytes, padded here to
/// the 4-byte request boundary.
#[must_use]
pub(crate) fn change_property_request(
    opcode: u8,
    device: u16,
    property: u32,
    type_: u32,
    format: u8,
    items: u32,
    data: &[u8],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(16 + data.len() + 3);
    body.extend_from_slice(&device.to_ne_bytes());
    body.push(PROP_MODE_REPLACE);
    body.push(format);
    body.extend_from_slice(&property.to_ne_bytes());
    body.extend_from_slice(&type_.to_ne_bytes());
    body.extend_from_slice(&items.to_ne_bytes());
    body.extend_from_slice(data);
    body.resize(body.len().next_multiple_of(4), 0);
    xi_request(opcode, XI_CHANGE_PROPERTY, &body)
}

/// Request bytes with the 4-byte header: `XInput` major opcode, minor opcode, and length in 4-byte
/// units, which includes the header.
fn xi_request(opcode: u8, minor: u8, body: &[u8]) -> Vec<u8> {
    let units = u16::try_from((4 + body.len()) / 4).unwrap_or(0);
    let mut bytes = vec![opcode, minor];
    bytes.extend_from_slice(&units.to_ne_bytes());
    bytes.extend_from_slice(body);
    bytes
}

/// Body for a request that takes one device: the device id and two pad bytes.
fn device_body(device: u16) -> [u8; 4] {
    let [lo, hi] = device.to_ne_bytes();
    [lo, hi, 0, 0]
}

/// Reply type for the raw requests below. The reply bytes are taken whole, unparsed.
struct RawReply;

impl TryParse for RawReply {
    fn try_parse(remaining: &[u8]) -> Result<(Self, &[u8]), ParseError> {
        Ok((Self, remaining))
    }
}

fn xi_reply(conn: &impl RequestConnection, request: &[u8]) -> Result<Vec<u8>, ReplyError> {
    let cookie = conn.send_request_with_reply::<RawReply>(&[IoSlice::new(request)], Vec::new())?;
    Ok(cookie.raw_reply()?.as_ref().to_vec())
}

/// Major opcode of the `XInput` extension, or `None` when the server has no `XInput`.
fn xinput_opcode(conn: &impl RequestConnection) -> Result<Option<u8>, ReplyError> {
    let reply = conn.query_extension(b"XInputExtension")?.reply()?;
    Ok(reply.present.then_some(reply.major_opcode))
}

fn intern(conn: &impl RequestConnection, name: &[u8]) -> Result<u32, ReplyError> {
    Ok(conn.intern_atom(false, name)?.reply()?.atom)
}

/// Writes one property on `device` in replace mode. `format` is 8 or 32, and `data` holds the items.
fn change_property(
    conn: &impl RequestConnection,
    opcode: u8,
    device: u16,
    property: u32,
    type_: u32,
    format: u8,
    data: &[u8],
) -> Result<(), ReplyError> {
    let items = u32::try_from(data.len() / usize::from(format / 8)).unwrap_or(0);
    let request = change_property_request(opcode, device, property, type_, format, items, data);
    conn.send_request_without_reply(&[IoSlice::new(&request)], Vec::new())?
        .check()
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One `XIDeviceInfo`: id, type, name `name` (padded to 4), then one class of `class_words` words.
    fn device(id: u16, kind: u16, name: &[u8], class_words: u16) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&id.to_ne_bytes());
        bytes.extend_from_slice(&kind.to_ne_bytes());
        bytes.extend_from_slice(&[0, 0]); // attachment
        bytes.extend_from_slice(&1u16.to_ne_bytes()); // one class
        bytes.extend_from_slice(&(name.len() as u16).to_ne_bytes());
        bytes.extend_from_slice(&[1, 0]); // enabled, pad
        bytes.extend_from_slice(name);
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        bytes.extend_from_slice(&0u16.to_ne_bytes()); // class type
        bytes.extend_from_slice(&class_words.to_ne_bytes());
        bytes.extend_from_slice(&[0; 4]); // sourceid, pad
        bytes.resize(
            bytes.len() + usize::from(class_words).saturating_sub(2) * 4,
            0,
        );
        bytes
    }

    /// An `XIQueryDevice` reply: `count` devices after the 32-byte header.
    fn reply(count: u16, devices: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0u8; 32];
        bytes[0] = 1;
        bytes[8..10].copy_from_slice(&count.to_ne_bytes());
        bytes.extend_from_slice(devices);
        bytes
    }

    fn find<'a>(writes: &'a [Property], name: &[u8]) -> &'a Property {
        writes
            .iter()
            .find(|property| property.name == name)
            .expect("property is written")
    }

    #[test]
    fn speed_percent_maps_to_normalized_range() {
        assert_eq!(libinput_speed(0), 0.0);
        assert_eq!(libinput_speed(50), 0.5);
        assert_eq!(libinput_speed(-100), -1.0);
        assert_eq!(libinput_speed(100), 1.0);
    }

    #[test]
    fn raw_input_selects_flat_profile() {
        assert_eq!(profile_values(false), [1, 0]);
        assert_eq!(profile_values(true), [0, 1]);
    }

    #[test]
    fn two_finger_scroll_selects_the_scroll_method() {
        assert_eq!(scroll_method_values(true), [1, 0, 0]);
        assert_eq!(scroll_method_values(false), [0, 1, 0]);
    }

    #[test]
    fn speed_is_written_as_a_float_and_the_flags_as_bytes() {
        let writes = property_writes(&PointerControls {
            speed: -20,
            natural_scroll: true,
            ..PointerControls::default()
        });
        let speed = find(&writes, b"libinput Accel Speed");
        assert!(speed.float);
        assert_eq!(speed.format(), 32);
        assert_eq!(speed.data, (-0.2f32).to_bits().to_ne_bytes());
        let natural = find(&writes, b"libinput Natural Scrolling Enabled");
        assert!(!natural.float);
        assert_eq!(natural.format(), 8);
        assert_eq!(natural.data, [1]);
    }

    #[test]
    fn shipped_defaults_write_every_property_the_settings_name() {
        let writes = property_writes(&PointerControls::default());
        let names: Vec<&[u8]> = writes.iter().map(|property| property.name).collect();
        let expected: [&[u8]; 8] = [
            b"libinput Accel Speed",
            b"libinput Accel Profile Enabled",
            b"libinput Natural Scrolling Enabled",
            b"libinput Left Handed Enabled",
            b"libinput Middle Emulation Enabled",
            b"libinput Tapping Enabled",
            b"libinput Scroll Method Enabled",
            b"libinput Disable While Typing Enabled",
        ];
        assert_eq!(names, expected);
        assert_eq!(find(&writes, b"libinput Tapping Enabled").data, [1]);
        assert_eq!(
            find(&writes, b"libinput Accel Profile Enabled").data,
            [1, 0]
        );
        assert_eq!(
            find(&writes, b"libinput Scroll Method Enabled").data,
            [1, 0, 0]
        );
        assert_eq!(
            find(&writes, b"libinput Disable While Typing Enabled").data,
            [0]
        );
    }

    #[test]
    fn slave_pointers_skip_masters_and_keyboards() {
        let mut devices = device(2, 1, b"Virtual core", 3);
        devices.extend(device(4, SLAVE_POINTER, b"Mouse", 4));
        devices.extend(device(5, 4, b"Keys", 3));
        devices.extend(device(6, SLAVE_POINTER, b"Pad", 2));
        assert_eq!(slave_pointers(&reply(4, &devices)), vec![4, 6]);
    }

    #[test]
    fn property_atoms_read_from_byte_32() {
        let mut bytes = vec![0u8; 32];
        bytes[0] = 1;
        bytes[8..10].copy_from_slice(&2u16.to_ne_bytes());
        bytes.extend_from_slice(&77u32.to_ne_bytes());
        bytes.extend_from_slice(&78u32.to_ne_bytes());
        assert_eq!(property_atoms(&bytes), vec![77, 78]);
    }

    #[test]
    fn change_property_request_is_padded_and_units_match() {
        let request = change_property_request(130, 4, 9, 10, 8, 2, &[1, 0]);
        assert_eq!(request.len() % 4, 0);
        assert_eq!(
            usize::from(u16::from_ne_bytes([request[2], request[3]])) * 4,
            request.len()
        );
        assert_eq!(request[1], XI_CHANGE_PROPERTY);
        assert_eq!(&request[4..6], &4u16.to_ne_bytes());
    }
}
