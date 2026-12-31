use flamewm_render_compiler::{CompileOptions, CompileOutput, compile_file, encode};
use std::{
    env, fs,
    path::{Path, PathBuf},
};
fn main() {
    let base = match env::var("CARGO_MANIFEST_DIR") {
        Ok(value) => PathBuf::from(value),
        Err(error) => {
            println!(
                "cargo:warning=flamewm-explorer: CARGO_MANIFEST_DIR unavailable ({error}); using current dir"
            );
            env::current_dir().unwrap_or_default()
        }
    };
    let root = base
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let src = root.join("ui/explorer");
    let html = src.join("explorer.html");
    let css = src.join("explorer.css");
    println!("cargo:rerun-if-changed={}", html.display());
    println!("cargo:rerun-if-changed={}", css.display());
    println!(
        "cargo:rerun-if-changed={}",
        root.join("ui/base/base.css").display()
    );
    let icons = src.join("icons");
    println!("cargo:rerun-if-changed={}", icons.display());
    let dest = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let staged = dest.join("explorer");
    fs::create_dir_all(&staged).expect("stage UI");
    let html_text = fs::read_to_string(&html).expect("read HTML");
    let html_text = expand_row_slots(&html_text);
    fs::write(staged.join("explorer.html"), html_text).expect("stage HTML");
    fs::copy(&css, staged.join("explorer.css")).expect("stage CSS");
    fs::create_dir_all(dest.join("base")).expect("stage base dir");
    fs::copy(root.join("ui/base/base.css"), dest.join("base/base.css")).expect("stage base CSS");
    // base.css imports tokens.css, which must sit beside it in the staged tree.
    fs::copy(
        root.join("ui/base/tokens.css"),
        dest.join("base/tokens.css"),
    )
    .expect("stage token CSS");
    println!(
        "cargo:rerun-if-changed={}",
        root.join("ui/base/tokens.css").display()
    );
    // explorer.html links the shared context-menu sheet as `../shared/menu.css`.
    fs::create_dir_all(dest.join("shared")).expect("stage shared dir");
    fs::copy(
        root.join("ui/shared/menu.css"),
        dest.join("shared/menu.css"),
    )
    .expect("stage shared menu CSS");
    println!(
        "cargo:rerun-if-changed={}",
        root.join("ui/shared/menu.css").display()
    );
    // Images resolve relative to the staged HTML, so the bundled SVG icons ship beside it.
    let staged_icons = staged.join("icons");
    fs::create_dir_all(&staged_icons).expect("stage icons");
    for entry in fs::read_dir(&icons).expect("read icons") {
        let entry = entry.expect("icon entry");
        println!("cargo:rerun-if-changed={}", entry.path().display());
        fs::copy(entry.path(), staged_icons.join(entry.file_name())).expect("stage icon");
        // Grid cells draw the type glyphs at 64 px; give them their own raster size.
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(kind) = name.strip_prefix("row-") {
            let svg = fs::read_to_string(entry.path()).expect("read row icon");
            let big = svg.replacen("<svg ", "<svg width=\"64\" height=\"64\" ", 1);
            fs::write(staged_icons.join(format!("grid-{kind}")), big).expect("stage grid icon");
        }
    }
    let compiled = compile_file(
        &staged.join("explorer.html"),
        &[],
        CompileOptions::default(),
    )
    .unwrap_or_else(|error| panic!("FlameWM Explorer UI compile: {error}"));
    validate_text_targets(&compiled);
    fs::write(
        Path::new(&dest).join("flamewm-explorer.rwr"),
        encode(&compiled.document).expect("encode UI"),
    )
    .expect("write compiled UI");
}

fn expand_row_slots(html: &str) -> String {
    let mut expanded = html.to_owned();
    for slot in 0..crate_row_slots() {
        let marker = format!("id=\"row-{slot}\"");
        let start = expanded.find(&marker).expect("row slot");
        let cell = expanded[start..]
            .find("<span class=\"cell-name\">")
            .map(|offset| start + offset)
            .expect("row name cell");
        let holder = format!("id=\"grid-icon-{slot}\">");
        let icons: String = ["folder", "pdf", "source", "file"]
            .iter()
            .map(|kind| {
                format!(
                    "<img id=\"gico-{slot}-{kind}\" src=\"icons/grid-{kind}.svg\" alt=\"\" hidden>"
                )
            })
            .collect();
        assert!(expanded.contains(&holder), "grid icon slot");
        expanded = expanded.replacen(&holder, &format!("{holder}{icons}"), 1);
        let cell = expanded[start..]
            .find("<span class=\"cell-name\">")
            .map(|offset| start + offset)
            .expect("row name cell");
        expanded.replace_range(
            cell..cell + "<span class=\"cell-name\">".len(),
            &format!("<span id=\"cell-{slot}\" class=\"cell-name\">"),
        );
    }
    expanded
}

const fn crate_row_slots() -> usize {
    128
}

/// The path bar and search field write their text with `set_text`, which needs a single text child
/// even while the span is hidden. An empty span made the first click on the path bar panic and
/// close the explorer, so each target must carry one zero-width text node (see ui/desktop/index.html).
fn validate_text_targets(output: &CompileOutput) {
    for base in ["address", "search"] {
        for part in ["pre", "sel", "post"] {
            let id = format!("{base}-{part}");
            let position = output
                .document
                .nodes
                .iter()
                .position(|node| node.id == id)
                .unwrap_or_else(|| panic!("explorer UI is missing runtime text target '{id}'"));
            let first = output.document.nodes[position]
                .first_child
                .unwrap_or_else(|| panic!("explorer UI text target '{id}' has no text child"));
            let child = &output.document.nodes[first as usize];
            if child.first_child.is_some()
                || child.next_sibling.is_some()
                || !child.text.contains('\u{200b}')
            {
                panic!("explorer UI text target '{id}' is not a single zero-width text node");
            }
        }
    }
}
