//! AI usage card: settings, fetch scheduler tick and card projection.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use flamewm_usage::{commandcode_token, UsageProvider};

use super::*;

/// The open card is re-projected at this period so reset captions stay current (rides the wake).
pub(super) const USAGE_REPROJECT_INTERVAL: Duration = Duration::from_secs(60);

/// The tray widget's credentials probe period (two small local file reads, no network).
pub(super) const USAGE_PROBE_INTERVAL: Duration = Duration::from_secs(30);

/// Longest a cached widget visibility is trusted without a file change. Claude token expiry is
/// judged against the clock, not the file, so an unchanged file is still re-read at this period.
pub(super) const USAGE_PROBE_BACKSTOP: Duration = Duration::from_secs(600);

/// What the widget probe depends on: the enabled providers, each credential file's mtime
/// (`None` when missing) and whether `COMMAND_CODE_API_KEY` yields a usable token. Equal keys mean
/// the probe would read the same credentials. The env var is keyed as presence, the only part the
/// probe reads, so the key never holds the secret itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProbeKey {
    providers: Vec<UsageProvider>,
    files: Vec<(PathBuf, Option<SystemTime>)>,
    command_code_token: bool,
}

/// Last widget probe result and the key and instant it was taken at.
#[derive(Debug, Clone)]
pub(super) struct ProbeCache {
    key: ProbeKey,
    at: Instant,
    visible: bool,
}

/// Widget visibility cache. One shell loop owns it, so a process-wide slot is enough.
static PROBE_CACHE: Mutex<Option<ProbeCache>> = Mutex::new(None);

/// Cached visibility when `key` matches and the entry is younger than `USAGE_PROBE_BACKSTOP`.
#[must_use]
pub(super) fn cached_visibility(
    cache: Option<&ProbeCache>,
    key: &ProbeKey,
    now: Instant,
) -> Option<bool> {
    let cache = cache?;
    let fresh = now.saturating_duration_since(cache.at) < USAGE_PROBE_BACKSTOP;
    (cache.key == *key && fresh).then_some(cache.visible)
}

/// Credential files the widget probe reads for `providers`, with the path rules of
/// `flamewm_usage`: `$CODEX_HOME` or `<home>/.codex` for Codex, `$CLAUDE_CONFIG_DIR` or
/// `<home>/.claude` for Claude. Command Code reads an env var, not a file, so it adds none.
#[must_use]
pub(super) fn credential_files(
    home: &Path,
    config_dir: Option<&str>,
    codex_home: Option<&str>,
    providers: &[UsageProvider],
) -> Vec<PathBuf> {
    let dir = |default: PathBuf, value: Option<&str>| {
        value
            .filter(|d| !d.is_empty())
            .map_or(default, PathBuf::from)
    };
    providers
        .iter()
        .filter_map(|provider| match provider {
            UsageProvider::Codex => Some(
                dir(home.join(".codex"), codex_home).join("auth.json"),
            ),
            UsageProvider::Claude => Some(
                dir(home.join(".claude"), config_dir).join(".credentials.json"),
            ),
            _ => None,
        })
        .collect()
}

/// Stats each file once; the mtime is the only thing read on a cache check. The stat runs on the UI
/// thread: one `metadata` call per credential file (at most two), bounded and acceptable.
fn probe_key(
    providers: &[UsageProvider],
    files: Vec<PathBuf>,
    command_code_token: bool,
) -> ProbeKey {
    let files = files
        .into_iter()
        .map(|path| {
            let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            (path, mtime)
        })
        .collect();
    ProbeKey {
        providers: providers.to_vec(),
        files,
        command_code_token,
    }
}

/// Widget visibility, re-probed only when the key changed or the backstop expired. A hit reads no
/// credential contents; a miss runs the same probe as before and stores its result.
fn probe_widget_visible_cached(providers: &[UsageProvider], now: Instant) -> bool {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let config_dir = std::env::var("CLAUDE_CONFIG_DIR").ok();
    let codex_home = std::env::var("CODEX_HOME").ok();
    let files = std::env::var_os("FLAMEWM_USAGE_FIXTURE").map_or_else(
        || credential_files(&home, config_dir.as_deref(), codex_home.as_deref(), providers),
        |fixture| vec![PathBuf::from(fixture)],
    );
    let command_code_token =
        commandcode_token(std::env::var("COMMAND_CODE_API_KEY").ok().as_deref()).is_some();
    let key = probe_key(providers, files, command_code_token);
    let mut slot = PROBE_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(visible) = cached_visibility(slot.as_ref(), &key, now) {
        return visible;
    }
    let visible = flamewm_shell::usage_host::probe_widget_visible(providers);
    *slot = Some(ProbeCache {
        key,
        at: now,
        visible,
    });
    visible
}

/// Next credentials-probe deadline. Armed only while the widget is visible: a hidden widget has
/// nothing to refresh, and a settings change re-probes on the next tick without any timer.
#[must_use]
pub(super) fn usage_probe_deadline(probed_at: Option<Instant>, visible: bool) -> Option<Instant> {
    if !visible {
        return None;
    }
    probed_at?.checked_add(USAGE_PROBE_INTERVAL)
}

impl ShellLoop {
    /// Usage tick: applies settings, polls the fetch worker, starts a due fetch, and reprojects the
    /// open card on fresh snapshots or once a minute.
    pub(super) fn tick_usage(&mut self, runtime: &mut SurfaceRuntime) {
        // The provider list and interval change only with a settings snapshot; rebuilding the
        // provider Vec on every pointer-motion wake is wasted work.
        let settings_key = (self.settings_revision, self.settings_cache.is_some());
        let settings_changed = self.usage_settings_key != Some(settings_key);
        if settings_changed {
            let (providers, interval) = crate::entry::settings_projection::usage::usage_settings(
                self.settings_cache.as_ref(),
            );
            self.usage.configure(providers, interval);
            self.usage_settings_key = Some(settings_key);
        }
        let now = Instant::now();
        self.probe_usage_widget(runtime, now, settings_changed);
        // Clone the wake writer only when a fetch actually starts, not on every tick:
        // the usage card is usually closed and most ticks start no worker.
        let wake = &self.result_wake;
        // Credentials are read only by a fetch, and a fetch starts only while the popup is open.
        self.usage.set_needed(self.surfaces.is_usage_open());
        let changed = self.usage.tick(now, |providers| {
            flamewm_shell::usage_host::spawn_usage_fetch(providers, wake.waker())
        });
        if !self.surfaces.is_usage_open() {
            self.usage_projected_at = None;
            self.usage_focus = None;
            return;
        }
        let minute_due = self
            .usage_projected_at
            .is_none_or(|at| now.duration_since(at) >= USAGE_REPROJECT_INTERVAL);
        if changed || minute_due {
            if let Err(error) = self.project_usage_card(runtime) {
                eprintln!("flamewm-shell: usage card projection failed (nonfatal): {error:?}");
            }
        }
    }

    /// Wake for the next credentials probe, or `None` while the usage widget is hidden (no timer,
    /// no wakeup). Visibility is the probe's last result, read from the taskbar settings.
    pub(super) fn usage_probe_wake(&self) -> Option<Instant> {
        let visible = self.usage_probed_at.is_some()
            && crate::entry::settings_projection::taskbar_items(self.settings_cache.as_ref()).usage;
        usage_probe_deadline(self.usage_probed_at, visible)
    }

    /// Credentials probe for the tray widget: local file reads only, run on a settings change and
    /// every `USAGE_PROBE_INTERVAL`. A changed result reprojects the panel tray at once.
    fn probe_usage_widget(
        &mut self,
        runtime: &mut SurfaceRuntime,
        now: Instant,
        settings_changed: bool,
    ) {
        let due = self
            .usage_probed_at
            .is_none_or(|at| now.duration_since(at) >= USAGE_PROBE_INTERVAL);
        if !(due || settings_changed) {
            return;
        }
        self.usage_probed_at = Some(now);
        let (providers, _) =
            crate::entry::settings_projection::usage::usage_settings(self.settings_cache.as_ref());
        let visible = probe_widget_visible_cached(&providers, now);
        if !crate::entry::settings_projection::set_usage_widget_visible(visible) {
            return;
        }
        let snapshot = self.shell.snapshot_rc();
        let tray = flamewm_shell::runtime::ChangedDomains {
            system: true,
            ..Default::default()
        };
        let _ = self.project_panels_partial(runtime, &snapshot, tray, "usage-widget");
    }

    /// Projects the current snapshots into the usage popup and redraws it.
    pub(crate) fn project_usage_card(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        let now = chrono::Utc::now().timestamp();
        let snapshots = &self.usage.snapshots;
        let focused = self.usage_focus.is_some();
        runtime.with_document(self.surfaces.usage, |document| {
            projection::project_usage(document, snapshots, now)?;
            projection::project_usage_focus(document, focused)
        })?;
        runtime.redraw(self.surfaces.usage)?;
        self.usage_projected_at = Some(Instant::now());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_usage_widget_arms_no_probe_deadline() {
        let probed = Instant::now();
        assert_eq!(usage_probe_deadline(Some(probed), false), None);
        assert_eq!(usage_probe_deadline(None, false), None);
    }

    #[test]
    fn visible_usage_widget_probes_one_interval_after_the_last_probe() {
        let probed = Instant::now();
        let wake = usage_probe_deadline(Some(probed), true).expect("probe deadline");
        assert_eq!(wake.duration_since(probed), USAGE_PROBE_INTERVAL);
    }

    #[test]
    fn visible_usage_widget_without_a_probe_yet_arms_nothing() {
        assert_eq!(usage_probe_deadline(None, true), None);
    }

    fn key(providers: &[UsageProvider], mtime: Option<SystemTime>) -> ProbeKey {
        ProbeKey {
            providers: providers.to_vec(),
            files: vec![(PathBuf::from("/h/.claude/.credentials.json"), mtime)],
            command_code_token: false,
        }
    }

    #[test]
    fn command_code_env_change_forces_a_reprobe() {
        let providers = [UsageProvider::CommandCode];
        let now = Instant::now();
        let without = ProbeKey {
            providers: providers.to_vec(),
            files: Vec::new(),
            command_code_token: false,
        };
        let cache = ProbeCache {
            key: without.clone(),
            at: now,
            visible: false,
        };
        let later = now + USAGE_PROBE_INTERVAL;
        assert_eq!(cached_visibility(Some(&cache), &without, later), Some(false));
        let with = ProbeKey {
            command_code_token: true,
            ..without
        };
        assert_eq!(cached_visibility(Some(&cache), &with, later), None);
    }

    #[test]
    fn unchanged_credentials_reuse_the_cached_visibility() {
        let providers = [UsageProvider::Claude];
        let now = Instant::now();
        let cache = ProbeCache {
            key: key(&providers, None),
            at: now,
            visible: true,
        };
        let later = now + USAGE_PROBE_INTERVAL;
        assert_eq!(
            cached_visibility(Some(&cache), &key(&providers, None), later),
            Some(true)
        );
    }

    #[test]
    fn changed_mtime_or_settings_forces_a_reprobe() {
        let providers = [UsageProvider::Claude];
        let now = Instant::now();
        let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let cache = ProbeCache {
            key: key(&providers, Some(mtime)),
            at: now,
            visible: true,
        };
        let later = now + USAGE_PROBE_INTERVAL;
        let touched = key(&providers, Some(mtime + Duration::from_secs(1)));
        assert_eq!(cached_visibility(Some(&cache), &touched, later), None);
        let other_settings = key(&[UsageProvider::Codex], Some(mtime));
        assert_eq!(cached_visibility(Some(&cache), &other_settings, later), None);
        assert_eq!(cached_visibility(None, &touched, later), None);
    }

    #[test]
    fn expired_backstop_reprobes_even_when_unchanged() {
        let providers = [UsageProvider::Claude];
        let now = Instant::now();
        let cache = ProbeCache {
            key: key(&providers, None),
            at: now,
            visible: false,
        };
        let expired = now + USAGE_PROBE_BACKSTOP;
        assert_eq!(
            cached_visibility(Some(&cache), &key(&providers, None), expired),
            None
        );
    }

    #[test]
    fn credential_paths_follow_the_flamewm_usage_rules() {
        let home = Path::new("/h");
        let all = [
            UsageProvider::Codex,
            UsageProvider::Claude,
            UsageProvider::CommandCode,
        ];
        assert_eq!(
            credential_files(home, None, None, &all),
            vec![
                PathBuf::from("/h/.codex/auth.json"),
                PathBuf::from("/h/.claude/.credentials.json"),
            ]
        );
        assert_eq!(
            credential_files(
                home,
                Some("/cfg"),
                Some("/codex"),
                &[UsageProvider::Claude, UsageProvider::Codex],
            ),
            vec![
                PathBuf::from("/cfg/.credentials.json"),
                PathBuf::from("/codex/auth.json"),
            ]
        );
        assert_eq!(
            credential_files(home, Some(""), Some(""), &[UsageProvider::Claude]),
            vec![PathBuf::from("/h/.claude/.credentials.json")]
        );
    }
}
