//! Quick file tools (resize, archive extraction) and their dispatch.

use super::*;

/// A quick file tool. Each writes a new file beside the source; the original
/// is never changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    ImageResize,
    ImageJpeg,
    ImageStrip,
    ImageRotate,
    ImageGrayscale,
    AudioCompress,
    AudioNormalize,
    AudioFirst30,
    AudioMono,
    VideoCompress,
    VideoStrip,
    VideoMute,
    VideoFirst10,
    VideoFrame,
    Zip,
    Sha256,
    TarGz,
    Extract,
}

impl Tool {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ImageResize => "Resize to 1280",
            Self::ImageJpeg => "Compress to JPEG",
            Self::ImageStrip | Self::VideoStrip => "Strip metadata",
            Self::ImageRotate => "Rotate 90",
            Self::ImageGrayscale => "Grayscale",
            Self::AudioCompress | Self::VideoCompress => "Compress",
            Self::AudioNormalize => "Normalize",
            Self::AudioFirst30 => "First 30 seconds",
            Self::AudioMono => "Mono",
            Self::VideoMute => "Mute",
            Self::VideoFirst10 => "First 10 seconds",
            Self::VideoFrame => "Save frame",
            Self::Zip => "ZIP",
            Self::Sha256 => "SHA-256",
            Self::TarGz => "tar.gz",
            Self::Extract => "Extract",
        }
    }

    /// Name suffix placed before the extension; the original name is kept.
    const fn suffix(self) -> &'static str {
        match self {
            Self::ImageResize => " (1280)",
            Self::ImageJpeg | Self::VideoCompress | Self::AudioCompress => " (compressed)",
            Self::ImageStrip | Self::VideoStrip => " (clean)",
            Self::ImageRotate => " (rotated)",
            Self::ImageGrayscale => " (gray)",
            Self::AudioNormalize => " (normalized)",
            Self::AudioFirst30 => " (30s)",
            Self::AudioMono => " (mono)",
            Self::VideoMute => " (muted)",
            Self::VideoFirst10 => " (10s)",
            Self::VideoFrame => " (frame)",
            Self::Zip => "",
            Self::Sha256 => " (sha256)",
            Self::TarGz => " (archive)",
            Self::Extract => " (extracted)",
        }
    }

    /// Output extension; `None` keeps the source's extension.
    const fn output(self) -> Option<&'static str> {
        match self {
            Self::ImageJpeg => Some("jpg"),
            // The encoder is libmp3lame: an image2 `.jpg` muxer rejects an mp3 stream.
            Self::AudioCompress => Some("mp3"),
            Self::VideoCompress => Some("mp4"),
            Self::VideoFrame => Some("png"),
            Self::Zip => Some("zip"),
            Self::Sha256 => Some("txt"),
            Self::TarGz => Some("tar.gz"),
            _ => None,
        }
    }

    /// Provider program (`magick` is resolved like the image converter).
    const fn provider(self) -> &'static str {
        match self {
            Self::ImageResize
            | Self::ImageJpeg
            | Self::ImageStrip
            | Self::ImageRotate
            | Self::ImageGrayscale => "magick",
            Self::Zip => "zip",
            Self::Sha256 => "sha256sum",
            Self::TarGz => "tar",
            Self::Extract => "archive",
            _ => "ffmpeg",
        }
    }

    /// Provider arguments between the input and the output path.
    const fn arguments(self) -> &'static [&'static str] {
        match self {
            Self::ImageResize => &["-resize", "1280x1280>"],
            Self::ImageJpeg => &[
                "-background",
                "white",
                "-alpha",
                "remove",
                "-alpha",
                "off",
                "-quality",
                "80",
            ],
            Self::ImageStrip => &["-strip"],
            // ffmpeg has no `-strip`: drop global metadata and chapters, copy the streams as is.
            Self::VideoStrip => &["-map_metadata", "-1", "-map_chapters", "-1", "-c", "copy"],
            Self::ImageRotate => &["-rotate", "90"],
            Self::ImageGrayscale => &["-colorspace", "Gray"],
            Self::AudioCompress => &["-vn", "-c:a", "libmp3lame", "-b:a", "128k"],
            Self::AudioNormalize => &["-vn", "-af", "loudnorm"],
            Self::AudioFirst30 => &["-t", "30"],
            Self::AudioMono => &["-ac", "1"],
            Self::VideoCompress => &[
                // Even dimensions (yuv420p) and no subtitle stream (bitmap cues cannot go into mp4).
                "-sn",
                "-vf",
                "scale=trunc(iw/2)*2:trunc(ih/2)*2",
                "-c:v",
                "libx264",
                "-crf",
                "28",
                "-preset",
                "veryfast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "128k",
            ],
            Self::VideoMute => &["-an", "-c:v", "copy"],
            Self::VideoFirst10 => &[
                "-sn",
                "-vf",
                "scale=trunc(iw/2)*2:trunc(ih/2)*2",
                "-t",
                "10",
            ],
            Self::VideoFrame => &["-ss", "1", "-frames:v", "1"],
            Self::Zip | Self::Sha256 | Self::TarGz | Self::Extract => &[],
        }
    }
}

/// Tools for one file, filtered by the providers and encoders present. The
/// audio/video list keeps the menu order; ZIP and SHA-256 apply to
/// every regular file.
#[must_use]
pub fn offered_tools(path: &Path) -> Vec<Tool> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut tools = Vec::new();
    if image_source(path) && extension != "gif" {
        if available_converter().is_some() {
            tools.extend([
                Tool::ImageResize,
                Tool::ImageJpeg,
                Tool::ImageStrip,
                Tool::ImageRotate,
                Tool::ImageGrayscale,
            ]);
        }
    } else if AUDIO_SOURCES.contains(&extension.as_str()) {
        tools.extend([
            Tool::AudioCompress,
            Tool::AudioNormalize,
            Tool::AudioFirst30,
            Tool::AudioMono,
        ]);
    } else if VIDEO_SOURCES.contains(&extension.as_str()) || extension == "gif" {
        tools.extend([
            Tool::VideoCompress,
            Tool::VideoStrip,
            Tool::VideoMute,
            Tool::VideoFirst10,
            Tool::VideoFrame,
        ]);
    }
    let has_ffmpeg = available_program("ffmpeg").is_some();
    tools.retain(|tool| {
        tool.provider() != "ffmpeg"
            || (has_ffmpeg && codecs_available(tool.output().unwrap_or(""), tool.arguments()))
    });
    if available_program("zip").is_some() {
        tools.push(Tool::Zip);
    }
    if available_program("sha256sum").is_some() {
        tools.push(Tool::Sha256);
    }
    if available_program("tar").is_some() {
        tools.push(Tool::TarGz);
    }
    if extract_provider(path).is_some_and(|program| available_program(program).is_some()) {
        tools.push(Tool::Extract);
    }
    tools.truncate(8);
    tools
}

/// Output name for a tool: `stem<suffix>.ext`, then numbered on collision.
pub(super) fn tool_destination(
    source: &Path,
    suffix: &str,
    extension: &str,
    attempt: u32,
) -> Result<PathBuf, String> {
    let parent = source.parent().ok_or("source has no parent directory")?;
    let stem = source
        .file_stem()
        .ok_or("source has no file stem")?
        .to_string_lossy();
    let name = if attempt == 0 {
        format!("{stem}{suffix}.{extension}")
    } else {
        format!("{stem}{suffix} {}.{extension}", attempt + 1)
    };
    Ok(parent.join(name))
}

/// Archive provider for the Extract tool, from the file name. `None` for other files.
pub(super) fn extract_provider(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if name.ends_with(".zip") {
        Some("unzip")
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Some("tar")
    } else {
        None
    }
}

/// Lists the archive (names, then entry kinds) without extracting it, and refuses it when
/// `validate_listing` does. Uses `unzip -Z` (zipinfo) for zip and `tar -t` for tar.gz.
fn check_archive_listing(provider: &str, program: &Path, source: &Path) -> Result<(), String> {
    let (format, names_args, kinds_args): (ListingFormat, &[&str], &[&str]) = if provider == "unzip"
    {
        (ListingFormat::Zip, &["-Z1"], &["-Zl"])
    } else {
        (ListingFormat::Tar, &["-tzf"], &["-tvzf"])
    };
    let names = listing_output(program, names_args, source)?;
    let kinds = listing_output(program, kinds_args, source)?;
    validate_listing(format, &names, &kinds)
}

/// File operand that a tool cannot mistake for an option: a relative name gets a `./` prefix so
/// `unzip -Z1 -x.zip` lists the file instead of parsing `-x.zip` as a flag.
fn operand(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        Path::new(".").join(path)
    }
}

/// Runs one listing under the extraction timeout; a timeout kills the whole process group.
fn listing_output(program: &Path, args: &[&str], source: &Path) -> Result<String, String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .arg(operand(source))
        .stdin(std::process::Stdio::null());
    let (status, stdout) = output_with_timeout(command, MEDIA_TIMEOUT)?;
    if !status.success() {
        return Err(format!("archive listing failed: {status}"));
    }
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

/// Entry and total-size caps applied to any listed archive before extraction starts.
const MAX_LISTED_ENTRIES: usize = 100_000;
const MAX_LISTED_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ListingFormat {
    /// `tar -tzf` names and `tar -tvzf` lines: `mode owner/group size date time name`.
    Tar,
    /// `unzip -Z1` names and `zipinfo -l` lines, with an `Archive:`/`Zip file size:` header
    /// and a `N files, M bytes uncompressed` footer.
    Zip,
}

/// Name check shared by both formats. Refuses absolute, drive-prefixed and `..` parts, splitting
/// on both `/` and `\` so a Windows-style `..\x` in a zip cannot slip through on Linux.
fn unsafe_entry_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    matches!(bytes.first(), Some(b'/' | b'\\'))
        || (bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic())
        || name.split(['/', '\\']).any(|part| part == "..")
}

/// Byte count from a zip footer such as `4 files, 3 bytes uncompressed, ...`.
fn zip_footer_bytes(line: &str) -> Result<u64, String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    words
        .windows(2)
        .position(|pair| pair[0] == "bytes" && pair[1].starts_with("uncompressed"))
        .and_then(|index| index.checked_sub(1).and_then(|prev| words.get(prev)))
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| "zip size footer unreadable: refused".to_owned())
}

/// Pure check of an archive listing. `names` has one entry name per line; `kinds` has one
/// verbose line per entry. Every line that is not a known entry, header or footer is refused,
/// so an unexpected layout fails closed. Entry lines start with `-` (file) or `d` (folder).
/// Any other first byte (`l` link, `h` hard link, `b`/`c` device, `p` FIFO, `s` socket, `?`)
/// is refused. Also refuses unsafe names, more than [`MAX_LISTED_ENTRIES`] entries, and a total
/// size over [`MAX_LISTED_BYTES`].
pub(super) fn validate_listing(
    format: ListingFormat,
    names: &str,
    kinds: &str,
) -> Result<(), String> {
    let mut entries = 0usize;
    for line in names.lines() {
        entries += 1;
        if entries > MAX_LISTED_ENTRIES {
            return Err("archive holds too many entries: refused".to_owned());
        }
        if unsafe_entry_name(line) {
            return Err(format!("archive entry escapes its folder: {line}"));
        }
    }
    let mut kind_lines = 0usize;
    let mut total: u64 = 0;
    let mut zip_total = None;
    for line in kinds.lines() {
        if format == ListingFormat::Zip {
            if line.starts_with("Archive:") || line.starts_with("Zip file size:") {
                continue;
            }
            if line.contains("bytes uncompressed") {
                if zip_total.replace(zip_footer_bytes(line)?).is_some() {
                    return Err("zip listing has two size footers: refused".to_owned());
                }
                continue;
            }
        }
        if !matches!(line.as_bytes().first(), Some(b'-' | b'd')) {
            return Err(format!(
                "archive holds a link or special entry: refused ({line})"
            ));
        }
        kind_lines += 1;
        if format == ListingFormat::Tar {
            let size = line
                .split_whitespace()
                .nth(2)
                .and_then(|field| field.parse::<u64>().ok())
                .ok_or("tar listing size unreadable: refused")?;
            total = total
                .checked_add(size)
                .ok_or("archive size overflows: refused")?;
        }
    }
    if format == ListingFormat::Zip {
        total = zip_total.ok_or("zip listing has no size footer: refused")?;
    }
    if kind_lines != entries {
        return Err("archive listing does not match its entries: refused".to_owned());
    }
    if total > MAX_LISTED_BYTES {
        return Err("archive is too large when extracted: refused".to_owned());
    }
    Ok(())
}

/// Extracts a zip or tar.gz into a new folder beside it. The folder is created
/// exclusively (never reused) and unzip runs with `-n`, so no existing file is replaced.
/// The archive is untrusted: `tar` runs without same-owner and stdin is closed.
pub(super) fn extract_archive(source: &Path, directory: &Path) -> Result<PathBuf, String> {
    let provider = extract_provider(source).ok_or("not a supported archive")?;
    let program = available_program(provider)
        .ok_or_else(|| format!("missing '{provider}': install it to extract archives"))?;
    let name = source
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or("archive has no file name")?;
    let suffix_len = if name.to_ascii_lowercase().ends_with(".tar.gz") {
        7
    } else {
        4
    };
    // Checked slice: a crafted archive name must yield an error value, never a panic.
    let base = name
        .get(..name.len().saturating_sub(suffix_len))
        .ok_or("archive has no usable base name")?;
    // Refuse before any folder or byte is written: a symlink entry followed by a file through it
    // would make the external tool write outside the destination.
    check_archive_listing(provider, &program, source)?;
    let mut destination = None;
    for attempt in 0..100u32 {
        let candidate = if attempt == 0 {
            directory.join(format!("{base} (extracted)"))
        } else {
            directory.join(format!("{base} (extracted) {}", attempt + 1))
        };
        match fs::create_dir(&candidate) {
            Ok(()) => {
                destination = Some(candidate);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("create extract folder: {err}")),
        }
    }
    let destination = destination.ok_or("too many extracted folders with this name")?;
    let mut command = Command::new(program);
    command.stdin(std::process::Stdio::null());
    if provider == "unzip" {
        command
            .args(["-q", "-n"])
            .arg(operand(source))
            .arg("-d")
            .arg(&destination);
    } else {
        command
            .args(["-xzf"])
            .arg(source)
            .arg("--no-same-owner")
            .arg("--no-same-permissions")
            .arg("-C")
            .arg(&destination);
    }
    let outcome = wait_for_converter_with_timeout(command, MEDIA_TIMEOUT).and_then(|status| {
        if status.success() {
            Ok(())
        } else {
            Err(format!("{provider} extract failed: {status}"))
        }
    });
    match outcome {
        Ok(()) => Ok(destination),
        Err(error) => {
            let _ = fs::remove_dir_all(&destination);
            Err(error)
        }
    }
}

/// Run one quick tool off the UI thread. Same reservation, timeout and
/// no-overwrite publishing rules as conversions.
pub fn run_tool(source: &Path, tool: Tool) -> Result<PathBuf, String> {
    if !offered_tools(source).contains(&tool) {
        return Err(format!("tool not offered for this file: {}", tool.label()));
    }
    if !fs::symlink_metadata(source)
        .map_err(|e| format!("source metadata: {e}"))?
        .file_type()
        .is_file()
    {
        return Err("tool source must be a regular file".to_owned());
    }
    let source_extension = source
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let extension = tool.output().unwrap_or(&source_extension).to_owned();
    let directory = source.parent().ok_or("tool source has no parent")?;
    let _slot = ConversionSlot::acquire()?;
    if tool == Tool::Extract {
        return extract_archive(source, directory);
    }
    let temp = reserve_temporary(directory, &extension)?;
    let result = (|| {
        let timeout = if tool.provider() == "ffmpeg" {
            MEDIA_TIMEOUT
        } else {
            CONVERSION_TIMEOUT
        };
        match tool.provider() {
            "sha256sum" => {
                let output =
                    fs::File::create(&temp).map_err(|err| format!("tool output: {err}"))?;
                let name = source.file_name().ok_or("source has no file name")?;
                let status = wait_for_converter_with_timeout(
                    {
                        let mut command = Command::new("sha256sum");
                        command
                            .current_dir(directory)
                            .stdin(std::process::Stdio::null())
                            .arg("--")
                            .arg(name)
                            .stdout(output);
                        command
                    },
                    timeout,
                )?;
                if !status.success() {
                    return Err(format!("sha256sum failed: {status}"));
                }
            }
            "tar" => {
                // tar writes into the reserved empty file; the source name is relative to its folder.
                let name = source.file_name().ok_or("source has no file name")?;
                let mut command = Command::new("tar");
                command
                    .current_dir(directory)
                    .arg("-czf")
                    .arg(&temp)
                    .arg("--")
                    .arg(name);
                let status = wait_for_converter_with_timeout(command, timeout)?;
                if !status.success() {
                    return Err(format!("tar failed: {status}"));
                }
            }
            "zip" => {
                // zip rejects a zero-byte file as a broken archive. Drop our own
                // reservation so zip creates the archive at the reserved name.
                fs::remove_file(&temp).map_err(|err| format!("reserve zip output: {err}"))?;
                let mut command = Command::new("zip");
                command.arg("-q").arg("-j").arg(&temp).arg(operand(source));
                let status = wait_for_converter_with_timeout(command, timeout)?;
                if !status.success() {
                    return Err(format!("zip failed: {status}"));
                }
            }
            "ffmpeg" => {
                let mut command =
                    Command::new(available_program("ffmpeg").ok_or("missing ffmpeg")?);
                command
                    .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
                    .arg(ffmpeg_file(source))
                    .args(tool.arguments())
                    .arg(ffmpeg_file(&temp));
                let status = wait_for_converter_with_timeout(command, timeout)?;
                if !status.success() {
                    return Err(format!("ffmpeg {} failed: {status}", tool.label()));
                }
            }
            _ => {
                let executable = available_converter()
                    .ok_or("ImageMagick missing: install the 'imagemagick' package")?;
                let mut command = Command::new(executable);
                command.args([
                    "-limit", "memory", "256MiB", "-limit", "map", "512MiB", "-limit", "disk",
                    "1GiB",
                ]);
                command.arg(source_argument(source, &extension));
                command.args(tool.arguments());
                let mut output = OsString::from(format!("{extension}:"));
                output.push(temp.as_os_str());
                command.arg(output);
                let status = wait_for_converter_with_timeout(command, timeout)?;
                if !status.success() {
                    return Err(format!("ImageMagick {} failed: {status}", tool.label()));
                }
            }
        }
        if fs::metadata(&temp)
            .map_err(|err| format!("tool output: {err}"))?
            .len()
            == 0
        {
            return Err("tool produced an empty file".to_owned());
        }
        for attempt in 0..1000 {
            let dest = tool_destination(source, tool.suffix(), &extension, attempt)?;
            if fs::symlink_metadata(&dest).is_ok() {
                continue;
            }
            match rename_entry_no_replace(&temp, &dest) {
                Ok(()) => return Ok(dest),
                Err(_) if fs::symlink_metadata(&dest).is_ok() => {}
                Err(err) => return Err(format!("publish tool output: {err:?}")),
            }
        }
        Err("too many files with this tool name".to_owned())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod listing_tests {
    use super::{
        ListingFormat::{Tar, Zip},
        operand, validate_listing,
    };

    // Real `tar -tvzf` / `tar -tzf` lines (GNU tar 1.35, default escape quoting).
    const TAR_DIR: &str = "drwxrwxr-x linsaftw/linsaftw 0 2026-12-21 04:15 pkg/";
    const TAR_FILE: &str = "-rw-rw-r-- linsaftw/linsaftw 2 2026-12-21 04:15 pkg/readme.txt";
    const TAR_SPACED: &str = "-rw-rw-r-- linsaftw/linsaftw 1 2026-12-21 04:15 pkg/sub/a -> b.txt";
    const TAR_LINK: &str = "lrwxrwxrwx linsaftw/linsaftw 0 2026-12-21 04:15 pkg/link -> /etc";
    const TAR_HARD: &str =
        "hrw-rw-r-- linsaftw/linsaftw 0 2026-12-21 04:15 pkg/readme.txt link to pkg/hard.txt";
    const TAR_FIFO: &str = "prw-rw-r-- linsaftw/linsaftw 0 2026-12-21 04:15 pkg/fifo";

    // Real `unzip -Z1` / `zipinfo -l` output (Info-ZIP 3.0).
    const ZIP_HEADER: &str = "Archive:  good.zip";
    const ZIP_SIZE: &str = "Zip file size: 625 bytes, number of entries: 4";
    const ZIP_DIR: &str = "drwxrwxr-x  3.0 unx        0 bx        0 stor 26-Dec-21 04:15 pkg/";
    const ZIP_FILE: &str =
        "-rw-rw-r--  3.0 unx        2 tx        2 stor 26-Dec-21 04:15 pkg/readme.txt";
    const ZIP_FOOTER: &str = "4 files, 3 bytes uncompressed, 3 bytes compressed:  0.0%";
    const ZIP_LINK: &str = "lrwxrwxrwx  3.0 unx        4 bx        4 stor 26-Dec-21 04:15 pkg/link";

    fn tar(names: &[&str], kinds: &[&str]) -> Result<(), String> {
        let names = names.join("\n");
        let kinds = kinds.join("\n");
        validate_listing(Tar, &names, &kinds)
    }

    #[test]
    fn operand_prefixes_only_relative_names() {
        use std::path::Path;
        assert_eq!(operand(Path::new("-x.zip")), Path::new("./-x.zip"));
        assert_eq!(operand(Path::new("a/b.zip")), Path::new("./a/b.zip"));
        assert_eq!(operand(Path::new("/srv/-x.zip")), Path::new("/srv/-x.zip"));
    }

    #[test]
    fn real_tar_listing_passes() {
        assert!(
            tar(
                &["pkg/", "pkg/readme.txt", "pkg/sub/a -> b.txt", "./dot/z"],
                &[
                    TAR_DIR,
                    TAR_FILE,
                    TAR_SPACED,
                    "-rw-rw-r-- linsaftw/linsaftw 1 2026-12-21 04:15 ./dot/z"
                ]
            )
            .is_ok()
        );
        assert!(
            tar(
                &["ok/..hidden/file"],
                &["-rw-r--r-- u/g 1 2026 ok/..hidden/file"]
            )
            .is_ok()
        );
    }

    #[test]
    fn unsafe_names_are_refused_for_both_formats() {
        for name in [
            "../x",
            "a/../../x",
            "/etc/passwd",
            "..",
            "..\\x",
            "a\\..\\x",
            "C:evil",
            "\\\\srv\\x",
        ] {
            assert!(tar(&[name], &[TAR_FILE]).is_err(), "tar {name}");
            assert!(validate_listing(Zip, name, ZIP_FILE).is_err(), "zip {name}");
        }
    }

    #[test]
    fn tar_links_and_specials_are_refused() {
        for kind in [
            TAR_LINK,
            TAR_HARD,
            TAR_FIFO,
            "crw-r--r-- u/g 1, 3 2026-12-21 04:15 dev",
        ] {
            assert!(tar(&["x"], &[kind]).is_err(), "{kind}");
        }
    }

    #[test]
    fn zip_symlink_and_unknown_lines_are_refused() {
        assert!(
            validate_listing(
                Zip,
                "pkg/link\n",
                &format!("{ZIP_HEADER}\n{ZIP_LINK}\n{ZIP_FOOTER}")
            )
            .is_err()
        );
        assert!(
            validate_listing(
                Zip,
                "x\n",
                &format!("{ZIP_HEADER}\n?rw-r--r--  3.0 unx 1 tx\n{ZIP_FOOTER}")
            )
            .is_err()
        );
        assert!(
            validate_listing(
                Zip,
                "x\n",
                &format!("{ZIP_HEADER}\nweird line\n{ZIP_FOOTER}")
            )
            .is_err()
        );
    }

    #[test]
    fn real_zip_listing_passes() {
        let names = "pkg/\npkg/readme.txt\n";
        let kinds = format!("{ZIP_HEADER}\n{ZIP_SIZE}\n{ZIP_DIR}\n{ZIP_FILE}\n{ZIP_FOOTER}\n");
        assert!(validate_listing(Zip, names, &kinds).is_ok());
    }

    #[test]
    fn zip_without_footer_is_refused() {
        let kinds = format!("{ZIP_HEADER}\n{ZIP_FILE}\n");
        assert!(validate_listing(Zip, "pkg/readme.txt\n", &kinds).is_err());
    }

    #[test]
    fn name_and_entry_counts_must_agree() {
        assert!(tar(&["a", "b"], &[TAR_FILE]).is_err());
        assert!(tar(&["a"], &[TAR_FILE, TAR_FILE]).is_err());
    }

    #[test]
    fn unreadable_tar_size_is_refused() {
        assert!(tar(&["x"], &["-rw-r--r-- u/g size x"]).is_err());
    }

    #[test]
    fn total_size_and_entry_caps_are_enforced() {
        let big = "-rw-r--r-- u/g 3000000000 2026-01-01 00:00 a";
        assert!(tar(&["a", "b"], &[big, big]).is_err());
        let many = vec!["x"; super::MAX_LISTED_ENTRIES + 1].join("\n");
        assert!(validate_listing(Tar, &many, "").is_err());
    }
}
