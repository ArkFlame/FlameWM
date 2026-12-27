//! External command seam for speech. Commands come from a plain config file as whitespace-split
//! templates (no shell). Every process is cancellable and killed on cancel.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    mpsc::{self, Receiver, RecvTimeoutError},
    Arc, Mutex, PoisonError,
};
use std::thread;
use std::time::{Duration, Instant};

use crate::{AssistantError, CancelToken};
use flamewm_api::child_wait;
use rustix::process::{kill_process_group, Pid, Signal};

/// Longest a pipe reader may keep draining after its child has exited or been killed. Output the
/// child wrote before exiting is already in the kernel pipe buffer and drains in microseconds, so a
/// reader still running past this point means a descendant (a `sh -c` background job, a helper
/// daemon) inherited the write end and EOF will never come. Callers stop waiting then instead of
/// blocking forever, and the stuck reader thread ends on its own when that descendant exits.
const PIPE_DRAIN_GRACE: Duration = Duration::from_secs(3);

/// Runs an argv with bytes on stdin and returns stdout. Implementations must return
/// `AssistantError::Cancelled` promptly once `cancel` is set, and must not run a shell.
pub trait ProcessRunner: Send {
    fn run(
        &mut self,
        argv: &[String],
        stdin: &[u8],
        cancel: &CancelToken,
    ) -> Result<Vec<u8>, AssistantError>;

    /// [`run`](Self::run) with stdout kept to `max_stdout` bytes; the rest is drained and dropped.
    /// Callers pass the cap for their use. The default ignores the cap, for runners that do not
    /// read stdout.
    fn run_capped(
        &mut self,
        argv: &[String],
        stdin: &[u8],
        cancel: &CancelToken,
        _max_stdout: u64,
    ) -> Result<Vec<u8>, AssistantError> {
        self.run(argv, stdin, cancel)
    }

    /// [`run_capped`](Self::run_capped) that gives up once `limit` has passed: the process tree is
    /// killed and `AssistantError::Timeout` returned. The default ignores the limit, for runners
    /// that cannot time out.
    fn run_capped_timed(
        &mut self,
        argv: &[String],
        stdin: &[u8],
        cancel: &CancelToken,
        max_stdout: u64,
        _limit: Duration,
    ) -> Result<Vec<u8>, AssistantError> {
        self.run_capped(argv, stdin, cancel, max_stdout)
    }
}

/// Substitutes `{name}` placeholders token by token. Errors on an empty template or an
/// unknown placeholder, so a typo fails loudly instead of running with a literal `{model}`.
pub fn expand(template: &str, vars: &[(&str, &str)]) -> Result<Vec<String>, AssistantError> {
    let argv: Vec<String> = template
        .split_whitespace()
        .map(|token| {
            let mut out = token.to_owned();
            for (name, value) in vars {
                out = out.replace(&format!("{{{name}}}"), value);
            }
            out
        })
        .collect();
    if argv.is_empty() {
        return Err(AssistantError::NotConfigured(
            "external command template is empty".into(),
        ));
    }
    if let Some(token) = argv.iter().find(|t| t.contains('{') && t.contains('}')) {
        return Err(AssistantError::Config(format!(
            "unknown placeholder in command: {token}"
        )));
    }
    Ok(argv)
}

/// Runs real processes. Missing programs map to `NotConfigured` so the UI can explain them.
#[derive(Debug, Default)]
pub struct SystemRunner;

impl ProcessRunner for SystemRunner {
    fn run(
        &mut self,
        argv: &[String],
        stdin: &[u8],
        cancel: &CancelToken,
    ) -> Result<Vec<u8>, AssistantError> {
        self.run_capped(argv, stdin, cancel, MAX_STDOUT_BYTES)
    }

    fn run_capped(
        &mut self,
        argv: &[String],
        stdin: &[u8],
        cancel: &CancelToken,
        max_stdout: u64,
    ) -> Result<Vec<u8>, AssistantError> {
        run_bounded(argv, stdin, cancel, max_stdout, None)
    }

    fn run_capped_timed(
        &mut self,
        argv: &[String],
        stdin: &[u8],
        cancel: &CancelToken,
        max_stdout: u64,
        limit: Duration,
    ) -> Result<Vec<u8>, AssistantError> {
        run_bounded(argv, stdin, cancel, max_stdout, Some(limit))
    }
}

/// Runs `argv` with `stdin` and keeps at most `max_stdout` bytes of its stdout. With a `limit`, the
/// process tree is killed and `Timeout` returned when the limit passes before the process exits.
fn run_bounded(
    argv: &[String],
    stdin: &[u8],
    cancel: &CancelToken,
    max_stdout: u64,
    limit: Option<Duration>,
) -> Result<Vec<u8>, AssistantError> {
    let program = argv
        .first()
        .ok_or_else(|| AssistantError::NotConfigured("empty command".into()))?;
    if cancel.is_cancelled() {
        return Err(AssistantError::Cancelled);
    }
    let mut child = spawn(argv)?;
    if let Some(mut pipe) = child.stdin.take() {
        // The writer is detached: a child that exits early or is killed breaks the pipe.
        let payload = stdin.to_vec();
        thread::spawn(move || {
            let _ = pipe.write_all(&payload);
        });
    }
    let (stdout, stdout_done) = spawn_reader(child.stdout.take(), max_stdout);
    let (stderr, stderr_done) = spawn_reader(child.stderr.take(), MAX_STDERR_BYTES);
    let deadline = limit.map(|limit| Instant::now() + limit);
    let status = wait_or_cancel(&mut child, cancel, deadline)?;
    if !drained(&stdout_done) {
        // The grace ran out with the pipe still open, so a descendant of the group holds it.
        kill_group(&child);
        return Err(AssistantError::Io(format!(
            "{program} left its output open after exiting"
        )));
    }
    let bytes = take_kept(&stdout);
    if status.success() {
        // Stderr is only needed for the failure message, so a success never waits on it: a
        // background job that inherited stderr would otherwise add the full grace to every call.
        return Ok(bytes);
    }
    // A stuck stderr keeps whatever it has read so far; its holder is killed with the group.
    if !drained(&stderr_done) {
        kill_group(&child);
    }
    let message = String::from_utf8_lossy(&take_kept(&stderr))
        .trim()
        .to_owned();
    let detail = if message.is_empty() {
        String::new()
    } else {
        format!(": {message}")
    };
    Err(AssistantError::Io(format!(
        "{program} exited with {status}{detail}"
    )))
}

/// Starts `argv` as the leader of its own process group, so a cancel can kill the whole tree: a
/// wrapper script such as the speech `sh` scripts runs its runtime as a child, which a plain kill
/// of the wrapper would orphan.
fn spawn(argv: &[String]) -> Result<Child, AssistantError> {
    let program = &argv[0];
    Command::new(program)
        .args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => AssistantError::NotConfigured(format!(
                "{program} was not found; it is an optional external command"
            )),
            _ => AssistantError::Io(format!("{program}: {error}")),
        })
}

/// SIGKILL to the child's process group. The child leads the group (spawned with `process_group(0)`),
/// so the parent's group is never the target. An unreaped leader is always safe to pass. The two
/// drain-failure calls in `run_capped` run after `wait_or_cancel` has reaped the leader: the group id
/// stays reserved only while a member lives, so those calls rely on the still-open pipe, which a
/// group member holds. A descendant that left the group (setsid) can leave no member, and then the
/// pid could be reused by an unrelated group leader before the kill. That window is narrow but real.
fn kill_group(child: &Child) {
    let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
}

/// Kills the child's process group, then the child, and reaps it. Errors are ignored: the process
/// may already have exited.
fn kill_tree(child: &mut Child) {
    kill_group(child);
    let _ = child.kill();
    let _ = child.wait();
}

/// Default stdout cap for [`ProcessRunner::run`] (setup and synthesis, which return WAV bytes). Uses
/// with a known small output pass their own cap to [`ProcessRunner::run_capped`].
const MAX_STDOUT_BYTES: u64 = 256 * 1024 * 1024;
/// Most stderr kept; it only feeds a one-line error message.
const MAX_STDERR_BYTES: u64 = 64 * 1024;

/// Starts a detached reader for one child pipe. The bytes it keeps land in the returned shared
/// buffer as they arrive, so a caller that stops waiting still sees what was read. The receiver
/// disconnects once the reader has stopped (EOF or a read error).
fn spawn_reader(
    pipe: Option<impl Read + Send + 'static>,
    cap: u64,
) -> (Arc<Mutex<Vec<u8>>>, Receiver<()>) {
    let kept = Arc::new(Mutex::new(Vec::new()));
    let (done_tx, done_rx) = mpsc::channel();
    let sink = Arc::clone(&kept);
    thread::spawn(move || {
        read_capped(pipe, cap, &sink);
        drop(done_tx);
    });
    (kept, done_rx)
}

/// Waits up to [`PIPE_DRAIN_GRACE`] for a reader to reach EOF. `false` means it is still running,
/// which only happens when a descendant still holds the pipe open.
fn drained(done: &Receiver<()>) -> bool {
    matches!(
        done.recv_timeout(PIPE_DRAIN_GRACE),
        Err(RecvTimeoutError::Disconnected)
    )
}

/// Takes the bytes a reader has kept so far.
fn take_kept(kept: &Mutex<Vec<u8>>) -> Vec<u8> {
    std::mem::take(&mut *kept.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Keeps at most `cap` bytes from `pipe` in `kept`, then discards the rest so the child never
/// blocks on a full pipe.
fn read_capped(pipe: Option<impl Read>, cap: u64, kept: &Mutex<Vec<u8>>) {
    let Some(mut pipe) = pipe else {
        return;
    };
    let mut chunk = [0_u8; 8192];
    let mut remaining = cap;
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => return,
            Ok(read) => {
                let keep = read.min(usize::try_from(remaining).unwrap_or(usize::MAX));
                if keep > 0 {
                    kept.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .extend_from_slice(&chunk[..keep]);
                    remaining -= keep as u64;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// Waits for `child` and returns its status. A cancel or a passed `deadline` kills the tree first.
fn wait_or_cancel(
    child: &mut Child,
    cancel: &CancelToken,
    deadline: Option<Instant>,
) -> Result<std::process::ExitStatus, AssistantError> {
    // Exponential backoff from the first probe to a coarse cap: a long-running
    // command costs a few wakes per second instead of fifty, and a cancel is
    // still noticed within one cap.
    let mut pause = Duration::from_millis(5);
    // The pidfd wakes the loop at the child's exit; the pause still bounds cancel checks.
    let pidfd = child_wait::pidfd(child);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            // A failed poll must not leave the child running and unreaped.
            Err(error) => {
                kill_tree(child);
                return Err(AssistantError::Io(error.to_string()));
            }
        }
        if cancel.is_cancelled() {
            kill_tree(child);
            return Err(AssistantError::Cancelled);
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            kill_tree(child);
            return Err(AssistantError::Timeout);
        }
        child_wait::park(pidfd.as_ref(), pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    }
}

/// A microphone capture in progress. Raw signed 16-bit little-endian PCM from the command's stdout.
pub struct Recording {
    child: Child,
    kept: Arc<Mutex<Vec<u8>>>,
    done: Receiver<()>,
}

/// Longest capture kept: ten minutes of 16 kHz mono S16 PCM (about 19 MB). Later audio is drained
/// and discarded so the capture command never blocks on a full pipe, and memory stays bounded.
const MAX_RECORDING_BYTES: u64 = 16_000 * 2 * 60 * 10;

/// Starts a capture command. Stop it with [`Recording::finish`].
pub fn start_recording(argv: &[String]) -> Result<Recording, AssistantError> {
    let mut child = spawn(argv)?;
    drop(child.stdin.take());
    let (kept, done) = spawn_reader(child.stdout.take(), MAX_RECORDING_BYTES);
    Ok(Recording { child, kept, done })
}

/// A recording dropped without `finish` (the window closed mid-capture) must not leave the capture
/// command running and unreaped: `Child` neither kills nor waits on drop. `finish` reaps the child, and
/// a reaped pid is never signalled again (its number could belong to another process by then). The
/// reader thread ends when the killed child's stdout closes.
impl Drop for Recording {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            kill_tree(&mut self.child);
        }
    }
}

impl Recording {
    /// Stops capture and returns the samples recorded so far. Waits at most [`PIPE_DRAIN_GRACE`]
    /// for the reader; if a descendant still holds the pipe, the samples read up to then are
    /// returned.
    #[must_use]
    pub fn finish(mut self) -> Vec<i16> {
        kill_tree(&mut self.child);
        drained(&self.done);
        let bytes = take_kept(&self.kept);
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect()
    }
}

/// Largest speech config accepted; a real file is a few lines.
const MAX_CONFIG_BYTES: u64 = 64 * 1024;

/// Command templates from `$XDG_CONFIG_HOME/flamewm/assistant-speech.conf`.
///
/// Format: `key = command` per line, `#` starts a comment. Keys: `record_command`
/// (default `arecord -q -t raw -f S16_LE -r 16000 -c 1`), `transcribe_command` (`{model}`),
/// `synthesize_command` (`{model}`, text on stdin, WAV on stdout), `play_command` (`{file}`).
/// Transcribe and synthesize have no default because no speech runtime is verified here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeechConfig {
    pub record: String,
    pub transcribe: Option<String>,
    pub synthesize: Option<String>,
    pub play: String,
}

impl Default for SpeechConfig {
    fn default() -> Self {
        Self {
            record: "arecord -q -t raw -f S16_LE -r 16000 -c 1".into(),
            transcribe: None,
            synthesize: None,
            play: "aplay -q {file}".into(),
        }
    }
}

impl SpeechConfig {
    /// Parses config text. Unknown keys are an error so typos do not silently disable a command.
    pub fn parse(text: &str) -> Result<Self, AssistantError> {
        let mut config = Self::default();
        for (number, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let (key, value) = line.split_once('=').ok_or_else(|| {
                AssistantError::Config(format!("line {}: expected key = command", number + 1))
            })?;
            let value = value.trim().to_owned();
            match key.trim() {
                "record_command" => config.record = value,
                "transcribe_command" => config.transcribe = Some(value),
                "synthesize_command" => config.synthesize = Some(value),
                "play_command" => config.play = value,
                other => return Err(AssistantError::Config(format!("unknown key: {other}"))),
            }
        }
        Ok(config)
    }

    /// Loads the config file. A missing file means defaults.
    pub fn load(path: &Path) -> Result<Self, AssistantError> {
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(AssistantError::Io(error.to_string())),
        };
        // Bounded read: an oversized file is refused before it is held in memory.
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| AssistantError::Io(error.to_string()))?;
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return Err(AssistantError::Config(format!(
                "config file is larger than {MAX_CONFIG_BYTES} bytes"
            )));
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| AssistantError::Io(format!("{}: not UTF-8", path.display())))?;
        Self::parse(&text)
    }
}

/// `$XDG_CONFIG_HOME/flamewm/assistant-speech.conf`, falling back to `~/.config`.
pub fn default_config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".config")))?;
    Some(base.join("flamewm").join("assistant-speech.conf"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_placeholders_and_rejects_unknown_ones() {
        let argv = expand(
            "tool --model {model} --out {file}",
            &[("model", "/m"), ("file", "/f.wav")],
        )
        .unwrap();
        assert_eq!(argv, ["tool", "--model", "/m", "--out", "/f.wav"]);
        assert!(matches!(
            expand("tool {modle}", &[("model", "/m")]),
            Err(AssistantError::Config(_))
        ));
        assert!(matches!(
            expand("   ", &[]),
            Err(AssistantError::NotConfigured(_))
        ));
    }

    #[test]
    fn load_refuses_an_oversized_config_and_reads_a_missing_one_as_defaults() {
        let dir = std::env::temp_dir().join(format!("flamewm-speech-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let big = dir.join("big.conf");
        fs::write(&big, vec![b'#'; (MAX_CONFIG_BYTES + 1) as usize]).expect("write");
        assert!(matches!(
            SpeechConfig::load(&big),
            Err(AssistantError::Config(_))
        ));
        assert_eq!(
            SpeechConfig::load(&dir.join("absent.conf")).expect("defaults"),
            SpeechConfig::default()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_defaults_and_rejects_unknown_keys() {
        let config =
            SpeechConfig::parse("# c\ntranscribe_command = stt --model {model}\n").unwrap();
        assert_eq!(config.transcribe.as_deref(), Some("stt --model {model}"));
        assert_eq!(config.synthesize, None);
        assert_eq!(config.record, SpeechConfig::default().record);
        assert!(matches!(
            SpeechConfig::parse("speak = x"),
            Err(AssistantError::Config(_))
        ));
        assert!(matches!(
            SpeechConfig::parse("no equals"),
            Err(AssistantError::Config(_))
        ));
    }

    #[test]
    fn cancel_kills_a_running_process_promptly() {
        let cancel = CancelToken::new();
        let stopper = cancel.clone();
        let argv = vec!["sleep".to_owned(), "30".to_owned()];
        let canceller = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            stopper.cancel();
        });
        let started = std::time::Instant::now();
        let result = SystemRunner.run(&argv, b"", &cancel);
        canceller.join().unwrap();
        assert_eq!(result, Err(AssistantError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn timed_run_kills_a_command_that_outlives_its_limit() {
        let argv = vec!["sleep".to_owned(), "30".to_owned()];
        let started = std::time::Instant::now();
        let result = SystemRunner.run_capped_timed(
            &argv,
            b"",
            &CancelToken::new(),
            1024,
            Duration::from_millis(200),
        );
        assert_eq!(result, Err(AssistantError::Timeout));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn missing_program_is_not_configured() {
        let argv = vec!["flamewm-no-such-command-xyz".to_owned()];
        let result = SystemRunner.run(&argv, b"", &CancelToken::new());
        assert!(matches!(result, Err(AssistantError::NotConfigured(_))));
    }

    #[test]
    fn recording_returns_samples_written_before_finish() {
        // printf emits two little-endian samples (1 and -2), then the process idles until killed.
        let argv = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            r"printf '\001\000\376\377'; sleep 30".to_owned(),
        ];
        let recording = start_recording(&argv).unwrap();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(recording.finish(), vec![1, -2]);
    }

    #[test]
    fn read_capped_keeps_only_the_cap_and_drains_the_rest() {
        let data = [7u8; 10];
        let kept = Mutex::new(Vec::new());
        read_capped(Some(&data[..]), 4, &kept);
        assert_eq!(take_kept(&kept), vec![7u8; 4]);
        read_capped(None::<&[u8]>, 4, &kept);
        assert_eq!(take_kept(&kept), Vec::<u8>::new());
    }

    #[test]
    fn run_does_not_wait_forever_for_a_descendant_holding_stdout() {
        // The shell exits at once, but its background `sleep` keeps the stdout pipe open.
        let argv = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            "sleep 10 & echo ok".to_owned(),
        ];
        let started = std::time::Instant::now();
        let result = SystemRunner.run(&argv, b"", &CancelToken::new());
        assert!(matches!(result, Err(AssistantError::Io(_))));
        assert!(started.elapsed() < Duration::from_secs(9));
    }
}
