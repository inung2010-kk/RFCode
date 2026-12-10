//! GPUI-free text buffer behind the composer: selection, IME marked text, UTF-16 mapping and the
//! same-event commit guard (GUARD3 G0 F6).
//!
//! Offsets are UTF-8 byte offsets on `char` boundaries. Cursor movement and deletion step over a
//! small set of extending scalars (ZWJ, variation selectors, emoji modifiers, combining marks), so
//! common emoji sequences and decomposed Hangul are not split. Full UAX #29 segmentation would need
//! a new crate and is out of G2 scope (ATLAS §2-5); rare clusters may still split.

use std::ops::Range;

#[derive(Debug, Default)]
pub struct Composer {
    text: String,
    /// Selection as anchor..head in byte offsets; `head` is the caret.
    anchor: usize,
    head: usize,
    marked: Option<Range<usize>>,
    /// Set when IME composition was committed during the current platform key event. The key that
    /// committed (Return, Escape, Tab) is then delivered in the same event and must not act.
    same_event_commit: Option<u64>,
    commit_epoch: u64,
    /// The macOS Korean 2-set input method composes without marked text: every jamo arrives as
    /// `insertText:` replacing the previous syllable in place. The last syllable stays open until
    /// the next non-Hangul key, so the first Return/Escape/Tab after it belongs to the IME.
    inline_syllable: bool,
}

impl Composer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.head
    }

    pub fn selected_range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn selection_reversed(&self) -> bool {
        self.head < self.anchor
    }

    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub fn is_composing(&self) -> bool {
        self.marked.is_some()
    }

    /// See the `inline_syllable` field.
    pub fn inline_syllable_open(&self) -> bool {
        self.inline_syllable
    }

    /// The key that closes an inline syllable (Return, Escape, Tab) was consumed by the IME.
    pub fn close_inline_syllable(&mut self) {
        self.inline_syllable = false;
    }

    /// Focus left the composer (another control, window or app). The input method ends its
    /// composition there, so nothing may stay open here: no marked range, no inline syllable
    /// (GUARD3 G2-L3). The typed text is kept as it is.
    pub fn end_composition_on_blur(&mut self) {
        self.marked = None;
        self.inline_syllable = false;
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selected_range()]
    }

    // ── same-event commit guard ─────────────────────────────────────────────────────────────

    /// A guard is active from an IME commit until [`Self::clear_same_event_commit`] runs on the
    /// next main-loop turn. No clock is involved.
    pub fn same_event_commit_active(&self) -> bool {
        self.same_event_commit.is_some()
    }

    /// Clear the guard set by commit `epoch`; a newer commit keeps its own guard.
    pub fn clear_same_event_commit(&mut self, epoch: u64) {
        if self.same_event_commit == Some(epoch) {
            self.same_event_commit = None;
        }
    }

    // ── editing ─────────────────────────────────────────────────────────────────────────────

    /// Replace the selection (or marked text) with `s`, ending composition.
    pub fn insert(&mut self, s: &str) {
        let range = self.marked.take().unwrap_or_else(|| self.selected_range());
        self.splice(range, s);
    }

    pub fn backspace(&mut self) -> bool {
        if self.is_composing() {
            return false;
        }
        let sel = self.selected_range();
        let range = if sel.is_empty() { self.previous_boundary(sel.start)..sel.start } else { sel };
        if range.is_empty() {
            return false;
        }
        self.splice(range, "");
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        if self.is_composing() {
            return false;
        }
        let sel = self.selected_range();
        let range = if sel.is_empty() { sel.start..self.next_boundary(sel.start) } else { sel };
        if range.is_empty() {
            return false;
        }
        self.splice(range, "");
        true
    }

    pub fn left(&mut self) {
        let sel = self.selected_range();
        let to = if sel.is_empty() { self.previous_boundary(self.head) } else { sel.start };
        self.move_to(to);
    }

    pub fn right(&mut self) {
        let sel = self.selected_range();
        let to = if sel.is_empty() { self.next_boundary(self.head) } else { sel.end };
        self.move_to(to);
    }

    pub fn move_to(&mut self, offset: usize) {
        self.inline_syllable = false;
        let offset = self.clamp(offset);
        self.anchor = offset;
        self.head = offset;
    }

    pub fn select_to(&mut self, offset: usize) {
        self.inline_syllable = false;
        self.head = self.clamp(offset);
    }

    pub fn select_all(&mut self) {
        self.inline_syllable = false;
        self.anchor = 0;
        self.head = self.text.len();
    }

    /// Empty the buffer (after a send). Ends composition and clears the guard.
    pub fn clear(&mut self) {
        self.text.clear();
        self.anchor = 0;
        self.head = 0;
        self.marked = None;
        self.inline_syllable = false;
    }

    pub fn line_start(&self, offset: usize) -> usize {
        self.text[..self.clamp(offset)].rfind('\n').map_or(0, |i| i + 1)
    }

    pub fn line_end(&self, offset: usize) -> usize {
        let o = self.clamp(offset);
        self.text[o..].find('\n').map_or(self.text.len(), |i| o + i)
    }

    fn splice(&mut self, range: Range<usize>, s: &str) {
        let range = self.clamp(range.start)..self.clamp(range.end);
        self.inline_syllable = false;
        self.text.replace_range(range.clone(), s);
        let caret = range.start + s.len();
        self.anchor = caret;
        self.head = caret;
    }

    fn clamp(&self, offset: usize) -> usize {
        let mut o = offset.min(self.text.len());
        while !self.text.is_char_boundary(o) {
            o -= 1;
        }
        o
    }

    pub fn previous_boundary(&self, offset: usize) -> usize {
        let mut o = self.clamp(offset);
        loop {
            let Some(c) = self.text[..o].chars().next_back() else { return o };
            o -= c.len_utf8();
            let before = self.text[..o].chars().next_back();
            if !(is_extend(c) || before == Some(ZWJ)) {
                return o;
            }
            if o == 0 {
                return 0;
            }
        }
    }

    pub fn next_boundary(&self, offset: usize) -> usize {
        let mut o = self.clamp(offset);
        let mut chars = self.text[o..].chars().peekable();
        let Some(first) = chars.next() else { return o };
        o += first.len_utf8();
        let mut joined = first == ZWJ;
        while let Some(&c) = chars.peek() {
            if is_extend(c) || joined {
                joined = c == ZWJ;
                o += c.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        o
    }

    // ── UTF-16 (the platform text input protocol counts UTF-16 units) ───────────────────────

    pub fn len_utf16(&self) -> usize {
        self.text.encode_utf16().count()
    }

    pub fn offset_to_utf16(&self, offset: usize) -> usize {
        self.text[..self.clamp(offset)].encode_utf16().count()
    }

    pub fn offset_from_utf16(&self, offset_utf16: usize) -> usize {
        let mut units = 0;
        for (i, c) in self.text.char_indices() {
            if units >= offset_utf16 {
                return i;
            }
            units += c.len_utf16();
        }
        self.text.len()
    }

    pub fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    /// UTF-16 range from the platform to a byte range. A reversed range (`start > end`, from a
    /// misbehaving input method or accessibility client) is normalized instead of panicking on
    /// slicing (GUARD3 G2-L1).
    pub fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let a = self.offset_from_utf16(range.start);
        let b = self.offset_from_utf16(range.end);
        a.min(b)..a.max(b)
    }

    pub fn text_for_range_utf16(&self, range_utf16: Range<usize>) -> (String, Range<usize>) {
        let range = self.range_from_utf16(&range_utf16);
        let actual = self.range_to_utf16(&range);
        (self.text[range].to_string(), actual)
    }

    pub fn set_selected_range_utf16(&mut self, range_utf16: Range<usize>) {
        let range = self.range_from_utf16(&range_utf16);
        self.inline_syllable = false;
        self.anchor = range.start;
        self.head = range.end;
    }

    /// `insertText:`. Returns the guard epoch when this committed a composition, so the caller can
    /// schedule [`Self::clear_same_event_commit`] for the next main-loop turn.
    pub fn replace_text_in_range_utf16(&mut self, range_utf16: Option<Range<usize>>, new_text: &str) -> Option<u64> {
        let was_composing = self.marked.is_some();
        let range = range_utf16
            .map(|r| self.range_from_utf16(&r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selected_range());
        self.marked = None;
        self.splice(range, new_text);
        self.inline_syllable = !was_composing && new_text.chars().last().is_some_and(is_hangul);
        if was_composing {
            self.commit_epoch += 1;
            self.same_event_commit = Some(self.commit_epoch);
            Some(self.commit_epoch)
        } else {
            None
        }
    }

    /// `setMarkedText:`. An empty string ends composition without committing anything.
    pub fn replace_and_mark_text_in_range_utf16(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
    ) {
        let range = range_utf16
            .map(|r| self.range_from_utf16(&r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selected_range());
        self.splice(range.clone(), new_text);
        self.marked = if new_text.is_empty() { None } else { Some(range.start..range.start + new_text.len()) };
        if let Some(sel) = new_selected_range_utf16 {
            // Relative to the new marked text, in UTF-16 units of `new_text`.
            let base = range.start;
            let to_bytes = |u: usize| {
                let mut units = 0;
                for (i, c) in new_text.char_indices() {
                    if units >= u {
                        return base + i;
                    }
                    units += c.len_utf16();
                }
                base + new_text.len()
            };
            self.anchor = to_bytes(sel.start);
            self.head = to_bytes(sel.end);
        }
    }

    /// `unmarkText`: keep the marked text as typed and end composition.
    pub fn unmark(&mut self) {
        self.marked = None;
    }
}

const ZWJ: char = '\u{200D}';

/// Hangul jamo, compatibility jamo and precomposed syllables.
fn is_hangul(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{A960}'..='\u{A97F}' | '\u{AC00}'..='\u{D7AF}' | '\u{D7B0}'..='\u{D7FF}')
}

fn is_extend(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036F}'      // combining diacritics
        | '\u{1160}'..='\u{11FF}'    // Hangul jungseong / jongseong (decomposed syllables)
        | '\u{200D}'                 // zero width joiner
        | '\u{20E3}'                 // combining enclosing keycap
        | '\u{FE00}'..='\u{FE0F}'    // variation selectors
        | '\u{1F3FB}'..='\u{1F3FF}'  // emoji skin tone modifiers
        | '\u{E0020}'..='\u{E007F}' // emoji tag sequence
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(s: &str) -> Composer {
        let mut c = Composer::new();
        c.insert(s);
        c
    }

    #[test]
    fn korean_two_set_composition_commits_once_and_sets_the_guard() {
        let mut c = typed("hi ");
        c.replace_and_mark_text_in_range_utf16(None, "ㅎ", None);
        c.replace_and_mark_text_in_range_utf16(None, "하", None);
        c.replace_and_mark_text_in_range_utf16(None, "한", None);
        assert!(c.is_composing());
        assert_eq!(c.text(), "hi 한");
        assert!(!c.same_event_commit_active());
        let epoch = c.replace_text_in_range_utf16(None, "한").expect("commit sets the guard");
        assert_eq!(c.text(), "hi 한");
        assert!(!c.is_composing());
        assert!(c.same_event_commit_active());
        c.clear_same_event_commit(epoch);
        assert!(!c.same_event_commit_active());
    }

    #[test]
    fn plain_insert_text_does_not_set_the_guard() {
        let mut c = Composer::new();
        assert_eq!(c.replace_text_in_range_utf16(None, "a"), None);
        assert!(!c.same_event_commit_active());
    }

    #[test]
    fn stale_clear_keeps_a_newer_guard() {
        let mut c = Composer::new();
        c.replace_and_mark_text_in_range_utf16(None, "ㄱ", None);
        let first = c.replace_text_in_range_utf16(None, "ㄱ").expect("guard");
        c.replace_and_mark_text_in_range_utf16(None, "ㄴ", None);
        let second = c.replace_text_in_range_utf16(None, "ㄴ").expect("guard");
        c.clear_same_event_commit(first);
        assert!(c.same_event_commit_active());
        c.clear_same_event_commit(second);
        assert!(!c.same_event_commit_active());
    }

    #[test]
    fn escape_cancel_via_empty_mark_removes_only_the_composition() {
        let mut c = typed("ok ");
        c.replace_and_mark_text_in_range_utf16(None, "가", None);
        c.replace_and_mark_text_in_range_utf16(None, "", None);
        assert_eq!(c.text(), "ok ");
        assert!(!c.is_composing());
    }

    #[test]
    fn utf16_mapping_handles_astral_and_hangul() {
        let c = typed("a😀한");
        assert_eq!(c.len_utf16(), 4);
        assert_eq!(c.offset_to_utf16(c.text().len()), 4);
        assert_eq!(c.offset_from_utf16(1), 1);
        assert_eq!(c.offset_from_utf16(3), 5);
        assert_eq!(c.text_for_range_utf16(1..3).0, "😀");
    }

    #[test]
    fn backspace_keeps_emoji_sequences_whole() {
        let mut c = typed("x👍🏽");
        assert!(c.backspace());
        assert_eq!(c.text(), "x");
        let mut c = typed("y👩\u{200D}💻");
        assert!(c.backspace());
        assert_eq!(c.text(), "y");
        let mut c = typed("한글");
        assert!(c.backspace());
        assert_eq!(c.text(), "한");
    }

    #[test]
    fn editing_keys_do_nothing_while_composing() {
        let mut c = typed("ab");
        c.replace_and_mark_text_in_range_utf16(None, "ㄱ", None);
        assert!(!c.backspace());
        assert!(!c.delete_forward());
        assert_eq!(c.text(), "abㄱ");
    }

    #[test]
    fn multiline_text_is_kept_verbatim() {
        let mut c = typed("  첫 줄\n");
        c.insert("second\t😀  ");
        assert_eq!(c.text(), "  첫 줄\nsecond\t😀  ");
        assert_eq!(c.line_start(c.cursor()), "  첫 줄\n".len());
        c.clear();
        assert_eq!(c.text(), "");
    }

    #[test]
    fn korean_inline_insert_keeps_the_syllable_open_until_another_key() {
        // macOS Korean 2-set: no marked text, each jamo replaces the syllable in place.
        let mut c = Composer::new();
        assert_eq!(c.replace_text_in_range_utf16(None, "ㅎ"), None);
        c.replace_text_in_range_utf16(Some(0..1), "하");
        c.replace_text_in_range_utf16(Some(0..1), "한");
        assert_eq!(c.text(), "한");
        assert!(c.inline_syllable_open());
        assert!(!c.same_event_commit_active());
        c.close_inline_syllable();
        assert!(!c.inline_syllable_open());

        c.replace_text_in_range_utf16(None, "ㄱ");
        assert!(c.inline_syllable_open());
        c.replace_text_in_range_utf16(None, " ");
        assert!(!c.inline_syllable_open(), "a non-Hangul insert closes it");

        c.replace_text_in_range_utf16(None, "ㄱ");
        c.left();
        assert!(!c.inline_syllable_open(), "moving the caret closes it");
        c.replace_text_in_range_utf16(None, "abc");
        assert!(!c.inline_syllable_open());
        c.insert("ㄴ");
        assert!(!c.inline_syllable_open(), "paste-like inserts never open it");
    }

    #[test]
    #[allow(clippy::reversed_empty_ranges)] // reversed on purpose: that is the input under test
    fn inverted_utf16_range_is_normalized_without_panic() {
        // GUARD3 G2-L1: a reversed range used to panic while slicing.
        let mut c = typed("hello world");
        assert_eq!(c.text_for_range_utf16(5..2), ("llo".to_string(), 2..5));
        c.set_selected_range_utf16(5..2);
        assert_eq!(c.selected_range(), 2..5);
        assert_eq!(c.replace_text_in_range_utf16(Some(5..2), "x"), None);
        assert_eq!(c.text(), "hex world");
        c.replace_and_mark_text_in_range_utf16(Some(3..1), "YY", Some(2..0));
        assert_eq!(c.text(), "hYY world");
        assert_eq!(c.marked_range(), Some(1..3));
        // Out-of-bounds and reversed together stay inside the text.
        let (s, r) = c.text_for_range_utf16(99..4);
        assert_eq!((s.as_str(), r), ("world", 4..9));
    }

    #[test]
    fn blur_ends_any_open_composition_and_keeps_the_text() {
        // GUARD3 G2-L3: Korean 2-set inline syllable, then the window or composer loses focus.
        let mut c = Composer::new();
        c.replace_text_in_range_utf16(None, "ㅎ");
        c.replace_text_in_range_utf16(Some(0..1), "하");
        c.replace_text_in_range_utf16(Some(0..1), "한");
        assert!(c.inline_syllable_open());
        c.end_composition_on_blur();
        assert!(!c.inline_syllable_open());
        assert_eq!(c.text(), "한");

        // Marked-text input methods: the marked range ends, its text stays.
        c.replace_and_mark_text_in_range_utf16(None, "かな", None);
        assert!(c.is_composing());
        c.end_composition_on_blur();
        assert!(!c.is_composing());
        assert_eq!(c.text(), "한かな");
    }
}
