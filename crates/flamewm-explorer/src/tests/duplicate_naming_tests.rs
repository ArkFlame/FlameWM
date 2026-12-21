use super::*;

#[test]
fn duplicate_names_are_fresh_copies() {
    let dir = std::env::temp_dir().join(format!("flamewm-dup-names-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("note.txt");
    fs::write(&src, "x").unwrap();
    assert_eq!(
        duplicate_destination(&src, &dir),
        dir.join("note (copy).txt")
    );
    fs::write(dir.join("note (copy).txt"), "y").unwrap();
    assert_eq!(
        duplicate_destination(&src, &dir),
        dir.join("note (copy 2).txt")
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn non_utf8_names_keep_raw_bytes_in_copies() {
    use std::os::unix::ffi::OsStringExt;
    let dir = std::env::temp_dir().join(format!("flamewm-dup-raw-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join(std::ffi::OsString::from_vec(b"a\xff.txt".to_vec()));
    fs::write(&src, "x").unwrap();
    assert_eq!(
        duplicate_destination(&src, &dir),
        dir.join(std::ffi::OsString::from_vec(b"a\xff (copy).txt".to_vec()))
    );
    assert_eq!(
        destination_for(&src, &dir),
        dir.join(std::ffi::OsString::from_vec(b"a\xff.txt (2)".to_vec()))
    );
    let _ = fs::remove_dir_all(&dir);
}
