//! `com.canonical.dbusmenu` layout reduction. Pure: callers convert bus values into [`MenuNode`].

use std::collections::BTreeMap;

pub const MAX_MENU_DEPTH: usize = 8;
pub const MAX_MENU_ENTRIES: usize = 256;
/// Byte cap on one menu label, so repeated layout revisions stay cheap to clone.
const MAX_LABEL_BYTES: usize = 1024;

/// The longest prefix of `text` that is at most `max_bytes` and ends on a character boundary.
pub(crate) fn truncate_on_boundary(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuValue {
    Str(String),
    Bool(bool),
    Int(i32),
}

/// One `(ia{sv}av)` layout node from `GetLayout`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MenuNode {
    pub id: i32,
    pub props: BTreeMap<String, MenuValue>,
    pub children: Vec<MenuNode>,
}

/// The checked state of a dbusmenu toggle item (`toggle-type` checkmark or radio).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuToggle {
    Check(bool),
    Radio(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    Separator,
    Item {
        id: i32,
        label: String,
        enabled: bool,
        /// `Some` for checkmark and radio items, `None` for plain items.
        toggle: Option<MenuToggle>,
        submenu: Vec<MenuEntry>,
    },
}

/// Reduces the children of the layout root into renderable entries. Hidden items are skipped,
/// and depth and total entry count are bounded so a hostile menu cannot grow without limit.
#[must_use]
pub fn parse_layout(root: &MenuNode) -> Vec<MenuEntry> {
    let mut budget = MAX_MENU_ENTRIES;
    parse_children(&root.children, 0, &mut budget)
}

fn parse_children(nodes: &[MenuNode], depth: usize, budget: &mut usize) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    for node in nodes {
        if *budget == 0 {
            break;
        }
        if !flag(node, "visible", true) {
            continue;
        }
        *budget -= 1;
        if str_prop(node, "type") == Some("separator") {
            entries.push(MenuEntry::Separator);
            continue;
        }
        let checked = int_prop(node, "toggle-state") == Some(1);
        let toggle = match str_prop(node, "toggle-type") {
            Some("checkmark") => Some(MenuToggle::Check(checked)),
            Some("radio") => Some(MenuToggle::Radio(checked)),
            _ => None,
        };
        let submenu = if depth + 1 < MAX_MENU_DEPTH {
            parse_children(&node.children, depth + 1, budget)
        } else {
            Vec::new()
        };
        entries.push(MenuEntry::Item {
            id: node.id,
            label: clean_label(str_prop(node, "label").unwrap_or_default()),
            enabled: flag(node, "enabled", true),
            toggle,
            submenu,
        });
    }
    entries
}

fn flag(node: &MenuNode, key: &str, default: bool) -> bool {
    match node.props.get(key) {
        Some(MenuValue::Bool(value)) => *value,
        _ => default,
    }
}

fn str_prop<'a>(node: &'a MenuNode, key: &str) -> Option<&'a str> {
    match node.props.get(key) {
        Some(MenuValue::Str(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn int_prop(node: &MenuNode, key: &str) -> Option<i32> {
    match node.props.get(key) {
        Some(MenuValue::Int(value)) => Some(*value),
        _ => None,
    }
}

/// What a popup row does. Only `Action` and `Toggle` rows send a dbusmenu `clicked` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayRowKind {
    /// A plain item.
    Action,
    /// A checkmark or radio item with its checked state.
    Toggle(MenuToggle),
    /// A divider between groups of rows. Never clickable.
    Separator,
    /// A submenu parent. A click opens its children in the popup, with a `Back` row on top.
    Submenu(Vec<TrayMenuRow>),
    /// Leads an opened submenu and returns to the level above it.
    Back,
}

/// One row of the tray popup: a visible item of a dbusmenu layout, at one level of its menu tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuRow {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub kind: TrayRowKind,
}

impl TrayMenuRow {
    /// The row that returns from an opened submenu to the level above.
    #[must_use]
    pub fn back() -> Self {
        Self {
            id: 0,
            label: "Back".to_owned(),
            enabled: true,
            kind: TrayRowKind::Back,
        }
    }
}

/// Rows of one menu level in order, with submenus kept as children. Leading, trailing and repeated
/// dividers are dropped, so the popup never starts or ends with a line or shows two in a row.
#[must_use]
pub fn menu_rows(entries: &[MenuEntry]) -> Vec<TrayMenuRow> {
    let mut rows: Vec<TrayMenuRow> = Vec::with_capacity(entries.len());
    for entry in entries {
        match entry {
            MenuEntry::Separator => {
                if rows
                    .last()
                    .is_some_and(|row| row.kind != TrayRowKind::Separator)
                {
                    rows.push(TrayMenuRow {
                        id: 0,
                        label: String::new(),
                        enabled: false,
                        kind: TrayRowKind::Separator,
                    });
                }
            }
            MenuEntry::Item {
                id,
                label,
                enabled,
                toggle,
                submenu,
            } => {
                let kind = if !submenu.is_empty() {
                    TrayRowKind::Submenu(menu_rows(submenu))
                } else if let Some(toggle) = toggle {
                    TrayRowKind::Toggle(*toggle)
                } else {
                    TrayRowKind::Action
                };
                rows.push(TrayMenuRow {
                    id: *id,
                    label: label.clone(),
                    enabled: *enabled,
                    kind,
                });
            }
        }
    }
    if rows
        .last()
        .is_some_and(|row| row.kind == TrayRowKind::Separator)
    {
        rows.pop();
    }
    rows
}

/// dbusmenu mnemonics: a single `_` marks the next character and is dropped; `__` is a literal `_`.
#[must_use]
pub fn clean_label(raw: &str) -> String {
    let raw = truncate_on_boundary(raw, MAX_LABEL_BYTES);
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '_' {
            out.push(ch);
        } else if chars.peek() == Some(&'_') {
            chars.next();
            out.push('_');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: i32, props: &[(&str, MenuValue)], children: Vec<MenuNode>) -> MenuNode {
        MenuNode {
            id,
            props: props
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.clone()))
                .collect(),
            children,
        }
    }

    fn label(text: &str) -> MenuValue {
        MenuValue::Str(text.to_owned())
    }

    #[test]
    fn mnemonics_are_stripped_and_double_underscore_kept() {
        assert_eq!(clean_label("_File"), "File");
        assert_eq!(clean_label("Save __As"), "Save _As");
        assert_eq!(clean_label("trailing_"), "trailing");
        assert_eq!(clean_label(""), "");
    }

    #[test]
    fn hidden_items_are_skipped_and_separators_kept() {
        let root = node(
            0,
            &[],
            vec![
                node(1, &[("label", label("_Open"))], vec![]),
                node(
                    2,
                    &[
                        ("visible", MenuValue::Bool(false)),
                        ("label", label("Hidden")),
                    ],
                    vec![],
                ),
                node(3, &[("type", label("separator"))], vec![]),
                node(
                    4,
                    &[
                        ("label", label("Quit")),
                        ("enabled", MenuValue::Bool(false)),
                    ],
                    vec![],
                ),
            ],
        );
        assert_eq!(
            parse_layout(&root),
            vec![
                MenuEntry::Item {
                    id: 1,
                    label: "Open".into(),
                    enabled: true,
                    toggle: None,
                    submenu: vec![]
                },
                MenuEntry::Separator,
                MenuEntry::Item {
                    id: 4,
                    label: "Quit".into(),
                    enabled: false,
                    toggle: None,
                    submenu: vec![]
                },
            ]
        );
    }

    #[test]
    fn toggles_and_submenus_are_nested() {
        let root = node(
            0,
            &[],
            vec![node(
                10,
                &[
                    ("label", label("View")),
                    ("children-display", label("submenu")),
                ],
                vec![node(
                    11,
                    &[
                        ("label", label("Wrap")),
                        ("toggle-type", label("checkmark")),
                        ("toggle-state", MenuValue::Int(1)),
                    ],
                    vec![],
                )],
            )],
        );
        assert_eq!(
            parse_layout(&root),
            vec![MenuEntry::Item {
                id: 10,
                label: "View".into(),
                enabled: true,
                toggle: None,
                submenu: vec![MenuEntry::Item {
                    id: 11,
                    label: "Wrap".into(),
                    enabled: true,
                    toggle: Some(MenuToggle::Check(true)),
                    submenu: vec![],
                }],
            }]
        );
    }

    #[test]
    fn menu_rows_keep_visible_items_in_order_and_trim_dividers() {
        let root = node(
            0,
            &[],
            vec![
                node(9, &[("type", label("separator"))], vec![]),
                node(1, &[("label", label("_Open"))], vec![]),
                node(2, &[("type", label("separator"))], vec![]),
                node(3, &[("type", label("separator"))], vec![]),
                node(
                    4,
                    &[
                        ("label", label("Quit")),
                        ("enabled", MenuValue::Bool(false)),
                    ],
                    vec![],
                ),
                node(5, &[("type", label("separator"))], vec![]),
            ],
        );
        let rows = menu_rows(&parse_layout(&root));
        let shape: Vec<(i32, TrayRowKind)> =
            rows.iter().map(|row| (row.id, row.kind.clone())).collect();
        assert_eq!(
            shape,
            vec![
                (1, TrayRowKind::Action),
                (0, TrayRowKind::Separator),
                (4, TrayRowKind::Action),
            ]
        );
        assert_eq!(rows[0].label, "Open");
        assert!(rows[0].enabled);
        assert!(!rows[2].enabled, "disabled item keeps its row");
    }

    #[test]
    fn toggles_radio_and_submenus_become_row_kinds() {
        let root = node(
            0,
            &[],
            vec![
                node(
                    10,
                    &[
                        ("label", label("Mode")),
                        ("toggle-type", label("radio")),
                        ("toggle-state", MenuValue::Int(1)),
                    ],
                    vec![],
                ),
                node(
                    11,
                    &[("label", label("More"))],
                    vec![node(12, &[("label", label("Inner"))], vec![])],
                ),
            ],
        );
        let rows = menu_rows(&parse_layout(&root));
        assert_eq!(rows[0].kind, TrayRowKind::Toggle(MenuToggle::Radio(true)));
        assert_eq!(
            rows[1].kind,
            TrayRowKind::Submenu(vec![TrayMenuRow {
                id: 12,
                label: "Inner".into(),
                enabled: true,
                kind: TrayRowKind::Action,
            }])
        );
        assert_eq!(TrayMenuRow::back().kind, TrayRowKind::Back);
    }

    #[test]
    fn depth_and_entry_budget_are_bounded() {
        let mut deep = node(100, &[("label", label("leaf"))], vec![]);
        for id in (0..20).rev() {
            deep = node(id, &[("label", label("n"))], vec![deep]);
        }
        let root = node(0, &[], vec![deep]);
        let mut depth = 0;
        let mut cursor = parse_layout(&root);
        while let Some(MenuEntry::Item { submenu, .. }) = cursor.first().cloned() {
            depth += 1;
            cursor = submenu;
        }
        assert_eq!(depth, MAX_MENU_DEPTH);

        let wide = node(
            0,
            &[],
            (0..MAX_MENU_ENTRIES as i32 + 50)
                .map(|id| node(id, &[("label", label("x"))], vec![]))
                .collect(),
        );
        assert_eq!(parse_layout(&wide).len(), MAX_MENU_ENTRIES);
    }
}
