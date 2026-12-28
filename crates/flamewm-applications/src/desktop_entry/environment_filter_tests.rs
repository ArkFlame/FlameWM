    use super::*;

    fn visibility(entries: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn only_show_in_lists_filter_by_the_current_desktop_name() {
        let values = visibility(&[("OnlyShowIn", "KDE;GNOME;")]);
        assert!(desktop_environment_matches_current(Some("KDE"), &values));
        assert!(desktop_environment_matches_current(
            Some("ubuntu:GNOME"),
            &values
        ));
        assert!(!desktop_environment_matches_current(Some("XFCE"), &values));
        // An unidentified desktop cannot judge `OnlyShowIn`, so it never hides a launcher.
        assert!(desktop_environment_matches_current(None, &values));
        assert!(desktop_environment_matches_current(Some(""), &values));
    }

    #[test]
    fn not_show_in_lists_filter_by_the_current_desktop_name() {
        let values = visibility(&[("NotShowIn", "KDE;")]);
        assert!(!desktop_environment_matches_current(Some("KDE"), &values));
        assert!(desktop_environment_matches_current(Some("GNOME"), &values));
        assert!(desktop_environment_matches_current(None, &values));
    }

    #[test]
    fn entries_without_desktop_lists_are_never_hidden() {
        let values = visibility(&[("NoDisplay", "true"), ("TryExec", "missing")]);
        assert!(desktop_environment_matches_current(None, &values));
        assert!(desktop_environment_matches_current(Some("KDE"), &values));
    }
