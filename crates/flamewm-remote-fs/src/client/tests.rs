use super::*;

#[test]
fn link_prefix_splits_names_before_the_marker_and_keeps_rows() {
    let mut carry = b"dirlink\0other link\0\x1e\n-rw-r--r-- 1 0 0 3 1700000000 file\n".to_vec();
    let names = split_link_prefix_from(&mut carry, 0).expect("marker present");
    assert_eq!(
        names,
        HashSet::from(["dirlink".to_string(), "other link".to_string()])
    );
    assert_eq!(carry, b"-rw-r--r-- 1 0 0 3 1700000000 file\n");
}

#[test]
fn link_prefix_waits_for_the_marker() {
    let mut partial = b"dirlink\0\x1e".to_vec();
    assert!(split_link_prefix_from(&mut partial, 0).is_none());
    assert_eq!(partial, b"dirlink\0\x1e");
    let mut empty_prefix = b"\x1e\nrow".to_vec();
    assert_eq!(
        split_link_prefix_from(&mut empty_prefix, 0),
        Some(HashSet::new())
    );
}

#[test]
fn only_symlinks_named_in_the_prefix_become_directories() {
    let names = HashSet::from(["sub".to_string()]);
    let link = Entry {
        name: "sub".into(),
        kind: Kind::Symlink,
        size: 4,
        mtime: 0,
        mode: 0o777,
        link_target: Some("real".into()),
    };
    assert_eq!(mark_link_dir(link.clone(), &names).kind, Kind::Dir);
    let other = Entry {
        name: "other".into(),
        ..link.clone()
    };
    assert_eq!(mark_link_dir(other, &names).kind, Kind::Symlink);
    let file = Entry {
        name: "sub".into(),
        kind: Kind::File,
        ..link
    };
    assert_eq!(mark_link_dir(file, &names).kind, Kind::File);
}

#[test]
fn link_prefix_gives_up_once_the_bound_is_passed() {
    let mut short = b"dirlink\0".to_vec();
    let mut scanned = 0usize;
    assert!(split_link_prefix_bounded_from(&mut short, &mut scanned).is_none());
    let mut huge = vec![b'x'; MAX_LINK_PREFIX + 1];
    let mut scanned = 0usize;
    assert_eq!(
        split_link_prefix_bounded_from(&mut huge, &mut scanned),
        Some((HashSet::new(), false))
    );
    assert_eq!(
        huge.len(),
        MAX_LINK_PREFIX + 1,
        "bytes stay in carry for row parsing"
    );
}

#[test]
fn listing_stops_at_the_entry_bound() {
    assert!(ensure_listing_room(MAX_LIST_ENTRIES - 1).is_ok());
    assert!(matches!(
        ensure_listing_room(MAX_LIST_ENTRIES),
        Err(Error::Remote { .. })
    ));
}

#[test]
fn fingerprint_reads_keygen_output_once_stdin_closes() {
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "cat >/dev/null; echo '256 SHA256:abc h (ED25519)'"]);
    let fp = fingerprint_from_cancelled(
        cmd,
        "h",
        Duration::from_secs(5),
        "h ssh-ed25519 AAAA",
        &Cancel::default(),
    )
    .expect("fingerprint");
    assert_eq!(fp, "SHA256:abc");
}

#[test]
fn fingerprint_is_bounded_when_keygen_never_exits() {
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "exec sleep 30"]);
    let started = Instant::now();
    let r = fingerprint_from_cancelled(
        cmd,
        "h",
        Duration::from_millis(300),
        "h ssh-ed25519 AAAA",
        &Cancel::default(),
    );
    assert!(matches!(r, Err(Error::Timeout(_))), "{r:?}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "fingerprint waited {:?}",
        started.elapsed()
    );
}

fn prompt(host: &str, port: u16, line: &str) -> HostKeyPrompt {
    HostKeyPrompt {
        host: host.into(),
        port,
        key_type: "ssh-ed25519".into(),
        fingerprint_sha256: "SHA256:x".into(),
        known_hosts_line: line.into(),
    }
}

#[test]
fn host_key_line_must_be_one_entry_for_the_probed_host() {
    let good = prompt("h.example", 22, "h.example ssh-ed25519 AAAAC3Nza");
    assert_eq!(
        checked_known_hosts_line(&good).unwrap(),
        "h.example ssh-ed25519 AAAAC3Nza"
    );
    let bracketed = prompt("h.example", 2222, "[h.example]:2222 ssh-ed25519 AAAA");
    assert!(checked_known_hosts_line(&bracketed).is_ok());
    let injected = prompt(
        "h.example",
        22,
        "h.example ssh-ed25519 AAAA\nevil.example ssh-ed25519 BBBB",
    );
    assert!(checked_known_hosts_line(&injected).is_err(), "newline");
    let other_host = prompt("h.example", 22, "evil.example ssh-ed25519 AAAA");
    assert!(checked_known_hosts_line(&other_host).is_err(), "host");
    let no_key = prompt("h.example", 22, "h.example ssh-ed25519");
    assert!(checked_known_hosts_line(&no_key).is_err(), "no key data");
    let blank = prompt("h.example", 22, "   ");
    assert!(checked_known_hosts_line(&blank).is_err(), "blank");
}

#[test]
fn known_hosts_entry_never_joins_the_previous_line() {
    assert_eq!(known_hosts_separator(""), "");
    assert_eq!(known_hosts_separator("a ssh-rsa K\n"), "");
    assert_eq!(known_hosts_separator("a ssh-rsa K"), "\n");
}

#[test]
fn part_file_takes_the_next_free_name_and_keeps_existing_files() {
    let dir = std::env::temp_dir().join(format!("flamewm-rfs-part-keeps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let local = dir.join("report.pdf");
    let kept = dir.join("report.pdf.flamewm-part");
    std::fs::write(&kept, b"the user's file").unwrap();

    let (part, file) = create_part_file(&local).unwrap();
    drop(file);
    assert_eq!(part, dir.join("report.pdf.flamewm-part-1"));
    assert_eq!(std::fs::read(&kept).unwrap(), b"the user's file");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn part_file_uses_the_plain_name_when_it_is_free() {
    let dir = std::env::temp_dir().join(format!("flamewm-rfs-part-plain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (part, file) = create_part_file(&dir.join("notes.txt")).unwrap();
    drop(file);
    assert_eq!(part, dir.join("notes.txt.flamewm-part"));
    let _ = std::fs::remove_dir_all(&dir);
}
