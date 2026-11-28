//! Server-sent events framing for model streams (RF-ENGINE-ARCH §3.6). Bytes in, event data out.
//! Socket chunks may cut anywhere: inside a line, between CR and LF, inside a UTF-8 character.

/// One event's joined data may be at most this long.
pub const MAX_EVENT_BYTES: usize = 1 << 20;
/// Room for `data: ` and the joining LF while a line is still incomplete.
const PARTIAL_SLACK: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseError {
    /// One event grew past `MAX_EVENT_BYTES`. Refused as soon as it passes, not at its end.
    EventTooLong,
    /// An event's data is not UTF-8.
    NotUtf8,
}

/// SSE framing (WHATWG HTML §9.2.6): lines end with LF, CRLF or CR; `data:` lines are joined with
/// LF; an empty line dispatches; `:` lines are comments; other fields are ignored.
#[derive(Default)]
pub struct Sse {
    line: Vec<u8>,
    data: Vec<u8>,
    has_data: bool,
    after_cr: bool,
    started: bool,
}

impl Sse {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends the `data` of every event these bytes complete, in order.
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<String>) -> Result<(), SseError> {
        let mut bytes = bytes;
        if !self.started && !bytes.is_empty() {
            // A UTF-8 BOM may only come first; it can be split across chunks, so wait for 3 bytes.
            let mut head = std::mem::take(&mut self.line);
            head.extend_from_slice(bytes);
            if head.len() < 3 && b"\xEF\xBB\xBF".starts_with(&head) {
                self.line = head;
                return Ok(());
            }
            self.started = true;
            let skip = if head.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
            return self.feed(&head[skip..], out);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        let rest;
        if self.after_cr && bytes[0] == b'\n' {
            rest = &bytes[1..];
            bytes = rest;
        }
        self.after_cr = false;
        self.feed(bytes, out)
    }

    fn feed(&mut self, bytes: &[u8], out: &mut Vec<String>) -> Result<(), SseError> {
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i..].iter().position(|&b| b == b'\n' || b == b'\r') {
                None => {
                    self.line.extend_from_slice(&bytes[i..]);
                    // Looser than the check on a whole line (field name and join LF still count here),
                    // so a cut never refuses an event that would pass uncut. Memory stays bounded.
                    if self.line.len() + self.data.len() > MAX_EVENT_BYTES + PARTIAL_SLACK {
                        return Err(SseError::EventTooLong);
                    }
                    return Ok(());
                }
                Some(n) => {
                    self.line.extend_from_slice(&bytes[i..i + n]);
                    let end = bytes[i + n];
                    i += n + 1;
                    if end == b'\r' {
                        if i < bytes.len() {
                            if bytes[i] == b'\n' {
                                i += 1;
                            }
                        } else {
                            self.after_cr = true;
                        }
                    }
                    let line = std::mem::take(&mut self.line);
                    self.line_done(&line, out)?;
                }
            }
        }
        Ok(())
    }

    fn line_done(&mut self, line: &[u8], out: &mut Vec<String>) -> Result<(), SseError> {
        if line.is_empty() {
            if self.has_data {
                let data = std::mem::take(&mut self.data);
                self.has_data = false;
                out.push(String::from_utf8(data).map_err(|_| SseError::NotUtf8)?);
            }
            return Ok(());
        }
        if line[0] == b':' {
            return Ok(());
        }
        let (field, value) = match line.iter().position(|&b| b == b':') {
            Some(c) => (&line[..c], line[c + 1..].strip_prefix(b" ").unwrap_or(&line[c + 1..])),
            None => (line, &b""[..]),
        };
        if field == b"data" {
            if self.has_data {
                self.data.push(b'\n');
            }
            self.data.extend_from_slice(value);
            self.has_data = true;
            if self.data.len() > MAX_EVENT_BYTES {
                return Err(SseError::EventTooLong);
            }
        }
        Ok(())
    }
}
