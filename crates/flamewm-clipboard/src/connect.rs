//! X11 connection with a Linux abstract-socket fallback.
//!
//! `x11rb`'s pure-Rust connector only tries the filesystem socket
//! `/tmp/.X11-unix/X<n>` and TCP. Linux X servers also listen on the abstract
//! socket `@/tmp/.X11-unix/X<n>`, and libX11 clients fall back to it when the
//! filesystem socket is absent or stale. Without that fallback the clipboard
//! cannot connect to a live X server whose filesystem socket disappeared, even
//! though every libX11 client keeps working.

use x11rb::rust_connection::RustConnection;

/// Connects to `display`, or `$DISPLAY` when `None`.
///
/// Tries the same filesystem/TCP addresses as [`x11rb::connect`] first, then
/// the local display's Linux abstract socket. The original error is returned
/// when both fail.
pub(crate) fn connect(display: Option<&str>) -> Result<(RustConnection, usize), String> {
    match x11rb::connect(display) {
        Ok(connection) => Ok(connection),
        Err(error) => {
            #[cfg(target_os = "linux")]
            if let Some(connection) = connect_abstract(display) {
                return Ok(connection);
            }
            Err(error.to_string())
        }
    }
}

/// The abstract socket name used by a local display, or `None` when the
/// display string names a TCP host or an explicit socket path instead.
#[cfg(test)]
fn abstract_socket_name(display: &str) -> Option<String> {
    use x11rb::reexports::x11rb_protocol::parse_display::parse_display;

    let parsed = parse_display(Some(display)).ok()?;
    local_abstract_name(&parsed)
}

#[cfg(any(target_os = "linux", test))]
fn local_abstract_name(
    parsed: &x11rb::reexports::x11rb_protocol::parse_display::ParsedDisplay,
) -> Option<String> {
    let local_socket = match parsed.protocol.as_deref() {
        Some("unix") => !parsed.host.starts_with('/'),
        None => parsed.host.is_empty() || parsed.host == "unix",
        Some(_) => false,
    };
    local_socket.then(|| format!("/tmp/.X11-unix/X{}", parsed.display))
}

#[cfg(target_os = "linux")]
fn connect_abstract(display: Option<&str>) -> Option<(RustConnection, usize)> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixStream};

    use x11rb::reexports::x11rb_protocol::parse_display::parse_display;
    use x11rb::reexports::x11rb_protocol::xauth::get_auth;
    use x11rb::rust_connection::DefaultStream;

    let parsed = parse_display(display).ok()?;
    let name = local_abstract_name(&parsed)?;
    let address = SocketAddr::from_abstract_name(name.as_bytes()).ok()?;
    let unix = UnixStream::connect_addr(&address).ok()?;
    let (stream, (family, address)) = DefaultStream::from_unix_stream(unix).ok()?;
    let (auth_name, auth_data) = get_auth(family, &address, parsed.display)
        .ok()
        .flatten()
        .unwrap_or_default();
    let screen = usize::from(parsed.screen);
    RustConnection::connect_to_stream_with_auth_info(stream, screen, auth_name, auth_data)
        .ok()
        .map(|connection| (connection, screen))
}

#[cfg(test)]
mod tests {
    use super::abstract_socket_name;

    #[test]
    fn local_displays_use_the_abstract_socket() {
        assert_eq!(
            abstract_socket_name(":0").as_deref(),
            Some("/tmp/.X11-unix/X0")
        );
        assert_eq!(
            abstract_socket_name(":12.2").as_deref(),
            Some("/tmp/.X11-unix/X12")
        );
        assert_eq!(
            abstract_socket_name("unix/ryzen7:1").as_deref(),
            Some("/tmp/.X11-unix/X1")
        );
    }

    #[test]
    fn remote_and_malformed_displays_have_no_abstract_fallback() {
        assert_eq!(abstract_socket_name("other-host:0"), None);
        assert_eq!(abstract_socket_name("tcp/other-host:0"), None);
        assert_eq!(abstract_socket_name(":not-a-display"), None);
    }
}
