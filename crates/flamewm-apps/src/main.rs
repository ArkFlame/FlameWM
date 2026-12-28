//! One executable for the `FlameWM` applications, installed once with every application name as a
//! hard link to it.
//!
//! The applications statically link the same renderer, image decoders, X11 and D-Bus code. As
//! separate executables each process mapped its own copy of those pages; as links to one file the
//! kernel shares them between the WM, desktop, shell, terminal, explorer and settings. The name a
//! process was started as selects the application, and a hard link keeps `current_exe()` (and
//! with it every packaged-asset lookup) pointing at that name.

use std::path::Path;
use std::process::ExitCode;

/// The applications, by the executable name each one is installed as.
const APPLICATIONS: [&str; 10] = [
    "flamewm",
    "flamewm-desktop",
    "flamewm-shell",
    "flamewm-terminal",
    "flamewm-explorer",
    "flamewm-finder",
    "flamewm-settings",
    "flamewm-task-manager",
    "flamewm-calculator",
    "flamefetch",
];

/// Reports a hosted application's startup error under its executable name and maps the result to
/// the process exit code, exactly as each standalone binary did.
fn exit_on_error(application: &str, result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{application}: {error}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let invoked = std::env::args_os()
        .next()
        .and_then(|arg0| {
            Path::new(&arg0)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    match invoked.as_str() {
        "flamewm" => flamewm_wm::entry::main(),
        "flamewm-desktop" => {
            // The desktop's own `main` returns its error; report it the way the standard
            // `Termination` impl did for the standalone binary.
            if let Err(error) = flamewm_desktop::entry::main() {
                eprintln!("Error: {error:?}");
                return ExitCode::FAILURE;
            }
        }
        "flamewm-shell" => flamewm_shell::entry::main(),
        "flamewm-terminal" => flamewm_terminal::entry::main(),
        "flamewm-explorer" => flamewm_explorer::entry::main(),
        "flamewm-finder" => return exit_on_error("flamewm-finder", flamewm_finder::run()),
        "flamewm-settings" => flamewm_settings::entry::main(),
        "flamefetch" => {
            return exit_on_error(
                "flamefetch",
                // `args()` panics on non-UTF-8 argv (panic=abort); decode lossily instead.
                flamewm_terminal::fetch::cli_main(
                    std::env::args_os()
                        .skip(1)
                        .map(|arg| arg.to_string_lossy().into_owned()),
                ),
            );
        }
        "flamewm-task-manager" => {
            return exit_on_error("flamewm-task-manager", flamewm_task_manager::run());
        }
        "flamewm-calculator" => {
            return exit_on_error("flamewm-calculator", flamewm_calculator_app::run());
        }
        _ => {
            eprintln!(
                "flamewm-apps: start an application through its link: {}",
                APPLICATIONS.join(", ")
            );
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}
