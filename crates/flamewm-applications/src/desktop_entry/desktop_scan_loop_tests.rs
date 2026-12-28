    use super::*;
    use std::os::unix::fs::symlink;

    fn temp_root(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "flamewm-scan-{name}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn symlink_loop_back_to_an_ancestor_terminates_and_is_skipped() {
        let root = temp_root("loop");
        fs::write(root.join("real.desktop"), "[Desktop Entry]\n").unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        symlink(&root, root.join("sub").join("up")).unwrap();
        symlink(&root, root.join("self")).unwrap();
        let mut files = Vec::new();
        collect_desktop_files(&root, &mut files).unwrap();
        assert_eq!(files, vec![root.join("real.desktop")]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn symlinked_directory_outside_the_root_is_not_followed() {
        let root = temp_root("outside");
        let other = temp_root("outside-target");
        fs::write(other.join("foreign.desktop"), "[Desktop Entry]\n").unwrap();
        symlink(&other, root.join("linked")).unwrap();
        let mut files = Vec::new();
        collect_desktop_files(&root, &mut files).unwrap();
        assert_eq!(files, Vec::<PathBuf>::new());
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&other).unwrap();
    }

    #[test]
    fn scan_depth_is_capped_below_the_root() {
        let root = temp_root("depth");
        let mut dir = root.clone();
        for level in 0..(MAX_DESKTOP_SCAN_DEPTH + 4) {
            dir = dir.join(format!("d{level}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("l{level}.desktop")), "[Desktop Entry]\n").unwrap();
        }
        let mut files = Vec::new();
        collect_desktop_files(&root, &mut files).unwrap();
        assert_ne!(files, Vec::<PathBuf>::new());
        assert!(files.len() <= MAX_DESKTOP_SCAN_DEPTH + 1);
        fs::remove_dir_all(&root).unwrap();
    }
