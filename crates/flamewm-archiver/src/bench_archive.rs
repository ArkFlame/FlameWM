//! Name checks run per row when a menu opens and per entry when an archive is listed or extracted.
//!
#![allow(clippy::type_complexity, clippy::semicolon_if_nothing_returned)] // bench scaffolding

use std::hint::black_box;
use std::path::{Component, Path, PathBuf};

use crate::{Format, sanitize};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const SCALES: [usize; 2] = [100, 100_000];
const NAMES: [&str; 5] = [
    "Photos.ZIP",
    "src.tar.gz",
    "disk.iso",
    "notes.txt",
    "backup.7z",
];
const DETECT_SUFFIXES: [(&str, Format); 12] = [
    (".7z", Format::SevenZ),
    (".tar.zst", Format::TarZst),
    (".tzst", Format::TarZst),
    (".tar.gz", Format::TarGz),
    (".tgz", Format::TarGz),
    (".tar.xz", Format::TarXz),
    (".txz", Format::TarXz),
    (".tar.bz2", Format::TarBz2),
    (".tbz2", Format::TarBz2),
    (".tbz", Format::TarBz2),
    (".tar", Format::Tar),
    (".zip", Format::Zip),
];

fn has_suffix_ascii(name: &str, suffix: &str) -> bool {
    let name = name.as_bytes();
    let suffix = suffix.as_bytes();
    name.len() >= suffix.len() && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

#[test]
#[ignore = "benchmark"]
fn bench_archive_detect() {
    for n in SCALES {
        let paths: Vec<PathBuf> = (0..n)
            .map(|i| {
                PathBuf::from(format!(
                    "/home/user/Downloads/{i}-{}",
                    NAMES[i % NAMES.len()]
                ))
            })
            .collect();
        let detect_alts: [(&str, fn(&Path) -> Option<Format>); 9] = [
            ("old_lowercase_copy", |path| {
                let name = path.file_name()?.to_str()?.to_ascii_lowercase();
                DETECT_SUFFIXES
                    .iter()
                    .find(|(s, _)| name.ends_with(s))
                    .map(|(_, f)| *f)
            }),
            ("suffix_bytes", |path| {
                let name = path.file_name()?.to_str()?.as_bytes();
                DETECT_SUFFIXES
                    .iter()
                    .find(|(s, _)| {
                        name.len() >= s.len()
                            && name[name.len() - s.len()..].eq_ignore_ascii_case(s.as_bytes())
                    })
                    .map(|(_, f)| *f)
            }),
            ("suffix_ascii_iterator", |path| {
                let name = path.file_name()?.to_str()?.as_bytes();
                DETECT_SUFFIXES
                    .iter()
                    .find(|(suffix, _)| {
                        let suffix = suffix.as_bytes();
                        name.get(name.len().saturating_sub(suffix.len())..)
                            .is_some_and(|tail| {
                                tail.len() == suffix.len()
                                    && tail
                                        .iter()
                                        .zip(suffix)
                                        .all(|(a, b)| a.eq_ignore_ascii_case(b))
                            })
                    })
                    .map(|(_, format)| *format)
            }),
            ("lower_suffix_table", |path| {
                let name = path.file_name()?.to_str()?.to_ascii_lowercase();
                DETECT_SUFFIXES
                    .iter()
                    .find(|(s, _)| name.ends_with(&s.to_ascii_lowercase()))
                    .map(|(_, f)| *f)
            }),
            ("longest_suffix", |path| {
                let name = path.file_name()?.to_str()?;
                DETECT_SUFFIXES
                    .iter()
                    .filter(|(s, _)| has_suffix_ascii(name, s))
                    .max_by_key(|(s, _)| s.len())
                    .map(|(_, f)| *f)
            }),
            ("suffix_find_map", |path| {
                let name = path.file_name()?.to_str()?;
                DETECT_SUFFIXES
                    .iter()
                    .find_map(|(s, f)| has_suffix_ascii(name, s).then_some(*f))
            }),
            ("direct_suffix_chain", |path| {
                let name = path.file_name()?.to_str()?;
                if [".7z"].iter().any(|s| has_suffix_ascii(name, s)) {
                    Some(Format::SevenZ)
                } else if [".tar.zst", ".tzst"]
                    .iter()
                    .any(|s| has_suffix_ascii(name, s))
                {
                    Some(Format::TarZst)
                } else if [".tar.gz", ".tgz"]
                    .iter()
                    .any(|s| has_suffix_ascii(name, s))
                {
                    Some(Format::TarGz)
                } else if [".tar.xz", ".txz"]
                    .iter()
                    .any(|s| has_suffix_ascii(name, s))
                {
                    Some(Format::TarXz)
                } else if [".tar.bz2", ".tbz2", ".tbz"]
                    .iter()
                    .any(|s| has_suffix_ascii(name, s))
                {
                    Some(Format::TarBz2)
                } else if has_suffix_ascii(name, ".tar") {
                    Some(Format::Tar)
                } else if has_suffix_ascii(name, ".zip") {
                    Some(Format::Zip)
                } else {
                    None
                }
            }),
            ("extension_dispatch", |path| {
                let name = path.file_name()?.to_str()?;
                let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                if extension.eq_ignore_ascii_case("zip") {
                    Some(Format::Zip)
                } else if extension.eq_ignore_ascii_case("7z") {
                    Some(Format::SevenZ)
                } else if extension.eq_ignore_ascii_case("tar") {
                    Some(Format::Tar)
                } else {
                    DETECT_SUFFIXES
                        .iter()
                        .find(|(suffix, _)| has_suffix_ascii(name, suffix))
                        .map(|(_, format)| *format)
                }
            }),
            ("format_table_scan", |path| {
                let name = path.file_name()?.to_str()?;
                DETECT_SUFFIXES
                    .iter()
                    .position(|(s, _)| has_suffix_ascii(name, s))
                    .map(|i| DETECT_SUFFIXES[i].1)
            }),
        ];
        let detect_inputs = paths
            .iter()
            .map(|p| (p, Format::detect(p).ok()))
            .collect::<Vec<_>>();
        let detect_edges = ["", ".", "/", "folder/file.ZIP", "archive.ézip", "a.TAR.GZ"];
        for edge in detect_edges
            .into_iter()
            .chain(DETECT_SUFFIXES.iter().map(|(suffix, _)| *suffix))
        {
            let path = Path::new(edge);
            let expected = Format::detect(path).ok();
            for (_, alternative) in detect_alts {
                assert_eq!(alternative(path), expected, "{edge}");
            }
        }
        for (label, alternative) in detect_alts {
            for (path, expected) in &detect_inputs {
                assert_eq!(alternative(path), *expected, "{label}: {}", path.display());
            }
        }
        harness::bench("archive_detect", "current", n, || {
            for path in &paths {
                black_box(Format::detect(path).ok());
            }
        });
        for (label, alternative) in detect_alts {
            harness::bench("archive_detect", label, n, || {
                for path in &paths {
                    black_box(alternative(path));
                }
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_archive_sanitize() {
    for n in SCALES {
        let names: Vec<String> = (0..n)
            .map(|i| format!("project/src/module_{}/file_{i}.rs", i % 100))
            .collect();
        for name in &names {
            let path = Path::new(name);
            let expected = sanitize(path).ok().flatten();
            let safe = path.components().all(|part| {
                matches!(part, Component::Normal(part) if part.len() <= 255
                    && !part.as_encoded_bytes().contains(&0))
            });
            assert_eq!(safe.then(|| path.to_path_buf()), expected, "{name}");
        }
        let alts: [(&str, fn(&Path) -> Option<PathBuf>); 9] = [
            ("components_collect", |path| {
                let parts = path.components().collect::<Vec<_>>();
                if parts.iter().any(|c| !matches!(c, Component::Normal(p) if p.len() <= 255 && !p.as_encoded_bytes().contains(&0))) { return None; }
                let mut out = PathBuf::new();
                for part in parts {
                    if let Component::Normal(name) = part {
                        out.push(name);
                    }
                }
                (!out.as_os_str().is_empty()).then_some(out)
            }),
            ("components_fold", |path| {
                path.components()
                    .try_fold(PathBuf::new(), |mut out, c| match c {
                        Component::CurDir => Some(out),
                        Component::Normal(p)
                            if p.len() <= 255 && !p.as_encoded_bytes().contains(&0) =>
                        {
                            out.push(p);
                            Some(out)
                        }
                        _ => None,
                    })
                    .filter(|p| !p.as_os_str().is_empty())
            }),
            ("components_filter", |path| {
                let all_safe = path.components().all(|c| matches!(c, Component::CurDir)
                    || matches!(c, Component::Normal(p) if p.len() <= 255 && !p.as_encoded_bytes().contains(&0)));
                all_safe
                    .then(|| {
                        path.components()
                            .filter_map(|c| match c {
                                Component::Normal(p) => Some(p),
                                _ => None,
                            })
                            .collect::<PathBuf>()
                    })
                    .filter(|p| !p.as_os_str().is_empty())
            }),
            ("components_extend", |path| {
                if !path.components().all(|c| matches!(c, Component::CurDir)
                    || matches!(c, Component::Normal(p) if p.len() <= 255 && !p.as_encoded_bytes().contains(&0))) { return None; }
                let mut out = PathBuf::new();
                out.extend(
                    path.components()
                        .filter(|c| matches!(c, Component::Normal(_))),
                );
                (!out.as_os_str().is_empty()).then_some(out)
            }),
            ("components_string", |path| {
                let mut parts = Vec::new();
                for c in path.components() {
                    match c {
                        Component::CurDir => {}
                        Component::Normal(p)
                            if p.len() <= 255 && !p.as_encoded_bytes().contains(&0) =>
                        {
                            parts.push(p)
                        }
                        _ => return None,
                    }
                }
                if parts.is_empty() {
                    None
                } else {
                    Some(parts.iter().copied().collect())
                }
            }),
            ("components_capacity", |path| {
                let mut out = PathBuf::with_capacity(path.as_os_str().len());
                for c in path.components() {
                    match c {
                        Component::CurDir => {}
                        Component::Normal(p)
                            if p.len() <= 255 && !p.as_encoded_bytes().contains(&0) =>
                        {
                            out.push(p)
                        }
                        _ => return None,
                    }
                }
                (!out.as_os_str().is_empty()).then_some(out)
            }),
            ("components_reverse_check", |path| {
                let parts = path.components().collect::<Vec<_>>();
                if parts.iter().rev().any(|c| !matches!(c, Component::CurDir)
                    && !matches!(c, Component::Normal(p) if p.len() <= 255 && !p.as_encoded_bytes().contains(&0))) { return None; }
                let mut out = PathBuf::new();
                for c in parts {
                    if let Component::Normal(p) = c {
                        out.push(p);
                    }
                }
                (!out.as_os_str().is_empty()).then_some(out)
            }),
            ("validate_then_copy_or_normalize", |path| {
                let mut has_cur_dir = false;
                let mut normalized_len = 0;
                let mut component_count = 0;
                for component in path.components() {
                    match component {
                        Component::CurDir => has_cur_dir = true,
                        Component::Normal(part)
                            if part.len() <= 255 && !part.as_encoded_bytes().contains(&0) =>
                        {
                            normalized_len += part.len() + usize::from(component_count != 0);
                            component_count += 1;
                        }
                        _ => return None,
                    }
                }
                if !has_cur_dir && normalized_len == path.as_os_str().len() {
                    return (!path.as_os_str().is_empty()).then(|| path.to_path_buf());
                }
                let mut out = PathBuf::new();
                for component in path.components() {
                    if let Component::Normal(part) = component {
                        out.push(part);
                    }
                }
                (!out.as_os_str().is_empty()).then_some(out)
            }),
            ("validate_and_preallocate_normalized", |path| {
                let mut capacity = 0;
                let mut count = 0;
                for component in path.components() {
                    match component {
                        Component::CurDir => {}
                        Component::Normal(part)
                            if part.len() <= 255 && !part.as_encoded_bytes().contains(&0) =>
                        {
                            capacity += part.len() + usize::from(count != 0);
                            count += 1;
                        }
                        _ => return None,
                    }
                }
                if count == 0 {
                    return None;
                }
                let mut out = PathBuf::with_capacity(capacity);
                for component in path.components() {
                    if let Component::Normal(part) = component {
                        out.push(part);
                    }
                }
                Some(out)
            }),
        ];
        for name in &names {
            let path = Path::new(name);
            let expected = sanitize(path).ok().flatten();
            for (label, alternative) in alts {
                assert_eq!(alternative(path), expected, "{label}: {name}");
            }
        }
        for edge in [
            "",
            ".",
            "./",
            "a/./b",
            "../escape",
            "/absolute",
            "a//b",
            "a/b/",
            "a\0b",
        ] {
            let path = Path::new(edge);
            let expected = sanitize(path).ok().flatten();
            for (label, alternative) in alts {
                assert_eq!(alternative(path), expected, "{label}: {edge}");
            }
        }
        harness::bench("archive_sanitize", "current", n, || {
            for name in &names {
                black_box(sanitize(Path::new(name)).ok());
            }
        });
        for (label, alternative) in alts {
            harness::bench("archive_sanitize", label, n, || {
                for name in &names {
                    black_box(alternative(Path::new(name)));
                }
            });
        }
    }
}
