use super::toggled_favorites;

#[test]
fn toggle_appends_then_removes_and_keeps_order() {
    let ids = toggled_favorites(&["a.desktop".to_owned()], "b.desktop");
    assert_eq!(ids, ["a.desktop", "b.desktop"]);
    let ids = toggled_favorites(&ids, "a.desktop");
    assert_eq!(ids, ["b.desktop"]);
    assert_eq!(toggled_favorites(&[], "x.desktop"), ["x.desktop"]);
    assert_eq!(
        toggled_favorites(&["x.desktop".to_owned()], "x.desktop"),
        Vec::<String>::new()
    );
}
