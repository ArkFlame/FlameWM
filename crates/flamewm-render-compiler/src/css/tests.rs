use super::*;
use crate::html::parse_html;

#[test]
fn descendant_and_child_selectors_match() {
    let html =
        parse_html("<body><div class='panel'><button id='start'>Start</button></div></body>")
            .unwrap();
    let rules = parse_stylesheet(".panel > #start:hover { background: #f00; }").unwrap();
    let button = html
        .nodes
        .iter()
        .position(|node| node.attrs.get("id").map(String::as_str) == Some("start"))
        .unwrap();
    assert!(rules[0].selector.matches(&html, button));
}

#[test]
fn child_then_descendant_backtracks_to_a_farther_ancestor() {
    let html = parse_html(
        "<body><div class='a'><div class='b'><div class='b'><button id='x'>X</button></div></div></div></body>",
    )
    .unwrap();
    let rules = parse_stylesheet(".a > .b button { width: 1px; }").unwrap();
    let button = html
        .nodes
        .iter()
        .position(|node| node.attrs.get("id").map(String::as_str) == Some("x"))
        .unwrap();
    assert!(rules[0].selector.matches(&html, button));
}

#[test]
fn where_directly_after_a_child_combinator_loads() {
    assert_eq!(selector_count(".a>:where(.b) { width: 1px; }"), 1);
}

fn selector_count(css: &str) -> usize {
    parse_stylesheet(css).unwrap().len()
}

#[test]
fn nested_rules_flatten_with_descendant_and_ampersand_parents() {
    let html = parse_html(
        "<body><div class='panel'><button id='go' class='primary'>Go</button></div></body>",
    )
    .unwrap();
    let rules = parse_stylesheet(
            ".panel { width: 1px; button { height: 2px; } &.wide { height: 3px; } & > .x { color: red; } }",
        )
        .unwrap();
    // .panel, .panel button, .panel.wide, .panel > .x
    assert_eq!(rules.len(), 4);
    assert_eq!(rules[0].declarations.len(), 1);
    let button = html
        .nodes
        .iter()
        .position(|node| node.attrs.get("id").map(String::as_str) == Some("go"))
        .unwrap();
    assert!(rules[1].selector.matches(&html, button));
    assert_eq!(rules[1].declarations[0].name, "height");
    assert!(!rules[2].selector.matches(&html, button));
}

#[test]
fn nested_hover_state_stays_on_the_rightmost_compound() {
    // `.row` (empty), `.row button`, `.row button:hover`
    let rules = parse_stylesheet(".row { button { &:hover { color: red; } } }").unwrap();
    assert_eq!(rules.len(), 3);
    assert_eq!(rules[2].selector.state, PseudoState::Hover);
    assert!(parse_stylesheet(".row { &:hover button { color: red; } }").is_err());
}

#[test]
fn nesting_error_cases_are_rejected() {
    assert!(
        parse_stylesheet("& { color: red; }").is_err(),
        "& needs a parent"
    );
    assert!(
        parse_stylesheet("color: red;").is_err(),
        "top-level declaration"
    );
    assert!(parse_stylesheet(".a { @media x { color: red; } }").is_err());
    assert!(
        parse_stylesheet(".a { .b { color: red; }").is_err(),
        "unclosed block"
    );
    assert!(
        parse_stylesheet(".a, { color: red; }").is_err(),
        "empty selector"
    );
}

#[test]
fn is_and_where_expand_into_alternatives() {
    assert_eq!(selector_count(".a :is(.b, .c) { width: 1px; }"), 2);
    assert_eq!(selector_count(":is(.a, .b):is(.c, .d) { width: 1px; }"), 4);
    assert_eq!(selector_count(":where(.a, .b) button { width: 1px; }"), 2);
    assert_eq!(
        selector_count("button:is(:hover, :focus) { width: 1px; }"),
        2
    );
}

#[test]
fn is_takes_argument_specificity_and_where_contributes_none() {
    let is_rules = parse_stylesheet(":is(#a, .b) { width: 1px; }").unwrap();
    assert_eq!(is_rules[0].selector.specificity, (1, 0, 0));
    assert_eq!(is_rules[1].selector.specificity, (0, 1, 0));
    let where_rules = parse_stylesheet("div:where(#a, .b) { width: 1px; }").unwrap();
    assert_eq!(where_rules[0].selector.specificity, (0, 0, 1));
    assert_eq!(where_rules[1].selector.specificity, (0, 0, 1));
    let bare = parse_stylesheet(":where(.a) { width: 1px; }").unwrap();
    assert_eq!(bare[0].selector.specificity, (0, 0, 0));
}

#[test]
fn is_where_match_like_their_expanded_selectors() {
    let html =
        parse_html("<body><div class='panel'><button id='start'>Start</button></div></body>")
            .unwrap();
    let button = html
        .nodes
        .iter()
        .position(|node| node.attrs.get("id").map(String::as_str) == Some("start"))
        .unwrap();
    let rules =
        parse_stylesheet(":where(.panel, .other) > :is(button, span) { width: 1px; }").unwrap();
    assert!(rules
        .iter()
        .any(|rule| rule.selector.matches(&html, button)));
}

#[test]
fn is_where_error_cases_are_rejected() {
    for bad in [
        ":is() { width: 1px; }",
        ":is(.a, ) { width: 1px; }",
        ":where(.a { width: 1px; }",
        ":is(.a { width: 1px; }",
        ".a:is(.b) .c { width: 1px; } :is(:hover .x) { width: 1px; }",
    ] {
        assert!(parse_stylesheet(bad).is_err(), "{bad} must be rejected");
    }
    let many: Vec<String> = (0..9).map(|i| format!(".c{i}")).collect();
    let long = format!(
        ":is({}) :is({}) {{ width: 1px; }}",
        many.join(","),
        many.join(",")
    );
    assert!(
        parse_stylesheet(&long).is_err(),
        "81 alternatives exceed the bound"
    );
}

#[test]
fn hostile_selector_growth_is_bounded() {
    // Specificity counts saturate instead of overflowing u16.
    let chain = ".a".repeat(70_000);
    let rules = parse_stylesheet(&format!("{chain} {{ width: 1px; }}")).unwrap();
    assert_eq!(rules[0].selector.specificity.1, u16::MAX);

    // Deeply chained `:is()` is rejected before the expansion recursion grows unbounded.
    let deep = format!("{}.a{}", ":is(".repeat(40), ")".repeat(40));
    assert!(parse_stylesheet(&format!("{deep} {{ width: 1px; }}")).is_err());

    // Each nested list multiplies its parents: 8^5 resolved selectors exceed the cap.
    let list = (0..8)
        .map(|i| format!(".a{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut css = String::from("width: 1px;");
    for _ in 0..6 {
        css = format!("{list} {{ {css} }}");
    }
    assert!(parse_stylesheet(&css).is_err());
}

#[test]
fn stacked_pseudo_states_in_one_compound_are_rejected() {
    for bad in [
        "button:hover:active { width: 1px; }",
        "button:focus:hover { width: 1px; }",
        ":root:hover { width: 1px; }",
    ] {
        assert!(parse_stylesheet(bad).is_err(), "{bad} must be rejected");
    }
    // A repeated state (including the focus-visible alias) is still one state.
    let rules = parse_stylesheet("button:focus:focus-visible { width: 1px; }").unwrap();
    assert_eq!(rules[0].selector.state, PseudoState::Focus);
    let rules = parse_stylesheet("button:hover:hover { width: 1px; }").unwrap();
    assert_eq!(rules[0].selector.state, PseudoState::Hover);
}
