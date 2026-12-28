//! One-shot, native system summary. No polling, subprocesses, or shell interpolation.
//! The same code serves the `flamefetch` command and `FlameWM` Terminal's initial shell.
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const BUILTIN_LOGO: &str = include_str!("../../../assets/flamefetch/logo.txt");
const COMPACT_LOGO: &str = include_str!("../../../assets/flamefetch/compact-logo.txt");
const IMAGE_LOGO: &[u8] = include_bytes!("../../../assets/web/flamewm-icon.svg");
/// Logo raster edge in pixels; displayed as `IMAGE_COLS` x `IMAGE_ROWS` cells (about 1:2 cell aspect).
const IMAGE_PIXELS: u32 = 256;
const IMAGE_COLS: u32 = 24;
const IMAGE_ROWS: u32 = 12;
const DEFAULT_MODULES: &[&str] = &[
    "os", "host", "kernel", "uptime", "packages", "shell", "display", "de", "wm", "terminal",
    "cpu", "gpu", "memory", "swap", "disk",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    Auto,
    Compact,
    Full,
}

#[derive(Clone, Debug)]
struct Config {
    startup: bool,
    logo: String,
    logo_color: String,
    key_color: String,
    layout: Layout,
    palette: bool,
    modules: Vec<String>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            startup: true,
            logo: "auto".into(),
            logo_color: "#EF4048".into(),
            key_color: "#EF4048".into(),
            layout: Layout::Auto,
            palette: true,
            modules: DEFAULT_MODULES.iter().map(|s| (*s).into()).collect(),
        }
    }
}
fn config_path() -> PathBuf {
    if let Some(base) = std::env::var_os("XDG_CONFIG_HOME") {
        PathBuf::from(base).join("flamewm/flamefetch.toml")
    } else {
        home().join(".config/flamewm/flamefetch.toml")
    }
}
fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}
fn dequote(text: &str) -> &str {
    text.trim()
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(text.trim())
}
fn parse_modules(text: &str) -> Vec<String> {
    text.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(dequote)
        .filter(|s| !s.is_empty() && s.len() <= 30)
        .take(32)
        .map(str::to_owned)
        .collect()
}
impl Config {
    fn load(path: &Path) -> Self {
        let mut config = Self::default();
        let Ok(raw) = fs::read_to_string(path) else {
            return config;
        };
        if raw.len() > 32 * 1024 {
            return config;
        }
        let mut collecting_modules = String::new();
        let mut in_modules = false;
        for line in raw.lines() {
            // A hash inside a quoted RGB value is data, not a TOML comment.
            let mut quoted = false;
            let cutoff = line
                .char_indices()
                .find_map(|(i, c)| {
                    if c == '"' {
                        quoted = !quoted;
                    }
                    (c == '#' && !quoted).then_some(i)
                })
                .unwrap_or(line.len());
            let line = line[..cutoff].trim();
            if in_modules {
                collecting_modules.push(' ');
                collecting_modules.push_str(line);
                if line.contains(']') {
                    config.modules = parse_modules(&collecting_modules);
                    collecting_modules.clear();
                    in_modules = false;
                }
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            match key {
                "startup" => {
                    if let Ok(v) = value.parse::<bool>() {
                        config.startup = v;
                    }
                }
                "palette" => {
                    if let Ok(v) = value.parse::<bool>() {
                        config.palette = v;
                    }
                }
                "logo" => config.logo = dequote(value).chars().take(512).collect(),
                "logo_color" => dequote(value).clone_into(&mut config.logo_color),
                "key_color" => dequote(value).clone_into(&mut config.key_color),
                "layout" => {
                    config.layout = match dequote(value) {
                        "full" => Layout::Full,
                        "compact" => Layout::Compact,
                        _ => Layout::Auto,
                    }
                }
                "modules" => {
                    if value.contains(']') {
                        config.modules = parse_modules(value);
                    } else {
                        in_modules = true;
                        collecting_modules.push_str(value);
                    }
                }
                _ => (),
            }
        }
        config
    }
}

/// Whether a newly opened interactive terminal should show its one-time summary.
#[must_use]
pub fn startup_enabled() -> bool {
    Config::load(&config_path()).startup
}

/// Run the fetch in the child's controlling PTY, then replace this process with the actual user shell.
/// No interactive shell config is modified; command-line `-e` sessions bypass this path entirely.
pub fn exec_shell(shell: &str, args: &[String]) -> ! {
    let _ = render(
        &mut io::stdout().lock(),
        &Config::load(&config_path()),
        true,
        true,
    );
    // A PTY alone does not force every shell to enable its interactive line editor.
    // Explicit interactive mode restores readline/ZLE history and Tab completion
    // when Flamefetch's one-shot exec wrapper replaces the initial shell.
    let interactive = args.is_empty()
        && matches!(
            Path::new(shell).file_name().and_then(|name| name.to_str()),
            Some("bash" | "zsh" | "fish" | "sh")
        );
    let mut command = Command::new(shell);
    if interactive {
        command.arg("-i");
    }
    let error = command.args(args).exec();
    eprintln!("flamewm-terminal: cannot execute shell {shell}: {error}");
    std::process::exit(127)
}

/// Invoked by a standalone `flamefetch` binary or the installed `FlameWM` multi-call link.
pub fn cli_main(args: impl IntoIterator<Item = String>) -> Result<(), String> {
    let mut config_file = config_path();
    let mut arguments = args.into_iter().peekable();
    let mut overrides: Vec<(String, String)> = Vec::new();
    while let Some(arg) = arguments.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!(
                    "flamefetch — native one-shot Linux system information\n  --no-logo     Hide logo\n  --logo VALUE  auto (image when supported), builtin, none, or ASCII file path\n  --layout auto|compact|full\n  --config PATH Configuration file\n  --no-color    Disable ANSI colors\n  --no-palette  Hide terminal color blocks\n  --version     Print version"
                );
                return Ok(());
            }
            "--version" | "-V" => {
                println!("flamefetch {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--no-logo" => overrides.push(("logo".into(), "none".into())),
            "--no-color" => overrides.push(("color".into(), "none".into())),
            "--no-palette" => overrides.push(("palette".into(), "false".into())),
            "--logo" | "--layout" | "--config" => {
                let value = arguments
                    .next()
                    .ok_or_else(|| format!("{arg} requires a value"))?;
                if arg == "--config" {
                    config_file = PathBuf::from(value);
                } else {
                    overrides.push((arg.trim_start_matches("--").into(), value));
                }
            }
            _ => return Err(format!("unknown option {arg}; use --help")),
        }
    }
    let mut config = Config::load(&config_file);
    let mut colored = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    for (key, value) in overrides {
        match key.as_str() {
            "logo" => config.logo = value,
            "palette" => config.palette = value == "true",
            "color" => colored = value != "none",
            "layout" => {
                config.layout = match value.as_str() {
                    "full" => Layout::Full,
                    "compact" => Layout::Compact,
                    "auto" => Layout::Auto,
                    _ => return Err("invalid layout".into()),
                }
            }
            _ => (),
        }
    }
    render(
        &mut io::stdout().lock(),
        &config,
        colored,
        io::stdout().is_terminal(),
    )
    .map_err(|e| e.to_string())
}

fn read_small(path: &str, max: usize) -> String {
    let Ok(file) = File::open(path) else {
        return String::new();
    };
    let mut data = Vec::new();
    let _ = file.take(max as u64).read_to_end(&mut data);
    String::from_utf8_lossy(&data).into_owned()
}
fn field(path: &str, key: &str) -> Option<String> {
    read_small(path, 16 * 1024).lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name == key).then(|| dequote(value).to_owned())
    })
}
fn mem_values() -> (u64, u64, u64, u64) {
    let mut vals = [0_u64; 4];
    for line in read_small("/proc/meminfo", 8192).lines() {
        if let Some((key, rest)) = line.split_once(':')
            && let Some(i) = ["MemTotal", "MemAvailable", "SwapTotal", "SwapFree"]
                .iter()
                .position(|s| *s == key)
        {
            vals[i] = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        }
    }
    (
        vals[0],
        vals[0].saturating_sub(vals[1]),
        vals[2],
        vals[2].saturating_sub(vals[3]),
    )
}
fn cpu_name() -> String {
    for line in read_small("/proc/cpuinfo", 128 * 1024).lines() {
        if let Some(v) = line.strip_prefix("model name") {
            return v.split_once(':').map_or("", |(_, s)| s.trim()).to_owned();
        }
    }
    String::new()
}
fn gpu_name() -> String {
    if let Ok(entries) = fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten().take(32) {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("card") || name.to_string_lossy().contains('-') {
                continue;
            }
            let vendor = fs::read_to_string(entry.path().join("device/vendor")).unwrap_or_default();
            let device = fs::read_to_string(entry.path().join("device/device")).unwrap_or_default();
            let maker = match vendor.trim() {
                "0x8086" => "Intel",
                "0x10de" => "NVIDIA",
                "0x1002" => "AMD",
                "0x1af4" => "Virtio",
                _ => "GPU",
            };
            if !vendor.is_empty() {
                return format!("{maker} {}", device.trim());
            }
        }
    }
    String::new()
}
fn package_count() -> String {
    let Ok(file) = File::open("/var/lib/dpkg/status") else {
        return "N/A".into();
    };
    format!("{} (dpkg)", count_installed(BufReader::new(file)))
}
/// Counts `Status: install ok installed` lines, reading at most 750 000 lines. One line buffer is reused for the whole
/// file, so a large status database costs no allocation per package record.
fn count_installed(mut reader: impl BufRead) -> u32 {
    const MARKER: &[u8] = b"Status: install ok installed";
    let mut line = Vec::with_capacity(128);
    let mut count = 0_u32;
    for _ in 0..750_000 {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line == MARKER {
            count += 1;
        }
    }
    count
}
fn disk() -> String {
    // statvfs is already provided by rustix in the FlameWM terminal's dependency set.
    if let Ok(stats) = rustix::fs::statvfs("/") {
        let total = stats.f_blocks.saturating_mul(stats.f_frsize);
        let free = stats.f_bavail.saturating_mul(stats.f_frsize);
        return format!(
            "{:.1} / {:.1} GiB",
            gb(total.saturating_sub(free)),
            gb(total)
        );
    }
    "N/A".into()
}
fn gb(bytes: u64) -> f64 {
    bytes as f64 / 1_073_741_824.0
}
fn uptime() -> String {
    let s = read_small("/proc/uptime", 80);
    let seconds = s
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0) as u64;
    format!(
        "{}d {}h {}m",
        seconds / 86400,
        (seconds / 3600) % 24,
        (seconds / 60) % 60
    )
}
fn kern() -> String {
    read_small("/proc/sys/kernel/osrelease", 256)
        .trim()
        .to_owned()
}
fn host() -> String {
    read_small("/sys/class/dmi/id/product_name", 256)
        .trim()
        .to_owned()
}
fn shell_name() -> String {
    std::env::var("SHELL")
        .unwrap_or_else(|_| "/bin/sh".into())
        .rsplit('/')
        .next()
        .unwrap_or("sh")
        .to_owned()
}
fn get_module(name: &str, memory: (u64, u64, u64, u64)) -> Option<(String, String)> {
    let (total, used, swap, swap_used) = memory;
    let result = match name {
        "os" => field("/etc/os-release", "PRETTY_NAME").unwrap_or_else(|| "Linux".into()),
        "host" => host(),
        "kernel" => kern(),
        "uptime" => uptime(),
        "packages" => package_count(),
        "shell" => shell_name(),
        "display" => std::env::var("DISPLAY").unwrap_or_default(),
        "de" | "wm" => "FlameWM".into(),
        "terminal" => "FlameWM Terminal".into(),
        "cpu" => cpu_name(),
        "gpu" => gpu_name(),
        "memory" => format!("{:.2} / {:.2} GiB", gb(used * 1024), gb(total * 1024)),
        "swap" => format!("{:.2} / {:.2} GiB", gb(swap_used * 1024), gb(swap * 1024)),
        "disk" => disk(),
        _ => return None,
    };
    (!result.is_empty()).then(|| (name.to_uppercase(), result))
}
fn truecolor(s: &str) -> Option<String> {
    let (r, g, b) = flamewm_api::color::parse_hex_rgb(s.trim())?;
    Some(format!("\x1b[38;2;{r};{g};{b}m"))
}
fn terminal_dimensions() -> (usize, usize) {
    if let Ok(size) = rustix::termios::tcgetwinsize(io::stdout().as_fd())
        && size.ws_col > 0
        && size.ws_row > 0
    {
        return (size.ws_col as usize, size.ws_row as usize);
    }
    let cols = std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .or_else(|| {
            std::env::var("FLAMEFETCH_COLUMNS")
                .ok()
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(100)
        .clamp(20, 400);
    (cols, 28)
}
fn logo_lines(config: &Config, cols: usize, rows: usize) -> Vec<String> {
    if config.logo == "none" {
        return Vec::new();
    }
    let raw = if matches!(config.logo.as_str(), "builtin" | "auto") {
        BUILTIN_LOGO.to_owned()
    } else {
        let path = Path::new(&config.logo);
        match fs::metadata(path) {
            Ok(meta) if meta.is_file() && meta.len() <= 32 * 1024 => {
                read_small(config.logo.as_str(), 32 * 1024)
            }
            _ => String::new(),
        }
    };
    let full: Vec<String> = raw
        .lines()
        .map(str::trim_end)
        .filter(|s| !s.is_empty())
        .take(64)
        .map(str::to_owned)
        .collect();
    let width = full.iter().map(|s| s.chars().count()).max().unwrap_or(0);
    let use_full = match config.layout {
        Layout::Full => true,
        Layout::Compact => false,
        Layout::Auto => width + 32 <= cols && full.len() + 3 <= rows,
    };
    if use_full {
        full
    } else if matches!(config.logo.as_str(), "builtin" | "auto") {
        COMPACT_LOGO.lines().map(str::to_owned).collect()
    } else {
        full
    }
}
/// Terminals that implement the kitty graphics protocol. `FlameWM` Terminal is not listed: it ignores APC strings.
fn kitty_graphics_supported(env: impl Fn(&str) -> Option<String>) -> bool {
    env("KITTY_WINDOW_ID").is_some()
        || env("TERM").is_some_and(|term| term == "xterm-kitty")
        || env("TERM_PROGRAM")
            .is_some_and(|program| matches!(program.as_str(), "ghostty" | "WezTerm"))
}
fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0_u32, |acc, (i, byte)| {
            acc | (u32::from(*byte) << (16 - 8 * i))
        });
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}
/// Kitty graphics protocol: raw RGBA, transmitted and displayed in 4096-byte base64 chunks.
fn kitty_image(width: u32, height: u32, rgba: &[u8]) -> String {
    let payload = base64(rgba);
    let mut out = String::with_capacity(payload.len() + 256);
    let mut chunks = payload.as_bytes().chunks(4096).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        if first {
            out.push_str(&format!(
                "\x1b_Ga=T,f=32,s={width},v={height},c={IMAGE_COLS},r={IMAGE_ROWS},q=2,m={more};"
            ));
            first = false;
        } else {
            out.push_str(&format!("\x1b_Gm={more};"));
        }
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push_str("\x1b\\");
    }
    out
}
/// The logo as an inline kitty image, or None when the terminal is not a supporting one or rasterizing fails.
fn logo_image(config: &Config, tty: bool, env: impl Fn(&str) -> Option<String>) -> Option<String> {
    if config.logo != "auto" || !tty || !kitty_graphics_supported(env) {
        return None;
    }
    let image = flamewm_image_core::svg::render(IMAGE_LOGO, IMAGE_PIXELS, IMAGE_PIXELS).ok()?;
    Some(kitty_image(image.width, image.height, &image.pixels))
}
fn render(writer: &mut impl Write, config: &Config, colored: bool, tty: bool) -> io::Result<()> {
    let memory = mem_values();
    let pairs: Vec<_> = config
        .modules
        .iter()
        .filter_map(|s| get_module(s, memory))
        .collect();
    let (width, rows) = terminal_dimensions();
    let image = logo_image(config, tty, |key| std::env::var(key).ok());
    let logo = if image.is_some() {
        Vec::new()
    } else {
        logo_lines(config, width, rows)
    };
    let max_logo_width = logo.iter().map(|s| s.chars().count()).max().unwrap_or(0);
    let side_by_side = !logo.is_empty() && width >= max_logo_width + 32;
    let (logo_ansi, key_ansi) = if colored {
        (
            truecolor(&config.logo_color).unwrap_or_default(),
            truecolor(&config.key_color).unwrap_or_default(),
        )
    } else {
        (String::new(), String::new())
    };
    let reset = if colored { "\x1b[0m" } else { "" };
    let header = format!(
        "{}@{}",
        std::env::var("USER").unwrap_or_default(),
        read_small("/proc/sys/kernel/hostname", 256).trim()
    );
    let info: Vec<String> = std::iter::once(format!("{key_ansi}{header}{reset}"))
        .chain(std::iter::once("--------------------------".into()))
        .chain(
            pairs
                .into_iter()
                .map(|(key, value)| format!("{key_ansi}{key}:{reset} {value}")),
        )
        .collect();
    if let Some(image) = image {
        writeln!(writer, "{image}")?;
        for line in info {
            writeln!(writer, "{line}")?;
        }
    } else if side_by_side {
        for row in 0..logo.len().max(info.len()) {
            let left = logo.get(row).map_or("", String::as_str);
            write!(
                writer,
                "{logo_ansi}{left}{reset}{:width$}",
                "",
                width = max_logo_width.saturating_sub(left.chars().count()) + 3
            )?;
            if let Some(right) = info.get(row) {
                write!(writer, "{right}")?;
            }
            writeln!(writer)?;
        }
    } else {
        for line in logo {
            writeln!(writer, "{logo_ansi}{line}{reset}")?;
        }
        for line in info {
            writeln!(writer, "{line}")?;
        }
    }
    if colored && config.palette && tty {
        let blocks = [40, 41, 42, 43, 44, 45, 46, 47];
        for bright in [false, true] {
            for code in blocks {
                write!(writer, "\x1b[{}m  ", code + if bright { 60 } else { 0 })?;
            }
            writeln!(writer, "\x1b[0m")?;
        }
    }
    writeln!(writer)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_logo_fits_terminal() {
        let c = Config::default();
        assert!(
            logo_lines(&c, 80, 28)
                .iter()
                .map(|s| s.chars().count())
                .max()
                .unwrap()
                < 32
        );
    }
    #[test]
    fn no_logo_preserves_data() {
        let c = Config {
            logo: "none".into(),
            palette: false,
            ..Config::default()
        };
        let mut output = Vec::new();
        render(&mut output, &c, false, false).unwrap();
        let out = String::from_utf8(output).unwrap();
        assert!(out.contains("OS:") && !out.contains("\x1b["));
    }
    #[test]
    fn counts_installed_records_with_lf_crlf_and_no_final_newline() {
        let status = b"Package: a\nStatus: install ok installed\n\nPackage: b\nStatus: deinstall ok config-files\n\nPackage: c\r\nStatus: install ok installed\r\n\nPackage: d\nStatus: install ok installed";
        assert_eq!(count_installed(&status[..]), 3);
        assert_eq!(count_installed(&b""[..]), 0);
    }
    #[test]
    fn base64_matches_rfc4648_padding() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
        assert_eq!(base64(b""), "");
    }
    #[test]
    fn kitty_protocol_is_selected_only_for_supporting_terminals() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert!(kitty_graphics_supported(env(&[("KITTY_WINDOW_ID", "3")])));
        assert!(kitty_graphics_supported(env(&[("TERM", "xterm-kitty")])));
        assert!(kitty_graphics_supported(env(&[(
            "TERM_PROGRAM",
            "ghostty"
        )])));
        assert!(!kitty_graphics_supported(env(&[
            ("TERM_PROGRAM", "FlameWM"),
            ("TERM", "xterm-256color")
        ])));
        assert!(!kitty_graphics_supported(env(&[])));
    }
    #[test]
    fn kitty_image_is_chunked_with_continuation_flags() {
        let out = kitty_image(2, 2, &[0_u8; 4000]);
        let frames: Vec<&str> = out.split("\x1b\\").filter(|f| !f.is_empty()).collect();
        assert_eq!(frames.len(), 2);
        assert!(frames[0].starts_with("\x1b_Ga=T,f=32,s=2,v=2,c=24,r=12,q=2,m=1;"));
        assert!(frames[1].starts_with("\x1b_Gm=0;"));
        assert_eq!(out.matches("\x1b_G").count(), 2);
    }
    #[test]
    fn logo_image_falls_back_without_supporting_tty() {
        let c = Config::default();
        let kitty = |key: &str| (key == "KITTY_WINDOW_ID").then(|| "1".to_owned());
        let image = logo_image(&c, true, kitty).expect("svg logo rasterizes");
        assert!(image.starts_with("\x1b_Ga=T,f=32,s=256,v=256,c=24,r=12,q=2,m=1;"));
        assert!(logo_image(&c, false, kitty).is_none());
        assert!(logo_image(&c, true, |_| None).is_none());
        let builtin = Config {
            logo: "builtin".into(),
            ..Config::default()
        };
        assert!(logo_image(&builtin, true, kitty).is_none());
    }
    #[test]
    fn unsupported_terminal_keeps_ascii_logo() {
        let c = Config::default();
        let mut output = Vec::new();
        render(&mut output, &c, false, false).unwrap();
        let out = String::from_utf8(output).unwrap();
        assert!(!out.contains("\x1b_G"));
        assert!(out.contains("OS:"));
    }
    #[test]
    fn colors_accept_only_rgb_hex() {
        assert!(truecolor("#ef4048").is_some());
        assert!(truecolor("blue").is_none());
    }
}
