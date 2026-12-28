use super::row_node_ids;

#[test]
fn row_ids_match_the_formatted_row_names() {
    let ids = row_node_ids();
    assert_eq!(ids[0].row, "switcher-row-1");
    assert_eq!(ids[0].state, "switcher-row-1-state");
    assert_eq!(ids[7].icon, "switcher-row-8-icon");
    assert_eq!(ids[7].thumb, "switcher-row-8-thumb");
}
