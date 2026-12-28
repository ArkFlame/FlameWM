use super::*;

#[test]
fn copy_fallback_line_names_both_flags() {
    let line = copy_fallback_line(0x100, 0x200, false, true);
    assert_eq!(
        line,
        "gpu route cpu_upload render=0x100 dest=0x200 render_exports_dmabuf=false dest_imports_dmabuf=true"
    );
}

#[test]
fn dmabuf_downgrade_line_names_connector_and_reason() {
    let line = dmabuf_downgrade_line(0x100, 0x200, 7);
    assert!(line.contains("connector=0x7"));
    assert!(line.contains("reason=dmabuf copy failed"));
}
