use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use flamewm_render_compiler::{compile_file, encode, rerun_tree, stage_tree, CompileOptions};

fn main() {
    let manifest = if let Some(value) = env::var_os("CARGO_MANIFEST_DIR") {
        PathBuf::from(value)
    } else {
        println!("cargo:warning=flamewm-shell: CARGO_MANIFEST_DIR unavailable; using current dir");
        env::current_dir().unwrap_or_default()
    };
    let root = manifest.parent().and_then(Path::parent).unwrap_or_else(|| {
        panic!(
            "flamewm-shell build: workspace root: manifest dir {} has no parent",
            manifest.display()
        )
    });
    let css = root.join("ui/shell/flamewm.css");
    let menu_css = root.join("ui/shared/menu.css");
    let sources = [
        "panel.html",
        "panel-vertical.html",
        "dock.html",
        "dock-menu.html",
        "dock-label.html",
        "dock-preview.html",
        "taskbar-tip.html",
        "start.html",
        "start-flyout.html",
        "task-menu.html",
        "media.html",
        "usage.html",
        "audio.html",
        "network.html",
        "wifi-password.html",
        "calendar.html",
        "osd.html",
        "launch-feedback.html",
        "battery.html",
        "weather.html",
        "notification.html",
        "notification-center.html",
        "launcher.html",
        "clipboard.html",
        "switcher.html",
        "polkit.html",
        "bluetooth.html",
        "bluetooth-popup.html",
    ];
    let artifacts = [
        ("flamewm-panel.rwr", "panel.html"),
        ("flamewm-panel-vertical.rwr", "panel-vertical.html"),
        ("flamewm-dock.rwr", "dock.html"),
        ("flamewm-dock-menu.rwr", "dock-menu.html"),
        ("flamewm-dock-label.rwr", "dock-label.html"),
        ("flamewm-dock-preview.rwr", "dock-preview.html"),
        ("flamewm-taskbar-tip.rwr", "taskbar-tip.html"),
        ("flamewm-start.rwr", "start.html"),
        ("flamewm-start-flyout.rwr", "start-flyout.html"),
        ("flamewm-task-menu.rwr", "task-menu.html"),
        ("flamewm-media.rwr", "media.html"),
        ("flamewm-usage.rwr", "usage.html"),
        ("flamewm-audio.rwr", "audio.html"),
        ("flamewm-network.rwr", "network.html"),
        ("flamewm-wifi-password.rwr", "wifi-password.html"),
        ("flamewm-calendar.rwr", "calendar.html"),
        ("flamewm-osd.rwr", "osd.html"),
        ("flamewm-launch-feedback.rwr", "launch-feedback.html"),
        ("flamewm-battery.rwr", "battery.html"),
        ("flamewm-weather.rwr", "weather.html"),
        ("flamewm-notification.rwr", "notification.html"),
        (
            "flamewm-notification-center.rwr",
            "notification-center.html",
        ),
        ("flamewm-launcher.rwr", "launcher.html"),
        ("flamewm-clipboard.rwr", "clipboard.html"),
        ("flamewm-switcher.rwr", "switcher.html"),
        ("flamewm-polkit.rwr", "polkit.html"),
        ("flamewm-bluetooth.rwr", "bluetooth.html"),
        ("flamewm-bluetooth-popup.rwr", "bluetooth-popup.html"),
    ];

    println!("cargo:rerun-if-changed={}", css.display());
    println!("cargo:rerun-if-changed={}", menu_css.display());
    for source in sources {
        println!(
            "cargo:rerun-if-changed={}",
            root.join("ui/shell").join(source).display()
        );
    }
    let shell_assets = root.join("ui/shell/assets");
    rerun_tree(&shell_assets.join("web/breeze"));
    rerun_tree(&shell_assets.join("branding"));

    let out_dir = PathBuf::from(
        env::var_os("OUT_DIR").expect("flamewm-shell build: OUT_DIR set by cargo for this crate"),
    );
    let staged_ui = out_dir.join("shell");
    let staged_assets = staged_ui.join("assets");
    fs::create_dir_all(&staged_assets)
        .unwrap_or_else(|error| panic!("failed to create {}: {error}", staged_assets.display()));
    for source in sources {
        let path = root.join("ui/shell").join(source);
        fs::copy(&path, staged_ui.join(source))
            .unwrap_or_else(|error| panic!("failed to stage {}: {error}", path.display()));
    }
    fs::copy(&css, staged_ui.join("flamewm.css"))
        .unwrap_or_else(|error| panic!("failed to stage {}: {error}", css.display()));
    // Shell pages and flamewm.css reference ../base/tokens.css relative to OUT_DIR/shell.
    let tokens = root.join("ui/base/tokens.css");
    println!("cargo:rerun-if-changed={}", tokens.display());
    let staged_base = out_dir.join("base");
    fs::create_dir_all(&staged_base)
        .unwrap_or_else(|error| panic!("failed to create {}: {error}", staged_base.display()));
    fs::copy(&tokens, staged_base.join("tokens.css"))
        .unwrap_or_else(|error| panic!("failed to stage {}: {error}", tokens.display()));
    // Shared glass/chip/pill classes used by the launcher page (ui/base/components.css).
    let components = root.join("ui/base/components.css");
    println!("cargo:rerun-if-changed={}", components.display());
    fs::copy(&components, staged_base.join("components.css"))
        .unwrap_or_else(|error| panic!("failed to stage {}: {error}", components.display()));
    // Keyed PPM refs are retired: stage true-alpha SVG/Breeze + branding
    // paths so compiled templates resolve local build inputs only.
    stage_tree(
        &shell_assets.join("web/breeze"),
        &staged_assets.join("breeze"),
    );
    stage_tree(
        &shell_assets.join("branding"),
        &staged_assets.join("branding"),
    );
    for (artifact, source) in artifacts {
        compile_to(&staged_ui.join(source), &menu_css, &out_dir.join(artifact));
    }
}

fn compile_to(source: &Path, shared_menu_css: &Path, output: &Path) {
    let compiled = compile_file(
        source,
        &[shared_menu_css.to_path_buf()],
        CompileOptions::default(),
    )
    .unwrap_or_else(|error| panic!("failed to compile {}: {error}", source.display()));
    let bytes = encode(&compiled.document)
        .unwrap_or_else(|error| panic!("failed to encode {}: {error}", source.display()));
    let temporary = output.with_extension("rwr.tmp");
    fs::write(&temporary, bytes)
        .unwrap_or_else(|error| panic!("failed to write {}: {error}", temporary.display()));
    if let Err(error) = fs::rename(&temporary, output) {
        let _ = fs::remove_file(&temporary);
        panic!(
            "failed to publish {} as {}: {error}",
            temporary.display(),
            output.display()
        );
    }
}
