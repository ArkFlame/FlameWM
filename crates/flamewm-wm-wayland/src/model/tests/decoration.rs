//! xdg-decoration negotiation: the model decides whether a Flame titlebar band exists.
use super::*;

fn model_with_titlebars(titlebars: bool) -> WindowModel {
    let mut model = model_with(&[1]);
    model.configure(titlebars, 0);
    model
}

/// Rows are (titlebars setting, client asked for client-side, expect a Flame band).
#[test]
fn xdg_decoration_table_only_server_side_keeps_the_band() {
    let rows = [
        (true, false, true),   // no request or server-side request: Flame band
        (true, true, false),   // client-side request (GTK/Firefox CSD): no band
        (false, false, false), // titlebars off: no band regardless of the request
        (false, true, false),
    ];
    for (titlebars, client_side, band) in rows {
        let mut model = model_with_titlebars(titlebars);
        model.set_client_side(1, client_side);
        let window = model.get(1).expect("managed window");
        assert_eq!(
            window.decorated(),
            band,
            "titlebars={titlebars} client_side={client_side}"
        );
        let expected = if band {
            window.rect.frame()
        } else {
            window.rect
        };
        assert_eq!(
            window.frame(),
            expected,
            "titlebars={titlebars} client_side={client_side}"
        );
    }
}

#[test]
fn client_side_negotiation_keeps_the_client_rect_and_reports_only_changes() {
    let mut model = model_with_titlebars(true);
    let client = model.get(1).expect("managed window").rect;

    assert!(
        !model.set_client_side(1, false),
        "server-side is already the default"
    );
    assert!(
        model.set_client_side(1, true),
        "switching to client-side is a change"
    );
    assert!(
        !model.set_client_side(1, true),
        "repeating the request is not a change"
    );
    assert_eq!(
        model.get(1).expect("managed window").rect,
        client,
        "the client rectangle does not move when the band goes away"
    );

    assert!(
        model.set_client_side(1, false),
        "giving the choice back restores the band"
    );
    assert_eq!(
        model.get(1).expect("managed window").frame(),
        client.frame()
    );
    assert!(
        !model.set_client_side(99, true),
        "unknown window is ignored"
    );
}

/// xdg default by decoration-object presence: no object means the client draws its own frame
/// (`KWin` `ClientPreference`); a bound object with no request resolves to server-side.
#[test]
fn xdg_default_follows_decoration_object_presence() {
    use crate::model::xdg_client_side;
    assert!(
        xdg_client_side(false),
        "no xdg-decoration object: client draws its frame"
    );
    assert!(
        !xdg_client_side(true),
        "bound object defaults to server-side"
    );
}

/// A toplevel with no decoration object (GTK3/Firefox CSD) gets no Flame band, and the client rect is
/// the frame. This is the state `new_toplevel` leaves behind.
#[test]
fn toplevel_without_decoration_object_gets_no_band() {
    let mut model = model_with_titlebars(true);
    model.set_client_side(1, crate::model::xdg_client_side(false));
    let window = model.get(1).expect("managed window");
    assert!(!window.decorated());
    assert_eq!(window.frame(), window.rect);
}

/// X11 client-side table: Motif `decorations == 0` or GTK extents presence is client-owned.
#[test]
fn x11_client_side_table() {
    use crate::model::x11_client_side;
    let rows = [
        (false, false, false, "no hints: Flame frame"),
        (true, false, true, "motif decorations=0: client frame"),
        (
            false,
            true,
            true,
            "gtk extents present, including zeroes when maximized: client frame (Firefox CSD)",
        ),
        (true, true, true, "both: client frame"),
    ];
    for (motif, gtk, want, name) in rows {
        assert_eq!(x11_client_side(motif, gtk), want, "{name}");
    }
}
