//! Server-sent events line framing.

/// Longest single line kept; an unterminated longer line is dropped at its newline.
const MAX_SSE_LINE: usize = 256 * 1024;
/// Largest event payload assembled from `data:` lines; a larger event is dropped.
const MAX_SSE_EVENT: usize = 4 * 1024 * 1024;

/// Incremental SSE parser. Feed bytes; complete event payloads are appended to `out`.
#[derive(Debug, Default)]
pub struct SseParser {
    line: Vec<u8>,
    line_overflow: bool,
    data: String,
    has_data: bool,
    event_overflow: bool,
}

impl SseParser {
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<String>) {
        // Copy each run between newlines whole and keep the line buffer's capacity across lines.
        for piece in bytes.split_inclusive(|&b| b == b'\n') {
            let (run, ends) = match piece.split_last() {
                Some((b'\n', run)) => (run, true),
                _ => (piece, false),
            };
            let room = MAX_SSE_LINE - self.line.len();
            self.line.extend_from_slice(&run[..run.len().min(room)]);
            self.line_overflow |= run.len() > room;
            if ends {
                let mut line = std::mem::take(&mut self.line);
                if !std::mem::take(&mut self.line_overflow) {
                    self.line_done(&String::from_utf8_lossy(&line), out);
                }
                line.clear();
                self.line = line;
            }
        }
    }

    /// Flushes a trailing line and event that were not closed by a blank line.
    pub fn finish(&mut self, out: &mut Vec<String>) {
        if !self.line.is_empty() {
            let line = std::mem::take(&mut self.line);
            if !std::mem::take(&mut self.line_overflow) {
                self.line_done(&String::from_utf8_lossy(&line), out);
            }
        }
        self.dispatch(out);
    }

    fn line_done(&mut self, raw: &str, out: &mut Vec<String>) {
        let line = raw.trim_end_matches('\r');
        if line.is_empty() {
            self.dispatch(out);
            return;
        }
        if self.event_overflow || line.starts_with(':') {
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        if field == "data" {
            let added = value.len() + usize::from(self.has_data);
            if self.data.len() + added > MAX_SSE_EVENT {
                self.data.clear();
                self.has_data = false;
                self.event_overflow = true;
                return;
            }
            if self.has_data {
                self.data.push('\n');
            }
            self.data.push_str(value);
            self.has_data = true;
        }
    }

    fn dispatch(&mut self, out: &mut Vec<String>) {
        if std::mem::take(&mut self.event_overflow) {
            self.data.clear();
            self.has_data = false;
            return;
        }
        if self.has_data {
            out.push(std::mem::take(&mut self.data));
            self.has_data = false;
        }
    }
}

#[cfg(test)]
mod bench_sse;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_split_across_feeds_and_crlf() {
        let mut parser = SseParser::default();
        let mut out = Vec::new();
        parser.feed(b"data: {\"a\"", &mut out);
        assert_eq!(out.len(), 0);
        parser.feed(b":1}\r\n\r\n: comment\n", &mut out);
        parser.feed(b"event: x\ndata: one\ndata: two\n\n", &mut out);
        assert_eq!(out, vec!["{\"a\":1}".to_owned(), "one\ntwo".to_owned()]);
    }

    #[test]
    fn finish_flushes_unterminated_event() {
        let mut parser = SseParser::default();
        let mut out = Vec::new();
        parser.feed(b"data: tail", &mut out);
        parser.finish(&mut out);
        assert_eq!(out, vec!["tail".to_owned()]);
    }
}
