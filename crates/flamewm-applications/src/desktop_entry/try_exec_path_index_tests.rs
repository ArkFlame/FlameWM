    use super::*;

    fn direct_names(dirs: &[PathBuf]) -> HashSet<OsString> {
        dirs.iter()
            .flat_map(|dir| fs::read_dir(dir).unwrap().flatten())
            .filter(|entry| is_executable_file(&entry.path()))
            .map(|entry| entry.file_name())
            .collect()
    }

    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn indexed_path_names_match_direct_probes_on_a_temp_fixture() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("flamewm-tryexec-{}-{unique}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let first = root.join("first");
        let second = root.join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(first.join("tool"), b"x").unwrap();
        make_executable(&first.join("tool"));
        fs::write(first.join("other.svg"), b"x").unwrap();
        // A non-executable earlier PATH hit must not shadow the executable in `second`.
        fs::write(first.join("shadow"), b"x").unwrap();
        fs::write(second.join("shadow"), b"x").unwrap();
        make_executable(&second.join("shadow"));
        fs::create_dir(first.join("subdir")).unwrap();
        fs::write(second.join("second-tool"), b"x").unwrap();
        make_executable(&second.join("second-tool"));
        std::os::unix::fs::symlink(first.join("tool"), second.join("linked-tool")).unwrap();
        std::os::unix::fs::symlink(&first, second.join("linked-dir")).unwrap();
        std::os::unix::fs::symlink(first.join("missing"), second.join("dangling")).unwrap();

        let dirs = [first, second];
        let paths = std::env::join_paths(dirs.iter().map(PathBuf::as_path)).unwrap();
        let expected = direct_names(&dirs);
        for name in [
            "tool",
            "other.svg",
            "second-tool",
            "linked-tool",
            "shadow",
            "subdir",
            "linked-dir",
            "dangling",
            "absent",
        ] {
            for _ in 0..2 {
                assert_eq!(
                    try_exec_in(&paths, name),
                    expected.contains(OsStr::new(name)),
                    "{name}"
                );
            }
        }
        assert!(try_exec_in(&paths, "shadow"), "later executable wins");
        assert!(
            !try_exec_in(&paths, "other.svg"),
            "non-executable is not TryExec-able"
        );
        let index = path_names(&paths);
        assert!(index.files.contains(OsStr::new("tool")));
        assert!(
            index.links.contains(OsStr::new("linked-tool")),
            "symlinks are indexed unstatted"
        );
        assert!(!index.files.contains(OsStr::new("linked-tool")));
        fs::remove_dir_all(&root).unwrap();
    }
