//! Stylesheet contract helpers shared by every owner that ships CSS.
//!
//! A colour value is written once, in a `:root` token declaration. Every rule outside `:root`
//! reads `var(--token)`, so `appearance` can reach each surface through projected tokens.

/// Colour literals in `css` outside `:root` blocks and comments: `#hex` runs of 3/4/6/8 digits,
/// CSS colour functions, and the `white`/`black` keywords.
#[must_use]
pub fn raw_colour_literals(css: &str) -> Vec<String> {
    let body = strip_root_blocks(&strip_comments(css));
    let mut found = Vec::new();
    for (index, _) in body.match_indices('#') {
        let digits: String = body[index + 1..]
            .chars()
            .take_while(char::is_ascii_hexdigit)
            .collect();
        if matches!(digits.len(), 3 | 4 | 6 | 8) {
            found.push(format!("#{digits}"));
        }
    }
    for function in ["rgb(", "rgba(", "hsl(", "hsla("] {
        if body.contains(function) {
            found.push(function.to_string());
        }
    }
    for word in body.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')) {
        if word == "white" || word == "black" {
            found.push(word.to_string());
        }
    }
    found
}

pub(crate) fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = match rest[start..].find("*/") {
            Some(end) => &rest[start + end + 2..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}

/// Removes every `:root { ... }` block. Token blocks hold no nested braces.
fn strip_root_blocks(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find(":root") {
        out.push_str(&rest[..start]);
        rest = match rest[start..].find('}') {
            Some(end) => &rest[start + end + 1..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::raw_colour_literals;
    #[test]
    fn detects_literals_outside_root_only() {
        let css = ":root { --a:#ffffff40; }\n/* #123456 and white in a comment */\n.x { color:#abcdef; background:var(--a); }";
        assert_eq!(raw_colour_literals(css), vec!["#abcdef".to_string()]);
    }

    #[test]
    fn detects_keywords_and_functions() {
        let css =
            ".x { color:white; border-color:rgba(0,0,0,.5); } .white-space { white-space:nowrap; }";
        assert_eq!(
            raw_colour_literals(css),
            vec!["rgba(".to_string(), "white".to_string()]
        );
    }
}
