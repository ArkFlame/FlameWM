use super::*;

impl<E: EnginePorts> PlatformHost<E> {
    #[must_use]
    pub fn shortcut_snapshot(&self) -> ShortcutSnapshot {
        self.shortcuts.snapshot()
    }

    /// Shortcut revision only; use this where the bindings are not needed, so the map is not cloned.
    #[must_use]
    pub fn shortcut_revision(&self) -> u64 {
        self.shortcuts.revision()
    }

    pub fn set_shortcut(
        &mut self,
        action: &str,
        binding: &str,
        expected_revision: u64,
    ) -> FlameResult<()> {
        let checkpoint = self.shortcuts.checkpoint();
        self.shortcuts
            .set_binding(&mut self.engine, action, binding, expected_revision)?;
        // One lookup instead of cloning the whole binding map to read a single entry.
        let persisted = self
            .shortcuts
            .binding(action)
            .and_then(|entry| entry.0.clone())
            .unwrap_or_default();
        self.persist_shortcut(checkpoint, action, Some(&persisted))
    }

    pub fn clear_shortcut(&mut self, action: &str, expected_revision: u64) -> FlameResult<()> {
        let checkpoint = self.shortcuts.checkpoint();
        self.shortcuts
            .clear_binding(&mut self.engine, action, expected_revision)?;
        self.persist_shortcut(checkpoint, action, Some(""))
    }

    pub fn reset_shortcut(&mut self, action: &str, expected_revision: u64) -> FlameResult<()> {
        let checkpoint = self.shortcuts.checkpoint();
        self.shortcuts
            .reset_binding(&mut self.engine, action, expected_revision)?;
        self.persist_shortcut(checkpoint, action, None)
    }

    /// Persists the requested entry and any displaced owners together after grabs commit.
    /// If persistence fails, restore the checkpoint registry and grabs.
    fn persist_shortcut(
        &mut self,
        checkpoint: (ShortcutRegistry, u64),
        action: &str,
        binding: Option<&str>,
    ) -> FlameResult<()> {
        let mut changes = Vec::new();
        for (other, previous) in checkpoint.0.bindings() {
            if other != action
                && previous.is_assigned()
                && self
                    .shortcuts
                    .binding(other)
                    .is_some_and(|now| !now.is_assigned())
            {
                // A transferred chord must remain unassigned for its old owner on restart,
                // including when that owner previously had an explicit override.
                changes.push((other.as_str(), Some("")));
            }
        }
        changes.push((action, binding));
        let Err(error) = self.settings.persist_hotkeys(&changes) else {
            return Ok(());
        };
        if let Err(restore_error) = self.shortcuts.restore(&mut self.engine, checkpoint) {
            flamewm_api::diag_eprintln!(
                "flamewm: hotkey rollback failed after persistence error: {restore_error}"
            );
        }
        Err(error)
    }

    /// Suspends every shortcut grab for a Settings capture lease. See `ShortcutService::begin_capture`.
    pub fn begin_hotkey_capture(
        &mut self,
        action: &str,
        expected_revision: u64,
    ) -> FlameResult<u64> {
        self.shortcuts
            .begin_capture(&mut self.engine, action, expected_revision)
    }

    pub fn end_hotkey_capture(&mut self, lease: u64) -> FlameResult<()> {
        self.shortcuts.end_capture(&mut self.engine, lease)
    }

    /// Grabs the effective shortcut set (persisted hotkeys over defaults) after `start()` loaded
    /// settings. A persisted set that fails validation logs once and grabs the defaults instead.
    pub fn commit_startup_shortcuts(&mut self) -> FlameResult<()> {
        let current = self.settings.current();
        let registry = match effective_registry(&current.hotkeys, current.assistant_enabled) {
            Ok(registry) => registry,
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm: persisted hotkeys rejected, grabbing defaults: {error}"
                );
                ShortcutRegistry::default()
            }
        };
        self.shortcuts.commit_startup(&mut self.engine, registry)
    }
}
