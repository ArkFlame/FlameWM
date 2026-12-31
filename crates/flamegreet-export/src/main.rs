//! Root helper for `FlameGreet`. Usage:
//!   flamegreet-export export <home>/.local/state/flamewm/greeter-export/request.toml
//!   flamegreet-export clear
//! Results and refusals go to stderr, which the journal captures. Settings values are not logged.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use flamegreet_export::{
    Config, DECODER_PATH, EXPORT_DIR, HOME_ROOT, Report, SandboxedReencoder, clear, export,
};

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().skip(1).collect();
    let reencoder = SandboxedReencoder {
        decoder: PathBuf::from(DECODER_PATH),
    };
    let cfg = Config {
        home_root: PathBuf::from(HOME_ROOT),
        export_dir: PathBuf::from(EXPORT_DIR),
        export_owner: 0,
        reencoder: &reencoder,
    };
    let result = match (argv.first().and_then(|a| a.to_str()), argv.len()) {
        (Some("export"), 2) => export(Path::new(&argv[1]), &cfg).map(|r| log_report(&r)),
        (Some("clear"), 1) => clear(&cfg).map(|()| eprintln!("flamegreet-export: cleared")),
        _ => {
            eprintln!("usage: flamegreet-export export <request.toml> | clear");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("flamegreet-export: {e}");
            ExitCode::FAILURE
        }
    }
}

fn log_report(report: &Report) {
    for file in &report.published {
        eprintln!("flamegreet-export: published {file}");
    }
    for key in &report.dropped_keys {
        eprintln!("flamegreet-export: dropped key {key}");
    }
    for refusal in &report.refused_images {
        eprintln!("flamegreet-export: image not exported: {refusal}");
    }
}
