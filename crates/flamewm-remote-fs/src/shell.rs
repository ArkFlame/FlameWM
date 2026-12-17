//! Remote shell command builders. Every user-controlled path goes through `path_arg`.
//! Remote hosts are assumed POSIX sh with GNU coreutils (Linux). Exit code 17 means "exists".

/// Single-quote for POSIX sh.
#[must_use]
pub fn quote(s: &str) -> String {
    flamewm_api::shell::single_quote(s)
}

/// Shell word for a remote path. `~` and `~/x` expand against `$HOME` on the remote side.
#[must_use]
pub fn path_arg(path: &str) -> String {
    if path == "~" {
        return "\"$HOME\"".into();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return format!("\"$HOME\"/{}", quote(rest));
    }
    quote(path)
}

pub const HOME: &str = "printf '%s\\n' \"$HOME\"";

/// Record separator that ends the symlink prefix of [`list_with_links`]. Its output is `name\0...` then `\x1e\n`.
pub const LINK_MARK: &str = "\x1e";

/// Starting point for `find`. A relative path whose first byte could open a `find` expression
/// (`-delete`, `(`, `!`, ...) is prefixed with `./`, which names the same entry but is never an
/// expression token. Absolute paths, `~`-expanded paths and ordinary names keep their exact bytes.
fn find_arg(path: &str) -> String {
    let relative = !path.starts_with('/') && !path.starts_with('~');
    let expression_like = matches!(
        path.as_bytes().first(),
        Some(b'-' | b'(' | b')' | b'!' | b',')
    );
    if relative && expression_like {
        path_arg(&format!("./{path}"))
    } else {
        path_arg(path)
    }
}

/// One round trip: NUL-separated names of symlinks that point at a directory, then [`LINK_MARK`] and a newline,
/// then the normal `ls` listing. `find` runs first, so the prefix is complete before any entry row arrives.
///
/// `-xtype d` asks `find` itself for the resolved target type, so a directory full of symlinks no longer
/// forks one `test` process per link (GNU `find` on the assumed Linux host).
///
/// The `ls` rows are line-based by design, so a name containing a newline is inherently ambiguous in
/// the listing (the symlink prefix is NUL-delimited; `stat` rejects control bytes in a link target).
#[must_use]
pub fn list_with_links(path: &str) -> String {
    let p = path_arg(path);
    format!(
        "find {} -mindepth 1 -maxdepth 1 -type l -xtype d -printf '%f\\0' 2>/dev/null; \
         printf '\\036\\n'; LC_ALL=C ls -lAn --time-style=+%s -- {p}",
        find_arg(path)
    )
}

#[must_use]
pub fn stat(path: &str) -> String {
    format!("LC_ALL=C ls -lAnd --time-style=+%s -- {}", path_arg(path))
}

#[must_use]
pub fn mkdir(path: &str) -> String {
    format!("LC_ALL=C mkdir -- {}", path_arg(path))
}

#[must_use]
pub fn remove(path: &str, recursive: bool) -> String {
    format!(
        "LC_ALL=C rm {} -- {}",
        if recursive { "-rf" } else { "-f" },
        path_arg(path)
    )
}

#[must_use]
pub fn rename(from: &str, to: &str) -> String {
    let (f, t) = (path_arg(from), path_arg(to));
    format!("if [ -e {t} ] || [ -L {t} ]; then exit 17; fi; LC_ALL=C mv -- {f} {t}")
}

#[must_use]
pub fn cat(path: &str) -> String {
    format!("LC_ALL=C cat -- {}", path_arg(path))
}

/// Stream stdin into `tmp`. The move over `dst` is a separate command ([`commit_atomic`]) so a
/// cancel between the two phases can never commit a partial file. `umask 077` keeps the partial
/// file private while it is being written.
#[must_use]
pub fn stream_to(tmp: &str) -> String {
    format!("umask 077; LC_ALL=C cat > {}", path_arg(tmp))
}

/// Move a fully streamed `tmp` over `dst`. The temporary file is created private, so before the
/// move it takes the mode of the file it replaces (a `0600` key stays `0600`), or the normal
/// umask-filtered default for a new file (`chmod +rw` honours the umask).
#[must_use]
pub fn commit_atomic(tmp: &str, dst: &str) -> String {
    let (t, d) = (path_arg(tmp), path_arg(dst));
    format!(
        "if [ -e {d} ]; then chmod --reference {d} -- {t}; else chmod +rw -- {t}; fi 2>/dev/null; LC_ALL=C mv -f -- {t} {d}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_survives_apostrophes_and_spaces() {
        assert_eq!(quote("it's a dir"), "'it'\\''s a dir'");
        assert_eq!(path_arg("~"), "\"$HOME\"");
        assert_eq!(path_arg("~/a b"), "\"$HOME\"/'a b'");
        assert_eq!(cat("/x;rm -rf /"), "LC_ALL=C cat -- '/x;rm -rf /'");
    }
}
