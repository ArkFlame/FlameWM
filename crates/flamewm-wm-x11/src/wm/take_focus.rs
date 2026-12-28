//! ICCCM 4.1.7 input focus delivery: whether a focus request calls `SetInputFocus` and whether it
//! sends `WM_TAKE_FOCUS`, from the client's `WM_HINTS` input flag and its `WM_PROTOCOLS` list.

use super::*;

/// What one focus request delivers to a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FocusDelivery {
    pub set_input_focus: bool,
    pub send_take_focus: bool,
}

/// `input` is the `WM_HINTS` input flag: `None` when absent or unreadable. An explicit value
/// decides `SetInputFocus`: Input=False (the No Input model) never gets one. `WM_TAKE_FOCUS` is
/// separate: a client that listens for it is sent the message whatever its input flag, so with
/// Input=True it gets both `SetInputFocus` and the message. An absent flag keeps the legacy
/// default: the WM focuses unless the client listens for `WM_TAKE_FOCUS`.
pub(super) fn focus_delivery(input: Option<bool>, has_take_focus: bool) -> FocusDelivery {
    FocusDelivery {
        set_input_focus: input.unwrap_or(!has_take_focus),
        send_take_focus: has_take_focus,
    }
}

/// The `WM_HINTS` fields the WM reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WmHints {
    /// The input value; `None` when the `InputHint` flag is absent (ICCCM: absent means false).
    pub input: Option<bool>,
    /// ICCCM 4.1.2.4 `XUrgencyHint`: the client asks for the user's attention.
    pub urgent: bool,
}

/// `WM_HINTS` flags: bit 0 is `InputHint` (the input value is the second 32-bit field) and
/// bit 8 is `XUrgencyHint`.
pub(super) fn parse_wm_hints(values: &[u32]) -> WmHints {
    const INPUT_HINT: u32 = 1;
    const URGENCY_HINT: u32 = 1 << 8;
    // An empty or unreadable property has no flags, so neither field is set.
    let flags = values.first().copied().unwrap_or(0);
    WmHints {
        input: (flags & INPUT_HINT != 0).then(|| values.get(1).copied().unwrap_or(0) != 0),
        urgent: flags & URGENCY_HINT != 0,
    }
}

impl<C: Connection> Wm<'_, C> {
    /// The `WM_HINTS` input flag, cached on the client after the first focus read. A failed
    /// read is not cached, so the next focus retries it.
    pub(super) fn read_input_hint(&self, client: Window) -> Option<bool> {
        if let Some(state) = self.clients.get(&client)
            && let Some(cached) = state.input_hint.get()
        {
            return cached;
        }
        let fetched = self.fetch_wm_hints(client)?.input;
        if let Some(state) = self.clients.get(&client) {
            state.input_hint.set(Some(fetched));
        }
        fetched
    }

    /// One synchronous `GetProperty(WM_HINTS)`. `None` is a failed request or reply.
    pub(super) fn fetch_wm_hints(&self, client: Window) -> Option<WmHints> {
        let reply = self
            .conn
            .get_property(false, client, AtomEnum::WM_HINTS, AtomEnum::WM_HINTS, 0, 9)
            .ok()?
            .reply()
            .ok()?;
        let values: Vec<u32> = reply.value32().map_or_else(Vec::new, Iterator::collect);
        Some(parse_wm_hints(&values))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_focus_protocol_suppresses_wm_set_focus_unless_input_declared() {
        // No-input client with WM_TAKE_FOCUS: protocol only.
        assert_eq!(
            focus_delivery(Some(false), true),
            FocusDelivery {
                set_input_focus: false,
                send_take_focus: true
            }
        );
        // Globally active (input + WM_TAKE_FOCUS): both.
        assert_eq!(
            focus_delivery(Some(true), true),
            FocusDelivery {
                set_input_focus: true,
                send_take_focus: true
            }
        );
        // Locally active / passive: no protocol, WM focuses as before.
        assert_eq!(
            focus_delivery(Some(true), false),
            FocusDelivery {
                set_input_focus: true,
                send_take_focus: false
            }
        );
        assert_eq!(
            focus_delivery(None, false),
            FocusDelivery {
                set_input_focus: true,
                send_take_focus: false
            }
        );
        // No Input model (Input=False, no WM_TAKE_FOCUS): the WM must not assign focus.
        assert_eq!(
            focus_delivery(Some(false), false),
            FocusDelivery {
                set_input_focus: false,
                send_take_focus: false
            }
        );
        // Absent flag with WM_TAKE_FOCUS: the client focuses itself on the protocol message.
        assert_eq!(
            focus_delivery(None, true),
            FocusDelivery {
                set_input_focus: false,
                send_take_focus: true
            }
        );
    }

    #[test]
    fn wm_hints_input_flag_is_read_only_when_declared() {
        assert_eq!(parse_wm_hints(&[1, 1]).input, Some(true));
        assert_eq!(parse_wm_hints(&[1, 0]).input, Some(false));
        assert_eq!(parse_wm_hints(&[0, 1]).input, None);
        assert_eq!(parse_wm_hints(&[1]).input, Some(false));
        assert_eq!(parse_wm_hints(&[]).input, None);
    }

    #[test]
    fn wm_hints_urgency_bit_is_read_independently_of_input() {
        assert!(parse_wm_hints(&[256]).urgent);
        assert_eq!(parse_wm_hints(&[256]).input, None);
        assert!(parse_wm_hints(&[257, 0]).urgent);
        assert_eq!(parse_wm_hints(&[257, 0]).input, Some(false));
        assert!(!parse_wm_hints(&[1, 1]).urgent);
        assert!(!parse_wm_hints(&[]).urgent);
    }
}
