    use super::*;

    const SAMPLE: &str = "[Desktop Entry]\r\nType=Application\r\nName=Demo App\r\nComment=Does things\r\nExec=demo --flag %U\r\nTryExec=/no/such/binary\r\nIcon=demo-icon\r\nTerminal=true\r\nNoDisplay=true\r\nCategories=Utility;Network;\r\nPath=/srv/demo\r\nMimeType=text/plain;image/png;\r\nActions=New;Quit;Missing;\r\n\r\n[Desktop Action New]\r\nName=New Window\r\nExec=demo --new\r\n\r\n[Desktop Action Quit]\r\nName=Quit Demo\r\nExec=demo --quit\r\n";

    #[test]
    fn details_decode_string_escapes_in_name_comment_and_exec() {
        let d = parse_desktop_details(
            "[Desktop Entry]\nName=A\\sB\nComment=x\\ny\nExec=sh\\s-c\\s\"echo\\\\\\\\\"\n",
        );
        assert_eq!(d.name, "A B");
        assert_eq!(d.comment, "x\ny");
        assert_eq!(d.exec, "sh -c \"echo\\\\\"");
    }

    #[test]
    fn details_expose_all_fields_even_when_launcher_filters_hide_the_entry() {
        let d = parse_desktop_details(SAMPLE);
        assert_eq!(d.name, "Demo App");
        assert_eq!(d.comment, "Does things");
        assert_eq!(d.exec, "demo --flag %U");
        assert_eq!(d.try_exec, "/no/such/binary");
        assert_eq!(d.icon, "demo-icon");
        assert!(d.terminal);
        assert!(d.no_display);
        assert!(!d.hidden);
        assert_eq!(d.categories, vec!["Utility", "Network"]);
        assert_eq!(d.working_dir, "/srv/demo");
        assert_eq!(d.mime_types, vec!["text/plain", "image/png"]);
    }

    #[test]
    fn actions_resolve_names_and_fall_back_to_id_when_section_missing() {
        let d = parse_desktop_details(SAMPLE);
        assert_eq!(d.actions.len(), 3);
        assert_eq!(
            d.actions[0],
            DesktopActionDetails {
                id: "New".into(),
                name: "New Window".into(),
                exec: "demo --new".into()
            }
        );
        assert_eq!(d.actions[1].name, "Quit Demo");
        assert_eq!(
            d.actions[2],
            DesktopActionDetails {
                id: "Missing".into(),
                name: "Missing".into(),
                exec: String::new()
            }
        );
    }

    #[test]
    fn action_exec_icon_and_try_exec_decode_string_escapes() {
        let text = "[Desktop Entry]\nName=E\nIcon=a\\sb\nTryExec=/x\\\\y\nActions=Run\n\n[Desktop Action Run]\nName=Run\nExec=demo\\\\x\n";
        let d = parse_desktop_details(text);
        assert_eq!(d.icon, "a b");
        assert_eq!(d.try_exec, "/x\\y");
        assert_eq!(d.actions[0].exec, "demo\\x");
    }

    #[test]
    fn keys_outside_desktop_entry_are_ignored_and_missing_fields_default() {
        let d = parse_desktop_details("[Other]\nName=Wrong\n[Desktop Entry]\nHidden=true\n");
        assert_eq!(d.name, "");
        assert!(d.hidden);
        assert!(!d.terminal);
        assert_eq!(d.actions, Vec::new());
        assert_eq!(
            parse_desktop_details("Name=Before header\n"),
            DesktopFileDetails::default()
        );
    }

    #[test]
    fn desktop_file_details_reads_from_disk() {
        let file =
            std::env::temp_dir().join(format!("flame-details-{}.desktop", std::process::id()));
        fs::write(&file, SAMPLE).unwrap();
        let d = desktop_file_details(&file).unwrap();
        fs::remove_file(&file).unwrap();
        assert_eq!(d.name, "Demo App");
        assert!(desktop_file_details(&file).is_err());
    }
