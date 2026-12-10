//! Inline Markdown for one display row (G3 "Markdown basics"): `code` and **bold**. Blocks
//! (headings, lists, code fences) are cut into rows by [`crate::rows`]. Unmatched marks stay as
//! typed. Only the visible rows are parsed, at most `ROW_MAX` bytes each.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    Code,
    Bold,
}

/// The row's text without the inline marks, and the byte ranges (in that text) of its code and
/// bold spans, in order and not overlapping.
pub fn inline(src: &str) -> (String, Vec<(Range<usize>, Span)>) {
    let mut out = String::with_capacity(src.len());
    let mut spans = Vec::new();
    let mut rest = src;
    while !rest.is_empty() {
        let next = rest.find(['`', '*']);
        let Some(at) = next else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix('`') {
            // `code`: up to the next backtick on the row, not empty.
            if let Some(end) = after.find('`').filter(|&e| e > 0) {
                let start = out.len();
                out.push_str(&after[..end]);
                spans.push((start..out.len(), Span::Code));
                rest = &after[end + 1..];
                continue;
            }
            out.push('`');
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix("**") {
            // **bold**: not empty, not starting with a space.
            if let Some(end) = after.find("**").filter(|&e| e > 0 && !after.starts_with(' ')) {
                let start = out.len();
                out.push_str(&after[..end]);
                spans.push((start..out.len(), Span::Bold));
                rest = &after[end + 2..];
                continue;
            }
            out.push_str("**");
            rest = after;
            continue;
        }
        out.push('*');
        rest = &rest[1..];
    }
    (out, spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_and_bold_lose_their_marks() {
        let (text, spans) = inline("Run `cargo test` and **check** it.");
        assert_eq!(text, "Run cargo test and check it.");
        assert_eq!(spans, vec![(4..14, Span::Code), (19..24, Span::Bold)]);
        assert_eq!(&text[4..14], "cargo test");
    }

    #[test]
    fn unmatched_or_empty_marks_stay_as_typed() {
        for s in ["a ` b", "``", "2 * 3 = 6", "** not bold**", "a **b", "****", "가`나"] {
            let (text, spans) = inline(s);
            assert_eq!(text, s, "{s}");
            assert!(spans.is_empty(), "{s}");
        }
    }

    #[test]
    fn hangul_and_code_mix_on_char_boundaries() {
        let (text, spans) = inline("함수 `검사()`를 **한 번** 불러요");
        assert_eq!(text, "함수 검사()를 한 번 불러요");
        for (range, _) in &spans {
            assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end));
        }
        assert_eq!(&text[spans[0].0.clone()], "검사()");
        assert_eq!(&text[spans[1].0.clone()], "한 번");
    }
}
