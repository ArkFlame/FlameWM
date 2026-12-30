//! The one owner of X11 atom interning for `x11rb` clients. Every batch is pipelined: all
//! requests go out before the first reply is read, so a batch costs one round trip.
//!
//! `only_if_exists` is passed to the server unchanged: when `true`, a name nobody has interned
//! yet answers `0` instead of being created.

use x11rb::connection::RequestConnection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xproto::{Atom, ConnectionExt as _};

/// Interns one name. Use [`intern_many`] or [`intern_array`] for more than one.
///
/// # Errors
///
/// The request cannot be sent or the server's reply is an error.
pub fn intern<C: RequestConnection + ?Sized>(
    conn: &C,
    only_if_exists: bool,
    name: &[u8],
) -> Result<Atom, ReplyError> {
    Ok(conn.intern_atom(only_if_exists, name)?.reply()?.atom)
}

/// Interns `names` in one pipeline, answering in the same order.
///
/// # Errors
///
/// A request cannot be sent or a reply is an error.
pub fn intern_many<C: RequestConnection + ?Sized, N: AsRef<[u8]>>(
    conn: &C,
    only_if_exists: bool,
    names: &[N],
) -> Result<Vec<Atom>, ReplyError> {
    let cookies = names
        .iter()
        .map(|name| conn.intern_atom(only_if_exists, name.as_ref()))
        .collect::<Result<Vec<_>, _>>()?;
    cookies
        .into_iter()
        .map(|cookie| Ok(cookie.reply()?.atom))
        .collect()
}

/// [`intern_many`] for a fixed set of names, so the answer can be destructured.
///
/// # Errors
///
/// A request cannot be sent or a reply is an error.
pub fn intern_array<C: RequestConnection + ?Sized, S: AsRef<[u8]>, const N: usize>(
    conn: &C,
    only_if_exists: bool,
    names: [S; N],
) -> Result<[Atom; N], ReplyError> {
    let cookies = names.map(|name| conn.intern_atom(only_if_exists, name.as_ref()));
    let mut atoms = [0; N];
    for (atom, cookie) in atoms.iter_mut().zip(cookies) {
        *atom = cookie?.reply()?.atom;
    }
    Ok(atoms)
}
