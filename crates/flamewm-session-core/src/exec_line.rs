//! Desktop Entry `Exec` tokenization and string escapes, shared by launchers and session overlays.

use flamewm_api::{FlameError, FlameResult};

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

/// Decodes the Desktop Entry string escapes (`\s \n \t \r \\`). Unknown escapes keep the backslash.
#[must_use]
pub fn unescape_string_value(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}
