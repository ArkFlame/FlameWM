#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionAction {
    Lock,
    /// Runs the lock screen in non-grabbing preview mode; exits on any input.
    LockPreview,
    Logout,
    Suspend,
    Hibernate,
    Reboot,
    Shutdown,
    /// Runs the screensaver in non-grabbing preview mode; exits on any input.
    ScreensaverPreview,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionCapabilities {
    pub lock: bool,
    pub logout: bool,
    pub suspend: bool,
    pub hibernate: bool,
    pub reboot: bool,
    pub shutdown: bool,
}

/// Whether a `/sys/power/state` listing advertises hibernation (`disk`).
#[must_use]
pub fn hibernate_state_supported(power_state: &str) -> bool {
    power_state.split_whitespace().any(|state| state == "disk")
}

#[cfg(test)]
mod tests {
    use super::hibernate_state_supported;

    #[test]
    fn hibernate_needs_disk_sleep_in_the_power_state_listing() {
        assert!(hibernate_state_supported("freeze mem disk"));
        assert!(hibernate_state_supported("disk"));
        assert!(!hibernate_state_supported("freeze mem"));
        assert!(!hibernate_state_supported(""));
    }
}
