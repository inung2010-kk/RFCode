//! Display rows for the message list (G2-N; Markdown blocks G3).
//!
//! A message is shown as one or more list rows of at most [`ROW_MAX`] bytes, so the virtualized
//! list lays out and keeps only the rows on screen. Without this a 10 MB streamed answer was one
//! list item: every frame copied and shaped the whole text (≈2.7 GB RSS in the `[g2:load]` run).
//!
//! G3 (GUARD3 G2N-L1): agent text is cut on Markdown block lines. A row is one heading, one list
//! item, one paragraph, a fence line, or a run of code lines, so a code block is a run of rows the
//! view draws as one card and a cut never mixes two kinds. The byte ranges still cover the text
//! without gaps (nothing is lost), but the newline that ends a row is a separator, not content:
//! [`Row::body`] leaves it out. A cut inside one very long line never splits a grapheme cluster
//! (NFD Hangul jamo, combining marks, ZWJ sequences, variation selectors, emoji modifiers).
//!
//! The transcript is append-only (new messages, or text appended to the last one), and a row's cut
//! depends only on its start, the block state there, and the complete lines after it; a line still
//! without its newline never ends a row by its kind. So once a message grows past a row, that row
//! never changes again: each sync re-cuts only the last row and appends new ones.

use std::borrow::Cow;

/// Largest row, in bytes. Short enough that shaping one row is cheap, long enough that ordinary
/// messages stay one row.
pub const ROW_MAX: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Plain text: a paragraph (Markdown) or a slice of a message shown as typed.
    Text,
    /// `#`…`######` heading line.
    Heading(u8),
    /// `-`, `*` or `+` list item.
    Bullet,
    /// `1.` or `1)` list item.
    Numbered,
    /// Opening code fence line (` ``` ` and an optional language).
    FenceOpen,
    /// Lines inside a code block.
    Code,
    /// Closing code fence line.
    FenceClose,
}

impl Kind {
    /// A row after this one starts inside a code block.
    pub fn in_code(self) -> bool {
        matches!(self, Kind::FenceOpen | Kind::Code)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    /// Index into `AppState::messages`.
    pub msg: usize,
    /// Byte range of the message text (grapheme boundaries). Rows of a message are contiguous.
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

impl Row {
    /// The row's text without the newlines that separate it from the next row. Code keeps its
    /// blank lines; only the newline that ends its last line goes.
    pub fn body(self, text: &str) -> &str {
        let s = text.get(self.start..self.end).unwrap_or_default();
        match self.kind {
            Kind::Code => s.strip_suffix('\n').map_or(s, |s| s.strip_suffix('\r').unwrap_or(s)),
            _ => s.trim_end_matches(['\n', '\r']),
        }
    }

    /// The row starts a line (not the rest of a long line cut in two), so a list or heading marker
    /// at its start is a marker.
    pub fn starts_line(self, text: &str) -> bool {
        self.start == 0 || text.get(..self.start).is_some_and(|t| t.ends_with('\n'))
    }
}

/// One message as the rows see it.
pub struct Source<'a> {
    pub text: Cow<'a, str>,
    /// Agent text is Markdown; user text and notices are shown as typed.
    pub markdown: bool,
}

/// How the list must change after [`Rows::sync`]: remeasure `remeasure` (a row whose text grew),
/// then replace rows `insert_at..old_len` with `new_len - insert_at` new rows.
#[derive(Debug, PartialEq, Eq)]
pub struct Edit {
    pub remeasure: Option<usize>,
    pub insert_at: usize,
    pub old_len: usize,
    pub new_len: usize,
}

#[derive(Debug, Default)]
pub struct Rows {
    rows: Vec<Row>,
    /// Messages already cut into rows.
    msgs: usize,
}

/// Block state where a row starts, derived from the row before it in the same message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct At {
    in_code: bool,
    /// The previous row ended inside a line (a long line was cut): continue with its kind.
    cont: Option<Kind>,
}

fn state_after(prev: Option<&Row>, text: &str) -> At {
    match prev {
        None => At::default(),
        Some(row) => {
            let mid_line = row.end > row.start && !text[..row.end].ends_with('\n');
            At { in_code: row.kind.in_code(), cont: mid_line.then_some(row.kind) }
        }
    }
}

impl Rows {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn get(&self, ix: usize) -> Option<Row> {
        self.rows.get(ix).copied()
    }

    /// The row is the first one of its message.
    pub fn is_first_of_message(&self, ix: usize) -> bool {
        match (ix.checked_sub(1).and_then(|p| self.rows.get(p)), self.rows.get(ix)) {
            (Some(prev), Some(row)) => prev.msg != row.msg,
            (None, Some(_)) => true,
            _ => false,
        }
    }

    /// The row is the last one of its message.
    pub fn is_last_of_message(&self, ix: usize) -> bool {
        match (self.rows.get(ix), self.rows.get(ix + 1)) {
            (Some(row), Some(next)) => next.msg != row.msg,
            (Some(_), None) => true,
            _ => false,
        }
    }

    /// Bring the rows up to date with `count` messages, `source(i)` being message `i`. Only the
    /// last known message and new ones are read. Returns `None` when nothing changed.
    pub fn sync<'a>(&mut self, count: usize, mut source: impl FnMut(usize) -> Source<'a>) -> Option<Edit> {
        let old_len = self.rows.len();
        if count < self.msgs {
            // Not produced by the reducer (append-only); start over rather than show stale rows.
            self.rows.clear();
            self.msgs = 0;
        }
        // The last known message may have grown: re-cut from its last (open) row.
        let resume = if self.msgs > 0 { self.rows.pop() } else { None };
        // Defensive (G2N-L2): a text that no longer reaches the open row's start was not produced
        // by the append-only reducer either; start over instead of cutting a row past its end.
        let resume = match resume {
            Some(row) if !source(row.msg).text.is_char_boundary(row.start) => {
                self.rows.clear();
                self.msgs = 0;
                None
            }
            other => other,
        };
        let first = self.msgs.saturating_sub(1);
        let at = self.rows.len();
        for msg in first..count {
            let Source { text, markdown } = source(msg);
            let mut start = match resume {
                Some(row) if row.msg == msg => row.start,
                _ => 0,
            };
            let mut state = state_after(self.rows.last().filter(|r| r.msg == msg), &text);
            loop {
                let (end, kind) = next_row(&text, start, state, markdown);
                let row = Row { msg, start, end, kind };
                self.rows.push(row);
                if end >= text.len() {
                    break;
                }
                state = state_after(Some(&row), &text);
                start = end;
            }
        }
        self.msgs = count;
        let new_len = self.rows.len();
        let edit = match resume {
            Some(row) => Edit { remeasure: (self.rows[at] != row).then_some(at), insert_at: at + 1, old_len, new_len },
            None => Edit { remeasure: None, insert_at: 0, old_len, new_len },
        };
        (edit.remeasure.is_some() || edit.new_len != edit.old_len || edit.insert_at < edit.old_len).then_some(edit)
    }
}

/// End of the line that starts at `from`, after its newline (or the text's end).
fn line_end(text: &str, from: usize) -> usize {
    text[from..].find('\n').map_or(text.len(), |i| from + i + 1)
}

fn complete(line: &str) -> bool {
    line.ends_with('\n')
}

fn blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// Up to three spaces of indent, then at least three backticks.
fn fence(line: &str) -> bool {
    let rest = line.trim_start_matches(' ');
    line.len() - rest.len() <= 3 && rest.starts_with("```")
}

fn closing_fence(line: &str) -> bool {
    fence(line) && line.trim().trim_start_matches('`').is_empty()
}

/// The kind of a Markdown line outside a code block.
fn line_kind(line: &str) -> Kind {
    if fence(line) {
        return Kind::FenceOpen;
    }
    let t = line.trim_start_matches(' ');
    if line.len() - t.len() <= 3 {
        let hashes = t.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            return Kind::Heading(hashes as u8);
        }
    }
    if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ") {
        return Kind::Bullet;
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&digits) && (t[digits..].starts_with(". ") || t[digits..].starts_with(") ")) {
        return Kind::Numbered;
    }
    Kind::Text
}

/// The marker the view draws for a list item row and the text after it; a heading's `#`s go.
/// Only for a row that [starts a line](Row::starts_line).
pub fn marker(kind: Kind, body: &str) -> (Option<&str>, &str) {
    let t = body.trim_start_matches(' ');
    match kind {
        Kind::Heading(level) => (None, t.get(usize::from(level)..).unwrap_or_default().trim_start()),
        Kind::Bullet => (Some("•"), t.get(2..).unwrap_or_default()),
        Kind::Numbered => {
            let digits = t.bytes().take_while(u8::is_ascii_digit).count();
            (t.get(..digits + 1), t.get(digits + 2..).unwrap_or_default())
        }
        _ => (None, body),
    }
}

/// The language named on an opening fence line (may be empty).
pub fn fence_language(body: &str) -> &str {
    body.trim().trim_start_matches('`').trim()
}

/// The code of the block whose opening fence row ends at `open_end`: every line up to the closing
/// fence (or the end of the text while it streams), without the last newline. For Copy.
pub fn code_block(text: &str, open_end: usize) -> &str {
    let open_end = open_end.min(text.len());
    let mut at = open_end;
    while at < text.len() {
        let le = line_end(text, at);
        if closing_fence(&text[at..le]) && complete(&text[at..le]) {
            break;
        }
        at = le;
    }
    let code = &text[open_end..at];
    code.strip_suffix('\n').unwrap_or(code)
}

/// Characters that never start a grapheme cluster (they extend the one before). No cut is placed
/// before one, nor right after a zero-width joiner. Covers NFD Hangul vowel and final jamo,
/// combining marks, variation selectors and emoji modifiers without a new dependency.
fn extends(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x0610..=0x061A | 0x064B..=0x065F
        | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E
        | 0x1160..=0x11FF | 0xD7B0..=0xD7FF
        | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x200C | 0x200D | 0x20D0..=0x20FF
        | 0x302A..=0x302F | 0x3099 | 0x309A
        | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F | 0xE0100..=0xE01EF)
}

fn grapheme_boundary(text: &str, i: usize) -> bool {
    if !text.is_char_boundary(i) {
        return false;
    }
    if i == 0 || i >= text.len() {
        return true;
    }
    let before_extender = text[i..].chars().next().is_some_and(extends);
    let after_zwj = text[..i].ends_with('\u{200D}');
    let crlf = text[..i].ends_with('\r') && text[i..].starts_with('\n');
    !(before_extender || after_zwj || crlf)
}

/// A cut at most `ROW_MAX` bytes after `start` (the text is longer): after the last `seps` char
/// in the second half of that window, else at the last grapheme boundary.
fn cut_within(text: &str, start: usize, seps: &[char]) -> usize {
    let mut limit = start + ROW_MAX;
    while limit > start && !grapheme_boundary(text, limit) {
        limit -= 1;
    }
    if limit == start {
        // One cluster longer than a row (not real text): fall back to a char boundary.
        limit = start + ROW_MAX;
        while !text.is_char_boundary(limit) {
            limit -= 1;
        }
    }
    let window = &text[start..limit];
    for &sep in seps {
        if let Some(i) = window.rfind(sep) {
            let cut = start + i + sep.len_utf8();
            if i + 1 >= ROW_MAX / 2 && grapheme_boundary(text, cut) {
                return cut;
            }
        }
    }
    limit
}

/// End and kind of the row that starts at `start`.
fn next_row(text: &str, start: usize, at: At, markdown: bool) -> (usize, Kind) {
    // Saturating (G2N-L2): messages are append-only today, but a shorter text must not panic.
    if start >= text.len() {
        return (text.len(), at.cont.unwrap_or(if at.in_code { Kind::Code } else { Kind::Text }));
    }
    if !markdown {
        let end = if text.len() - start <= ROW_MAX { text.len() } else { cut_within(text, start, &['\n', ' ']) };
        return (end, Kind::Text);
    }
    let first_end = line_end(text, start);
    let fits = |end: usize| end - start <= ROW_MAX;
    let long = |kind| (cut_within(text, start, &[' ']), kind);

    // The rest of a line that was cut: same kind, up to the line's end.
    if let Some(kind) = at.cont {
        if !fits(first_end) {
            return long(kind);
        }
        return (absorb_blank(text, start, first_end, kind), kind);
    }

    if at.in_code {
        if closing_fence(&text[start..first_end]) {
            return (absorb_blank(text, start, first_end, Kind::FenceClose), Kind::FenceClose);
        }
        if !fits(first_end) {
            return long(Kind::Code);
        }
        // Code lines until a complete closing fence or the size limit.
        let mut end = first_end;
        while end < text.len() {
            let le = line_end(text, end);
            let line = &text[end..le];
            if (complete(line) && closing_fence(line)) || !fits(le) {
                break;
            }
            end = le;
        }
        return (end, Kind::Code);
    }

    let kind = line_kind(&text[start..first_end]);
    if !fits(first_end) {
        return long(kind);
    }
    let mut end = first_end;
    if kind == Kind::Text {
        // A paragraph: following lines until a blank or block line, or the size limit. A line
        // without its newline yet is absorbed (its kind may still change), never a boundary.
        while end < text.len() {
            let le = line_end(text, end);
            let line = &text[end..le];
            let boundary = complete(line) && (blank(line) || line_kind(line) != Kind::Text);
            if boundary || !fits(le) {
                break;
            }
            end = le;
        }
    }
    (absorb_blank(text, start, end, kind), kind)
}

/// Complete blank lines after a block outside code belong to it (they only separate blocks).
fn absorb_blank(text: &str, start: usize, mut end: usize, kind: Kind) -> usize {
    if kind.in_code() || !text[..end].ends_with('\n') {
        return end;
    }
    while end < text.len() {
        let le = line_end(text, end);
        let line = &text[end..le];
        if !(complete(line) && blank(line)) || le - start > ROW_MAX {
            break;
        }
        end = le;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sync(rows: &mut Rows, all: &[String], markdown: bool) -> Option<Edit> {
        rows.sync(all.len(), |i| Source { text: Cow::Borrowed(all[i].as_str()), markdown })
    }

    fn cut(all: &[String], markdown: bool) -> Rows {
        let mut rows = Rows::default();
        sync(&mut rows, all, markdown);
        rows
    }

    fn joined(rows: &Rows, all: &[String]) -> Vec<String> {
        let mut out = vec![String::new(); all.len()];
        for r in &rows.rows {
            assert_eq!(r.start, out[r.msg].len(), "rows are contiguous");
            out[r.msg].push_str(&all[r.msg][r.start..r.end]);
        }
        out
    }

    fn kinds(rows: &Rows) -> Vec<Kind> {
        rows.rows.iter().map(|r| r.kind).collect()
    }

    /// G2N-L2: a message that shrinks below its open row (never done by the reducer) rebuilds the
    /// rows instead of panicking or keeping a row past the text's end.
    #[test]
    fn a_shrunk_message_rebuilds_instead_of_panicking() {
        let mut rows = cut(&["a".repeat(ROW_MAX * 3)], false);
        assert_eq!(rows.len(), 3);
        let edit = sync(&mut rows, &["b".repeat(10)], false).unwrap();
        assert_eq!((edit.insert_at, edit.old_len, edit.new_len), (0, 3, 1));
        assert_eq!(rows.get(0).map(|row| (row.start, row.end)), Some((0, 10)));
        assert_eq!(next_row("abc", 10, At::default(), false).0, 3, "saturating: no underflow");
        assert_eq!(next_row("abc", 10, At::default(), true).0, 3);
    }

    #[test]
    fn short_messages_are_one_row_each_and_empty_text_still_has_a_row() {
        let all = vec!["hello".to_string(), String::new(), "x".repeat(ROW_MAX)];
        let mut rows = Rows::default();
        let edit = sync(&mut rows, &all, true).unwrap();
        assert_eq!(edit, Edit { remeasure: None, insert_at: 0, old_len: 0, new_len: 3 });
        assert_eq!(rows.get(1), Some(Row { msg: 1, start: 0, end: 0, kind: Kind::Text }));
        assert!(rows.is_last_of_message(0) && rows.is_last_of_message(2));
        assert!(rows.is_first_of_message(0) && rows.is_first_of_message(1) && !rows.is_first_of_message(3));
    }

    #[test]
    fn long_text_is_cut_at_newlines_spaces_or_char_boundaries_and_nothing_is_lost() {
        let all = vec!["line of text\n".repeat(1000), "word ".repeat(2000), "가".repeat(3000)];
        for markdown in [false, true] {
            let rows = cut(&all, markdown);
            assert_eq!(joined(&rows, &all), all);
            for r in &rows.rows {
                assert!(r.end - r.start <= ROW_MAX);
                let s = &all[r.msg][r.start..r.end];
                if r.end < all[r.msg].len() {
                    match r.msg {
                        0 => assert!(s.ends_with('\n')),
                        1 => assert!(s.ends_with(' ')),
                        _ => assert!(s.len() > ROW_MAX - 3),
                    }
                }
            }
        }
    }

    /// G2N-L1 (1): the newline that ends a row is not drawn as an extra empty line.
    #[test]
    fn l1_the_newline_at_a_cut_is_a_separator_not_content() {
        let all = vec!["line of text\n".repeat(400)];
        for markdown in [false, true] {
            let rows = cut(&all, markdown);
            assert!(rows.len() > 1);
            let first = rows.get(0).unwrap();
            assert!(all[0][first.start..first.end].ends_with('\n'), "the range keeps the text");
            assert!(!first.body(&all[0]).ends_with('\n'), "the body has no trailing empty line");
        }
        let all = vec!["```\na\n\n```\n".to_string()];
        let rows = cut(&all, true);
        assert_eq!(kinds(&rows), vec![Kind::FenceOpen, Kind::Code, Kind::FenceClose]);
        assert_eq!(rows.get(1).unwrap().body(&all[0]), "a\n", "a blank code line stays, only the last newline goes");
    }

    /// G2N-L1 (2): an NFD Hangul syllable (L+V+T jamo), an emoji ZWJ sequence or a combining
    /// accent that crosses the 2 KiB limit is never split, at any offset.
    #[test]
    fn l1_long_lines_are_never_cut_inside_a_grapheme_cluster() {
        let nfd = "\u{1100}\u{1161}\u{11A8}"; // 각, decomposed: 9 bytes
        let family = "👩\u{200D}👩\u{200D}👧";
        let accent = "e\u{0301}";
        for unit in [nfd, family, accent] {
            for offset in 0..12 {
                let text = "x".repeat(offset) + &unit.repeat(ROW_MAX / unit.len() * 3);
                for markdown in [false, true] {
                    let all = vec![text.clone()];
                    let rows = cut(&all, markdown);
                    assert_eq!(joined(&rows, &all), all);
                    assert!(rows.len() >= 3);
                    for r in &rows.rows {
                        assert!(grapheme_boundary(&text, r.start) && grapheme_boundary(&text, r.end), "{unit:?} {r:?}");
                        assert!(r.end - r.start <= ROW_MAX);
                    }
                }
            }
        }
    }

    /// G2N-L1 (3): a long fenced code block is one card: fence rows at both ends and code rows in
    /// between, each cut on a code line, never mixed with text.
    #[test]
    fn l1_a_long_code_block_is_cut_on_lines_and_keeps_its_fences() {
        let code: String = (0..150).map(|i| format!("    let value_{i} = compute({i});\n")).collect();
        let text = format!("Here is the change:\n\n```rust\n{code}```\n\nDone.");
        let all = vec![text.clone()];
        let rows = cut(&all, true);
        assert_eq!(joined(&rows, &all), all);
        let k = kinds(&rows);
        assert_eq!(&k[..2], &[Kind::Text, Kind::FenceOpen]);
        let close = k.iter().position(|&x| x == Kind::FenceClose).unwrap();
        assert!(close > 3, "the code is longer than one row");
        assert!(k[2..close].iter().all(|&x| x == Kind::Code));
        assert_eq!(&k[close + 1..], &[Kind::Text]);
        for r in &rows.rows[2..close] {
            assert!(text[..r.end].ends_with('\n'), "code rows end on a line");
            assert!(r.end - r.start <= ROW_MAX);
        }
        assert_eq!(rows.get(0).unwrap().body(&text), "Here is the change:");
        let open = rows.get(1).unwrap();
        assert_eq!(fence_language(open.body(&text)), "rust");
        assert_eq!(code_block(&text, open.end), code.strip_suffix('\n').unwrap());
        assert_eq!(rows.get(close + 1).unwrap().body(&text), "Done.");
    }

    #[test]
    fn markdown_blocks_get_their_own_rows_and_plain_text_does_not() {
        let text = "# Title\n\nSome text\nmore text\n\n- one\n- two\n1. first\n## Sub\nend";
        let all = vec![text.to_string()];
        let rows = cut(&all, true);
        assert_eq!(
            kinds(&rows),
            vec![
                Kind::Heading(1),
                Kind::Text,
                Kind::Bullet,
                Kind::Bullet,
                Kind::Numbered,
                Kind::Heading(2),
                Kind::Text
            ]
        );
        let bodies: Vec<&str> = rows.rows.iter().map(|r| r.body(text)).collect();
        assert_eq!(bodies[1], "Some text\nmore text");
        assert_eq!(marker(Kind::Heading(1), bodies[0]), (None, "Title"));
        assert_eq!(marker(Kind::Bullet, bodies[2]), (Some("•"), "one"));
        assert_eq!(marker(Kind::Numbered, bodies[4]), (Some("1."), "first"));
        assert!(rows.rows.iter().all(|r| r.starts_line(text)));
        assert_eq!(kinds(&cut(&all, false)), vec![Kind::Text], "user text keeps its marks");
    }

    #[test]
    fn an_unclosed_block_while_streaming_is_still_code() {
        let text = "```\nfn main() {}\n``";
        let rows = cut(&[text.to_string()], true);
        assert_eq!(kinds(&rows), vec![Kind::FenceOpen, Kind::Code]);
        assert_eq!(code_block(text, rows.get(0).unwrap().end), "fn main() {}\n``");
    }

    /// The streaming invariant with Markdown: growing the text in odd steps (fences, headings and
    /// clusters arrive split) gives the same rows as one cut, and only the tail row is touched.
    #[test]
    fn streaming_growth_gives_the_same_rows_as_one_cut_and_only_touches_the_tail() {
        let mut full: String = (0..12_000).map(|i| if i % 97 == 0 { '\n' } else { 'a' }).collect();
        full.push_str(&"가나 ".repeat(4000));
        let block: String = (0..120).map(|i| format!("line {i} of code\n")).collect();
        full.push_str(&format!("\n# Head\n\n```rust\n{block}```\n- item\n```\n"));
        full.push_str(&"\u{1100}\u{1161}\u{11A8}".repeat(900));
        full.push_str("\n```\n\n1. done\n");
        for markdown in [false, true] {
            let mut all = vec!["question".to_string(), String::new()];
            let mut rows = cut(&all, markdown);
            let (mut at, mut step) = (0, 1);
            while at < full.len() {
                let mut next = (at + step).min(full.len());
                while !full.is_char_boundary(next) {
                    next += 1;
                }
                all[1].push_str(&full[at..next]);
                at = next;
                step = step * 3 % 1700 + 1;
                let before = rows.rows.clone();
                let edit = sync(&mut rows, &all, markdown).unwrap();
                let last = before.len() - 1;
                assert_eq!(edit.insert_at, before.len());
                assert_eq!(&rows.rows[..last], &before[..last]);
                assert_eq!(rows.rows[last].start, before[last].start);
            }
            assert_eq!(rows.rows, cut(&all, markdown).rows, "markdown={markdown}");
            assert_eq!(joined(&rows, &all), all);
        }
    }

    #[test]
    fn no_change_is_no_edit_and_new_messages_append_rows() {
        let mut all = vec!["a".to_string()];
        let mut rows = cut(&all, true);
        assert_eq!(sync(&mut rows, &all, true), None);
        all.push("b".into());
        assert_eq!(sync(&mut rows, &all, true), Some(Edit { remeasure: None, insert_at: 1, old_len: 1, new_len: 2 }));
    }
}
