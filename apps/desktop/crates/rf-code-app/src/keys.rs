//! Keyboard routing decisions (ATLAS G2 §2-1, GUARD3 G0 F6), kept free of GPUI so every rule has a
//! test. The view only asks these functions and acts on the answer.
//!
//! Deny-first: nothing here can return an allow except [`allow_key`], and only for a fresh
//! (not held) Return/Space press on the focused, enabled Allow button.

/// What the composer is doing with IME right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ime {
    /// Marked (uncommitted) text exists.
    pub composing: bool,
    /// A composition was committed in this same platform key event.
    pub committed_this_event: bool,
    /// An inline (unmarked) Hangul syllable is still open in the focused composer: the next
    /// Return/Escape/Tab only closes it. Buttons (Send) are not affected.
    pub inline_syllable: bool,
}

impl Ime {
    /// Text input is mid-composition: Send stays disabled.
    pub fn busy(self) -> bool {
        self.composing || self.committed_this_event
    }

    /// Return/Escape/Tab belong to the input method.
    pub fn owns_key(self) -> bool {
        self.busy() || self.inline_syllable
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReturnAction {
    /// The key belongs to the IME (it confirmed the composition), or sending is not possible.
    Ignore,
    Newline,
    Submit,
}

/// Return / Shift+Return inside the composer. Never touches an approval.
pub fn composer_return(ime: Ime, shift: bool, can_send: bool) -> ReturnAction {
    if ime.owns_key() {
        ReturnAction::Ignore
    } else if shift {
        ReturnAction::Newline
    } else if can_send {
        ReturnAction::Submit
    } else {
        ReturnAction::Ignore
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeAction {
    /// IME owns Escape (composition cancel), or there is nothing to cancel.
    Ignore,
    Deny,
    Stop,
}

/// Escape anywhere in the window: Deny a pending approval, otherwise Stop a running turn.
pub fn escape(ime: Ime, approval_pending: bool, turn_stoppable: bool) -> EscapeAction {
    if ime.owns_key() {
        EscapeAction::Ignore
    } else if approval_pending {
        EscapeAction::Deny
    } else if turn_stoppable {
        EscapeAction::Stop
    } else {
        EscapeAction::Ignore
    }
}

/// Tab / Shift+Tab focus movement. IME may use Tab (candidate lists), so it is left alone while
/// composing or right after a commit in the same event.
pub fn tab_moves_focus(ime: Ime) -> bool {
    !ime.owns_key()
}

/// A key press on an approval button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButtonKey<'a> {
    pub key: &'a str,
    /// Auto-repeat of a key that was already down (it started somewhere else).
    pub held: bool,
    /// Any of Cmd, Ctrl, Alt, Shift, Fn.
    pub modified: bool,
}

fn activates(k: ButtonKey<'_>) -> bool {
    !k.held && !k.modified && matches!(k.key, "enter" | "space")
}

/// Allow once runs only for a fresh Return/Space on the Allow button that has focus and is enabled.
pub fn allow_key(k: ButtonKey<'_>, allow_focused: bool, allow_enabled: bool) -> bool {
    allow_focused && allow_enabled && activates(k)
}

/// Deny runs for Return/Space on the focused Deny button.
pub fn deny_key(k: ButtonKey<'_>, deny_focused: bool) -> bool {
    deny_focused && activates(k)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: Ime = Ime { composing: false, committed_this_event: false, inline_syllable: false };
    const COMPOSING: Ime = Ime { composing: true, committed_this_event: false, inline_syllable: false };
    const COMMITTED: Ime = Ime { composing: false, committed_this_event: true, inline_syllable: false };
    const INLINE: Ime = Ime { composing: false, committed_this_event: false, inline_syllable: true };

    fn key(key: &str) -> ButtonKey<'_> {
        ButtonKey { key, held: false, modified: false }
    }

    #[test]
    fn return_while_composing_or_on_commit_never_sends() {
        for ime in [COMPOSING, COMMITTED, INLINE] {
            assert_eq!(composer_return(ime, false, true), ReturnAction::Ignore);
            assert_eq!(composer_return(ime, true, true), ReturnAction::Ignore);
        }
        assert_eq!(composer_return(IDLE, false, true), ReturnAction::Submit);
        assert_eq!(composer_return(IDLE, false, false), ReturnAction::Ignore);
        assert_eq!(composer_return(IDLE, true, false), ReturnAction::Newline);
    }

    #[test]
    fn escape_while_composing_only_belongs_to_the_ime() {
        for ime in [COMPOSING, COMMITTED, INLINE] {
            assert_eq!(escape(ime, true, true), EscapeAction::Ignore);
            assert_eq!(escape(ime, false, true), EscapeAction::Ignore);
        }
    }

    #[test]
    fn escape_denies_first_then_stops() {
        assert_eq!(escape(IDLE, true, true), EscapeAction::Deny);
        assert_eq!(escape(IDLE, false, true), EscapeAction::Stop);
        assert_eq!(escape(IDLE, false, false), EscapeAction::Ignore);
    }

    #[test]
    fn tab_is_left_to_the_ime_while_composing() {
        assert!(!tab_moves_focus(COMPOSING));
        assert!(!tab_moves_focus(COMMITTED));
        assert!(!tab_moves_focus(INLINE));
        assert!(tab_moves_focus(IDLE));
    }

    #[test]
    fn allow_needs_focus_enabled_and_a_fresh_plain_press() {
        assert!(allow_key(key("enter"), true, true));
        assert!(allow_key(key("space"), true, true));
        assert!(!allow_key(key("enter"), false, true), "global Return never allows");
        assert!(!allow_key(key("enter"), true, false), "disabled Allow never allows");
        assert!(!allow_key(key("tab"), true, true), "focusing Allow with Tab does not allow");
        assert!(!allow_key(ButtonKey { key: "enter", held: true, modified: false }, true, true));
        assert!(!allow_key(ButtonKey { key: "enter", held: false, modified: true }, true, true));
        assert!(!allow_key(key("a"), true, true));
    }

    #[test]
    fn deny_runs_on_the_focused_deny_button() {
        assert!(deny_key(key("enter"), true));
        assert!(deny_key(key("space"), true));
        assert!(!deny_key(key("enter"), false));
        assert!(!deny_key(ButtonKey { key: "enter", held: true, modified: false }, true));
    }

    #[test]
    fn an_open_inline_syllable_owns_keys_but_not_the_send_button() {
        assert!(INLINE.owns_key());
        assert!(!INLINE.busy());
    }
}
