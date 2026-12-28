    use super::*;

    #[test]
    fn leading_utf8_bom_does_not_hide_the_entry_group() {
        let text = "\u{feff}[Desktop Entry]\nType=Application\nName=Bom App\nExec=bom\n";
        let sections = desktop_sections(text);
        assert_eq!(sections["Desktop Entry"]["Name"], "Bom App");
        let group = desktop_entry_group(text);
        assert_eq!(group.get("Name"), Some(&"Bom App"));
        assert_eq!(group.get("Exec"), Some(&"bom"));
    }

    #[test]
    fn string_escapes_are_decoded_before_exec_quoting() {
        assert_eq!(
            unescape_string_value(r"a\sb\nc\td\\e\qf\"),
            "a b\nc\td\\e\\qf\\"
        );
        let text =
            "[Desktop Entry]\nType=Application\nName=Esc\\sApp\nExec=sh\\s-c\\s\"echo\\\\\\\\x\"\n";
        let entry = DesktopEntry::from_text(Path::new("/x.desktop"), text)
            .unwrap()
            .unwrap();
        assert_eq!(entry.application.name, "Esc App");
        assert_eq!(entry.application.argv, vec!["sh", "-c", "echo\\x"]);
    }

    #[test]
    fn whitespace_only_name_after_unescape_is_skipped() {
        let text = "[Desktop Entry]\nType=Application\nName=\\s\nExec=true\n";
        let entry = DesktopEntry::from_text(Path::new("/x.desktop"), text).unwrap();
        assert!(entry.is_none());
    }

    #[test]
    fn list_values_honor_escaped_semicolons_and_decode_escapes() {
        let keywords = "a\\;b;c;".to_owned();
        assert_eq!(list_value(Some(&keywords)), vec!["a;b", "c"]);
        let escaped_backslash = "x\\\\;y".to_owned();
        assert_eq!(list_value(Some(&escaped_backslash)), vec!["x\\", "y"]);
        let mime = "text/plain;image/png;".to_owned();
        assert_eq!(list_value(Some(&mime)), vec!["text/plain", "image/png"]);
    }

    fn group_values(text: &str) -> BTreeMap<String, String> {
        desktop_entry_group(text)
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect()
    }

    #[test]
    fn catalog_name_uses_the_localized_key_for_the_locale_and_keeps_the_english_base() {
        let values = group_values(
            "[Desktop Entry]\nType=Application\nName=Text Editor\nName[de]=Einstellungen\nExec=edit\n",
        );
        let locales = vec!["de_DE.UTF-8".to_owned()];
        let entry = build_desktop_entry(
            Path::new("/x.desktop"),
            DesktopAppId::new("x.desktop"),
            values,
            false,
            &locales,
        )
        .unwrap()
        .unwrap();
        assert_eq!(entry.name(), "Einstellungen");
        assert_eq!(entry.base_name.as_deref(), Some("Text Editor"));
    }

    #[test]
    fn catalog_name_falls_back_to_the_unqualified_key_without_a_translation() {
        let values =
            group_values("[Desktop Entry]\nType=Application\nName=Text Editor\nExec=edit\n");
        let locales = vec!["de_DE.UTF-8".to_owned()];
        let entry = build_desktop_entry(
            Path::new("/x.desktop"),
            DesktopAppId::new("x.desktop"),
            values,
            false,
            &locales,
        )
        .unwrap()
        .unwrap();
        assert_eq!(entry.name(), "Text Editor");
        assert_eq!(entry.base_name, None);
    }
