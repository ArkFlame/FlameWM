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
