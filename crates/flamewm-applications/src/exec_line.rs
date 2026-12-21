use super::*;

pub fn tokenize_exec(exec: &str) -> FlameResult<Vec<String>> {
    let mut result = Vec::new();
    let mut token = String::new();
    let mut quote = None;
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
                '\'' | '"' => quote = Some(ch),
                '\\' => token.push(
                    chars
                        .next()
                        .ok_or_else(|| FlameError::invalid("unterminated Exec escape"))?,
                ),
                c if c.is_whitespace() => {
                    if !token.is_empty() {
                        result.push(std::mem::take(&mut token));
                    }
                }
                _ => token.push(ch),
            },
            _ => unreachable!(),
        }
    }
    if quote.is_some() {
        return Err(FlameError::invalid("unterminated Exec quote"));
    }
    if !token.is_empty() {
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
                Some(code @ ('f' | 'u')) => {
                    if let Some(value) = options.uris.first() {
                        // Only a whole-token `%f`/`%u` can start an option; `--x=%f` cannot.
                        if output.is_empty() && token.as_str() == format!("%{code}") {
                            output.push_str(&guard_uri_arg(value));
                        } else {
                            output.push_str(value);
                        }
                    }
                }
                Some(code @ ('F' | 'U')) => {
                    if token.as_str() != format!("%{code}") {
                        return Err(FlameError::invalid(
                            "list Exec field code must be standalone",
                        ));
                    }
                    argv.extend(options.uris.iter().map(|uri| guard_uri_arg(uri).into_owned()));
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
        if !output.is_empty() {
            argv.push(output);
        }
    }
    argv.extend(options.extra_args.iter().cloned());
    Ok(argv)
}
