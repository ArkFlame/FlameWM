//! Remote shell command builders. Every user-controlled path goes through `path_arg`.
//! Remote hosts need POSIX sh. Listing and stat use GNU `ls`/`find` when the remote has GNU `ls`
//! (the fast path, unchanged) and a POSIX-only branch otherwise (BSD, macOS). Exit code 17 means "exists".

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

/// Succeeds only on GNU `ls`: BSD and macOS `ls` reject `--version` with status 1 and no stdout.
/// The probe runs on the remote in the same round trip as the listing, so no extra trip is needed.
const GNU_LS: &str = "ls --version >/dev/null 2>&1";

/// Wraps a POSIX script in `sh -c`, so the remote login shell (zsh on recent macOS) never parses
/// the glob loop: zsh aborts a command on an unmatched glob, where POSIX sh keeps the literal word.
fn posix_script(script: &str) -> String {
    format!("sh -c {}", quote(script))
}

/// POSIX body of [`list_with_links`]. `dir` is an already-quoted shell word. The glob loop covers
/// `*`, dot-names (`.[!.]*` skips `.` and `..`) and `..?*`. `[ -d ]` follows the link, which matches
/// GNU `find -xtype d`. Only the names are emitted, NUL-terminated, as `find -printf '%f\0'` does.
/// The final `ls` operand ends in `/` (see [`list_with_links`]).
fn posix_list_script(dir: &str) -> String {
    format!(
        "d={dir}; for f in \"$d\"/* \"$d\"/.[!.]* \"$d\"/..?*; do \
         if [ -L \"$f\" ] && [ -d \"$f\" ]; then printf \"%s\\0\" \"${{f##*/}}\"; fi; done; \
         printf \"\\036\\n\"; LC_ALL=C ls -lAn -- \"$d\"/"
    )
}

/// One round trip: NUL-separated names of symlinks that point at a directory, then [`LINK_MARK`] and a newline,
/// then the normal `ls` listing. `find` runs first, so the prefix is complete before any entry row arrives.
///
/// GNU hosts run the `find -xtype d` form unchanged: `-xtype d` asks `find` for the resolved target type, so
/// a directory full of symlinks does not fork one `test` per link. Other hosts run [`posix_list_script`].
///
/// The `ls` rows are line-based by design, so a name containing a newline is inherently ambiguous in
/// the listing (the symlink prefix is NUL-delimited; `stat` rejects control bytes in a link target).
///
/// The directory operand of both `find` and `ls` ends in `/`. Without it a symlink operand names the
/// link itself (`ls -l link` prints one `link -> target` row, `find link` prints nothing), so opening
/// a linked directory showed no entries. With it both follow the link and list the target.
#[must_use]
pub fn list_with_links(path: &str) -> String {
    let p = path_arg(path);
    let gnu = format!(
        "find {}/ -mindepth 1 -maxdepth 1 -type l -xtype d -printf '%f\\0' 2>/dev/null; \
         printf '\\036\\n'; LC_ALL=C ls -lAn --time-style=+%s -- {p}/",
        find_arg(path)
    );
    format!(
        "if {GNU_LS}; then {gnu}; else {}; fi",
        posix_script(&posix_list_script(&p))
    )
}

/// `ls -lAnd` of one path. The POSIX branch drops `--time-style` (BSD `ls` rejects it); its row has
/// no epoch, which `parse_ls_stat` reads as mtime 0.
#[must_use]
pub fn stat(path: &str) -> String {
    let p = path_arg(path);
    format!(
        "if {GNU_LS}; then LC_ALL=C ls -lAnd --time-style=+%s -- {p}; \
         else LC_ALL=C ls -lAnd -- {p}; fi"
    )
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

/// Rename `from` to `to` without replacing anything. The name is claimed first, so an entry created
/// in the gap cannot be clobbered. A regular file or symlink claims `to` with `set -C` (`O_EXCL`,
/// which also fails on a dangling symlink) and `mv -f` replaces that empty placeholder; it is removed
/// again if the move fails. A real directory cannot replace a file (`mv` refuses), so it claims `to`
/// with `mkdir`, then drops that empty claim with `rmdir` right before `mv`. `mv` without `-T` is
/// safe in both branches because `to` is either absent or our own empty entry, and `-T` is GNU-only.
#[must_use]
pub fn rename(from: &str, to: &str) -> String {
    let (f, t) = (path_arg(from), path_arg(to));
    format!(
        "if [ -d {f} ] && [ ! -L {f} ]; then mkdir -- {t} 2>/dev/null || exit 17; rmdir -- {t} || exit 17; \
         LC_ALL=C mv -- {f} {t}; \
         else (set -C; : > {t}) 2>/dev/null || exit 17; \
         LC_ALL=C mv -f -- {f} {t} || {{ rm -f -- {t}; exit 1; }}; fi"
    )
}

#[must_use]
pub fn cat(path: &str) -> String {
    format!("LC_ALL=C cat -- {}", path_arg(path))
}

/// Stream stdin into `tmp`. The move over `dst` is a separate command ([`commit_atomic`]) so a
/// cancel between the two phases can never commit a partial file. `umask 077` keeps the partial
/// file private while it is being written. `set -C` (noclobber) makes `>` fail on an existing
/// name, including a symlink, so a planted temp path is never written through.
#[must_use]
pub fn stream_to(tmp: &str) -> String {
    format!("umask 077; set -C; LC_ALL=C cat > {}", path_arg(tmp))
}

/// Move a fully streamed `tmp` over `dst`, replacing an existing file as uploads always have.
///
/// The move is `mv -f`, a `rename(2)` within one directory: a reader sees the old file or the new
/// one, never a truncated mix, and a failed or cancelled stream never reaches this command. A
/// directory at `dst` is refused with exit 17 (`exists`), because `mv` would otherwise move the
/// temporary file inside it. The temporary file is created private, so before the move it takes
/// the mode of the file it replaces (a `0600` key stays `0600`), or the umask-filtered default for
/// a new file. `chmod --reference` is GNU-only; other hosts fall back to the default mode.
/// POSIX-only otherwise (no `mv -T`, no `ln -T`, which GNU-only BSD/macOS hosts reject).
#[must_use]
pub fn commit_atomic(tmp: &str, dst: &str) -> String {
    let (t, d) = (path_arg(tmp), path_arg(dst));
    format!(
        "if [ -d {d} ]; then exit 17; fi; \
         if [ -e {d} ]; then chmod --reference {d} -- {t} 2>/dev/null || chmod +rw -- {t} 2>/dev/null; \
         else chmod +rw -- {t} 2>/dev/null; fi; \
         LC_ALL=C mv -f -- {t} {d}"
    )
}

/// Move a fully streamed `tmp` to `dst` only if nothing exists at `dst`, and never leave an empty
/// `dst` behind. `ln` makes the new name and refuses an existing one in one step, so `dst` only
/// ever holds the complete file; a connection that drops mid-commit leaves no placeholder. A
/// directory at `dst` is refused first, because `ln` would otherwise create the link inside it.
/// Where the host refuses hard links, the name is claimed with `set -C` and `mv -f` replaces that
/// placeholder. A trap removes the placeholder if the shell is signalled before the move. It acts
/// only while `tmp` still exists, because the move is the one step that removes `tmp`. Use
/// [`commit_atomic`] for edit saves, which must replace.
#[must_use]
pub fn commit_no_replace(tmp: &str, dst: &str) -> String {
    let (t, d) = (path_arg(tmp), path_arg(dst));
    let on_signal = quote(&format!("[ -e {t} ] && rm -f -- {d}; exit 1"));
    format!(
        "if [ -d {d} ]; then exit 17; fi; \
         chmod +rw -- {t} 2>/dev/null; \
         if ln -- {t} {d} 2>/dev/null; then rm -f -- {t}; \
         elif [ -e {d} ] || [ -L {d} ]; then exit 17; \
         else (set -C; : > {d}) 2>/dev/null || exit 17; \
         trap {on_signal} HUP INT TERM; \
         LC_ALL=C mv -f -- {t} {d} || {{ rm -f -- {d}; exit 1; }}; fi"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_replace_commit_links_first_and_claims_only_as_a_fallback() {
        let cmd = commit_no_replace("/srv/a.part", "/srv/a");
        let link = cmd.find("if ln -- '/srv/a.part' '/srv/a'").expect("link");
        let claim = cmd.find("(set -C; : > '/srv/a')").expect("claim");
        let mv = cmd
            .find("LC_ALL=C mv -f -- '/srv/a.part' '/srv/a'")
            .expect("move");
        assert!(link < claim && claim < mv, "{cmd}");
        assert!(
            cmd.starts_with(
                "if [ -d '/srv/a' ]; then exit 17; fi; chmod +rw -- '/srv/a.part' 2>/dev/null; "
            ),
            "{cmd}"
        );
        assert!(cmd.ends_with("; fi"), "{cmd}");
    }

    #[test]
    fn no_replace_fallback_traps_signals_only_after_the_claim_and_only_while_tmp_exists() {
        let cmd = commit_no_replace("/srv/a.part", "/srv/a");
        let claim = cmd.find("(set -C; : > '/srv/a')").expect("claim");
        let trap = cmd.find("trap '").expect("trap");
        let mv = cmd.find("LC_ALL=C mv -f").expect("move");
        assert!(claim < trap && trap < mv, "{cmd}");
        assert!(cmd.contains("HUP INT TERM"), "{cmd}");
        // The trap body is itself quoted, so the paths it names stay literal when it runs.
        assert!(
            cmd.contains(
                "trap '[ -e '\\''/srv/a.part'\\'' ] && rm -f -- '\\''/srv/a'\\''; exit 1' HUP INT TERM"
            ),
            "{cmd}"
        );
    }

    #[test]
    fn no_replace_commit_keeps_metacharacters_literal_in_the_trap() {
        let cmd = commit_no_replace("/srv/x$(touch y)", "/srv/`id`");
        // The trap body is one single-quoted word, so its paths are re-quoted and never expand early.
        assert!(cmd.contains("'\\''/srv/x$(touch y)'\\''"), "{cmd}");
        assert!(cmd.contains("rm -f -- '\\''/srv/`id`'\\''"), "{cmd}");
    }

    #[test]
    fn rename_claims_the_target_before_moving() {
        let cmd = rename("/srv/a", "/srv/b");
        let claim = cmd.find("(set -C; : > '/srv/b')").expect("claim");
        let mv = cmd.find("mv -f -- '/srv/a' '/srv/b'").expect("move");
        assert!(claim < mv, "{cmd}");
        assert!(!cmd.contains("[ -e"), "{cmd}");
    }

    #[test]
    fn rename_of_a_directory_claims_with_mkdir_not_a_file() {
        let cmd = rename("/srv/dir", "/srv/new");
        assert!(
            cmd.starts_with("if [ -d '/srv/dir' ] && [ ! -L '/srv/dir' ]; then mkdir -- '/srv/new' 2>/dev/null || exit 17; rmdir -- '/srv/new' || exit 17;"),
            "{cmd}"
        );
        // A regular-file placeholder is what `mv` refuses to replace with a directory.
        let dir_branch = cmd.split_once("; else ").expect("else branch").0;
        assert!(!dir_branch.contains("set -C"), "{cmd}");
        assert!(cmd.ends_with("; fi"), "{cmd}");
    }

    #[test]
    fn quoting_survives_apostrophes_and_spaces() {
        assert_eq!(quote("it's a dir"), "'it'\\''s a dir'");
        assert_eq!(path_arg("~"), "\"$HOME\"");
        assert_eq!(path_arg("~/a b"), "\"$HOME\"/'a b'");
        assert_eq!(cat("/x;rm -rf /"), "LC_ALL=C cat -- '/x;rm -rf /'");
    }

    #[test]
    fn commit_replaces_an_existing_file_by_rename_of_the_temp() {
        let cmd = commit_atomic("/srv/a.flamewm-part-1", "/srv/a");
        assert!(
            cmd.ends_with("LC_ALL=C mv -f -- '/srv/a.flamewm-part-1' '/srv/a'"),
            "the move must be the final, atomic rename: {cmd}"
        );
        // Replacing is the upload contract: no refusal for an existing regular file or symlink.
        assert!(!cmd.contains("[ -e '/srv/a' ] || [ -L"), "{cmd}");
        assert!(!cmd.contains("ln -- ") && !cmd.contains("set -C"), "{cmd}");
    }

    #[test]
    fn commit_refuses_a_directory_destination_before_moving() {
        let cmd = commit_atomic("/srv/a.part", "/srv/a");
        assert!(
            cmd.starts_with("if [ -d '/srv/a' ]; then exit 17; fi;"),
            "{cmd}"
        );
        let refuse = cmd.find("exit 17").expect("refusal");
        let mv = cmd.find("mv -f -- ").expect("move");
        assert!(refuse < mv, "{cmd}");
    }

    #[test]
    fn commit_keeps_an_existing_files_mode_with_a_posix_fallback() {
        let cmd = commit_atomic("/srv/a.part", "/srv/a");
        assert!(
            cmd.contains("chmod --reference '/srv/a' -- '/srv/a.part' 2>/dev/null || chmod +rw -- '/srv/a.part'"),
            "{cmd}"
        );
        assert!(
            cmd.contains("else chmod +rw -- '/srv/a.part' 2>/dev/null; fi"),
            "a new destination takes the umask default: {cmd}"
        );
    }

    #[test]
    fn commit_uses_only_posix_flags_outside_the_reference_fallback() {
        let cmd = commit_atomic("/srv/a.part", "/srv/a");
        for gnu_only in [
            "mv -T", "ln -T", "mv -t", "--backup", "-n ", "ln -f", "ln -s",
        ] {
            assert!(!cmd.contains(gnu_only), "GNU-only `{gnu_only}` in: {cmd}");
        }
    }

    #[test]
    fn commit_quotes_apostrophes_and_spaces() {
        let cmd = commit_atomic("/srv/it's.part", "/srv/it's a file");
        assert!(
            cmd.ends_with("LC_ALL=C mv -f -- '/srv/it'\\''s.part' '/srv/it'\\''s a file'"),
            "{cmd}"
        );
        assert!(
            cmd.contains("chmod --reference '/srv/it'\\''s a file' -- '/srv/it'\\''s.part'"),
            "{cmd}"
        );
    }

    /// The GNU and POSIX branches of a command built by [`list_with_links`] or [`stat`].
    fn branches(cmd: &str) -> (&str, &str) {
        cmd.split_once("; else ").expect("GNU and POSIX branches")
    }

    #[test]
    fn gnu_listing_branch_is_the_fast_path() {
        let cmd = list_with_links("/srv/logs");
        assert!(
            cmd.starts_with(
                "if ls --version >/dev/null 2>&1; then find '/srv/logs'/ -mindepth 1 -maxdepth 1 \
                 -type l -xtype d -printf '%f\\0' 2>/dev/null; printf '\\036\\n'; \
                 LC_ALL=C ls -lAn --time-style=+%s -- '/srv/logs'/; else "
            ),
            "{cmd}"
        );
        assert!(cmd.ends_with("; fi"), "{cmd}");
    }

    #[test]
    fn posix_branches_use_no_gnu_only_syntax() {
        for cmd in [
            list_with_links("/srv/logs"),
            list_with_links("~/a b"),
            list_with_links("-rf"),
            stat("/srv/x"),
        ] {
            let (_, posix) = branches(&cmd);
            for gnu_only in [
                "--time-style",
                "-printf",
                "-xtype",
                "-mindepth",
                "-maxdepth",
                "find ",
                "stat -c",
                "readlink -f",
                "head -c",
            ] {
                assert!(
                    !posix.contains(gnu_only),
                    "GNU-only `{gnu_only}` in: {posix}"
                );
            }
        }
    }

    #[test]
    fn posix_listing_body_quotes_leading_dashes_quotes_and_spaces() {
        let body = posix_list_script(&path_arg("-rf/it's a dir"));
        assert!(
            body.starts_with(
                "d='-rf/it'\\''s a dir'; for f in \"$d\"/* \"$d\"/.[!.]* \"$d\"/..?*; do "
            ),
            "{body}"
        );
        assert!(body.ends_with("LC_ALL=C ls -lAn -- \"$d\"/"), "{body}");
        // The body reaches the remote as one quoted `sh -c` argument, never as raw login-shell text.
        let cmd = list_with_links("-rf/it's a dir");
        assert!(cmd.contains("; else sh -c '"), "{cmd}");
    }

    #[test]
    fn posix_listing_expands_home_inside_the_script() {
        let body = posix_list_script(&path_arg("~/a b"));
        assert!(body.starts_with("d=\"$HOME\"/'a b'; "), "{body}");
    }

    #[test]
    fn stat_has_a_posix_fallback_without_time_style() {
        let cmd = stat("/srv/x y");
        assert_eq!(
            cmd,
            "if ls --version >/dev/null 2>&1; then LC_ALL=C ls -lAnd --time-style=+%s -- '/srv/x y'; \
             else LC_ALL=C ls -lAnd -- '/srv/x y'; fi"
        );
    }

    #[test]
    fn stream_refuses_to_write_through_an_existing_name() {
        let cmd = stream_to("~/.part");
        assert!(cmd.contains("set -C"), "{cmd}");
        assert!(cmd.ends_with("cat > \"$HOME\"/'.part'"), "{cmd}");
    }
}
