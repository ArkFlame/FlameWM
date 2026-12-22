use super::*;

pub fn tokenize_exec(exec: &str) -> FlameResult<Vec<String>> {
    let mut result = Vec::new();
    let mut token = String::new();
    let mut quote = None;
    // A quoted empty string (`""`) is a real, empty argument; `token.is_empty()` cannot tell it apart.
    let mut in_token = false;
    let mut chars = exec.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some('"') => match ch {
                '"' => quote = None,
                // GLib keeps the backslash unless it escapes one of these characters.
                '\\' => match chars.peek().copied() {
                    Some(next @ ('"' | '\\' | '`' | '$')) => {
                        chars.next();
                        token.push(next);
                    }
                    _ => token.push('\\'),
                },
                _ => token.push(ch),
            },
            Some('\'') => match ch {
                '\'' => quote = None,
                _ => token.push(ch),
            },
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    in_token = true;
                }
                '\\' => {
                    token.push(
                        chars
                            .next()
                            .ok_or_else(|| FlameError::invalid("unterminated Exec escape"))?,
                    );
                    in_token = true;
                }
                c if c.is_whitespace() => {
                    if in_token {
                        result.push(std::mem::take(&mut token));
                        in_token = false;
                    }
                }
                _ => {
                    token.push(ch);
                    in_token = true;
                }
            },
            _ => unreachable!(),
        }
    }
    if quote.is_some() {
        return Err(FlameError::invalid("unterminated Exec quote"));
    }
    if in_token {
        result.push(token);
    }
    if result.is_empty() {
        return Err(FlameError::invalid("empty Exec"));
    }
    Ok(result)
}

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
                Some('i') => {
                    if !app.icon_name.is_empty() {
                        argv.push("--icon".to_owned());
                        argv.push(app.icon_name.clone());
                    }
                }
                // A standalone list code takes every URI as its own argument.
                Some(code @ ('F' | 'U')) if token.as_str() == format!("%{code}") => {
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
                        if output.is_empty() && token.as_str() == format!("%{code}") {
                            output.push_str(&guard_uri_arg(&value));
                        } else {
                            output.push_str(&value);
                        }
                    }
                }
                // Deprecated by the XDG Desktop Entry spec: must be ignored (removed).
                Some('d' | 'D' | 'n' | 'N' | 'v' | 'm') => {}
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
