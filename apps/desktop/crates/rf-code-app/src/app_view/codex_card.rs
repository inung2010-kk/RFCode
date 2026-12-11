//! G4-C2 cards: the Codex question card (pinned TUI choices, thread label, full host and URL) and
//! the five-minute stall notice with an emphasised Stop. Words come from [`crate::codex_view`].

use gpui::{AnyElement, Context, Div, KeyDownEvent, Role, SharedString, Stateful, Window, div, prelude::*, px};
use rf_code_state::Input;

use super::AppView;
use super::chrome::ring;
use crate::a11y::DisabledButton;
use crate::codex_view::{self, ANSWER_HINT, STALL_TEXT};
use crate::icons::Icon;
use crate::keys;
use crate::theme;

fn face(id: SharedString, label: SharedString, strong: bool) -> Stateful<Div> {
    theme::LABEL
        .on(div().id(id.clone()))
        .role(Role::Button)
        .accessibility_id(id)
        .aria_label(label.clone())
        .h(theme::CONTROL_H)
        .px(theme::SP3)
        .flex()
        .items_center()
        .rounded(theme::R_CONTROL)
        .border_1()
        .cursor_pointer()
        .when(strong, |d| d.bg(theme::danger()).border_color(theme::danger()).text_color(theme::on_accent()))
        .when(!strong, |d| {
            d.bg(theme::bg_raised()).border_color(theme::border_control()).text_color(theme::text_primary())
        })
        .child(label)
}

fn disabled_face(id: SharedString, label: SharedString, why: &'static str) -> DisabledButton {
    let face = theme::LABEL
        .on(div())
        .h(theme::CONTROL_H)
        .px(theme::SP3)
        .flex()
        .items_center()
        .rounded(theme::R_CONTROL)
        .bg(theme::bg_raised())
        .border_1()
        .border_color(theme::border_subtle())
        .text_color(theme::text_secondary())
        .child(label.clone());
    DisabledButton::new(id, label, face).description(why)
}

impl AppView {
    /// The oldest open Codex question of the shown conversation.
    pub(super) fn codex_card(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let (Some(card), Some(pending)) = (codex_view::card(&self.state), self.state.codex_pending()) else {
            return div().into_any_element();
        };
        let key = pending.request.key.clone();
        let mut buttons = div().flex().flex_wrap().items_center().gap(theme::SP2).mt(theme::SP1);
        for (i, choice) in card.choices.iter().enumerate() {
            let id = SharedString::from(format!("codex-choice-{i}"));
            let label = SharedString::from(choice.label.clone());
            if !choice.enabled {
                buttons = buttons.child(disabled_face(id, label, choice.why.unwrap_or("Not available")));
                continue;
            }
            let focus = self.codex_focus.get(i).cloned();
            let focused = focus.as_ref().is_some_and(|f| f.is_focused(window));
            let (k, url, opens, index) = (key.clone(), card.url.clone(), choice.opens_url, choice.index);
            let act = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                if opens {
                    // Only on this explicit click; the full URL as Codex sent it.
                    if let Some(url) = &url {
                        cx.open_url(url);
                        this.apply(Input::CodexUrlOpened { key: k.clone() }, window, cx);
                    }
                } else if let Some(index) = index {
                    // Only the engine's menu index goes back (contract v1.1 §3).
                    this.apply(Input::ResolveCodex { key: k.clone(), index, fields: None }, window, cx);
                }
            };
            let act = std::rc::Rc::new(act);
            let on_key = act.clone();
            let mut button = face(id, label, false)
                .on_click(cx.listener(move |this, _, window, cx| act(this, window, cx)))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if keys::deny_key(Self::button_key(event), true) {
                        cx.stop_propagation();
                        on_key(this, window, cx);
                    }
                }));
            if let Some(focus) = &focus {
                button = button.track_focus(focus);
            }
            buttons = buttons.child(ring(focused, button));
        }
        let dismiss_key = key.clone();
        let answering = pending.answering;
        buttons = buttons
            .when(!answering, |b| {
                b.child(face("codex-dismiss".into(), "Close and decline".into(), false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.apply(Input::DismissCodex { key: dismiss_key.clone() }, window, cx);
                    },
                )))
            })
            .child(div().flex_1())
            .child(theme::META.on(div()).text_color(theme::warn_text()).child(ANSWER_HINT));

        let header = format!("{}{}", card.thread, card.position.map(|p| format!(" \u{b7} {p}")).unwrap_or_default());
        let details = card.details.into_iter().map(|(label, value)| {
            div().flex().flex_col().child(theme::META.on(div()).text_color(theme::warn_text()).child(label)).child(
                theme::CODE
                    .on(div())
                    .font(theme::code_font())
                    .text_color(theme::warn_text())
                    .whitespace_normal()
                    .child(SharedString::from(value)),
            )
        });
        div()
            .id("codex-question")
            .role(Role::Group)
            .accessibility_id("codex-question")
            .aria_label(SharedString::from(card.title.clone()))
            .key_context("Approval")
            .p(theme::SP3)
            .rounded(theme::R_CARD)
            .border_1()
            .border_color(theme::warn())
            .bg(theme::warn_bg())
            .flex()
            .gap(theme::SP2)
            .child(Icon::Shield.element().size(theme::ICON).mt(px(1.)).text_color(theme::warn()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(theme::SP1)
                    .child(theme::META.on(div()).text_color(theme::warn_text()).child(SharedString::from(header)))
                    .child(
                        theme::LABEL
                            .on(div().id("codex-question-title"))
                            .role(Role::Label)
                            .aria_label(SharedString::from(card.title.clone()))
                            .text_color(theme::warn_text())
                            .child(SharedString::from(card.title)),
                    )
                    .children(details)
                    .child(buttons),
            )
            .into_any_element()
    }

    /// Five silent minutes: the fixed text and Stop, emphasised.
    pub(super) fn codex_stall_card(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.state.codex_stalled() {
            return div().into_any_element();
        }
        div()
            .id("codex-stall")
            .role(Role::Alert)
            .accessibility_id("codex-stall")
            .aria_label(STALL_TEXT)
            .p(theme::SP3)
            .rounded(theme::R_CARD)
            .border_1()
            .border_color(theme::danger())
            .bg(theme::warn_bg())
            .flex()
            .items_center()
            .gap(theme::SP2)
            .child(theme::LABEL.on(div()).flex_1().min_w_0().text_color(theme::warn_text()).child(STALL_TEXT))
            .child(
                face("codex-stall-stop".into(), "Stop".into(), true)
                    .on_click(cx.listener(|this, _, window, cx| this.stop(window, cx))),
            )
            .into_any_element()
    }
}
