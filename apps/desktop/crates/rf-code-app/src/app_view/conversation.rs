//! Message rows (PIXEL G3 v0.1 §3/§6.1): user bubbles, agent text with basic Markdown, code
//! blocks as one r12 card drawn across their rows, gray notice rows, and Jump to latest.
//!
//! The list asks only for the rows on screen; each row parses only its own ≤2 KiB slice.

use gpui::{
    AnyElement, Context, Div, Focusable, FontWeight, Role, SharedString, Stateful, StyledText, TextRun, Window, div,
    prelude::*, px,
};
use rf_code_state::Message;

use super::{AppView, message_text};
use crate::icons::Icon;
use crate::markdown::{self, Span};
use crate::rows::{self, Kind, Row};
use crate::theme;

/// The static streaming mark (no blinking, v0.1 §2.5).
const STREAM_MARK: &str = "▍";
/// Above the first [`Kind::Plain`] row of a very long answer (GUARD3 G3-L3).
const PLAIN_NOTE: &str = "Formatting stops here: the rest of this long answer is shown as plain text.";

impl AppView {
    pub(super) fn render_row(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(ix) else { return div().into_any_element() };
        if self.hidden_notice == Some(row.msg) {
            // The engine error card shows this text now (GUARD3 G3-L4).
            return div().into_any_element();
        }
        let messages = self.state.messages();
        let Some(message) = messages.get(row.msg) else { return div().into_any_element() };
        let text = message_text(message);
        let body = row.body(&text);
        let first = self.rows.is_first_of_message(ix);
        let last = self.rows.is_last_of_message(ix);
        let who = match message {
            Message::User { .. } => "You",
            Message::Agent { .. } => "RF Code",
            Message::Notice(_) => "Notice",
        };
        // Fence rows read as what they are, not as backticks (GUARD3 G3-M2 note).
        let spoken = match row.kind {
            Kind::FenceOpen if row.starts_line(&text) => match rows::fence_language(body) {
                "" => "Code block".to_string(),
                language => format!("Code block, {language}"),
            },
            Kind::FenceClose => "End of code block".to_string(),
            Kind::Plain if self.plain_starts(ix) => format!("{PLAIN_NOTE} {body}"),
            _ => body.to_string(),
        };
        let label = if first { format!("{who}: {spoken}") } else { spoken };
        let content = match message {
            Message::User { .. } => user_piece(body, first, last),
            Message::Agent { turn, .. } => {
                let streaming = last && super::is_open(&self.state, row.msg);
                let header = first.then(|| self.agent_header(*turn));
                let block = self.agent_block(ix, row, &text, body, first, last, streaming, cx);
                div().flex().flex_col().children(header).child(block).into_any_element()
            }
            Message::Notice(_) => theme::META
                .on(div())
                .pt(theme::SP2)
                .text_color(theme::text_secondary())
                .child(body.to_string())
                .into_any_element(),
        };
        div()
            .id(("message", ix))
            .role(Role::ListItem)
            .aria_label(SharedString::from(label))
            .aria_position_in_set(ix + 1)
            .aria_size_of_set(self.rows.len())
            .w_full()
            .flex()
            .justify_center()
            .child(div().w_full().max_w(theme::CONVERSATION_MAX + theme::SP4 * 2.).px(theme::SP4).child(content))
            .into_any_element()
    }

    /// "RF Code · Working 0:12" / "RF Code · Worked 1m 56s".
    fn agent_header(&self, turn: u64) -> Div {
        theme::META
            .on(div())
            .pt(theme::SP4)
            .pb(theme::SP1)
            .flex()
            .gap(theme::SP1)
            .text_color(theme::text_secondary())
            .child(div().font_weight(FontWeight::SEMIBOLD).child(super::APP_NAME))
            .children(self.header_meta(turn).map(|m| div().child(format!("· {m}"))))
    }

    #[allow(clippy::too_many_arguments)]
    fn agent_block(
        &self,
        ix: usize,
        row: Row,
        text: &str,
        body: &str,
        first: bool,
        last: bool,
        streaming: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let starts_line = row.starts_line(text);
        // A new block after the first one in the message gets space above it.
        let block_start = starts_line && !first;
        let mark = |s: &str| if streaming { format!("{s}{STREAM_MARK}") } else { s.to_string() };
        match row.kind {
            Kind::Text => theme::BODY
                .on(div())
                .text_color(theme::text_primary())
                .when(block_start, |d| d.mt(theme::SP2))
                .child(inline(&mark(body), gpui::FontWeight::NORMAL))
                .into_any_element(),
            Kind::Heading(level) => {
                let (_, rest) = if starts_line { rows::marker(row.kind, body) } else { (None, body) };
                let style = if level <= 2 { theme::TITLE } else { theme::BODY };
                style
                    .on(div())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_primary())
                    .when(block_start, |d| d.mt(theme::SP3))
                    .child(inline(&mark(rest), FontWeight::SEMIBOLD))
                    .into_any_element()
            }
            Kind::Bullet | Kind::Numbered => {
                let (marker, rest) = if starts_line { rows::marker(row.kind, body) } else { (None, body) };
                theme::BODY
                    .on(div())
                    .flex()
                    .text_color(theme::text_primary())
                    .when(block_start, |d| d.mt(theme::SP1))
                    .child(
                        div()
                            .flex_none()
                            .w(px(20.))
                            .text_color(theme::text_secondary())
                            .children(marker.map(str::to_string)),
                    )
                    .child(div().flex_1().min_w_0().child(inline(&mark(rest), FontWeight::NORMAL)))
                    .into_any_element()
            }
            Kind::FenceOpen => {
                let language = rows::fence_language(body);
                let language = if language.is_empty() { "Code" } else { language };
                card(div().mt(theme::SP2).border_t_1().rounded_t(theme::R_CARD), last)
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .justify_between()
                    // A long language name is cut, never pushing Copy out (GUARD3 G3-L1).
                    .child(
                        theme::META
                            .on(div())
                            .min_w_0()
                            .truncate()
                            .text_color(theme::text_secondary())
                            .child(language.to_string()),
                    )
                    .child(self.copy_button(ix, row, cx))
                    .into_any_element()
            }
            Kind::Code => card(div(), last)
                .py(px(1.))
                .min_h(theme::CODE.line)
                .child(
                    theme::CODE.on(div()).font(theme::code_font()).text_color(theme::text_primary()).child(mark(body)),
                )
                .into_any_element(),
            Kind::FenceClose => card(div(), true).h(theme::SP2).into_any_element(),
            Kind::Plain => theme::BODY
                .on(div())
                .flex()
                .flex_col()
                .text_color(theme::text_primary())
                .when(self.plain_starts(ix), |d| {
                    d.child(
                        theme::META
                            .on(div())
                            .mt(theme::SP2)
                            .mb(theme::SP1)
                            .text_color(theme::text_secondary())
                            .child(PLAIN_NOTE),
                    )
                })
                .child(mark(body))
                .into_any_element(),
        }
    }

    /// Row `ix` is the first plain row of its message (the formatting limit was reached there).
    fn plain_starts(&self, ix: usize) -> bool {
        let prev = ix.checked_sub(1).and_then(|p| self.rows.get(p));
        self.rows
            .get(ix)
            .is_some_and(|r| r.kind == Kind::Plain && prev.is_none_or(|p| p.msg != r.msg || p.kind != Kind::Plain))
    }

    fn copy_button(&self, ix: usize, row: Row, cx: &mut Context<Self>) -> Stateful<Div> {
        let copied = self.copied == Some((row.msg, row.start));
        let (msg, start, end) = (row.msg, row.start, row.end);
        theme::META
            .on(div().id(("copy", ix)))
            .role(Role::Button)
            .aria_label(if copied { "Copied" } else { "Copy code" })
            .h(px(22.))
            .px(theme::SP2)
            .flex()
            .items_center()
            .gap(theme::SP1)
            .rounded(theme::R_CHIP)
            .cursor_pointer()
            .hover(|s| s.bg(theme::bg_raised()))
            .text_color(theme::text_secondary())
            .when(copied, |d| d.child(Icon::Check.element().size(theme::ICON_META).text_color(theme::success())))
            .child(if copied { "Copied" } else { "Copy" })
            .on_click(cx.listener(move |this, _, _, cx| this.copy_code(msg, start, end, cx)))
    }

    pub(super) fn jump_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        theme::LABEL
            .on(div().id("jump"))
            .role(Role::Button)
            .accessibility_id("jump-to-latest")
            .aria_label("Jump to latest message")
            .absolute()
            .bottom(theme::SP3)
            .right(theme::SP4)
            .h(theme::CONTROL_H)
            .px(theme::SP3)
            .flex()
            .items_center()
            .gap(theme::SP1)
            .rounded_full()
            .bg(theme::bg_raised())
            .border_1()
            .border_color(theme::border_control())
            .text_color(theme::text_primary())
            .cursor_pointer()
            .child(Icon::Chevron.element().size(theme::ICON).text_color(theme::text_primary()))
            .child("Jump to latest")
            .when(self.unseen, |d| d.child(div().size(px(6.)).rounded_full().bg(theme::accent_text())))
            .on_click(cx.listener(|this, _, window, cx| {
                this.jump_to_latest(cx);
                if this.composer_enabled() {
                    window.focus(&this.composer.focus_handle(cx), cx);
                }
            }))
    }
}

/// One row of a user bubble; the rows of a long message stack into one bubble.
fn user_piece(body: &str, first: bool, last: bool) -> AnyElement {
    let whole = first && last;
    div()
        .flex()
        .justify_end()
        .when(first, |d| d.pt(theme::SP4))
        .child(
            theme::BODY
                .on(div())
                .max_w(theme::BUBBLE_MAX)
                .when(!whole, |d| d.w_full())
                .bg(theme::bg_raised())
                .px(theme::SP3)
                .text_color(theme::text_primary())
                .when(first, |d| d.pt(theme::SP2).rounded_t(theme::R_CARD))
                .when(last, |d| d.pb(theme::SP2).rounded_b(theme::R_CARD))
                .child(body.to_string()),
        )
        .into_any_element()
}

/// A slice of the code card: `bg.panel` with side borders; `closed` draws its bottom edge (the
/// closing fence, or the last row of a block that is still streaming or never closed).
fn card(d: Div, closed: bool) -> Div {
    d.bg(theme::bg_panel())
        .border_color(theme::border_subtle())
        .border_l_1()
        .border_r_1()
        .px(theme::SP3)
        .when(closed, |d| d.border_b_1().rounded_b(theme::R_CARD))
}

/// Row text with its inline `code` and **bold** spans.
fn inline(src: &str, weight: FontWeight) -> AnyElement {
    let (plain, spans) = markdown::inline(src);
    if spans.is_empty() {
        return plain.into_any_element();
    }
    let base = TextRun {
        len: 0,
        font: gpui::Font { weight, ..gpui::font(theme::UI_FONT) },
        color: theme::text_primary().into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let mut runs = Vec::with_capacity(spans.len() * 2 + 1);
    let mut at = 0;
    for (range, span) in spans {
        if range.start > at {
            runs.push(TextRun { len: range.start - at, ..base.clone() });
        }
        let run = match span {
            Span::Code => TextRun {
                len: range.len(),
                font: theme::code_font(),
                background_color: Some(theme::bg_raised().into()),
                ..base.clone()
            },
            Span::Bold => TextRun {
                len: range.len(),
                font: gpui::Font { weight: FontWeight::SEMIBOLD, ..base.font.clone() },
                ..base.clone()
            },
        };
        runs.push(run);
        at = range.end;
    }
    if plain.len() > at {
        runs.push(TextRun { len: plain.len() - at, ..base });
    }
    StyledText::new(plain).with_runs(runs).into_any_element()
}
