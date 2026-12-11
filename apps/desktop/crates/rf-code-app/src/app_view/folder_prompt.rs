//! The busy-folder confirmation. Cancel is the highlighted default and owns Return/Escape;
//! stopping live responses needs an explicit click or Space on the focused Stop and Open.
//! GPUI owns the modal lifetime and restores the previous focus after PromptResponse.

use gpui::{
    App, Context, Div, EventEmitter, FocusHandle, Focusable, KeyDownEvent, PromptButton, PromptHandle, PromptLevel,
    PromptResponse, Render, RenderablePromptHandle, Role, SharedString, Stateful, Window, div, prelude::*, px,
};

use crate::keys::ButtonKey;
use crate::theme;

pub(super) const CANCEL: usize = 0;
pub(super) const STOP_AND_OPEN: usize = 1;

pub(super) fn buttons() -> [PromptButton; 2] {
    [PromptButton::cancel("Cancel"), PromptButton::new("Stop and Open")]
}

pub(super) fn render(
    _: PromptLevel,
    message: &str,
    detail: Option<&str>,
    actions: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let view = cx.new(|cx| FolderPrompt {
        message: message.to_owned(),
        detail: detail.unwrap_or_default().to_owned(),
        labels: [actions[CANCEL].label().clone(), actions[STOP_AND_OPEN].label().clone()],
        root: cx.focus_handle(),
        focus: [cx.focus_handle().tab_stop(true), cx.focus_handle().tab_stop(true)],
    });
    handle.with_view(view, window, cx)
}

struct FolderPrompt {
    message: String,
    detail: String,
    labels: [SharedString; 2],
    root: FocusHandle,
    focus: [FocusHandle; 2],
}

impl FolderPrompt {
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        let focused = if self.focus[STOP_AND_OPEN].is_focused(window) { STOP_AND_OPEN } else { CANCEL };
        if event.keystroke.key == "tab" && !(m.platform || m.control || m.alt || m.function) {
            // Two controls: Tab and Shift+Tab both wrap inside the modal, never behind it.
            window.focus(&self.focus[1 - focused], cx);
            cx.notify();
        } else if let Some(choice) = response_for_key(super::AppView::button_key(event), focused) {
            cx.emit(PromptResponse(choice));
            window.refresh();
        }
        cx.stop_propagation();
    }

    fn button(&self, index: usize, window: &Window, cx: &mut Context<Self>) -> Div {
        let focused = self.focus[index].is_focused(window);
        div()
            .p(theme::FOCUS_RING)
            .rounded(theme::R_CONTROL + theme::FOCUS_RING)
            .border_2()
            .border_color(if focused { theme::accent_text() } else { theme::clear() })
            .child(action_face(index, self.labels[index].clone()).track_focus(&self.focus[index]).on_click(
                cx.listener(move |_, _, window, cx| {
                    cx.emit(PromptResponse(index));
                    window.refresh();
                    cx.stop_propagation();
                }),
            ))
    }
}

/// Keep the safe action visibly default even after Tab moves the keyboard focus.
fn action_face(index: usize, label: SharedString) -> Stateful<Div> {
    theme::LABEL
        .on(div().id(if index == CANCEL { "folder-switch-cancel" } else { "folder-switch-stop" }))
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_keyshortcuts(if index == CANCEL { "Enter Escape" } else { "Space" })
        .h(theme::CONTROL_H)
        .px(theme::SP3)
        .flex()
        .items_center()
        .rounded(theme::R_CONTROL)
        .border_1()
        .border_color(if index == CANCEL { theme::accent() } else { theme::border_control() })
        .bg(if index == CANCEL { theme::accent() } else { theme::bg_raised() })
        .text_color(if index == CANCEL { theme::on_accent() } else { theme::text_primary() })
        .cursor_pointer()
        .child(label)
}

impl EventEmitter<PromptResponse> for FolderPrompt {}

impl Focusable for FolderPrompt {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus[CANCEL].clone()
    }
}

impl Render for FolderPrompt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stop = self.button(STOP_AND_OPEN, window, cx);
        let cancel = self.button(CANCEL, window, cx);
        theme::BODY
            .on(div().id("folder-switch-confirmation"))
            .role(Role::AlertDialog)
            .aria_label(SharedString::from(self.message.clone()))
            .aria_description(SharedString::from(self.detail.clone()))
            .track_focus(&self.root)
            .key_context("FolderSwitchPrompt")
            .on_key_down(cx.listener(Self::on_key))
            .occlude()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::tint_chrome())
            .child(
                div()
                    .w_full()
                    .max_w(px(480.))
                    .mx(theme::SP4)
                    .p(theme::SP4)
                    .rounded(theme::R_CARD)
                    .bg(theme::bg_panel())
                    .border_1()
                    .border_color(theme::border_control())
                    .text_color(theme::text_primary())
                    .flex()
                    .flex_col()
                    .gap(theme::SP3)
                    .child(self.message.clone())
                    .child(div().text_color(theme::text_secondary()).child(self.detail.clone()))
                    .child(div().flex().justify_end().gap(theme::SP2).child(stop).child(cancel)),
            )
    }
}

fn response_for_key(key: ButtonKey<'_>, focused: usize) -> Option<usize> {
    if key.held || key.modified {
        return None;
    }
    match key.key {
        "enter" | "escape" => Some(CANCEL),
        "space" if focused <= STOP_AND_OPEN => Some(focused),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: &str) -> ButtonKey<'_> {
        ButtonKey { key, held: false, modified: false }
    }

    #[test]
    fn g4ab_return_and_escape_keep_the_folder_even_when_stop_has_focus() {
        assert_eq!(buttons()[CANCEL], PromptButton::cancel("Cancel"));
        assert_eq!(buttons()[STOP_AND_OPEN].label().as_ref(), "Stop and Open");
        for focused in [CANCEL, STOP_AND_OPEN] {
            assert_eq!(response_for_key(key("enter"), focused), Some(CANCEL));
            assert_eq!(response_for_key(key("escape"), focused), Some(CANCEL));
        }
    }

    #[test]
    fn g4ab_stopping_needs_an_explicit_focused_space_and_no_repeat_or_modifier() {
        assert_eq!(response_for_key(key("space"), CANCEL), Some(CANCEL));
        assert_eq!(response_for_key(key("space"), STOP_AND_OPEN), Some(STOP_AND_OPEN));
        assert_eq!(response_for_key(key("space"), 99), None);
        assert_eq!(response_for_key(key("tab"), STOP_AND_OPEN), None);
        for name in ["enter", "escape", "space"] {
            assert_eq!(response_for_key(ButtonKey { held: true, ..key(name) }, STOP_AND_OPEN), None);
            assert_eq!(response_for_key(ButtonKey { modified: true, ..key(name) }, STOP_AND_OPEN), None);
        }
    }

    #[test]
    fn g4ab_cancel_is_the_highlighted_default_and_keeps_its_accessible_name() {
        let mut cancel = action_face(CANCEL, "Cancel".into());
        let mut stop = action_face(STOP_AND_OPEN, "Stop and Open".into());
        assert_ne!(cancel.style().background, stop.style().background);
        assert_eq!(cancel.style().background, Some(theme::accent().into()));
        let mut node = gpui::accesskit::Node::new(Role::Button);
        gpui::Element::write_a11y_info(&cancel, &mut node);
        assert_eq!(node.label(), Some("Cancel"));
    }
}
