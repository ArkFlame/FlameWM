//! Desktop notice for a failed removable-disk auto-mount. The remount worker already logs each
//! failure to stderr; this adds one freedesktop `Notify` so the failure shows up without a terminal.
//! The send itself lives in `desktop_notice`.

use crate::desktop_notice;

/// Announces that `block` (for example `sdb1`) could not be auto-mounted, with the udisks2 error as
/// the body. Returns at once: the notice is sent on a detached thread.
pub fn mount_failed(block: &str, error: &str) {
    desktop_notice::send_detached("removable-mounts", &failure_summary(block), error);
}

fn failure_summary(block: &str) -> String {
    format!("Could not mount /dev/{block}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_names_the_device_node() {
        assert_eq!(failure_summary("sdb1"), "Could not mount /dev/sdb1");
    }
}
