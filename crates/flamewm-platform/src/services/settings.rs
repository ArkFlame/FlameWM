use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use flamewm_api::panels::PanelEdge;
use flamewm_api::ports::ShortcutPort;
use flamewm_api::safe_config::{ReadFailure, read_text};
use flamewm_api::settings::{SettingValue, SettingsSnapshot, SettingsTransaction};
use flamewm_api::shortcuts::KeyBinding;
use flamewm_api::{ErrorCode, FlameError, FlameResult};

use crate::services::settings_persist::SettingsWriter;
use crate::services::shortcuts::effective_registry;
use crate::settings::{
    ConfigStore, ProductSettings, STABLE_SETTINGS, default_settings, stable_setting,
};

/// Longest output id or action id taken from a dynamic `scale.<id>` / `hotkey.<id>` key.
const MAX_DYNAMIC_KEY_BYTES: usize = 128;
/// Most per-output scale entries kept (a real desk has a handful of monitors).
const MAX_PER_OUTPUT_SCALES: usize = 64;
/// Most hotkey overrides kept (the registry has well under 100 actions).
const MAX_HOTKEY_ENTRIES: usize = 128;
/// Longest binding text, matching `validate_binding`'s 64-byte limit.
const MAX_HOTKEY_BINDING_BYTES: usize = 64;

/// Derived keys: published by the owner of a runtime value (the desktop wallpaper), held in memory
/// only, never persisted, and never part of the revision. A transaction may only carry derived keys.
pub const DERIVED_SETTING_KEYS: [&str; 1] = ["wallpaperMeanRgb"];

fn is_derived_key(key: &str) -> bool {
    DERIVED_SETTING_KEYS.contains(&key)
}

#[derive(Debug)]
pub struct SettingsService {
    store: ConfigStore,
    path: PathBuf,
    writer: SettingsWriter,
    derived: BTreeMap<String, SettingValue>,
    /// Advances on every change to what `snapshot()` merges: the committed store, the scale and panel
    /// edge adoptions, and the derived values. A reader that saw the same value may skip a rebuild.
    change_generation: u64,
    /// The merged snapshot for the current generation. Rebuilt in `bump_generation`, the only place
    /// that follows a store or derived mutation, so `snapshot()` clones it instead of rebuilding.
    snapshot_cache: SettingsSnapshot,
    /// Startup could not read the file (I/O error), so the store holds defaults rather than the
    /// user's settings. Saves are refused until a read succeeds; see `ensure_writable`.
    unreadable_at_load: bool,
    /// Cleared by `disable_persistence` on the login screen: every save is refused before any write.
    persistence_enabled: bool,
}

fn merged_snapshot(
    settings: &ProductSettings,
    derived: &BTreeMap<String, SettingValue>,
) -> SettingsSnapshot {
    let mut snapshot = to_api_snapshot(settings);
    snapshot.values.extend(
        derived
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );
    snapshot
}

impl SettingsService {
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        let writer = SettingsWriter::spawn(path.clone());
        let store = ConfigStore::default();
        // Until the file is loaded the store holds defaults, so they are the base a save merges from.
        writer.adopt_base(store.current());
        let derived = BTreeMap::new();
        let snapshot_cache = merged_snapshot(store.current(), &derived);
        Self {
            store,
            path,
            writer,
            derived,
            change_generation: 0,
            snapshot_cache,
            unreadable_at_load: false,
            persistence_enabled: true,
        }
    }

    /// Refuses every save from now on. The login screen calls this so it never writes the signed-in
    /// user's settings file. A refused save returns an error and leaves the live values unchanged.
    pub fn disable_persistence(&mut self) {
        self.persistence_enabled = false;
    }

    /// Records that the startup read failed with an I/O error. Saves are refused from now on until
    /// the file reads again.
    pub fn mark_unreadable(&mut self) {
        self.unreadable_at_load = true;
    }

    /// Refuses a save while startup could not read the file, so defaults never replace the user's
    /// settings. Each save reads the file again first: a readable file becomes the live settings, and
    /// the save then builds on them. Called at the top of every mutator that persists, before any
    /// candidate is cloned from the store.
    fn ensure_writable(&mut self) -> FlameResult<()> {
        if !self.unreadable_at_load {
            return Ok(());
        }
        match read_text(&self.path) {
            Err(ReadFailure::Io) => Err(FlameError::new(
                ErrorCode::IoFailure,
                "settings file could not be read; saving is refused until it can be read",
            )),
            Ok(text) => {
                self.unreadable_at_load = false;
                // The clamped reader startup uses, so the live settings match what the file holds.
                // Unusable text is not adopted: the save path moves such bytes aside as before.
                if let Ok((parsed, _)) = self.store.parse_snapshot_clamped(&text) {
                    let _ = self.adopt_loaded(parsed);
                }
                Ok(())
            }
            // Missing or unusable bytes are not an I/O failure; the save path handles them.
            Err(_) => {
                self.unreadable_at_load = false;
                Ok(())
            }
        }
    }

    /// Stores derived values. A `None` value removes the key. An unchanged value returns the
    /// current snapshot without changing it, so repeated publishes are no-ops.
    fn apply_derived(
        &mut self,
        changes: &[flamewm_api::settings::SettingsChange],
    ) -> FlameResult<SettingsSnapshot> {
        for change in changes {
            if change.key == "wallpaperMeanRgb" {
                match change.value.as_ref() {
                    Some(SettingValue::Integer(rgb)) if (0..=0x00ff_ffff).contains(rgb) => {}
                    None => {}
                    _ => {
                        return Err(FlameError::new(
                            ErrorCode::InvalidArgument,
                            "wallpaperMeanRgb must be an rgb integer",
                        ));
                    }
                }
            }
        }
        let mut changed = false;
        for change in changes {
            match change.value.as_ref() {
                Some(value) => {
                    if self.derived.get(&change.key) != Some(value) {
                        self.derived.insert(change.key.clone(), value.clone());
                        changed = true;
                    }
                }
                None => {
                    changed |= self.derived.remove(&change.key).is_some();
                }
            }
        }
        if changed {
            self.bump_generation();
        }
        Ok(self.snapshot())
    }

    /// Writes any debounced live state to disk before returning.
    pub fn flush(&self) -> FlameResult<()> {
        self.writer.flush()
    }

    /// Generation of the data `snapshot()` merges; see the field. Moves only on a real change.
    #[must_use]
    pub fn change_generation(&self) -> u64 {
        self.change_generation
    }

    /// Every mutator calls this after it has updated `store` or `derived`, so the cache rebuilt here
    /// always matches what `snapshot()` would merge.
    fn bump_generation(&mut self) {
        self.change_generation = self.change_generation.wrapping_add(1);
        self.snapshot_cache = merged_snapshot(self.store.current(), &self.derived);
    }

    #[must_use]
    pub fn current(&self) -> &ProductSettings {
        self.store.current()
    }

    #[must_use]
    pub fn snapshot(&self) -> SettingsSnapshot {
        self.snapshot_cache.clone()
    }

    /// Borrowed form of [`Self::snapshot`] for readers that only look at a few keys.
    #[must_use]
    pub fn snapshot_ref(&self) -> &SettingsSnapshot {
        &self.snapshot_cache
    }

    pub fn load_text(&mut self, text: &str) -> FlameResult<()> {
        let parsed = self.store.parse_snapshot(text)?;
        self.adopt_loaded(parsed)
    }

    /// Makes `parsed`, read from the file, the live settings and the base the next save merges from.
    fn adopt_loaded(&mut self, mut parsed: ProductSettings) -> FlameResult<()> {
        if parsed.revision <= self.store.current().revision {
            parsed.revision = self.store.current().revision.saturating_add(1);
        }
        self.store.apply_snapshot(parsed)?;
        // The store now reflects the file: the next save merges only the keys changed after this.
        self.writer.adopt_base(self.store.current());
        self.bump_generation();
        Ok(())
    }

    /// Apply one complete settings transaction with native shortcut state and persistence behaving
    /// as one transaction. Native grabs are rolled back if persistence fails; no `SettingsChanged`
    /// state is published until both native state and durable state succeed.
    pub fn apply<P: ShortcutPort>(
        &mut self,
        shortcut_port: &mut P,
        transaction: &SettingsTransaction,
    ) -> FlameResult<SettingsSnapshot> {
        let derived_count = transaction
            .changes
            .iter()
            .filter(|change| is_derived_key(&change.key))
            .count();
        if derived_count > 0 {
            if derived_count != transaction.changes.len() || transaction.reset_section.is_some() {
                return Err(FlameError::new(
                    ErrorCode::InvalidArgument,
                    "derived settings must be applied in a transaction of their own",
                ));
            }
            return self.apply_derived(&transaction.changes);
        }
        self.ensure_writable()?;
        if transaction.expected_revision != self.store.current().revision {
            return Err(FlameError::new(
                ErrorCode::StaleRevision,
                "settings revision is stale",
            ));
        }
        if transaction.is_empty() {
            return Ok(self.snapshot());
        }

        let mut candidate = self.store.current().clone();
        if let Some(section) = transaction.reset_section.as_deref() {
            reset_section(&mut candidate, section)?;
        }
        for change in &transaction.changes {
            apply_change(&mut candidate, &change.key, change.value.as_ref())?;
        }
        candidate.validate()?;
        let resets = transaction_resets(transaction, self.store.current());
        // Writing values that are already held changes nothing: keep the revision, the generation
        // and the file, so no subscriber wakes for a same-value transaction. An explicit reset still
        // marks its key, so the next save writes it over another process's value.
        if candidate == *self.store.current() {
            self.writer.mark_dirty(resets);
            return Ok(self.snapshot());
        }
        candidate.revision = self.store.current().revision.saturating_add(1);

        let changes_shortcuts = transaction_changes_shortcuts(transaction);
        if changes_shortcuts {
            let desired_shortcuts = shortcut_bindings(&candidate)?;
            if let Err(error) = shortcut_port.prepare_shortcuts(&desired_shortcuts) {
                shortcut_port.rollback_shortcuts();
                return Err(error);
            }
        }
        // Shortcut changes must be durable before they are committed, so they persist synchronously.
        // Every other change is live now and debounced to disk; a background write failure is
        // reported by the next `flush`.
        let persisted = if changes_shortcuts {
            self.persist_now(&candidate, resets)
        } else {
            self.schedule_persist(&candidate, resets)
        };
        if let Err(error) = persisted {
            if changes_shortcuts {
                shortcut_port.rollback_shortcuts();
            }
            return Err(error);
        }
        // Queue the live bindings only after the write succeeds: a command queued before a failed
        // persistence would still be applied on the next bus drain while the stored defaults hold.
        if changes_shortcuts && let Err(error) = shortcut_port.commit_shortcuts() {
            shortcut_port.rollback_shortcuts();
            return Err(error);
        }
        self.store.apply_snapshot(candidate)?;
        self.bump_generation();
        Ok(self.snapshot())
    }

    /// Writes `candidate` before returning. `resets` are the keys the change reset explicitly. Must run
    /// before `candidate` is committed to the store: the keys whose stored value differs from the
    /// current store are read from it.
    fn persist_now(
        &self,
        candidate: &ProductSettings,
        resets: BTreeSet<String>,
    ) -> FlameResult<()> {
        self.check_path()?;
        self.writer
            .mark_dirty(dirty_keys(self.store.current(), candidate, resets));
        self.writer.write_now_snapshot(candidate.clone())
    }

    /// Queues `candidate` for a debounced write; the same ordering rule as `persist_now` applies.
    fn schedule_persist(
        &self,
        candidate: &ProductSettings,
        resets: BTreeSet<String>,
    ) -> FlameResult<()> {
        self.check_path()?;
        self.writer
            .mark_dirty(dirty_keys(self.store.current(), candidate, resets));
        self.writer.schedule_snapshot(candidate.clone());
        Ok(())
    }

    fn check_path(&self) -> FlameResult<()> {
        if !self.persistence_enabled {
            return Err(FlameError::unsupported(
                "settings are not saved on the login screen",
            ));
        }
        if self.path.as_os_str().is_empty() {
            return Err(FlameError::new(
                ErrorCode::InvalidArgument,
                "settings persistence path is empty",
            ));
        }
        Ok(())
    }

    /// Persists hotkey overrides in one write. An empty binding unassigns an action and
    /// `None` removes its override to restore the default. The caller owns the shortcut grabs.
    pub fn persist_hotkeys(&mut self, changes: &[(&str, Option<&str>)]) -> FlameResult<()> {
        self.ensure_writable()?;
        let mut candidate = self.store.current().clone();
        for &(action, binding) in changes {
            let value = binding.map(|text| SettingValue::Text(text.to_owned()));
            apply_change(&mut candidate, &format!("hotkey.{action}"), value.as_ref())?;
        }
        let resets: BTreeSet<String> = changes
            .iter()
            .filter(|(_, binding)| binding.is_none())
            .map(|(action, _)| format!("hotkey.{action}"))
            .collect();
        if candidate.hotkeys == self.store.current().hotkeys {
            self.writer.mark_dirty(resets);
            return Ok(());
        }
        candidate.revision = self.store.current().revision.saturating_add(1);
        self.persist_now(&candidate, resets)?;
        self.store.apply_snapshot(candidate)?;
        self.bump_generation();
        Ok(())
    }

    /// Persists one per-output shell scale through the same candidate and commit steps as
    /// `persist_hotkeys`. `None` removes the output's key. An unchanged scale writes nothing.
    /// The write is debounced on the writer thread, so the compositor loop never waits on fsync; a
    /// failed write is reported by the next `flush`.
    pub fn persist_scale(&mut self, output: &str, scale: Option<u16>) -> FlameResult<()> {
        self.ensure_writable()?;
        let mut candidate = self.store.current().clone();
        let value = scale.map(|scale| SettingValue::Integer(i64::from(scale)));
        apply_change(&mut candidate, &format!("scale.{output}"), value.as_ref())?;
        let resets = if scale.is_none() {
            BTreeSet::from([format!("scale.{output}")])
        } else {
            BTreeSet::new()
        };
        if candidate.per_output_scale == self.store.current().per_output_scale {
            self.writer.mark_dirty(resets);
            return Ok(());
        }
        // Scale is Displays-domain state: the settings revision stays put so
        // Settings clients holding it are not made stale by an unannounced bump.
        self.schedule_persist(&candidate, resets)?;
        self.store.adopt_scales(&candidate);
        self.bump_generation();
        Ok(())
    }

    /// Persists one panel edge for an output. Like `persist_scale`, the settings revision stays put
    /// because panel edge is Panels-domain state. An unchanged edge writes nothing.
    pub fn persist_panel_edge(&mut self, output: &str, edge: PanelEdge) -> FlameResult<()> {
        self.ensure_writable()?;
        if self.store.current().panel_edges.get(output) == Some(&edge) {
            return Ok(());
        }
        let mut candidate = self.store.current().clone();
        candidate.panel_edges.insert(output.to_owned(), edge);
        // Debounced like `persist_scale`: the loop never waits on fsync for a panel drag.
        self.schedule_persist(&candidate, BTreeSet::new())?;
        self.store.adopt_panel_edges(&candidate);
        self.bump_generation();
        Ok(())
    }

    /// Archive ambiguous historical slots without guessing their former connectors. Keep slot 0
    /// for the nested backend. Scales and panel edges are committed together.
    pub fn archive_wayland_output_slots(&mut self) -> FlameResult<()> {
        self.migrate_wayland_output_slots(None)
    }

    /// Migrates historical slot keys for a native DRM session. All slots except 0 are archived;
    /// slot 0's settings are copied to the live primary connector key and kept for the nested
    /// backend. Scales and panel edges are committed together.
    pub fn migrate_wayland_output_slots(&mut self, primary_key: Option<&str>) -> FlameResult<()> {
        self.ensure_writable()?;
        let mut candidate = self.store.current().clone();
        archive_slot_keys(&mut candidate.per_output_scale);
        archive_slot_keys(&mut candidate.panel_edges);
        if let Some(primary) = primary_key {
            copy_primary_slot(&mut candidate.per_output_scale, primary);
            copy_primary_slot(&mut candidate.panel_edges, primary);
        }
        if candidate.per_output_scale == self.store.current().per_output_scale
            && candidate.panel_edges == self.store.current().panel_edges
        {
            return Ok(());
        }
        self.persist_now(&candidate, BTreeSet::new())?;
        self.store.adopt_scales(&candidate);
        self.store.adopt_panel_edges(&candidate);
        self.bump_generation();
        Ok(())
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn copy_primary_slot<T: Clone>(values: &mut BTreeMap<String, T>, primary_key: &str) {
    if primary_key != "wayland-0"
        && !values.contains_key(primary_key)
        && let Some(value) = values.get("wayland-0").cloned()
    {
        values.insert(primary_key.to_owned(), value);
    }
}

fn archive_slot_keys<T>(values: &mut BTreeMap<String, T>) {
    let legacy: Vec<String> = values
        .keys()
        .filter(|key| {
            key.strip_prefix("wayland-").is_some_and(|slot| {
                slot != "0"
                    && !slot.is_empty()
                    && slot.bytes().all(|byte| byte.is_ascii_digit())
                    && slot.parse::<usize>().is_ok()
            })
        })
        .cloned()
        .collect();
    for old in legacy {
        let value = values.remove(&old).expect("legacy key exists");
        // Preserve unknown values without letting a future connector inherit them.
        let mut archive = format!("legacy-{old}");
        let mut suffix = 1;
        while values.contains_key(&archive) {
            archive = format!("legacy-{suffix}-{old}");
            suffix += 1;
        }
        values.insert(archive, value);
    }
}

#[cfg(test)]
mod output_id_migration_tests {
    use super::*;
    #[test]
    fn ambiguous_slots_are_archived_without_guessing_connectors() {
        let mut scales = BTreeMap::from([
            ("wayland-0".to_owned(), 150),
            ("wayland-1".to_owned(), 125),
            ("wayland-2".to_owned(), 175),
            ("wayland-DP-1".to_owned(), 200),
        ]);
        archive_slot_keys(&mut scales);
        assert_eq!(scales.get("wayland-0"), Some(&150));
        assert_eq!(scales.get("wayland-DP-1"), Some(&200));
        assert_eq!(scales.get("legacy-wayland-1"), Some(&125));
        assert_eq!(scales.get("legacy-wayland-2"), Some(&175));
        assert!(!scales.contains_key("wayland-1"));
        let migrated = scales.clone();
        archive_slot_keys(&mut scales);
        assert_eq!(scales, migrated);
    }

    #[test]
    fn panel_edges_follow_the_same_migration() {
        let mut edges = BTreeMap::from([
            ("wayland-1".to_owned(), PanelEdge::Top),
            ("wayland-2".to_owned(), PanelEdge::Left),
        ]);
        archive_slot_keys(&mut edges);
        assert_eq!(edges.get("legacy-wayland-1"), Some(&PanelEdge::Top));
        assert_eq!(edges.get("legacy-wayland-2"), Some(&PanelEdge::Left));
    }

    #[test]
    fn primary_slot_copies_to_the_primary_connector_without_overwriting() {
        let mut scales = BTreeMap::from([("wayland-0".to_owned(), 150)]);
        copy_primary_slot(&mut scales, "wayland-DP-1");
        assert_eq!(scales.get("wayland-0"), Some(&150));
        assert_eq!(scales.get("wayland-DP-1"), Some(&150));
        scales.insert("wayland-DP-1".to_owned(), 125);
        copy_primary_slot(&mut scales, "wayland-DP-1");
        assert_eq!(scales.get("wayland-DP-1"), Some(&125));
        let unchanged = scales.clone();
        copy_primary_slot(&mut scales, "wayland-0");
        assert_eq!(scales, unchanged);
    }
}

#[must_use]
pub fn to_api_snapshot(settings: &ProductSettings) -> SettingsSnapshot {
    let effective = settings.effective();
    let mut values: BTreeMap<String, SettingValue> = STABLE_SETTINGS
        .iter()
        .map(|row| (row.key.to_owned(), (row.get)(&effective)))
        .collect();
    values.extend(settings.per_output_scale.iter().map(|(output, scale)| {
        (
            format!("scale.{output}"),
            SettingValue::Integer(i64::from(*scale)),
        )
    }));
    values.extend(settings.hotkeys.iter().map(|(action, binding)| {
        (
            format!("hotkey.{action}"),
            SettingValue::Text(binding.clone()),
        )
    }));
    SettingsSnapshot {
        revision: settings.revision,
        values,
    }
}

fn apply_change(
    settings: &mut ProductSettings,
    key: &str,
    value: Option<&SettingValue>,
) -> FlameResult<()> {
    if let Some(row) = stable_setting(key) {
        (row.set)(settings, default_settings(), value, key)?;
        if key == "blueLightFilter" {
            settings.blue_light_temperature_k =
                flamewm_api::blue_light::legacy_kelvin(settings.blue_light_filter);
        }
        return Ok(());
    }
    if key.starts_with("scale.") {
        let output = key.trim_start_matches("scale.");
        if output.is_empty() {
            return Err(FlameError::invalid("scale output id is empty"));
        }
        match value {
            Some(SettingValue::Integer(scale)) => {
                let scale: u16 = (*scale)
                    .try_into()
                    .map_err(|_| FlameError::invalid("scale is out of range"))?;
                // Per-output keys come over the control bus: bound the id and the table so a
                // stream of distinct ids cannot grow the persisted file without limit.
                if output.len() > MAX_DYNAMIC_KEY_BYTES
                    || (settings.per_output_scale.len() >= MAX_PER_OUTPUT_SCALES
                        && !settings.per_output_scale.contains_key(output))
                {
                    return Err(FlameError::invalid("too many per-output scale entries"));
                }
                settings.per_output_scale.insert(output.to_owned(), scale);
            }
            None => {
                settings.per_output_scale.remove(output);
            }
            Some(_) => return Err(FlameError::invalid("scale setting requires integer")),
        }
    } else if key.starts_with("hotkey.") {
        let action = key.trim_start_matches("hotkey.");
        match value {
            Some(SettingValue::Text(binding)) => {
                if action.len() > MAX_DYNAMIC_KEY_BYTES
                    || binding.len() > MAX_HOTKEY_BINDING_BYTES
                    || (settings.hotkeys.len() >= MAX_HOTKEY_ENTRIES
                        && !settings.hotkeys.contains_key(action))
                {
                    return Err(FlameError::invalid("hotkey entry is too large or too many"));
                }
                settings.hotkeys.insert(action.to_owned(), binding.clone());
            }
            None => {
                settings.hotkeys.remove(action);
            }
            Some(_) => return Err(FlameError::invalid("hotkey setting requires text")),
        }
    } else {
        return Err(FlameError::new(
            ErrorCode::NotFound,
            format!("unknown setting: {key}"),
        ));
    }
    Ok(())
}

fn reset_section(settings: &mut ProductSettings, section: &str) -> FlameResult<()> {
    let section = section.to_ascii_lowercase();
    let defaults = default_settings();
    match section.as_str() {
        "displays" => settings.per_output_scale.clear(),
        "hotkeys" => settings.hotkeys.clear(),
        _ if STABLE_SETTINGS.iter().any(|row| row.section == section) => {
            for row in STABLE_SETTINGS.iter().filter(|row| row.section == section) {
                (row.set)(settings, defaults, None, row.key)?;
            }
        }
        _ => {
            return Err(FlameError::new(
                ErrorCode::NotFound,
                "unknown settings section",
            ));
        }
    }
    Ok(())
}

/// File keys a transaction resets explicitly: each change with no value, and every key the reset
/// section covers in `current`.
fn transaction_resets(
    transaction: &SettingsTransaction,
    current: &ProductSettings,
) -> BTreeSet<String> {
    let mut keys: BTreeSet<String> = transaction
        .changes
        .iter()
        .filter(|change| change.value.is_none())
        .map(|change| change.key.clone())
        .collect();
    if let Some(section) = transaction.reset_section.as_deref() {
        keys.extend(section_keys(current, section));
    }
    keys
}

/// File keys that `reset_section` clears for `section`, matching its section names.
fn section_keys(settings: &ProductSettings, section: &str) -> Vec<String> {
    let section = section.to_ascii_lowercase();
    match section.as_str() {
        "displays" => settings
            .per_output_scale
            .keys()
            .map(|output| format!("scale.{output}"))
            .collect(),
        "hotkeys" => settings
            .hotkeys
            .keys()
            .map(|action| format!("hotkey.{action}"))
            .collect(),
        _ => STABLE_SETTINGS
            .iter()
            .filter(|row| row.section == section)
            .map(|row| row.key.to_owned())
            .collect(),
    }
}

/// Keys a save must write over the file's value: the explicit `resets`, plus every key whose stored
/// value differs between `before` and `after`.
fn dirty_keys(
    before: &ProductSettings,
    after: &ProductSettings,
    mut resets: BTreeSet<String>,
) -> BTreeSet<String> {
    for row in STABLE_SETTINGS.iter() {
        if (row.get)(before) != (row.get)(after) {
            resets.insert(row.key.to_owned());
        }
    }
    push_changed_keys(
        &mut resets,
        "scale.",
        &before.per_output_scale,
        &after.per_output_scale,
    );
    push_changed_keys(&mut resets, "hotkey.", &before.hotkeys, &after.hotkeys);
    push_changed_keys(
        &mut resets,
        "panel.edge.",
        &before.panel_edges,
        &after.panel_edges,
    );
    resets
}

/// Adds `prefix` + name for every entry of `before` or `after` whose value differs.
fn push_changed_keys<V: PartialEq>(
    keys: &mut BTreeSet<String>,
    prefix: &str,
    before: &BTreeMap<String, V>,
    after: &BTreeMap<String, V>,
) {
    for (name, value) in before {
        if after.get(name) != Some(value) {
            keys.insert(format!("{prefix}{name}"));
        }
    }
    for name in after.keys() {
        if !before.contains_key(name) {
            keys.insert(format!("{prefix}{name}"));
        }
    }
}

fn shortcut_bindings(settings: &ProductSettings) -> FlameResult<BTreeMap<String, KeyBinding>> {
    Ok(
        effective_registry(&settings.hotkeys, settings.assistant_enabled)?
            .bindings()
            .clone(),
    )
}

fn transaction_changes_shortcuts(transaction: &SettingsTransaction) -> bool {
    transaction.reset_section.as_deref().is_some_and(|section| {
        section.eq_ignore_ascii_case("hotkeys") || section.eq_ignore_ascii_case("assistant")
    }) || transaction
        .changes
        .iter()
        .any(|change| change.key.starts_with("hotkey.") || change.key == "assistant.enabled")
}

/// WM-host effects a committed transaction requires beyond the settings store itself.
///
/// This is the single key-to-effect owner used by `Host::apply_settings`. Keys that the host never
/// projects into panel or shell state map to no effect; unknown keys and section resets map to
/// every effect so that a new key can never silently skip a reconcile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingEffects {
    /// Per-output shell scales changed; display snapshot and panel geometry must follow.
    pub shell_scales: bool,
    /// `taskbarHeight` changed; panel logical size must follow.
    pub taskbar_height: bool,
    /// Taskbar frame (floating style, margin, radius) changed.
    pub taskbar_frame: bool,
}

impl SettingEffects {
    pub const ALL: Self = Self {
        shell_scales: true,
        taskbar_height: true,
        taskbar_frame: true,
    };
    pub const NONE: Self = Self {
        shell_scales: false,
        taskbar_height: false,
        taskbar_frame: false,
    };

    #[must_use]
    pub fn for_transaction(transaction: &SettingsTransaction) -> Self {
        if transaction.reset_section.is_some() {
            return Self::ALL;
        }
        transaction.changes.iter().fold(Self::NONE, |acc, change| {
            acc.union(Self::for_key(&change.key))
        })
    }

    #[must_use]
    pub fn for_key(key: &str) -> Self {
        match key {
            "taskbarHeight" => Self {
                taskbar_height: true,
                ..Self::NONE
            },
            "taskbarStyle"
            | "taskbarFloatingMargin"
            | "taskbarFloatingRadius"
            | "taskbar.enabled" => Self {
                taskbar_frame: true,
                ..Self::NONE
            },
            _ if key.starts_with("scale.") => Self {
                shell_scales: true,
                ..Self::NONE
            },
            // Shortcut and panel-edge keys are owned by their own paths (`apply` shortcut port,
            // `set_panel_edge`), not by the settings-apply reconcile.
            _ if key.starts_with("hotkey.") || key.starts_with("panel.edge.") => Self::NONE,
            _ if stable_setting(key).is_some() => Self::NONE,
            _ => Self::ALL,
        }
    }

    #[must_use]
    fn union(self, other: Self) -> Self {
        Self {
            shell_scales: self.shell_scales || other.shell_scales,
            taskbar_height: self.taskbar_height || other.taskbar_height,
            taskbar_frame: self.taskbar_frame || other.taskbar_frame,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_settings_path(stem: &str) -> PathBuf {
        std::env::temp_dir().join(format!("{stem}-{}.conf", std::process::id()))
    }

    struct UnsupportedShortcutPort;

    impl ShortcutPort for UnsupportedShortcutPort {
        fn prepare_shortcuts(
            &mut self,
            _desired: &BTreeMap<String, KeyBinding>,
        ) -> FlameResult<()> {
            Err(FlameError::new(
                ErrorCode::Unsupported,
                "test shortcut port does not support preparation",
            ))
        }

        fn commit_shortcuts(&mut self) -> FlameResult<()> {
            Err(FlameError::new(
                ErrorCode::Unsupported,
                "test shortcut port does not support commit",
            ))
        }

        fn rollback_shortcuts(&mut self) {}
    }

    #[test]
    fn api_snapshot_uses_stable_native_configuration_keys() {
        let snapshot = to_api_snapshot(&ProductSettings::default());
        assert!(snapshot.values.contains_key("wallpaper"));
    }

    #[test]
    fn change_generation_moves_only_on_real_mutations() {
        let path = temp_settings_path("flamewm-settings-change-generation");
        let _ = std::fs::remove_file(&path);
        let mut service = SettingsService::new(path.clone());
        let mut shortcut_port = UnsupportedShortcutPort;
        let start = service.change_generation();
        let publish = |value: Option<SettingValue>| SettingsTransaction {
            expected_revision: 0,
            changes: vec![flamewm_api::settings::SettingsChange {
                key: "wallpaperMeanRgb".to_owned(),
                value,
            }],
            reset_section: None,
        };

        service
            .apply(
                &mut shortcut_port,
                &publish(Some(SettingValue::Integer(0x0010_2030))),
            )
            .expect("derived publish");
        let set = service.change_generation();
        assert_ne!(set, start, "a new derived value is a change");

        service
            .apply(
                &mut shortcut_port,
                &publish(Some(SettingValue::Integer(0x0010_2030))),
            )
            .expect("unchanged derived publish");
        assert_eq!(
            service.change_generation(),
            set,
            "an unchanged value is not a change"
        );

        service
            .apply(&mut shortcut_port, &publish(None))
            .expect("derived removal");
        assert_ne!(
            service.change_generation(),
            set,
            "removing a derived value is a change"
        );

        let before_stale = service.change_generation();
        let stale = SettingsTransaction {
            expected_revision: 99,
            changes: vec![flamewm_api::settings::SettingsChange {
                key: "wallpaper".to_owned(),
                value: Some(SettingValue::Text("/tmp/stale.png".to_owned())),
            }],
            reset_section: None,
        };
        assert!(service.apply(&mut shortcut_port, &stale).is_err());
        assert_eq!(
            service.change_generation(),
            before_stale,
            "a rejected transaction is not a change"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn unknown_setting_is_rejected_instead_of_becoming_hidden_state() {
        let mut settings = ProductSettings::default();
        let error = apply_change(
            &mut settings,
            "invented",
            Some(&SettingValue::Boolean(true)),
        )
        .expect_err("unknown key must fail");
        assert_eq!(error.code, ErrorCode::NotFound);
    }

    #[test]
    fn wallpaper_only_apply_does_not_require_shortcut_port_support() {
        for (case, wallpaper) in [("empty", ""), ("nonempty", "/tmp/flamewm-wallpaper.png")] {
            let path = temp_settings_path(&format!("flamewm-settings-wallpaper-only-{case}"));
            let _ = std::fs::remove_file(&path);
            let mut service = SettingsService::new(path.clone());
            let mut shortcut_port = UnsupportedShortcutPort;
            let before = service.snapshot().revision;
            let transaction = SettingsTransaction {
                expected_revision: before,
                changes: vec![flamewm_api::settings::SettingsChange {
                    key: "wallpaper".to_owned(),
                    value: Some(SettingValue::Text(wallpaper.to_owned())),
                }],
                reset_section: None,
            };

            let snapshot = service
                .apply(&mut shortcut_port, &transaction)
                .expect("wallpaper-only apply must not require shortcut support");

            // Same-value transactions keep revision and file; only a real change bumps both.
            let expected_revision = if wallpaper.is_empty() {
                before
            } else {
                before + 1
            };
            assert_eq!(snapshot.revision, expected_revision);
            assert_eq!(service.current().revision, expected_revision);
            assert_eq!(service.current().wallpaper, wallpaper);
            assert_eq!(
                snapshot.values.get("wallpaper"),
                Some(&SettingValue::Text(wallpaper.to_owned()))
            );
            service.flush().expect("flush debounced wallpaper write");
            if wallpaper.is_empty() {
                assert!(!path.exists(), "same-value apply must not write the file");
            } else {
                let persisted =
                    std::fs::read_to_string(&path).expect("wallpaper settings persisted");
                assert!(persisted.contains(&format!("revision={expected_revision}\n")));
                assert!(persisted.contains(&format!("wallpaper={wallpaper}\n")));
                std::fs::remove_file(path).expect("remove test settings");
            }
        }
    }

    #[test]
    fn invalid_new_key_apply_is_rejected_before_revision_or_disk_change() {
        let path = temp_settings_path("flamewm-settings-invalid-new-key");
        let _ = std::fs::remove_file(&path);
        let mut service = SettingsService::new(path.clone());
        let mut shortcut_port = UnsupportedShortcutPort;
        let transaction = SettingsTransaction {
            expected_revision: service.snapshot().revision,
            changes: vec![flamewm_api::settings::SettingsChange {
                key: "animationSpeed".to_owned(),
                value: Some(SettingValue::Integer(300)),
            }],
            reset_section: None,
        };

        let error = service
            .apply(&mut shortcut_port, &transaction)
            .expect_err("animationSpeed outside 25..=200 must be rejected");

        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert_eq!(service.current().revision, 1);
        assert_eq!(service.current().animation_speed, 100);
        assert!(!path.exists());
    }

    #[test]
    fn derived_wallpaper_mean_is_held_in_memory_and_never_persisted() {
        let path = temp_settings_path("flamewm-settings-derived-mean");
        let _ = std::fs::remove_file(&path);
        let mut service = SettingsService::new(path.clone());
        let mut shortcut_port = UnsupportedShortcutPort;
        let revision = service.snapshot().revision;
        let publish = |value| SettingsTransaction {
            expected_revision: 0,
            changes: vec![flamewm_api::settings::SettingsChange {
                key: "wallpaperMeanRgb".to_owned(),
                value: Some(value),
            }],
            reset_section: None,
        };
        let snapshot = service
            .apply(
                &mut shortcut_port,
                &publish(SettingValue::Integer(0x0012_3456)),
            )
            .expect("derived publish applies without a revision check");
        assert_eq!(
            snapshot.values.get("wallpaperMeanRgb"),
            Some(&SettingValue::Integer(0x0012_3456))
        );
        assert_eq!(
            snapshot.revision, revision,
            "derived publish is not a revision"
        );
        assert!(
            service
                .apply(
                    &mut shortcut_port,
                    &publish(SettingValue::Integer(0x0100_0000))
                )
                .is_err(),
            "out-of-range rgb is rejected"
        );
        let mixed = SettingsTransaction {
            expected_revision: revision,
            changes: vec![
                flamewm_api::settings::SettingsChange {
                    key: "wallpaperMeanRgb".to_owned(),
                    value: Some(SettingValue::Integer(1)),
                },
                flamewm_api::settings::SettingsChange {
                    key: "accentOpacity".to_owned(),
                    value: Some(SettingValue::Percent(40)),
                },
            ],
            reset_section: None,
        };
        assert!(service.apply(&mut shortcut_port, &mixed).is_err());
        service.flush().expect("flush");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            !text.contains("wallpaperMeanRgb"),
            "derived key must not persist"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn new_percent_and_text_keys_persist_and_reset_by_section() {
        let path = temp_settings_path("flamewm-settings-new-keys");
        let _ = std::fs::remove_file(&path);
        let mut service = SettingsService::new(path.clone());
        let mut shortcut_port = UnsupportedShortcutPort;
        let transaction = SettingsTransaction {
            expected_revision: service.snapshot().revision,
            changes: vec![
                flamewm_api::settings::SettingsChange {
                    key: "accentOpacity".to_owned(),
                    value: Some(SettingValue::Percent(40)),
                },
                flamewm_api::settings::SettingsChange {
                    key: "titlebarButtonStyle".to_owned(),
                    value: Some(SettingValue::Text("square".to_owned())),
                },
            ],
            reset_section: None,
        };
        let snapshot = service
            .apply(&mut shortcut_port, &transaction)
            .expect("valid new keys apply");
        assert_eq!(snapshot.revision, 2);
        assert_eq!(
            snapshot.values.get("accentOpacity"),
            Some(&SettingValue::Percent(40))
        );
        service.flush().expect("flush debounced write");
        let persisted = std::fs::read_to_string(&path).expect("persisted");
        assert!(persisted.contains("accentOpacity=40\n"));
        assert!(persisted.contains("titlebarButtonStyle=square\n"));

        let reset = SettingsTransaction {
            expected_revision: 2,
            changes: Vec::new(),
            reset_section: Some("windows".to_owned()),
        };
        service
            .apply(&mut shortcut_port, &reset)
            .expect("windows reset applies");
        assert_eq!(service.current().titlebar_button_style, "circle");
        assert_eq!(service.current().accent_opacity, 40);
        service.flush().expect("flush reset write");
        std::fs::remove_file(path).expect("remove test settings");
    }

    #[test]
    fn mixed_wallpaper_and_shortcut_apply_preserves_shortcut_transaction() {
        let path = temp_settings_path("flamewm-settings-mixed-wallpaper-shortcut");
        let _ = std::fs::remove_file(&path);
        let mut service = SettingsService::new(path.clone());
        let mut shortcut_port = UnsupportedShortcutPort;
        let transaction = SettingsTransaction {
            expected_revision: service.snapshot().revision,
            changes: vec![
                flamewm_api::settings::SettingsChange {
                    key: "wallpaper".to_owned(),
                    value: Some(SettingValue::Text("/tmp/mixed-wallpaper.png".to_owned())),
                },
                flamewm_api::settings::SettingsChange {
                    key: format!("hotkey.{}", flamewm_api::shortcuts::ACTION_WINDOW_CLOSE),
                    value: Some(SettingValue::Text("Ctrl+Alt+W".to_owned())),
                },
            ],
            reset_section: None,
        };

        let error = service
            .apply(&mut shortcut_port, &transaction)
            .expect_err("shortcut changes must still require shortcut support");

        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(service.current().revision, 1);
        assert_eq!(service.current().wallpaper.len(), 0);
        assert!(!path.exists());
    }
}

#[cfg(test)]
mod debounce_and_effect_tests {
    use flamewm_api::settings::SettingsChange;

    use super::*;

    struct AcceptingShortcutPort;

    impl ShortcutPort for AcceptingShortcutPort {
        fn prepare_shortcuts(
            &mut self,
            _bindings: &BTreeMap<String, KeyBinding>,
        ) -> FlameResult<()> {
            Ok(())
        }

        fn commit_shortcuts(&mut self) -> FlameResult<()> {
            Ok(())
        }

        fn rollback_shortcuts(&mut self) {}
    }

    #[derive(Default)]
    struct RecordingShortcutPort {
        commits: usize,
        rollbacks: usize,
    }

    impl ShortcutPort for RecordingShortcutPort {
        fn prepare_shortcuts(
            &mut self,
            _bindings: &BTreeMap<String, KeyBinding>,
        ) -> FlameResult<()> {
            Ok(())
        }

        fn commit_shortcuts(&mut self) -> FlameResult<()> {
            self.commits += 1;
            Ok(())
        }

        fn rollback_shortcuts(&mut self) {
            self.rollbacks += 1;
        }
    }

    #[test]
    fn failed_shortcut_persistence_does_not_commit_live_bindings() {
        // An empty path fails `check_path` before the writer is ever touched.
        let mut service = SettingsService::new(PathBuf::new());
        let mut port = RecordingShortcutPort::default();
        let transaction = SettingsTransaction {
            expected_revision: service.snapshot().revision,
            changes: vec![SettingsChange {
                key: format!("hotkey.{}", flamewm_api::shortcuts::ACTION_WINDOW_CLOSE),
                value: Some(SettingValue::Text("Ctrl+Alt+W".to_owned())),
            }],
            reset_section: None,
        };

        let error = service
            .apply(&mut port, &transaction)
            .expect_err("empty persistence path must fail the shortcut transaction");

        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert_eq!(port.commits, 0, "no live shortcut command may be queued");
        assert_eq!(
            port.rollbacks, 1,
            "the staged grabs must still be rolled back"
        );
        assert_eq!(service.current().revision, 1);
    }

    fn settings_path(stem: &str) -> PathBuf {
        std::env::temp_dir().join(format!("{stem}-{}.conf", std::process::id()))
    }

    fn slider(service: &SettingsService, key: &str, value: u8) -> SettingsTransaction {
        SettingsTransaction {
            expected_revision: service.snapshot().revision,
            changes: vec![SettingsChange {
                key: key.to_owned(),
                value: Some(SettingValue::Percent(value)),
            }],
            reset_section: None,
        }
    }

    #[test]
    fn effects_map_each_key_to_its_host_reconcile() {
        assert_eq!(
            SettingEffects::for_key("taskbarHeight"),
            SettingEffects {
                taskbar_height: true,
                ..SettingEffects::NONE
            }
        );
        for key in [
            "taskbarStyle",
            "taskbarFloatingMargin",
            "taskbarFloatingRadius",
        ] {
            assert_eq!(
                SettingEffects::for_key(key),
                SettingEffects {
                    taskbar_frame: true,
                    ..SettingEffects::NONE
                },
                "{key}"
            );
        }
        assert_eq!(
            SettingEffects::for_key("scale.HDMI-1"),
            SettingEffects {
                shell_scales: true,
                ..SettingEffects::NONE
            }
        );
        for key in [
            "glassOpacityPercent",
            "taskbarOpacityPercent",
            "animationSpeed",
            "hotkey.window.close",
        ] {
            assert_eq!(SettingEffects::for_key(key), SettingEffects::NONE, "{key}");
        }
        assert_eq!(SettingEffects::for_key("invented.key"), SettingEffects::ALL);
    }

    #[test]
    fn glass_slider_transaction_skips_every_host_reconcile() {
        let transaction = SettingsTransaction {
            expected_revision: 1,
            changes: vec![SettingsChange {
                key: "glassOpacityPercent".to_owned(),
                value: Some(SettingValue::Percent(50)),
            }],
            reset_section: None,
        };
        assert_eq!(
            SettingEffects::for_transaction(&transaction),
            SettingEffects::NONE
        );
    }

    #[test]
    fn mixed_transaction_unions_effects_and_reset_requires_all() {
        let mixed = SettingsTransaction {
            expected_revision: 1,
            changes: vec![
                SettingsChange {
                    key: "glassOpacityPercent".to_owned(),
                    value: Some(SettingValue::Percent(50)),
                },
                SettingsChange {
                    key: "taskbarHeight".to_owned(),
                    value: Some(SettingValue::Integer(40)),
                },
            ],
            reset_section: None,
        };
        let effects = SettingEffects::for_transaction(&mixed);
        assert!(effects.taskbar_height && !effects.taskbar_frame && !effects.shell_scales);
        let reset = SettingsTransaction {
            expected_revision: 1,
            changes: Vec::new(),
            reset_section: Some("glass".to_owned()),
        };
        assert_eq!(SettingEffects::for_transaction(&reset), SettingEffects::ALL);
    }

    #[test]
    fn drag_apply_is_live_immediately_and_disk_is_written_only_on_flush() {
        let path = settings_path("flamewm-settings-debounce-live");
        let _ = std::fs::remove_file(&path);
        let mut service = SettingsService::new(path.clone());
        let mut port = AcceptingShortcutPort;
        for value in [5_u8, 10, 15, 20, 25] {
            let transaction = slider(&service, "glassOpacityPercent", value);
            service.apply(&mut port, &transaction).expect("live apply");
        }
        assert_eq!(service.current().glass_opacity_percent, 25);
        assert_eq!(service.current().revision, 6);
        assert!(!path.exists(), "debounced drag must not write per motion");

        service.flush().expect("flush");
        let persisted = std::fs::read_to_string(&path).expect("flushed file");
        assert!(persisted.contains("revision=6\n"));
        assert!(persisted.contains("glassOpacityPercent=25\n"));
        std::fs::remove_file(path).expect("remove test settings");
    }

    /// The service hands the parsed snapshot to the writer; for an already-normalized snapshot
    /// the disk bytes are identical to serializing that in-memory state before the fast path.
    #[test]
    fn flushed_snapshot_is_byte_identical_to_serialized_in_memory_settings() {
        let path = settings_path("flamewm-settings-snapshot-bytes");
        let _ = std::fs::remove_file(&path);
        let mut service = SettingsService::new(path.clone());
        let mut port = AcceptingShortcutPort;
        let transaction = slider(&service, "glassOpacityPercent", 42);
        service.apply(&mut port, &transaction).expect("live apply");
        service.flush().expect("flush");
        let persisted = std::fs::read_to_string(&path).expect("flushed file");
        assert_eq!(persisted, ConfigStore::serialize(service.current()));
        std::fs::remove_file(path).expect("remove test settings");
    }

    #[test]
    fn saves_wait_while_the_file_cannot_be_read_and_resume_once_it_reads() {
        // A parent that is a regular file makes every open of `path` fail with an I/O error
        // (ENOTDIR): not "missing", and not unusable bytes, so the gate must refuse the save.
        let root =
            std::env::temp_dir().join(format!("flamewm-settings-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("gate root");
        let parent = root.join("config");
        std::fs::write(&parent, "not a directory").expect("blocking file");
        let path = parent.join("settings");

        let mut service = SettingsService::new(path.clone());
        service.mark_unreadable();
        let mut port = AcceptingShortcutPort;
        let before = service.current().revision;
        let transaction = slider(&service, "glassOpacityPercent", 42);
        let error = service
            .apply(&mut port, &transaction)
            .expect_err("a save must wait while the file cannot be read");
        assert_eq!(error.code, ErrorCode::IoFailure);
        assert_eq!(service.current().revision, before, "nothing was committed");

        // The file reads again: its settings are adopted first, so a change built from the defaults
        // is reported stale instead of overwriting the user's file.
        std::fs::remove_file(&parent).expect("unblock");
        std::fs::create_dir_all(&parent).expect("config dir");
        std::fs::write(&path, "revision=7\n").expect("user settings");
        let error = service
            .apply(&mut port, &transaction)
            .expect_err("the change was built from the defaults");
        assert_eq!(error.code, ErrorCode::StaleRevision);
        assert_eq!(
            service.current().revision,
            7,
            "the file's revision is adopted"
        );

        let fresh = slider(&service, "glassOpacityPercent", 42);
        service
            .apply(&mut port, &fresh)
            .expect("save on top of the file");
        service.flush().expect("flush");
        let saved = std::fs::read_to_string(&path).expect("saved file");
        assert!(saved.starts_with("revision=8\n"), "saved: {saved}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shortcut_change_persists_synchronously_before_commit() {
        let path = settings_path("flamewm-settings-debounce-sync");
        let _ = std::fs::remove_file(&path);
        let mut service = SettingsService::new(path.clone());
        let mut port = AcceptingShortcutPort;
        let transaction = SettingsTransaction {
            expected_revision: service.snapshot().revision,
            changes: vec![SettingsChange {
                key: format!("hotkey.{}", flamewm_api::shortcuts::ACTION_WINDOW_CLOSE),
                value: Some(SettingValue::Text("Ctrl+Alt+Q".to_owned())),
            }],
            reset_section: None,
        };
        service
            .apply(&mut port, &transaction)
            .expect("shortcut apply");
        let persisted = std::fs::read_to_string(&path).expect("shortcut persisted without flush");
        assert!(persisted.contains("revision=2\n"));
        std::fs::remove_file(path).expect("remove test settings");
    }
}
