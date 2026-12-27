use std::borrow::Cow;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HtmlNodeKind {
    Element,
    Text,
}

#[derive(Clone, Debug)]
pub struct HtmlNode {
    pub kind: HtmlNodeKind,
    pub tag: String,
    pub attrs: BTreeMap<String, String>,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct ParsedHtml {
    pub nodes: Vec<HtmlNode>,
    pub root: usize,
    pub embedded_css: String,
    pub linked_css: Vec<String>,
}

#[cfg(test)]
impl ParsedHtml {
    pub fn attr<'a>(&'a self, index: usize, name: &str) -> Option<&'a str> {
        self.nodes[index].attrs.get(name).map(String::as_str)
    }
}

pub fn parse_html(input: &str) -> Result<ParsedHtml, String> {
    let mut nodes = vec![HtmlNode {
        kind: HtmlNodeKind::Element,
        tag: "document".to_string(),
        attrs: BTreeMap::new(),
        parent: None,
        children: Vec::new(),
        text: String::new(),
    }];
    let mut stack = vec![0usize];
    let mut cursor = 0usize;
    let bytes = input.as_bytes();

    while cursor < bytes.len() {
        if !is_markup_start(bytes, cursor) {
            // Text runs to the next `<` that opens markup; a lone `<` such as in `a < b` stays text.
            let next = next_markup_start(bytes, cursor + 1);
            let raw = &input[cursor..next];
            // Decode first, then collapse: `&#10;` and `&#32;` act as the whitespace they name, as in
            // a browser. `&nbsp;` decodes to U+00A0, which is not ASCII whitespace, so it survives.
            let decoded = decode_entities(raw);
            let text = collapse_whitespace(&decoded);
            if !text.is_empty() {
                let parent = *stack
                    .last()
                    .ok_or_else(|| "HTML parser stack underflow".to_string())?;
                push_node(
                    &mut nodes,
                    parent,
                    HtmlNode {
                        kind: HtmlNodeKind::Text,
                        tag: "#text".to_string(),
                        attrs: BTreeMap::new(),
                        parent: Some(parent),
                        children: Vec::new(),
                        text: text.into_owned(),
                    },
                );
            }
            cursor = next;
            continue;
        }

        if input[cursor..].starts_with("<!--") {
            let end = input[cursor + 4..]
                .find("-->")
                .map(|offset| cursor + 4 + offset + 3)
                .ok_or_else(|| "unterminated HTML comment".to_string())?;
            cursor = end;
            continue;
        }

        if input[cursor..].starts_with("<!") || input[cursor..].starts_with("<?") {
            let end = input[cursor..]
                .find('>')
                .map(|offset| cursor + offset + 1)
                .ok_or_else(|| "unterminated HTML declaration".to_string())?;
            cursor = end;
            continue;
        }

        if input[cursor..].starts_with("</") {
            let end = input[cursor..]
                .find('>')
                .map(|offset| cursor + offset)
                .ok_or_else(|| "unterminated closing tag".to_string())?;
            let name = input[cursor + 2..end].trim().to_ascii_lowercase();
            if stack.len() <= 1 {
                return Err(format!("unexpected closing tag </{name}>"));
            }
            let open = &nodes[*stack.last().unwrap()].tag;
            if *open != name {
                return Err(format!(
                    "mismatched closing tag: expected </{open}> but found </{name}>"
                ));
            }
            stack.pop();
            cursor = end + 1;
            continue;
        }

        let end = find_tag_end(input, cursor + 1)?;
        let raw = input[cursor + 1..end].trim();
        let self_closing = raw.ends_with('/');
        let inside = if self_closing {
            raw[..raw.len() - 1].trim_end()
        } else {
            raw
        };
        let (tag, attrs) = parse_tag(inside)?;
        let void = is_void_element(&tag);
        let parent = *stack
            .last()
            .ok_or_else(|| "HTML parser stack underflow".to_string())?;
        let index = push_node(
            &mut nodes,
            parent,
            HtmlNode {
                kind: HtmlNodeKind::Element,
                tag,
                attrs,
                parent: Some(parent),
                children: Vec::new(),
                text: String::new(),
            },
        );
        cursor = end + 1;
        if !self_closing && !void {
            stack.push(index);
            if is_raw_text_element(&nodes[index].tag) {
                // The body of `<style>` and `<script>` is text up to its own closing tag: `<`, `>`
                // and `&` in it are not markup or entities, and whitespace is kept as written.
                let close = find_raw_text_end(bytes, cursor, &nodes[index].tag);
                if close > cursor {
                    push_node(
                        &mut nodes,
                        index,
                        HtmlNode {
                            kind: HtmlNodeKind::Text,
                            tag: "#text".to_string(),
                            attrs: BTreeMap::new(),
                            parent: Some(index),
                            children: Vec::new(),
                            text: input[cursor..close].to_string(),
                        },
                    );
                }
                cursor = close;
            }
        }
    }

    if stack.len() != 1 {
        let open = &nodes[*stack.last().unwrap()].tag;
        return Err(format!("unclosed HTML tag <{open}>"));
    }

    let root = find_first_tag(&nodes, "body")
        .or_else(|| find_first_tag(&nodes, "html"))
        .unwrap_or(0);
    let embedded_css = collect_style_text(&nodes);
    let linked_css = collect_stylesheet_links(&nodes);
    Ok(ParsedHtml {
        nodes,
        root,
        embedded_css,
        linked_css,
    })
}

fn push_node(nodes: &mut Vec<HtmlNode>, parent: usize, node: HtmlNode) -> usize {
    let index = nodes.len();
    nodes.push(node);
    nodes[parent].children.push(index);
    index
}

fn find_first_tag(nodes: &[HtmlNode], tag: &str) -> Option<usize> {
    nodes
        .iter()
        .position(|node| node.kind == HtmlNodeKind::Element && node.tag == tag)
}

fn collect_style_text(nodes: &[HtmlNode]) -> String {
    let mut css = String::new();
    for node in nodes {
        if node.kind != HtmlNodeKind::Element || node.tag != "style" {
            continue;
        }
        for child in &node.children {
            let child = &nodes[*child];
            if child.kind == HtmlNodeKind::Text {
                // One buffer instead of a `format!` allocation per `<style>` text child.
                css.push_str(&child.text);
                css.push('\n');
            }
        }
    }
    css
}

fn collect_stylesheet_links(nodes: &[HtmlNode]) -> Vec<String> {
    nodes
        .iter()
        .filter(|node| node.kind == HtmlNodeKind::Element && node.tag == "link")
        .filter(|node| {
            let rel = node.attrs.get("rel").map_or("", String::as_str);
            rel.split_ascii_whitespace()
                .any(|part| part.eq_ignore_ascii_case("stylesheet"))
        })
        .filter_map(|node| node.attrs.get("href").filter(|href| !href.is_empty()))
        .cloned()
        .collect()
}

fn find_tag_end(input: &str, start: usize) -> Result<usize, String> {
    let mut quote: Option<char> = None;
    for (offset, ch) in input[start..].char_indices() {
        match quote {
            Some(active) if ch == active => quote = None,
            Some(_) => {}
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch == '>' => return Ok(start + offset),
            None => {}
        }
    }
    Err("unterminated opening tag".to_string())
}

fn parse_tag(input: &str) -> Result<(String, BTreeMap<String, String>), String> {
    let mut chars = input.char_indices().peekable();
    skip_ws(&mut chars);
    let name_start = chars.peek().map_or(input.len(), |(i, _)| *i);
    while let Some((_, ch)) = chars.peek() {
        if ch.is_ascii_whitespace() {
            break;
        }
        chars.next();
    }
    let name_end = chars.peek().map_or(input.len(), |(i, _)| *i);
    let tag = input[name_start..name_end].trim().to_ascii_lowercase();
    if tag.is_empty()
        || !tag
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(format!("invalid tag name '{tag}'"));
    }

    let mut attrs = BTreeMap::new();
    loop {
        skip_ws(&mut chars);
        let Some((name_start, _)) = chars.peek().copied() else {
            break;
        };
        while let Some((_, ch)) = chars.peek() {
            if ch.is_ascii_whitespace() || *ch == '=' {
                break;
            }
            chars.next();
        }
        let name_end = chars.peek().map_or(input.len(), |(i, _)| *i);
        let name = input[name_start..name_end].trim().to_ascii_lowercase();
        if name.is_empty() {
            break;
        }
        skip_ws(&mut chars);
        let mut value = String::new();
        if matches!(chars.peek(), Some((_, '='))) {
            chars.next();
            skip_ws(&mut chars);
            if let Some((_, quote @ ('\'' | '"'))) = chars.peek().copied() {
                chars.next();
                let start = chars.peek().map_or(input.len(), |(i, _)| *i);
                let mut end = input.len();
                for (index, ch) in chars.by_ref() {
                    if ch == quote {
                        end = index;
                        break;
                    }
                }
                value = decode_entities(&input[start..end]).into_owned();
            } else {
                let start = chars.peek().map_or(input.len(), |(i, _)| *i);
                while let Some((_, ch)) = chars.peek() {
                    if ch.is_ascii_whitespace() {
                        break;
                    }
                    chars.next();
                }
                let end = chars.peek().map_or(input.len(), |(i, _)| *i);
                value = decode_entities(&input[start..end]).into_owned();
            }
        }
        attrs.insert(name, value);
    }
    Ok((tag, attrs))
}

fn skip_ws<I>(iter: &mut std::iter::Peekable<I>)
where
    I: Iterator<Item = (usize, char)>,
{
    while matches!(iter.peek(), Some((_, ch)) if ch.is_ascii_whitespace()) {
        iter.next();
    }
}

fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Whether the `<` at `at` opens markup: a tag, closing tag, comment or declaration. Any other `<`
/// is text, as in a browser.
fn is_markup_start(bytes: &[u8], at: usize) -> bool {
    bytes[at] == b'<'
        && matches!(bytes.get(at + 1).copied(), Some(next) if next.is_ascii_alphabetic() || matches!(next, b'/' | b'!' | b'?'))
}

/// Byte index of the next markup-opening `<` at or after `from`, or the input length.
fn next_markup_start(bytes: &[u8], mut from: usize) -> usize {
    while let Some(offset) = bytes[from..].iter().position(|&byte| byte == b'<') {
        let at = from + offset;
        if is_markup_start(bytes, at) {
            return at;
        }
        from = at + 1;
    }
    bytes.len()
}

/// Elements whose content is raw text, not markup.
fn is_raw_text_element(tag: &str) -> bool {
    matches!(tag, "style" | "script")
}

/// Byte index of the `</tag` that closes a raw-text element whose content starts at `from`, or the
/// input length when it is never closed. The name match is ASCII case-insensitive and must end at a
/// tag delimiter, so `</styles>` does not close `<style>`.
fn find_raw_text_end(bytes: &[u8], from: usize, tag: &str) -> usize {
    let closing_len = tag.len() + 2;
    let mut at = from;
    while let Some(offset) = bytes[at..].iter().position(|&byte| byte == b'<') {
        let start = at + offset;
        if let Some(head) = bytes.get(start..start + closing_len) {
            let name_matches = head[0] == b'<'
                && head[1] == b'/'
                && head[2..].eq_ignore_ascii_case(tag.as_bytes());
            let delimited = matches!(
                bytes.get(start + closing_len).copied(),
                None | Some(b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
            );
            if name_matches && delimited {
                return start;
            }
        }
        at = start + 1;
    }
    bytes.len()
}

/// Collapses whitespace runs and trims, borrowing `input` when it is already collapsed. Text nodes
/// go through this, so the common single-spaced text costs no allocation.
fn collapse_whitespace(input: &str) -> Cow<'_, str> {
    if !needs_collapsing(input) {
        return Cow::Borrowed(input);
    }
    let mut result = String::with_capacity(input.len());
    let mut pending_space = false;
    for ch in input.chars() {
        if ch.is_ascii_whitespace() {
            pending_space = !result.is_empty();
        } else {
            if pending_space {
                result.push(' ');
                pending_space = false;
            }
            result.push(ch);
        }
    }
    // Trailing whitespace never reaches `result`, so no second trim pass is needed.
    Cow::Owned(result)
}

/// Whether collapsing would change `input`: leading or trailing whitespace, a whitespace run, or any
/// whitespace character that is not a single space. Whitespace is HTML's ASCII set, so a literal
/// no-break space (U+00A0) in the source is content, not collapsible whitespace.
fn needs_collapsing(input: &str) -> bool {
    let mut previous_space = true;
    for ch in input.chars() {
        if ch.is_ascii_whitespace() {
            // A lone tab or newline is not a space, so it must be rewritten too.
            if previous_space || ch != ' ' {
                return true;
            }
            previous_space = true;
        } else {
            previous_space = false;
        }
    }
    previous_space
}

fn decode_entities(input: &str) -> Cow<'_, str> {
    // Borrow when there is no entity to decode; most text and attribute values have none.
    if !input.contains('&') {
        return Cow::Borrowed(input);
    }
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(relative) = input[cursor..].find('&') {
        let start = cursor + relative;
        output.push_str(&input[cursor..start]);
        // A reference name is ASCII letters, digits and `#`. The name ends at the first other
        // character, so a stray `&` stays literal and the scan resumes right after it: `AT&T &amp;`
        // keeps the `&T` and still decodes the `&amp;`.
        let name_start = start + 1;
        let name_end = name_start
            + input[name_start..]
                .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '#'))
                .unwrap_or(input.len() - name_start);
        match decode_reference(&input[name_start..name_end]) {
            Some(ch) if input[name_end..].starts_with(';') => {
                output.push(ch);
                cursor = name_end + 1;
            }
            _ => {
                output.push('&');
                cursor = name_start;
            }
        }
    }
    output.push_str(&input[cursor..]);
    Cow::Owned(output)
}

fn decode_reference(name: &str) -> Option<char> {
    if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
    } else if let Some(decimal) = name.strip_prefix('#') {
        decimal.parse::<u32>().ok().and_then(char::from_u32)
    } else {
        named_entity(name)
    }
}

/// The named references the shipped pages and typical UI markup use. Unlisted names stay literal,
/// as they would for an unknown reference in a browser's HTML parser.
fn named_entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "ensp" => '\u{2002}',
        "emsp" => '\u{2003}',
        "thinsp" => '\u{2009}',
        "zwnj" => '\u{200c}',
        "zwj" => '\u{200d}',
        "copy" => '\u{a9}',
        "reg" => '\u{ae}',
        "trade" => '\u{2122}',
        "deg" => '\u{b0}',
        "times" => '\u{d7}',
        "middot" => '\u{b7}',
        "bull" => '\u{2022}',
        "ndash" => '\u{2013}',
        "mdash" => '\u{2014}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        "laquo" => '\u{ab}',
        "raquo" => '\u{bb}',
        "hellip" => '\u{2026}',
        "larr" => '\u{2190}',
        "uarr" => '\u{2191}',
        "rarr" => '\u{2192}',
        "darr" => '\u{2193}',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_nodes(parsed: &ParsedHtml) -> Vec<&str> {
        parsed
            .nodes
            .iter()
            .filter(|node| node.kind == HtmlNodeKind::Text)
            .map(|node| node.text.as_str())
            .collect()
    }

    #[test]
    fn decodes_named_entities_and_keeps_no_break_spaces() {
        // Regression: `&nbsp;` indentation in ui/index.html was shown literally, and decoding
        // before collapsing folded the leading no-break spaces away.
        let parsed = parse_html("<div>&nbsp;&nbsp;a &mdash; &copy;&bogus;</div>").unwrap();
        assert_eq!(
            text_nodes(&parsed),
            ["\u{a0}\u{a0}a \u{2014} \u{a9}&bogus;"]
        );
    }

    #[test]
    fn whitespace_only_no_break_space_is_content() {
        let parsed = parse_html("<span>a</span> <span>&nbsp;</span>").unwrap();
        assert_eq!(text_nodes(&parsed), ["a", "\u{a0}"]);
    }

    #[test]
    fn collapses_tabs_and_newlines_in_text() {
        let parsed = parse_html("<p>one\ttwo\nthree</p>").unwrap();
        assert_eq!(text_nodes(&parsed), ["one two three"]);
    }

    #[test]
    fn numeric_whitespace_entities_collapse_like_source_whitespace() {
        // `&#10;` must not become a hard line break in layout; a whitespace-only run vanishes.
        let parsed = parse_html("<p>a&#10;b&#9;&#32;c</p>").unwrap();
        assert_eq!(text_nodes(&parsed), ["a b c"]);
        let parsed = parse_html("<p>&#10;&#32;</p>").unwrap();
        assert_eq!(text_nodes(&parsed).len(), 0);
    }

    #[test]
    fn stray_ampersand_does_not_swallow_a_following_reference() {
        let parsed = parse_html("<p>AT&T &amp; co &#x26;&#38;</p>").unwrap();
        assert_eq!(text_nodes(&parsed), ["AT&T & co &&"]);
    }

    #[test]
    fn parses_nested_markup_and_stylesheet() {
        let parsed = parse_html(r"<!doctype html><html><head><style>.a { color: red; }</style></head><body><div id='x'>Hello <span>world</span></div></body></html>").unwrap();
        assert_eq!(parsed.nodes[parsed.root].tag, "body");
        assert!(parsed.embedded_css.contains("color: red"));
        let div = parsed
            .nodes
            .iter()
            .position(|node| node.attrs.get("id").map(String::as_str) == Some("x"))
            .expect("div#x");
        assert_eq!(parsed.attr(div, "id"), Some("x"));
    }

    #[test]
    fn style_body_is_raw_text_kept_as_written() {
        // CSS is not HTML: `&amp;`, `<` and runs of whitespace inside <style> reach the stylesheet
        // parser unchanged.
        let parsed =
            parse_html("<style>\n  a > b { content: \"&amp; <x>\"; }\n</style><p>1 < 2</p>")
                .unwrap();
        assert!(parsed
            .embedded_css
            .contains("\n  a > b { content: \"&amp; <x>\"; }\n"));
        assert_eq!(text_nodes(&parsed).last(), Some(&"1 < 2"));
    }

    #[test]
    fn lone_less_than_is_text() {
        let parsed = parse_html("<p>a < b <i>c</i></p>").unwrap();
        assert_eq!(text_nodes(&parsed), ["a < b", "c"]);
    }

    #[test]
    fn unclosed_style_is_an_error_not_a_panic() {
        assert!(parse_html("<style>a { color: red; }").is_err());
        assert!(parse_html("<style>a { color: red; }</styles>").is_err());
    }
}
