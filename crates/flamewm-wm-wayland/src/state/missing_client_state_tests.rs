use super::missing_client_compositor_state;

#[test]
fn missing_client_data_falls_back_to_one_shared_default() {
    let first = std::ptr::from_ref(missing_client_compositor_state());
    let second = std::ptr::from_ref(missing_client_compositor_state());
    assert_eq!(first, second);
}
