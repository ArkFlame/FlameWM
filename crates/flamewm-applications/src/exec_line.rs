use super::*;

pub use flamewm_session_core::tokenize_exec;

pub fn expand_exec(
    exec: &str,
    app: &DesktopApplication,
    options: &ApplicationLaunchOptions,
) -> FlameResult<Vec<String>> {
    expand_exec_with_path(exec, app, Path::new(""), options)
}

pub(super) fn expand_exec_with_path(
    exec: &str,
    app: &DesktopApplication,
    desktop_path: &Path,
    options: &ApplicationLaunchOptions,
) -> FlameResult<Vec<String>> {
    let tokens = tokenize_exec(exec)?;
    expand_exec_tokens(&tokens, app, desktop_path, options)
}

/// Expands field codes over Exec tokens that were already tokenized for the catalog entry.
/// The desktop-entry parse owns tokenization; launching must not parse the same Exec again.
pub(super) fn expand_exec_tokens(
    tokens: &[String],
    app: &DesktopApplication,
    desktop_path: &Path,
    options: &ApplicationLaunchOptions,
) -> FlameResult<Vec<String>> {
    let mut argv = Vec::new();
    for token in tokens {
        // %i is a whole argument: `--icon` and the Icon value, or nothing without an Icon.
        // Inside a larger token it has no two-argument form and is dropped, as in the session path.
        if token.as_str() == "%i" {
            if !app.icon_name.is_empty() {
                argv.push("--icon".to_owned());
                argv.push(app.icon_name.clone());
            }
            continue;
        }
        let mut output = String::new();
        let mut chars = token.chars();
        while let Some(ch) = chars.next() {
            if ch != '%' {
                output.push(ch);
                continue;
            }
            match chars.next() {
                Some('%') => output.push('%'),
                Some('c') => output.push_str(&app.name),
                Some('k') => output.push_str(&desktop_path.to_string_lossy()),
                // A standalone list code takes every URI as its own argument.
                // Inside this arm the token holds `%X`, so a two-byte token is exactly that code.
                Some(code @ ('F' | 'U')) if token.len() == 2 => {
                    argv.extend(
                        options
                            .uris
                            .iter()
                            .map(|uri| guard_uri_arg(&field_value(code, uri)).into_owned()),
                    );
                }
                // A list code embedded in a larger token substitutes one value, like `%f`/`%u`,
                // and expands to nothing when no URI was passed.
                Some(code @ ('f' | 'u' | 'F' | 'U')) => {
                    if let Some(uri) = options.uris.first() {
                        let value = field_value(code, uri);
                        // Only a whole-token field code can start an option; `--x=%f` cannot.
                        if output.is_empty() && token.len() == 2 {
                            output.push_str(&guard_uri_arg(&value));
                        } else {
                            output.push_str(&value);
                        }
                    }
                }
                // Deprecated by the XDG Desktop Entry spec: must be ignored (removed).
                // An embedded `%i` is dropped here; a whole-token `%i` is handled above.
                Some('d' | 'D' | 'n' | 'N' | 'v' | 'm' | 'i') => {}
                Some(code) => {
                    return Err(FlameError::invalid(format!(
                        "unsupported Exec field code %{code}"
                    )));
                }
                None => return Err(FlameError::invalid("trailing Exec field marker")),
            }
        }
        // A quoted empty argument (`""`) is kept. A token whose field codes expanded to nothing
        // (`%f` without files, `%d`) is dropped, because only such a token contains a `%`.
        if !output.is_empty() || !token.contains('%') {
            argv.push(output);
        }
    }
    argv.extend(options.extra_args.iter().cloned());
    Ok(argv)
}

/// The text a field code substitutes for one URI. `%f`/`%F` take a local path, so an empty-host
/// `file://` URI becomes the path it names; `%u`/`%U` and every other URI are passed unchanged.
/// A file URI whose path is not UTF-8 cannot be an argv string and also stays unchanged.
fn field_value(code: char, uri: &str) -> std::borrow::Cow<'_, str> {
    if matches!(code, 'f' | 'F')
        && let Some(path) = flamewm_api::uri::file_uri_to_path(uri)
        && let Ok(text) = path.into_os_string().into_string()
    {
        return std::borrow::Cow::Owned(text);
    }
    std::borrow::Cow::Borrowed(uri)
}

#[cfg(test)]
mod tokenize_tests {
    use super::tokenize_exec;

    #[test]
    fn quoted_empty_string_is_kept_as_an_argument() {
        assert_eq!(
            tokenize_exec(r#"env "" cmd"#).unwrap(),
            vec!["env", "", "cmd"]
        );
        assert_eq!(tokenize_exec("app ''").unwrap(), vec!["app", ""]);
        assert_eq!(tokenize_exec("  app   x  ").unwrap(), vec!["app", "x"]);
        assert!(tokenize_exec("   ").is_err());
    }
}
