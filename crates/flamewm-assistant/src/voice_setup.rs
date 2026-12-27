//! One-click voice setup. A private venv under `$XDG_DATA_HOME/flamewm/assistant/voice` holds the
//! CPU speech runtimes; the pinned TTS files come through the model store; the STT runtime fetches
//! and verifies its own model into a cache inside the same directory. Two wrapper scripts adapt the
//! runtimes to the stdin/stdout contract of [`SpeechConfig`]. Nothing is installed system-wide.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use flamewm_assistant_core::{
    AssistantError, CancelToken, CurlFetcher, DiskModelStore, ModelStore, ProcessRunner, Sha256,
    SpeechConfig, SystemRunner, default_models_dir, tts_manifest,
};
use rustix::fs::{FlockOperation, flock};

const TORCH_INDEX: &str = "https://download.pytorch.org/whl/cpu";
const TTS_MODEL: &str = "tts-phonon-local";
const READY: &str = "ready";
const LOCK: &str = "setup.lock";
/// Held by a background run for its whole retry episode, retry delays included. The setup lock is
/// free between attempts, so without this a second background run would start a full attempt there.
const EPISODE_LOCK: &str = "background.lock";
/// Probes hold a lock for an instant, so a busy answer is retried for about 100 ms before it counts
/// as a real holder.
const BUSY_RETRIES: u32 = 25;
const BUSY_STEP: Duration = Duration::from_millis(4);
/// One line per state, written by the background setup. Shared with the assistant window.
pub const STATUS_FILE: &str = "status";
/// Upstream pip bootstrap, used only when `python3` has no `ensurepip`. Pinned by SHA-256.
const GET_PIP_URL: &str = "https://bootstrap.pypa.io/get-pip.py";
const GET_PIP_SHA256: &str = "356e0d0de21cdc348c3394084d90939b85e4246c4d14c76aee6ca4f46646ea98";
const GET_PIP_FILE: &str = "get-pip.py";
/// Largest accepted `get-pip.py` download, in bytes. A generous ceiling; the pinned hash decides the rest.
const GET_PIP_MAX_BYTES: &str = "8388608";
const PYTHON_HINT: &str = "Install Python 3.10 or newer: sudo apt install python3 (Debian or Ubuntu), then turn speech on again.";

/// How the private venv is created. `Stdlib` needs `ensurepip`; `Bootstrap` needs no root and no
/// distro package: an empty venv, then pip installed from the pinned `get-pip.py`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VenvRoute {
    Stdlib,
    Bootstrap,
}
/// Message of the `Io` error when another process (Settings or a window) holds the setup lock.
pub const SETUP_BUSY: &str = "voice setup is already running in another process";
const VENV_HINT: &str =
    "Install python3-venv (Debian or Ubuntu: sudo apt install python3-venv) and retry.";
const NET_HINT: &str = "Check the network to pypi.org, files.pythonhosted.org, download.pytorch.org and huggingface.co, then retry.";

const SPEAK: &str = r#"#!/bin/sh
# FlameWM voice wrapper. Text on stdin, WAV on stdout. $1 is the TTS model directory.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "$here/tmp.XXXXXX")
trap 'rm -rf "$work"' EXIT
"$here/../venv/bin/ptts" -m "$1" -l en -d cpu -o "$work/out.wav" -- "$(cat)" >/dev/null
cat "$work/out.wav"
"#;

const TRANSCRIBE: &str = r#"#!/bin/sh
# FlameWM voice wrapper. WAV on stdin, transcript on stdout.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "$here/tmp.XXXXXX")
trap 'rm -rf "$work"' EXIT
cat > "$work/in.wav"
FERMION_CACHE_DIR="$here/../stt-cache" "$here/../venv/bin/phonon-2" transcribe "$work/in.wav"
"#;

/// `assistant/voice` beside the models directory. `None` without a usable home or data directory.
#[must_use]
pub fn default_voice_dir() -> Option<PathBuf> {
    default_models_dir()?
        .parent()
        .map(|assistant| assistant.join("voice"))
}

/// Runs the whole setup with the real runners. `progress` receives `(percent, label)`.
pub fn setup_default(progress: &mut dyn FnMut(u8, &str)) -> Result<PathBuf, AssistantError> {
    let dir = default_voice_dir().ok_or_else(|| {
        AssistantError::Config("no data directory is available for voice files".into())
    })?;
    let cancel = CancelToken::new();
    let mut store =
        DiskModelStore::new(dir.join("models"), CurlFetcher::default()).with_cancel(cancel.clone());
    setup(&dir, &mut SystemRunner, &mut store, &cancel, progress)
}

/// Creates or repairs the voice directory and returns the TTS model directory. The ready marker is
/// written last, so an interrupted or failed setup is never reported as ready. A finished setup
/// returns at once, and a second process cannot start while one holds the setup lock.
pub fn setup(
    dir: &Path,
    runner: &mut dyn ProcessRunner,
    store: &mut dyn ModelStore,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(u8, &str),
) -> Result<PathBuf, AssistantError> {
    let text = path_arg(dir);
    if text.chars().any(char::is_whitespace) {
        return Err(AssistantError::Config(format!(
            "the voice directory path must not contain spaces: {text}"
        )));
    }
    fs::create_dir_all(dir)?;
    let _lock = SetupLock::acquire(dir)?;
    if let Some(model) = ready_model(dir) {
        progress(100, "Voice ready");
        return Ok(model);
    }
    let _ = fs::remove_file(dir.join(READY));

    let venv = dir.join("venv");
    let pip = path_arg(&venv.join("bin/pip"));
    if !venv.join("bin/pip").is_file() {
        progress(5, "Checking Python");
        let route = preflight(runner, cancel)?;
        // A venv without pip is left over from a failed run; rebuild it.
        let _ = fs::remove_dir_all(&venv);
        progress(8, "Creating the voice environment");
        create_venv(runner, cancel, dir, &venv, route, GET_PIP_SHA256)?;
    }
    progress(20, "Installing PyTorch (CPU)");
    let torch = exec(
        runner,
        cancel,
        &[
            pip.as_str(),
            "install",
            "--quiet",
            "--index-url",
            TORCH_INDEX,
            "torch",
        ],
    );
    step("installing PyTorch", NET_HINT, torch)?;
    progress(40, "Installing the speech runtimes");
    let runtimes = exec(
        runner,
        cancel,
        &[
            pip.as_str(),
            "install",
            "--quiet",
            "ptts",
            "fermion-research",
        ],
    );
    step("installing the speech runtimes", NET_HINT, runtimes)?;

    let manifest = tts_manifest();
    let total = manifest.total_bytes().max(1);
    let fetched = store.fetch(&manifest, &mut |done, _| {
        let percent = 60 + (done.min(total) * 20 / total) as u8;
        progress(percent, "Downloading the voice model");
    });
    step("downloading the voice model", NET_HINT, fetched.map(drop))?;

    progress(85, "Preparing the speech recognition model");
    let cache = format!("FERMION_CACHE_DIR={}", path_arg(&dir.join("stt-cache")));
    let phonon = path_arg(&venv.join("bin/phonon-2"));
    let stt = exec(
        runner,
        cancel,
        &[
            "env",
            cache.as_str(),
            phonon.as_str(),
            "transcribe",
            "--download-only",
            "phonon-2",
        ],
    );
    step("preparing the speech recognition model", NET_HINT, stt)?;

    progress(95, "Writing the voice commands");
    let bin = dir.join("bin");
    fs::create_dir_all(&bin)?;
    write_script(&bin.join("speak"), SPEAK)?;
    write_script(&bin.join("transcribe"), TRANSCRIBE)?;
    fs::write(dir.join(READY), "1\n")?;
    progress(100, "Voice ready");
    Ok(dir.join("models").join(TTS_MODEL))
}

/// Checks `python3` (3.10 or newer) and picks the venv route. Only a missing or too-old Python
/// is an error, and it names the one command that fixes it. A missing `ensurepip` is not: the
/// `Bootstrap` route installs pip without root.
pub fn preflight(
    runner: &mut dyn ProcessRunner,
    cancel: &CancelToken,
) -> Result<VenvRoute, AssistantError> {
    let version = exec(
        runner,
        cancel,
        &[
            "python3",
            "-c",
            "import sys; sys.exit(0 if sys.version_info >= (3, 10) else 1)",
        ],
    );
    step("checking python3", PYTHON_HINT, version)?;
    match exec(runner, cancel, &["python3", "-c", "import ensurepip, venv"]) {
        Ok(()) => Ok(VenvRoute::Stdlib),
        Err(AssistantError::Cancelled) => Err(AssistantError::Cancelled),
        Err(_) => Ok(VenvRoute::Bootstrap),
    }
}

fn create_venv(
    runner: &mut dyn ProcessRunner,
    cancel: &CancelToken,
    dir: &Path,
    venv: &Path,
    route: VenvRoute,
    get_pip_sha256: &str,
) -> Result<(), AssistantError> {
    let venv_arg = path_arg(venv);
    let bootstrap = route == VenvRoute::Bootstrap;
    let mut argv = vec!["python3", "-m", "venv"];
    if bootstrap {
        argv.push("--without-pip");
    }
    argv.push(venv_arg.as_str());
    step(
        "creating the voice environment",
        VENV_HINT,
        exec(runner, cancel, &argv),
    )?;
    if !bootstrap {
        return Ok(());
    }
    let script = dir.join(GET_PIP_FILE);
    fetch_get_pip(runner, cancel, &script, get_pip_sha256)?;
    let python = path_arg(&venv.join("bin/python"));
    let script_arg = path_arg(&script);
    let installed = exec(
        runner,
        cancel,
        &[python.as_str(), script_arg.as_str(), "--quiet"],
    );
    let _ = fs::remove_file(&script);
    step("installing pip", NET_HINT, installed)
}

/// Downloads the pinned pip bootstrap and refuses any other bytes before it runs.
fn fetch_get_pip(
    runner: &mut dyn ProcessRunner,
    cancel: &CancelToken,
    script: &Path,
    expected_sha256: &str,
) -> Result<(), AssistantError> {
    let _ = fs::remove_file(script);
    let target = path_arg(script);
    let argv = [
        "curl",
        "-fsSL",
        "--connect-timeout",
        "15",
        "--max-time",
        "300",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        // A larger reply is refused by curl before the script is read into memory.
        "--max-filesize",
        GET_PIP_MAX_BYTES,
        "-o",
        target.as_str(),
        GET_PIP_URL,
    ];
    step(
        "downloading the pip bootstrap",
        NET_HINT,
        exec(runner, cancel, &argv),
    )?;
    let mut hasher = Sha256::new();
    hasher.update(&fs::read(script)?);
    if hasher.hex() != expected_sha256 {
        let _ = fs::remove_file(script);
        return Err(AssistantError::ChecksumMismatch(format!(
            "{GET_PIP_FILE} does not match its pinned SHA-256; pip was not installed"
        )));
    }
    Ok(())
}

/// The TTS model directory once setup has finished, or `None`.
#[must_use]
pub fn ready_model(dir: &Path) -> Option<PathBuf> {
    let ready = dir.join(READY).is_file()
        && dir.join("bin/speak").is_file()
        && dir.join("bin/transcribe").is_file();
    ready.then(|| dir.join("models").join(TTS_MODEL))
}

/// Fills unset command templates with the wrappers from a finished setup. Commands the user set in
/// the config file are kept. Does nothing until setup has finished.
pub fn apply_defaults(cfg: &mut SpeechConfig, dir: &Path) {
    if ready_model(dir).is_none() {
        return;
    }
    let bin = dir.join("bin");
    if cfg.transcribe.is_none() {
        cfg.transcribe = Some(path_arg(&bin.join("transcribe")));
    }
    if cfg.synthesize.is_none() {
        cfg.synthesize = Some(format!("{} {{model}}", path_arg(&bin.join("speak"))));
    }
}

fn exec(
    runner: &mut dyn ProcessRunner,
    cancel: &CancelToken,
    argv: &[&str],
) -> Result<(), AssistantError> {
    let argv: Vec<String> = argv.iter().map(|arg| (*arg).to_owned()).collect();
    runner.run(&argv, &[], cancel).map(drop)
}

/// Names the failed step and its fix. Cancellation passes through unchanged.
fn step(what: &str, hint: &str, result: Result<(), AssistantError>) -> Result<(), AssistantError> {
    match result {
        Err(AssistantError::Cancelled) => Err(AssistantError::Cancelled),
        Err(error) => Err(AssistantError::Io(format!(
            "{what} failed: {error}. {hint}"
        ))),
        Ok(()) => Ok(()),
    }
}

/// Exclusive, non-blocking `flock` on a lock file in the voice directory. The kernel releases it
/// when the file closes, so a crashed process never leaves the lock held.
pub struct SetupLock {
    /// Held only so the lock lasts until this guard drops.
    _file: File,
}

impl SetupLock {
    /// The lock each setup attempt holds (`voice/setup.lock`).
    pub fn acquire(dir: &Path) -> Result<Self, AssistantError> {
        Self::acquire_named(dir, LOCK)
    }

    /// The lock a background run holds for its whole retry episode (`voice/background.lock`).
    pub fn acquire_episode(dir: &Path) -> Result<Self, AssistantError> {
        Self::acquire_named(dir, EPISODE_LOCK)
    }

    fn acquire_named(dir: &Path, name: &str) -> Result<Self, AssistantError> {
        // O_NOFOLLOW: a symlink planted at the lock name is refused rather than locked through.
        let file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(flamewm_api::safe_config::O_NOFOLLOW)
            .open(dir.join(name))?;
        for _ in 0..BUSY_RETRIES {
            match flock(&file, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => return Ok(Self { _file: file }),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(BUSY_STEP);
                }
                Err(error) => {
                    return Err(AssistantError::Io(format!(
                        "cannot lock the voice setup: {error}"
                    )));
                }
            }
        }
        Err(AssistantError::Io(SETUP_BUSY.into()))
    }
}

/// True while a setup attempt or a background run holds its lock. Between two background attempts
/// only the episode lock is held, so `false` means no setup runs for this directory.
#[must_use]
pub fn setup_in_progress(dir: &Path) -> bool {
    lock_held(dir, LOCK) || lock_held(dir, EPISODE_LOCK)
}

/// Probes a lock file without waiting. A shared probe is refused only by an exclusive holder, so two
/// probes never report each other as held; a missing file is never held.
fn lock_held(dir: &Path, name: &str) -> bool {
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .custom_flags(flamewm_api::safe_config::O_NOFOLLOW)
        .open(dir.join(name))
    else {
        return false;
    };
    // A successful probe holds the shared lock until `file` drops at the end of this function. An
    // exclusive acquire that meets it retries briefly in `acquire_named`.
    match flock(&file, FlockOperation::NonBlockingLockShared) {
        Ok(()) => false,
        Err(error) => error.kind() == io::ErrorKind::WouldBlock,
    }
}

fn write_script(path: &Path, body: &str) -> Result<(), AssistantError> {
    // Replace, never write through: a symlink planted at the script name is unlinked, not followed.
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    // `create_new` closes the window between the unlink above and the write.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    io::Write::write_all(&mut file, body.as_bytes())?;
    drop(file);
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn path_arg(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_assistant_core::{ModelManifest, expand};

    #[derive(Default)]
    struct FakeRunner {
        calls: Vec<String>,
        fail_on: Option<&'static str>,
        /// Bytes written to the `-o` file of any `curl` call.
        payload: Option<Vec<u8>>,
    }

    impl ProcessRunner for FakeRunner {
        fn run(
            &mut self,
            argv: &[String],
            _stdin: &[u8],
            _cancel: &CancelToken,
        ) -> Result<Vec<u8>, AssistantError> {
            let line = argv.join(" ");
            self.calls.push(line.clone());
            if argv.first().map(String::as_str) == Some("curl")
                && let (Some(bytes), Some(i)) = (&self.payload, argv.iter().position(|a| a == "-o"))
            {
                fs::write(&argv[i + 1], bytes).expect("payload");
            }
            match self.fail_on {
                Some(needle) if line.contains(needle) => {
                    Err(AssistantError::Io(format!("{needle} exited 1")))
                }
                _ => Ok(Vec::new()),
            }
        }
    }

    #[derive(Default)]
    struct FakeStore {
        fetches: usize,
        fail: bool,
    }

    impl ModelStore for FakeStore {
        fn fetch(
            &mut self,
            manifest: &ModelManifest,
            progress: &mut dyn FnMut(u64, u64),
        ) -> Result<PathBuf, AssistantError> {
            if self.fail {
                return Err(AssistantError::Unreachable("huggingface.co".into()));
            }
            self.fetches += 1;
            progress(manifest.total_bytes() / 2, manifest.total_bytes());
            Ok(PathBuf::from(&manifest.name))
        }

        fn installed(&self, _name: &str) -> Option<PathBuf> {
            None
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flamewm-voice-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn setup_runs_each_step_in_order_and_marks_ready() {
        let dir = scratch("order");
        let mut runner = FakeRunner::default();
        let mut store = FakeStore::default();
        let mut progress = Vec::new();
        let model = setup(
            &dir,
            &mut runner,
            &mut store,
            &CancelToken::new(),
            &mut |p, _| progress.push(p),
        )
        .expect("setup");

        assert_eq!(model, dir.join("models/tts-phonon-local"));
        assert_eq!(runner.calls.len(), 6, "{:?}", runner.calls);
        assert!(
            runner.calls[0].starts_with("python3 -c import sys"),
            "{:?}",
            runner.calls
        );
        assert!(
            runner.calls[1].starts_with("python3 -c import ensurepip"),
            "{:?}",
            runner.calls
        );
        assert!(
            runner.calls[2].starts_with("python3 -m venv "),
            "{}",
            runner.calls[0]
        );
        assert!(
            runner.calls[3].ends_with("--index-url https://download.pytorch.org/whl/cpu torch")
        );
        assert!(runner.calls[4].ends_with("install --quiet ptts fermion-research"));
        assert!(runner.calls[5].starts_with("env FERMION_CACHE_DIR="));
        assert!(runner.calls[5].ends_with("phonon-2 transcribe --download-only phonon-2"));
        assert_eq!(store.fetches, 1);
        assert!(progress.windows(2).all(|w| w[0] <= w[1]), "{progress:?}");
        assert_eq!(progress.last(), Some(&100));
        assert!(ready_model(&dir).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_runtime_install_names_the_step_and_stays_not_ready() {
        let dir = scratch("fail");
        let mut runner = FakeRunner {
            fail_on: Some("ptts"),
            ..FakeRunner::default()
        };
        let mut store = FakeStore::default();
        let error = setup(
            &dir,
            &mut runner,
            &mut store,
            &CancelToken::new(),
            &mut |_, _| {},
        )
        .expect_err("pip failure");

        let AssistantError::Io(message) = error else {
            panic!("expected Io, got {error:?}")
        };
        assert!(
            message.starts_with("installing the speech runtimes failed:"),
            "{message}"
        );
        assert!(
            message.contains("ptts exited 1. Check the network"),
            "{message}"
        );
        assert!(message.contains("pypi.org"), "{message}");
        assert_eq!(store.fetches, 0, "no model download after a failed install");
        assert!(ready_model(&dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_failure_is_reported_and_not_ready() {
        let dir = scratch("model");
        let mut runner = FakeRunner::default();
        let mut store = FakeStore {
            fail: true,
            ..FakeStore::default()
        };
        let error = setup(
            &dir,
            &mut runner,
            &mut store,
            &CancelToken::new(),
            &mut |_, _| {},
        )
        .expect_err("download failure");
        assert!(
            matches!(&error, AssistantError::Io(m) if m.starts_with("downloading the voice model failed")),
            "{error:?}"
        );
        assert!(ready_model(&dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancellation_is_not_rewritten_as_a_step_failure() {
        let result = step(
            "installing PyTorch",
            NET_HINT,
            Err(AssistantError::Cancelled),
        );
        assert_eq!(result, Err(AssistantError::Cancelled));
    }

    #[test]
    fn rejects_a_voice_directory_with_spaces_before_running_anything() {
        let dir = scratch("with space").join("a b");
        let mut runner = FakeRunner::default();
        let mut store = FakeStore::default();
        let error = setup(
            &dir,
            &mut runner,
            &mut store,
            &CancelToken::new(),
            &mut |_, _| {},
        )
        .expect_err("spaces");
        assert!(matches!(error, AssistantError::Config(_)));
        assert_eq!(runner.calls.len(), 0);
    }

    #[test]
    fn apply_defaults_fills_only_unset_commands_after_setup() {
        let dir = scratch("defaults");
        setup(
            &dir,
            &mut FakeRunner::default(),
            &mut FakeStore::default(),
            &CancelToken::new(),
            &mut |_, _| {},
        )
        .expect("setup");

        let mut cfg = SpeechConfig::default();
        apply_defaults(&mut cfg, &dir);
        assert_eq!(
            cfg.transcribe.as_deref(),
            Some(path_arg(&dir.join("bin/transcribe")).as_str())
        );
        assert_eq!(
            cfg.synthesize.as_deref(),
            Some(format!("{} {{model}}", path_arg(&dir.join("bin/speak"))).as_str())
        );

        let mut custom = SpeechConfig {
            transcribe: Some("my-stt".into()),
            ..SpeechConfig::default()
        };
        apply_defaults(&mut custom, &dir);
        assert_eq!(custom.transcribe.as_deref(), Some("my-stt"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_defaults_is_a_no_op_before_setup() {
        let dir = scratch("unready");
        let mut cfg = SpeechConfig::default();
        apply_defaults(&mut cfg, &dir);
        assert_eq!(cfg, SpeechConfig::default());
    }

    #[test]
    fn wrappers_call_the_venv_runtimes_with_the_stdin_stdout_contract() {
        let dir = scratch("wrappers");
        setup(
            &dir,
            &mut FakeRunner::default(),
            &mut FakeStore::default(),
            &CancelToken::new(),
            &mut |_, _| {},
        )
        .expect("setup");
        let speak = fs::read_to_string(dir.join("bin/speak")).expect("speak");
        let transcribe = fs::read_to_string(dir.join("bin/transcribe")).expect("transcribe");
        assert!(
            speak.contains("venv/bin/ptts")
                && speak.contains("-o \"$work/out.wav\"")
                && speak.contains("cat \"$work/out.wav\"")
        );
        assert!(
            transcribe.contains("venv/bin/phonon-2") && transcribe.contains("FERMION_CACHE_DIR=")
        );
        let mode = fs::metadata(dir.join("bin/speak"))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_setup_is_refused_while_the_lock_is_held() {
        let dir = scratch("busy");
        fs::create_dir_all(&dir).expect("dir");
        let held = SetupLock::acquire(&dir).expect("first lock");
        let mut runner = FakeRunner::default();
        let mut store = FakeStore::default();
        let error = setup(
            &dir,
            &mut runner,
            &mut store,
            &CancelToken::new(),
            &mut |_, _| {},
        )
        .expect_err("busy");
        assert_eq!(error, AssistantError::Io(SETUP_BUSY.into()));
        assert!(
            runner.calls.is_empty() && store.fetches == 0,
            "no work while busy"
        );
        drop(held);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_finished_setup_is_not_repeated() {
        let dir = scratch("idempotent");
        setup(
            &dir,
            &mut FakeRunner::default(),
            &mut FakeStore::default(),
            &CancelToken::new(),
            &mut |_, _| {},
        )
        .expect("first setup");
        let mut runner = FakeRunner::default();
        let mut store = FakeStore::default();
        let model = setup(
            &dir,
            &mut runner,
            &mut store,
            &CancelToken::new(),
            &mut |_, _| {},
        )
        .expect("second setup");
        assert_eq!(model, dir.join("models/tts-phonon-local"));
        assert!(runner.calls.is_empty(), "{:?}", runner.calls);
        assert_eq!(store.fetches, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Real install, real model downloads and real synthesis and transcription through the wrappers.
    /// Run with `FLAMEWM_VOICE_LIVE_DIR=<scratch dir without spaces>` and `--ignored`.
    fn sha_hex(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        hasher.hex()
    }

    #[test]
    fn preflight_uses_the_stdlib_venv_when_ensurepip_is_present() {
        let mut runner = FakeRunner::default();
        let route = preflight(&mut runner, &CancelToken::new()).expect("route");
        assert_eq!(route, VenvRoute::Stdlib);
        assert_eq!(runner.calls.len(), 2, "{:?}", runner.calls);
    }

    #[test]
    fn preflight_without_ensurepip_chooses_the_bootstrap_route_without_root() {
        let mut runner = FakeRunner {
            fail_on: Some("import ensurepip"),
            ..FakeRunner::default()
        };
        let route = preflight(&mut runner, &CancelToken::new()).expect("route");
        assert_eq!(route, VenvRoute::Bootstrap);
        assert!(
            runner
                .calls
                .iter()
                .all(|c| !c.contains("sudo") && !c.contains("apt"))
        );
    }

    #[test]
    fn preflight_names_the_one_fix_when_python3_is_missing_or_too_old() {
        for needle in ["sys.version_info", "python3"] {
            let mut runner = FakeRunner {
                fail_on: Some(needle),
                ..FakeRunner::default()
            };
            let error = preflight(&mut runner, &CancelToken::new()).expect_err("must fail");
            let text = error.to_string();
            assert!(text.contains("checking python3 failed"), "{text}");
            assert!(text.contains("sudo apt install python3"), "{text}");
            assert_eq!(runner.calls.len(), 1, "stops at the version probe");
        }
    }

    #[test]
    fn bootstrap_route_creates_an_empty_venv_then_installs_pinned_pip() {
        let dir = scratch("bootstrap-ok");
        fs::create_dir_all(&dir).expect("dir");
        let venv = dir.join("venv");
        let script_bytes = b"pinned get-pip stand-in".to_vec();
        let sha = sha_hex(&script_bytes);
        let mut runner = FakeRunner {
            payload: Some(script_bytes),
            ..FakeRunner::default()
        };
        create_venv(
            &mut runner,
            &CancelToken::new(),
            &dir,
            &venv,
            VenvRoute::Bootstrap,
            &sha,
        )
        .expect("bootstrap");
        assert_eq!(runner.calls.len(), 3, "{:?}", runner.calls);
        assert!(
            runner.calls[0].starts_with("python3 -m venv --without-pip "),
            "{:?}",
            runner.calls
        );
        assert!(
            runner.calls[1]
                .starts_with("curl -fsSL --connect-timeout 15 --max-time 300 --proto =https "),
            "{:?}",
            runner.calls
        );
        assert!(runner.calls[1].ends_with(GET_PIP_URL), "{:?}", runner.calls);
        assert!(
            runner.calls[2].ends_with("get-pip.py --quiet"),
            "{:?}",
            runner.calls
        );
        assert!(
            !dir.join(GET_PIP_FILE).exists(),
            "the bootstrap script is removed after use"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bootstrap_refuses_a_script_that_does_not_match_the_pin() {
        let dir = scratch("bootstrap-bad");
        fs::create_dir_all(&dir).expect("dir");
        let venv = dir.join("venv");
        let mut runner = FakeRunner {
            payload: Some(b"tampered".to_vec()),
            ..FakeRunner::default()
        };
        let error = create_venv(
            &mut runner,
            &CancelToken::new(),
            &dir,
            &venv,
            VenvRoute::Bootstrap,
            GET_PIP_SHA256,
        )
        .expect_err("checksum must fail");
        assert!(
            matches!(error, AssistantError::ChecksumMismatch(_)),
            "{error:?}"
        );
        assert_eq!(
            runner.calls.len(),
            2,
            "pip is never run from an unverified script"
        );
        assert!(!dir.join(GET_PIP_FILE).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "live: installs runtimes and downloads models; set FLAMEWM_VOICE_LIVE_DIR"]
    fn live_setup_round_trips_a_phrase_through_the_wrappers() {
        let Some(dir) = std::env::var_os("FLAMEWM_VOICE_LIVE_DIR").map(PathBuf::from) else {
            return;
        };
        let cancel = CancelToken::new();
        let mut store = DiskModelStore::new(dir.join("models"), CurlFetcher::default());
        let model = setup(
            &dir,
            &mut SystemRunner,
            &mut store,
            &cancel,
            &mut |p, label| eprintln!("{p}% {label}"),
        )
        .expect("setup");

        let mut cfg = SpeechConfig::default();
        apply_defaults(&mut cfg, &dir);
        let model_arg = model.to_string_lossy().into_owned();
        let mut runner = SystemRunner;
        let synth = expand(
            cfg.synthesize.as_deref().expect("synth"),
            &[("model", &model_arg)],
        )
        .expect("expand");
        let wav = runner
            .run(&synth, b"Voice setup works on this machine.", &cancel)
            .expect("synthesize");
        assert!(
            wav.starts_with(b"RIFF") && wav.len() > 1000,
            "not a WAV: {} bytes",
            wav.len()
        );

        let stt = expand(
            cfg.transcribe.as_deref().expect("stt"),
            &[("model", &model_arg)],
        )
        .expect("expand");
        let text = runner.run(&stt, &wav, &cancel).expect("transcribe");
        let text = String::from_utf8_lossy(&text).to_lowercase();
        assert!(text.contains("voice setup works"), "transcript: {text}");
    }
}
