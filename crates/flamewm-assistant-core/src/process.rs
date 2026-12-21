//! External command seam for speech. Commands come from a plain config file as whitespace-split
//! templates (no shell). Every process is cancellable and killed on cancel.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::{AssistantError, CancelToken};

/// Runs an argv with bytes on stdin and returns stdout. Implementations must return
/// `AssistantError::Cancelled` promptly once `cancel` is set, and must not run a shell.
pub trait ProcessRunner: Send {
    fn run(
        &mut self,
        argv: &[String],
        stdin: &[u8],
        cancel: &CancelToken,
    ) -> Result<Vec<u8>, AssistantError>;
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
        let mut out = child.stdout.take();
        let mut err = child.stderr.take();
        let stdout = thread::spawn(move || read_capped(out.take(), MAX_STDOUT_BYTES));
        let stderr = thread::spawn(move || read_capped(err.take(), MAX_STDERR_BYTES));
        let status = wait_or_cancel(&mut child, cancel)?;
        let bytes = stdout.join().unwrap_or_default();
        let message = String::from_utf8_lossy(&stderr.join().unwrap_or_default())
            .trim()
            .to_owned();
        if status.success() {
            Ok(bytes)
        } else {
            let detail = if message.is_empty() {
                String::new()
            } else {
                format!(": {message}")
            };
            Err(AssistantError::Io(format!(
                "{program} exited with {status}{detail}"
            )))
        }
    }
}

fn spawn(argv: &[String]) -> Result<Child, AssistantError> {
    let program = &argv[0];
    Command::new(program)
        .args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => AssistantError::NotConfigured(format!(
                "{program} was not found; it is an optional external command"
            )),
            _ => AssistantError::Io(format!("{program}: {error}")),
        })
}

/// Most output kept from a one-shot command (audio or text); a runaway command cannot exhaust RAM.
const MAX_STDOUT_BYTES: u64 = 256 * 1024 * 1024;
/// Most stderr kept; it only feeds a one-line error message.
const MAX_STDERR_BYTES: u64 = 64 * 1024;

/// Reads at most `cap` bytes, then discards the rest so the child never blocks on a full pipe.
fn read_capped(pipe: Option<impl Read>, cap: u64) -> Vec<u8> {
    let mut buf = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = (&mut pipe).take(cap).read_to_end(&mut buf);
        let _ = std::io::copy(&mut pipe, &mut std::io::sink());
    }
    buf
}

fn wait_or_cancel(
    child: &mut Child,
    cancel: &CancelToken,
) -> Result<std::process::ExitStatus, AssistantError> {
    // Exponential backoff from the first probe to a coarse cap: a long-running
    // command costs a few wakes per second instead of fifty, and a cancel is
    // still noticed within one cap.
    let mut pause = Duration::from_millis(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            // A failed poll must not leave the child running and unreaped.
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(AssistantError::Io(error.to_string()));
            }
        }
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(AssistantError::Cancelled);
        }
        thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    }
}

/// A microphone capture in progress. Raw signed 16-bit little-endian PCM from the command's stdout.
pub struct Recording {
    child: Child,
    /// Taken by `finish`; `Drop` cannot move it out, so it is an `Option`.
    reader: Option<JoinHandle<Vec<u8>>>,
}

/// Longest capture kept: ten minutes of 16 kHz mono S16 PCM (about 19 MB). Later audio is drained
/// and discarded so the capture command never blocks on a full pipe, and memory stays bounded.
const MAX_RECORDING_BYTES: u64 = 16_000 * 2 * 60 * 10;

/// Starts a capture command. Stop it with [`Recording::finish`].
pub fn start_recording(argv: &[String]) -> Result<Recording, AssistantError> {
    let mut child = spawn(argv)?;
    drop(child.stdin.take());
    let mut out = child.stdout.take();
    let reader = thread::spawn(move || read_capped(out.take(), MAX_RECORDING_BYTES));
    Ok(Recording {
        child,
        reader: Some(reader),
    })
}

/// A recording dropped without `finish` (the window closed mid-capture) must not leave the capture
/// command running and unreaped: `Child` neither kills nor waits on drop. After `finish` the child is
/// already reaped, so both calls are harmless. The reader thread ends when the killed child's stdout
/// closes.
impl Drop for Recording {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Recording {
    /// Stops capture and returns the samples recorded so far.
    #[must_use]
    pub fn finish(mut self) -> Vec<i16> {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let bytes = self
            .reader
            .take()
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default();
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
        assert_eq!(read_capped(Some(&data[..]), 4), vec![7u8; 4]);
        assert_eq!(read_capped(None::<&[u8]>, 4), Vec::<u8>::new());
    }
}
