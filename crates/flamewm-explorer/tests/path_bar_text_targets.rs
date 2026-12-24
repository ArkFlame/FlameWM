//! Path bar and search field text targets hold one zero-width text node (regression: clicking the
//! empty path bar panicked with "node 'address-pre' has no text child" and closed the explorer).
//! Static markup check; build.rs enforces the same contract on the compiled document.

use std::{fs, path::Path};

#[test]
fn path_bar_and_search_text_targets_have_a_text_child() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/explorer/explorer.html");
    let html =
        fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    for id in [
        "address-pre",
        "address-sel",
        "address-post",
        "search-pre",
        "search-sel",
        "search-post",
    ] {
        let start = html
            .find(&format!(r#"id="{id}""#))
            .unwrap_or_else(|| panic!("text target {id} missing"));
        let span = &html[start..];
        let body_start = span.find('>').expect("span open tag") + 1;
        let body_end = span.find("</span>").expect("span close tag");
        assert_eq!(
            &span[body_start..body_end],
            "&#8203;",
            "{id} must hold exactly one zero-width text node"
        );
    }
}
