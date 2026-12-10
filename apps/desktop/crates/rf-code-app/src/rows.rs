//! Display rows for the message list (G2-N).
//!
//! A message is shown as one or more list rows of at most [`ROW_MAX`] bytes, so the virtualized
//! list lays out and keeps only the rows on screen. Without this a 10 MB streamed answer was one
//! list item: every frame copied and shaped the whole text (≈2.7 GB RSS in the `[g2:load]` run).
//!
//! The transcript is append-only (new messages, or text appended to the last one), and a row's cut
//! depends only on the [`ROW_MAX`] bytes after its start. So once a message grows past a row, that
//! row never changes again: each sync re-cuts only the last row and appends new ones.

use std::borrow::Cow;

/// Largest row, in bytes. Short enough that shaping one row is cheap, long enough that ordinary
/// messages stay one row.
pub const ROW_MAX: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    /// Index into `AppState::messages`.
    pub msg: usize,
    /// Byte range of the message text (char boundaries).
    pub start: usize,
    pub end: usize,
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

impl Rows {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn get(&self, ix: usize) -> Option<Row> {
        self.rows.get(ix).copied()
    }

    /// The row is the last one of its message.
    pub fn is_last_of_message(&self, ix: usize) -> bool {
        match (self.rows.get(ix), self.rows.get(ix + 1)) {
            (Some(row), Some(next)) => next.msg != row.msg,
            (Some(_), None) => true,
            _ => false,
        }
    }

    /// Bring the rows up to date with `count` messages, `text(i)` being message `i`'s text. Only
    /// the last known message and new ones are read. Returns `None` when nothing changed.
    pub fn sync<'a>(&mut self, count: usize, mut text: impl FnMut(usize) -> Cow<'a, str>) -> Option<Edit> {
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
            Some(row) if !text(row.msg).is_char_boundary(row.start) => {
                self.rows.clear();
                self.msgs = 0;
                None
            }
            other => other,
        };
        let first = self.msgs.saturating_sub(1);
        let at = self.rows.len();
        for msg in first..count {
            let t = text(msg);
            let mut start = match resume {
                Some(row) if row.msg == msg => row.start,
                _ => 0,
            };
            loop {
                let end = cut(&t, start);
                self.rows.push(Row { msg, start, end });
                if end >= t.len() {
                    break;
                }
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

/// End of the row that starts at `start`: the rest of the text when it fits, else a cut after the
/// last newline (or space) in the second half of the next `ROW_MAX` bytes, else at a char boundary.
fn cut(text: &str, start: usize) -> usize {
    // Saturating (G2N-L2): messages are append-only today, but a shorter text must not panic.
    if text.len().saturating_sub(start) <= ROW_MAX {
        return text.len();
    }
    let mut limit = start + ROW_MAX;
    while !text.is_char_boundary(limit) {
        limit -= 1;
    }
    let window = &text[start..limit];
    let after = |i: usize| (i + 1 >= ROW_MAX / 2).then_some(start + i + 1);
    window.rfind('\n').and_then(after).or_else(|| window.rfind(' ').and_then(after)).unwrap_or(limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// G2N-L2: a message that shrinks below its open row (never done by the reducer) rebuilds the
    /// rows instead of panicking or keeping a row past the text's end.
    #[test]
    fn a_shrunk_message_rebuilds_instead_of_panicking() {
        let mut rows = Rows::default();
        let long = vec!["a".repeat(ROW_MAX * 3)];
        rows.sync(1, texts(&long)).unwrap();
        assert_eq!(rows.len(), 3);
        let short = vec!["b".repeat(10)];
        let edit = rows.sync(1, texts(&short)).unwrap();
        assert_eq!((edit.insert_at, edit.old_len, edit.new_len), (0, 3, 1));
        assert_eq!(rows.get(0).map(|row| (row.start, row.end)), Some((0, 10)));
        assert_eq!(cut("abc", 10), 3, "saturating: no underflow");
    }

    fn texts<'a>(all: &'a [String]) -> impl FnMut(usize) -> Cow<'a, str> + 'a {
        |i| Cow::Borrowed(all[i].as_str())
    }

    fn joined(rows: &Rows, all: &[String]) -> Vec<String> {
        let mut out = vec![String::new(); all.len()];
        for r in &rows.rows {
            out[r.msg].push_str(&all[r.msg][r.start..r.end]);
        }
        out
    }

    #[test]
    fn short_messages_are_one_row_each_and_empty_text_still_has_a_row() {
        let all = vec!["hello".to_string(), String::new(), "x".repeat(ROW_MAX)];
        let mut rows = Rows::default();
        let edit = rows.sync(3, texts(&all)).unwrap();
        assert_eq!(edit, Edit { remeasure: None, insert_at: 0, old_len: 0, new_len: 3 });
        assert_eq!(rows.get(1), Some(Row { msg: 1, start: 0, end: 0 }));
        assert!(rows.is_last_of_message(0) && rows.is_last_of_message(2));
    }

    #[test]
    fn long_text_is_cut_at_newlines_spaces_or_char_boundaries_and_nothing_is_lost() {
        let lines = "line of text\n".repeat(1000);
        let words = "word ".repeat(2000);
        let korean = "가".repeat(3000); // 3-byte chars, no spaces
        let all = vec![lines, words, korean];
        let mut rows = Rows::default();
        rows.sync(3, texts(&all));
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

    #[test]
    fn streaming_growth_gives_the_same_rows_as_one_cut_and_only_touches_the_tail() {
        let full: String =
            (0..12_000).map(|i| if i % 97 == 0 { '\n' } else { 'a' }).collect::<String>() + &"가나 ".repeat(4000);
        let mut all = vec!["question".to_string(), String::new()];
        let mut rows = Rows::default();
        rows.sync(2, texts(&all));
        let mut at = 0;
        let mut step = 1;
        while at < full.len() {
            let mut next = (at + step).min(full.len());
            while !full.is_char_boundary(next) {
                next += 1;
            }
            all[1].push_str(&full[at..next]);
            at = next;
            step = step * 3 % 1700 + 1;
            let before = rows.rows.clone();
            let edit = rows.sync(2, texts(&all)).unwrap();
            // Rows before the old last row never change; that row keeps its start and grows.
            let last = before.len() - 1;
            assert_eq!(edit.remeasure, Some(last));
            assert_eq!(edit.insert_at, before.len());
            assert_eq!(&rows.rows[..last], &before[..last]);
            assert_eq!(rows.rows[last].start, before[last].start);
        }
        let mut once = Rows::default();
        once.sync(2, texts(&all));
        assert_eq!(rows.rows, once.rows);
        assert_eq!(joined(&rows, &all), all);
    }

    #[test]
    fn no_change_is_no_edit_and_new_messages_append_rows() {
        let mut all = vec!["a".to_string()];
        let mut rows = Rows::default();
        rows.sync(1, texts(&all));
        assert_eq!(rows.sync(1, texts(&all)), None);
        all.push("b".into());
        assert_eq!(rows.sync(2, texts(&all)), Some(Edit { remeasure: None, insert_at: 1, old_len: 1, new_len: 2 }));
    }
}
