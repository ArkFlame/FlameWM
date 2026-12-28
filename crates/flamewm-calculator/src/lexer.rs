//! Splits an expression into tokens. Each token keeps its byte offset for error reports.

use crate::error::CalcError;

/// What a token is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Kind<'a> {
    /// A number literal, already parsed.
    Number(f64),
    /// An identifier: a constant or function name. Borrowed from the input.
    Name(&'a str),
    /// One of `+ - * / % ^ ( )`.
    Symbol(char),
}

/// A token and the byte offset where it starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Token<'a> {
    pub(crate) kind: Kind<'a>,
    pub(crate) position: usize,
}

/// Tokenises the whole input, or stops at the first character the grammar does not use.
pub(crate) fn tokenize(input: &str) -> Result<Vec<Token<'_>>, CalcError> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        let next_is_digit = bytes.get(at + 1).is_some_and(u8::is_ascii_digit);
        if byte.is_ascii_whitespace() {
            at += 1;
        } else if byte.is_ascii_digit() || (byte == b'.' && next_is_digit) {
            let end = number_end(bytes, at);
            let value = input[at..end]
                .parse::<f64>()
                .map_err(|_| CalcError::InvalidNumber { position: at })?;
            tokens.push(Token {
                kind: Kind::Number(value),
                position: at,
            });
            at = end;
        } else if byte.is_ascii_alphabetic() || byte == b'_' {
            let end = name_end(bytes, at);
            tokens.push(Token {
                kind: Kind::Name(&input[at..end]),
                position: at,
            });
            at = end;
        } else if matches!(byte, b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'(' | b')') {
            tokens.push(Token {
                kind: Kind::Symbol(char::from(byte)),
                position: at,
            });
            at += 1;
        } else {
            // `at` is always a character boundary: it only ever advances over ASCII bytes.
            let character = input[at..]
                .chars()
                .next()
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            return Err(CalcError::UnexpectedChar {
                position: at,
                character,
            });
        }
    }
    Ok(tokens)
}

/// End of a number literal starting at `start`: digits, then at most one `.` and its digits, then
/// an optional exponent such as `e-7` (the form `format_number` prints for very small and very
/// large results, so a result can be typed back in).
///
/// A second `.` ends the literal, so `1.2.3` is `1.2` followed by `.3`, which the parser rejects.
/// An `e` with no digits after it is not part of the literal, so `2e` is `2` followed by the name
/// `e`, which the parser multiplies (`2e` is `2*e`).
fn number_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end < bytes.len() && bytes[end] == b'.' {
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
    }
    if end < bytes.len() && matches!(bytes[end], b'e' | b'E') {
        let mut digits = end + 1;
        if digits < bytes.len() && matches!(bytes[digits], b'+' | b'-') {
            digits += 1;
        }
        if digits < bytes.len() && bytes[digits].is_ascii_digit() {
            end = digits;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
        }
    }
    end
}

/// End of an identifier starting at `start`: ASCII letters, digits and `_`.
fn name_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    end
}
