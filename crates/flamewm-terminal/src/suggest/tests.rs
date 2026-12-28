use super::*;

fn escape(text: &str) -> String {
    let mut out = String::new();
    escape_into(&mut out, text);
    out
}

fn tmp_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from("/tmp").join(format!(
        "flamewm-suggest-{name}-{}-{}",
        std::process::id(),
        nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

fn ctrl() -> Mods {
    Mods {
        ctrl: true,
        ..Mods::default()
    }
}

#[test]
fn cursor_moves_by_whole_multibyte_characters() {
    let mut line = LineInput::default();
    type_text(&mut line, "é日a"); // 2 + 3 + 1 bytes
    assert_eq!(line.cursor, 6);
    line.key("left", Mods::default(), None);
    assert_eq!(line.cursor, 5);
    line.key("left", Mods::default(), None);
    assert_eq!(line.cursor, 2);
    line.key("left", Mods::default(), None);
    assert_eq!(line.cursor, 0);
    line.key("left", Mods::default(), None);
    assert_eq!(line.cursor, 0);
    line.key("right", Mods::default(), None);
    assert_eq!(line.cursor, 2);
    line.key("right", Mods::default(), None);
    assert_eq!(line.cursor, 5);
    // Offsets inside a character or past the end are clamped, not panicking.
    line.cursor = 3;
    line.key("left", Mods::default(), None);
    assert_eq!(line.cursor, 0);
    line.cursor = 4;
    line.key("right", Mods::default(), None);
    assert_eq!(line.cursor, 5);
    line.cursor = 99;
    line.key("right", Mods::default(), None);
    assert_eq!(line.cursor, 6);
    line.cursor = 99;
    line.key("left", Mods::default(), None);
    assert_eq!(line.cursor, 5);
    assert_eq!(line.text(), "é日a");
}

fn type_text(line: &mut LineInput, text: &str) {
    for c in text.chars() {
        let s = c.to_string();
        assert_eq!(line.key(&s, Mods::default(), Some(&s)), None);
    }
}

#[test]
fn trie_suggests_the_most_used_extension() {
    let mut trie = Trie::default();
    trie.add("git commit -m \"test\"", 1, 1);
    trie.add("git status", 3, 2);
    trie.add("git stash", 3, 3);
    // Equal uses: the more recent wins (seq 3 over seq 2).
    assert_eq!(trie.best_extension("g"), Some("git stash"));
    trie.add("git commit -m \"test\"", 5, 4);
    assert_eq!(trie.best_extension("g"), Some("git commit -m \"test\""));
    assert_eq!(trie.best_extension("git s"), Some("git stash"));
    assert_eq!(trie.best_extension("x"), None);
}

#[test]
fn trie_saturates_huge_use_counts_instead_of_overflowing() {
    let mut trie = Trie::default();
    trie.add("make", u64::MAX, 1);
    trie.add("make", 5, 2);
    assert_eq!(trie.uses("make"), Some(u64::MAX));
}

#[test]
fn trie_never_suggests_the_prefix_itself() {
    let mut trie = Trie::default();
    trie.add("ls", 10, 1);
    assert_eq!(
        trie.best_extension("ls"),
        None,
        "an exact match is not an extension"
    );
    trie.add("ls -la", 1, 2);
    assert_eq!(trie.best_extension("ls"), Some("ls -la"));
}

/// Past the cap the trie keeps the highest-ranked commands and still answers for them.
#[test]
fn trie_is_bounded_and_keeps_the_most_used_commands() {
    let mut trie = Trie::default();
    trie.add("git status", 500, 1);
    for i in 0..(2 * MAX_COMMANDS + 10) {
        trie.add(&format!("cmd{i:05}"), 1, 2 + i as u64);
    }
    assert!(
        trie.commands.len() <= 2 * MAX_COMMANDS,
        "{} commands kept",
        trie.commands.len()
    );
    assert_eq!(trie.best_extension("git"), Some("git status"));
    assert_eq!(trie.uses("git status"), Some(500));
}

#[test]
fn trie_ranking_follows_later_growth_of_a_lower_command() {
    let mut trie = Trie::default();
    trie.add("cargo build", 4, 1);
    trie.add("cargo test", 2, 2);
    assert_eq!(trie.best_extension("cargo "), Some("cargo build"));
    trie.add("cargo test", 3, 3);
    assert_eq!(
        trie.best_extension("cargo "),
        Some("cargo test"),
        "5 uses beat 4"
    );
    assert_eq!(trie.uses("cargo test"), Some(5));
}

#[test]
fn prefix_matching_is_by_character() {
    let mut trie = Trie::default();
    trie.add("echo héllo", 1, 1);
    assert_eq!(trie.best_extension("echo h"), Some("echo héllo"));
    assert_eq!(trie.best_extension("echo é"), None);
}

#[test]
fn admissible_filters_secrets_and_leading_space() {
    assert!(admissible("git commit -m \"test\""));
    assert!(
        !admissible(" git status"),
        "space-prefixed commands are private"
    );
    assert!(!admissible("   "));
    assert!(!admissible("mysql -p password=hunter2"));
    assert!(!admissible("curl -H X TOKEN=abc"));
    assert!(!admissible("curl -H 'Authorization: Bearer x'"));
    assert!(!admissible("line one\nline two"));
    assert!(!admissible(&"x".repeat(MAX_COMMAND_BYTES + 1)));
}

#[test]
fn escaping_round_trips() {
    for text in ["a\\b", "tab\there", "back\\n literal", "plain"] {
        assert_eq!(unescape(&escape(text)), text);
    }
    assert_eq!(escape("a\nb"), "a\\nb");
}

#[test]
fn compact_sums_counts_and_keeps_last_use_order() {
    let text =
        "1\tgit status\n1\tgit commit\n2\tgit status\n1\tgit commit\n0\tbroken\nnot a line\n";
    // `git status` last used at line 2, `git commit` at line 3: status is older, so it comes first.
    assert_eq!(compact_lines(text), "3\tgit status\n2\tgit commit\n");
}

#[test]
fn store_merges_uses_from_two_windows() {
    let dir = tmp_dir("merge");
    let path = dir.join("terminal-history");
    let mut first = History::open(Some(path.clone()), &[]);
    let mut second = History::open(Some(path.clone()), &[]);
    first.record("git status").unwrap();
    first.record("git status").unwrap();
    second.record("git commit -m x").unwrap();
    second.record("git commit -m x").unwrap();
    second.record("git commit -m x").unwrap();
    second.flush().unwrap();
    first.flush().unwrap();
    // `second.flush()` waits only for second's own writer, so first's queued lines may land
    // after it. This sync, after `first.flush()`, applies the whole store to `second`.
    second.sync().unwrap();
    assert_eq!(first.uses("git status"), Some(2));
    assert_eq!(first.uses("git commit -m x"), Some(3));
    assert_eq!(second.uses("git status"), Some(2));
    assert_eq!(first.suggest("git c"), Some("ommit -m x"));
    assert_eq!(second.suggest("git s"), Some("tatus"));
    // A late window reads the whole file.
    let late = History::open(Some(path), &[]);
    assert_eq!(late.uses("git commit -m x"), Some(3));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn credential_bearing_commands_are_never_admissible() {
    for secret in [
        "export GITHUB_TOKEN=abc123",
        "API_KEY=xyz npm run deploy",
        "mysql -psecret123 -u root",
        "mysql --password=hunter2",
        "mysql --password hunter2",
        "curl -u alice:hunter2 https://x.example",
        "git clone https://alice:hunter2@git.example/repo.git",
        "sudo -S apt update",
        "sudo -kS whoami",
        "echo hi | passwd alice",
        "aws configure set aws_secret_access_key abc",
        "Authorization: Bearer abc",
    ] {
        assert!(!admissible(secret), "must be filtered: {secret}");
    }
    for plain in [
        "ls -la",
        "git status",
        "sudo apt update",
        "cargo test -p flamewm-terminal",
        "ssh host",
        "cd /tmp",
    ] {
        assert!(admissible(plain), "must be kept: {plain}");
    }
}

#[test]
fn port_flags_are_kept_but_passwords_stay_filtered() {
    for plain in [
        "ssh -p2222 host",
        "scp -P2222 a host:b",
        "docker run -p8080:80 nginx",
        "psql -p5432 -h db",
    ] {
        assert!(admissible(plain), "must be kept: {plain}");
    }
    for secret in [
        "ssh -pSECRET host",
        "ssh -p2222 host && mysql -p123456",
        "mysql -p123456",
        "7z x -p1234 a.7z",
        "docker run -p8080:80 -e PASS=x nginx",
    ] {
        assert!(!admissible(secret), "must be filtered: {secret}");
    }
}

#[test]
fn typed_line_past_the_command_cap_is_unknown() {
    let mut line = LineInput::default();
    line.paste(&"x".repeat(MAX_COMMAND_BYTES));
    assert!(line.is_ready());
    type_text(&mut line, "y");
    assert!(!line.is_ready());
    assert_eq!(line.key("return", Mods::default(), Some("\r")), None);
}

#[test]
fn stored_secrets_are_removed_when_the_store_loads() {
    let dir = tmp_dir("purge");
    let path = dir.join("terminal-history");
    fs::write(
        &path,
        "2\tls\n1\texport TOKEN=abc\n1\tcurl https://a:b@host/x\n3\tgit status\n",
    )
    .unwrap();
    let history = History::open(Some(path.clone()), &[]);
    assert_eq!(history.uses("ls"), Some(2));
    assert_eq!(history.uses("export TOKEN=abc"), None);
    assert_eq!(fs::read_to_string(&path).unwrap(), "2\tls\n3\tgit status\n");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn oversized_store_keeps_newest_entries_and_preserves_the_whole_file() {
    let dir = tmp_dir("oversized-store");
    let path = dir.join("terminal-history");
    let filler_lines = MAX_STORE_BYTES as usize / 9 + 10_000;
    let filler = "1\tfiller\n".repeat(filler_lines);
    let body = format!("1\toldest\n{filler}5\tnewest\n");
    fs::write(&path, &body).unwrap();

    let history = History::open(Some(path.clone()), &[]);
    assert_eq!(history.uses("newest"), Some(5), "newest entry is kept");
    let kept = history.uses("filler").expect("filler kept");
    assert!(
        kept > 0 && kept < filler_lines as u64,
        "kept {kept} of {filler_lines} uses: newest budget only"
    );
    assert_eq!(
        history.uses("oldest"),
        None,
        "bytes past the budget are not read"
    );
    assert!(
        fs::metadata(&path).unwrap().len() < body.len() as u64,
        "the live store is bounded"
    );

    let copy = fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().contains(".corrupt-"))
        .expect("original preserved beside the store");
    assert_eq!(
        fs::metadata(copy.path()).unwrap().len(),
        body.len() as u64,
        "the full original bytes are preserved"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sync_reads_a_large_tail_in_bounded_chunks() {
    let dir = tmp_dir("sync-chunks");
    let path = dir.join("terminal-history");
    let lines: usize = 200_000;
    let body = "1\tmake\n".repeat(lines);
    let len = body.len() as u64;
    assert!(
        len > SYNC_READ_BYTES,
        "the test needs an unread tail larger than one chunk"
    );
    fs::write(&path, body).unwrap();

    let mut history = History::open(Some(path.clone()), &[]);
    let first = history.uses("make").expect("first chunk loaded");
    assert!(
        first > 0 && first < lines as u64,
        "one sync must not read the whole tail: got {first}"
    );
    for _ in 0..(len / SYNC_READ_BYTES + 2) {
        history.sync().unwrap();
    }
    assert_eq!(history.uses("make"), Some(lines as u64));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn filtered_commands_are_not_persisted() {
    let dir = tmp_dir("filter");
    let path = dir.join("terminal-history");
    let mut history = History::open(Some(path.clone()), &[]);
    history.record(" export SECRET=1").unwrap();
    history.record("curl -u a password=b").unwrap();
    history.record("ls").unwrap();
    history.flush().unwrap();
    assert_eq!(history.uses("ls"), Some(1));
    assert_eq!(history.uses(" export SECRET=1"), None);
    let body = fs::read_to_string(&path).unwrap();
    assert_eq!(body, "1\tls\n");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn compaction_keeps_counts_and_other_windows_reload() {
    let dir = tmp_dir("compact");
    let path = dir.join("terminal-history");
    let mut history = History::open(Some(path.clone()), &[]);
    let mut other = History::open(Some(path.clone()), &[]);
    history.record("make").unwrap();
    history.flush().unwrap();
    // Force a compaction by writing past the limit with lines that aggregate to one command.
    let filler = "1\tmake\n".repeat(200_000);
    let mut body = fs::read_to_string(&path).unwrap();
    body.push_str(&filler);
    fs::write(&path, body).unwrap();
    other.sync().unwrap();
    history.record("make").unwrap(); // size is over the limit: the writer compacts
    history.flush().unwrap();
    other.sync().unwrap();
    assert_eq!(history.uses("make"), Some(200_002));
    assert_eq!(other.uses("make"), Some(200_002));
    assert!(
        fs::metadata(&path).unwrap().len() < 100,
        "compacted to one line"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_store_of_distinct_commands_is_not_recompacted_on_every_record() {
    let dir = tmp_dir("distinct");
    let path = dir.join("terminal-history");
    let mut history = History::open(Some(path.clone()), &[]);
    // Distinct commands cannot fold, so compaction leaves the store above COMPACT_BYTES.
    let body: String = (0..40_000)
        .map(|i| format!("1\tcommand-{i:08}-padding-padding-padding\n"))
        .collect();
    fs::write(&path, body).unwrap();
    history.record("ls").unwrap();
    history.flush().unwrap();
    let after = fs::metadata(&path).unwrap().len();
    assert!(
        after > COMPACT_BYTES,
        "still above the limit after folding: {after}"
    );
    let trigger = history
        .writer
        .as_ref()
        .map_or(0, |writer| writer.compact_at.load(Ordering::Relaxed));
    assert!(
        trigger >= after * 2,
        "next compaction waits for the store to double: {trigger}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn first_run_seeds_from_shell_history_read_only() {
    let dir = tmp_dir("seed");
    let zsh = dir.join("zsh_history");
    let bash = dir.join("bash_history");
    fs::write(&zsh, ": 1700000000:0;git status\n: 1700000001:0;git status\n: 1700000002:0;echo hi\n: 1700000003:0; secret password=1\n").unwrap();
    fs::write(&bash, "#1700000010\nls -la\nls -la\n  \\\n  multi\n").unwrap();
    let path = dir.join("store");
    let history = History::open(Some(path.clone()), &[zsh.clone(), bash.clone()]);
    assert_eq!(history.uses("git status"), Some(2));
    assert_eq!(history.uses("echo hi"), Some(1));
    assert_eq!(history.uses("ls -la"), Some(2));
    assert_eq!(history.uses("secret password=1"), None);
    assert_eq!(history.suggest("git s"), Some("tatus"));
    assert_eq!(
        fs::read_to_string(&zsh).unwrap().lines().count(),
        4,
        "history files untouched"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn recreated_store_reloads_from_scratch() {
    let dir = tmp_dir("inode");
    let path = dir.join("terminal-history");
    let mut history = History::open(Some(path.clone()), &[]);
    history.record("old").unwrap();
    history.flush().unwrap();
    assert_eq!(history.uses("old"), Some(1));
    fs::remove_file(&path).unwrap();
    fs::write(&path, "4\tnew\n").unwrap();
    history.sync().unwrap();
    assert_eq!(history.uses("old"), None);
    assert_eq!(history.uses("new"), Some(4));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn partial_last_line_waits_for_its_newline() {
    let dir = tmp_dir("partial");
    let path = dir.join("terminal-history");
    fs::write(&path, "1\tdone\n2\tpart").unwrap();
    let mut history = History::open(Some(path.clone()), &[]);
    assert_eq!(history.uses("part"), None);
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(b"ial\n").unwrap();
    history.sync().unwrap();
    assert_eq!(history.uses("partial"), Some(2));
    fs::remove_dir_all(dir).unwrap();
}

/// A line that had a key sent outside the prompt (a password) is never submitted, and the next line is tracked again.
#[test]
fn tainted_line_is_never_submitted() {
    let mut line = LineInput::default();
    type_text(&mut line, "hunter2");
    line.taint();
    type_text(&mut line, "x");
    assert_eq!(line.key("return", Mods::default(), None), None);
    assert!(!line.is_ready());
    type_text(&mut line, "ls");
    assert_eq!(
        line.key("return", Mods::default(), None),
        Some("ls".to_owned())
    );
}

/// The store file is created owner-only, and a store left group- or world-readable by an older build is tightened.
#[test]
fn store_is_owner_only_on_create_and_when_tightened() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tmp_dir("perm");
    let path = dir.join("terminal-history");
    let mut history = History::open(Some(path.clone()), &[]);
    history.record("ls -la").unwrap();
    history.flush().unwrap();
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "created store");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    drop(history);
    let _reopened = History::open(Some(path.clone()), &[]);
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "loose store tightened on open");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn line_tracks_typing_editing_and_enter() {
    let mut line = LineInput::default();
    type_text(&mut line, "git committ");
    assert!(line.is_ready());
    assert_eq!(line.key("backspace", Mods::default(), None), None);
    assert_eq!(line.text(), "git commit");
    assert_eq!(
        line.key("return", Mods::default(), Some("\r")),
        Some("git commit".to_owned())
    );
    assert_eq!(line.text(), "", "Enter starts an empty line");
    assert!(!line.is_ready(), "an empty line has no suggestion");
}

#[test]
fn line_handles_cursor_movement_and_kills() {
    let mut line = LineInput::default();
    type_text(&mut line, "abc");
    line.key("left", Mods::default(), None);
    assert!(
        !line.is_ready(),
        "cursor left of the end hides the suggestion"
    );
    line.key("end", Mods::default(), None);
    assert!(line.is_ready());
    line.key("a", ctrl(), None);
    type_text(&mut line, "x");
    assert_eq!(line.text(), "xabc");
    line.key("e", ctrl(), None);
    line.key("k", ctrl(), None);
    assert_eq!(line.text(), "xabc");
    line.key("u", ctrl(), None);
    assert_eq!(line.text(), "");
    type_text(&mut line, "ls");
    line.key("c", ctrl(), None);
    assert_eq!(line.text(), "", "Ctrl+C discards the line");
    assert!(!line.is_ready(), "an empty line is not ready");
    type_text(&mut line, "l");
    assert!(line.is_ready(), "typing again after Ctrl+C is tracked");
}

#[test]
fn unknown_lines_are_not_recorded_or_suggested() {
    let mut line = LineInput::default();
    type_text(&mut line, "gi");
    line.key("up", Mods::default(), None);
    type_text(&mut line, "t");
    assert!(!line.is_ready(), "history recall makes the line unknown");
    assert_eq!(
        line.key("return", Mods::default(), Some("\r")),
        None,
        "unknown line is not submitted"
    );
    type_text(&mut line, "ls");
    assert_eq!(
        line.key("return", Mods::default(), Some("\r")),
        Some("ls".to_owned()),
        "a new line is known again"
    );
}

#[test]
fn tab_completion_and_ctrl_w_make_the_line_unknown() {
    let mut line = LineInput::default();
    type_text(&mut line, "cd sr");
    line.key("tab", Mods::default(), Some("\t"));
    assert!(!line.is_ready());
    let mut line = LineInput::default();
    type_text(&mut line, "cd src");
    line.key("w", ctrl(), None);
    assert!(!line.is_ready());
}

#[test]
fn paste_inserts_plain_text_and_marks_multiline_unknown() {
    let mut line = LineInput::default();
    line.paste("echo one");
    assert_eq!(line.text(), "echo one");
    assert!(line.is_ready());
    line.paste("two\nthree");
    assert!(!line.is_ready());
}

#[test]
fn accepted_suffix_is_appended_to_the_line() {
    let mut line = LineInput::default();
    type_text(&mut line, "git ");
    line.insert_str("commit");
    assert_eq!(line.text(), "git commit");
    assert!(line.is_ready());
}

#[test]
fn history_suggestion_is_a_suffix_of_the_best_command() {
    let dir = tmp_dir("suffix");
    let path = dir.join("terminal-history");
    fs::write(&path, "1\tgit commit -m \"test\"\n5\tgit status\n").unwrap();
    let history = History::open(Some(path), &[]);
    assert_eq!(history.suggest("g"), Some("it status"));
    assert_eq!(history.suggest("git commit -m \"test\""), None);
    fs::remove_dir_all(dir).unwrap();
}

/// A deferred open purges the same secrets as an eager one and builds no suggestions until the first refresh.
#[test]
fn deferred_open_purges_then_loads_on_first_refresh() {
    let dir = tmp_dir("deferred-open");
    let path = dir.join("terminal-history");
    fs::write(&path, "2\tls\n1\texport TOKEN=abc\n3\tgit status\n").unwrap();
    let mut history = History::open_with(Some(path.clone()), &[], false);
    assert_eq!(
        history.uses("ls"),
        None,
        "no suggestions before the first refresh"
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "2\tls\n3\tgit status\n",
        "secret line purged at open"
    );
    history.refresh();
    assert_eq!(history.uses("ls"), Some(2));
    assert_eq!(history.suggest("g"), Some("it status"));
    fs::remove_dir_all(dir).unwrap();
}
