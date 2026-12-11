//! The Settings window (⌘,, G4-A §1-2): Appearance (translucent window, saved), Conversations
//! (count, size, Delete All), Connection (shown, disabled until a later version) and About.
//!
//! It owns no state: it reads [`AppView::settings_info`] when drawn and changes things through
//! the main window's view, so the reducer stays the one place that decides. The main view asks it
//! to redraw when what it shows changes (no observer on every main-window redraw).

use gpui::{
    AnyWindowHandle, App, Context, Div, FocusHandle, Focusable, KeyDownEvent, PromptButton, PromptLevel, Role,
    SharedString, Stateful, WeakEntity, Window, accesskit::Toggled, div, prelude::*, px,
};

use crate::a11y::DisabledButton;
use crate::app_view::{AppView, CloseWindow, Quit};
use crate::icons::Icon;
use crate::store::{self, Usage};
use crate::theme;

/// What the Settings window shows, read from the main view.
#[derive(Clone, Copy, Debug)]
pub struct SettingsInfo {
    pub translucent: bool,
    /// Reduce transparency or Increase contrast is on: the window stays opaque whatever the choice.
    pub forced_opaque: bool,
    /// Conversations are saved this launch (there is a storage folder).
    pub saving: bool,
    pub usage: Usage,
    pub unreadable: usize,
    /// Conversations with at least one question, saved or not yet.
    pub conversations: usize,
}

pub struct SettingsView {
    app: WeakEntity<AppView>,
    main: AnyWindowHandle,
    focus_handle: FocusHandle,
    translucent_focus: FocusHandle,
    delete_focus: FocusHandle,
    prompting: bool,
}

impl SettingsView {
    pub fn new(app: WeakEntity<AppView>, main: AnyWindowHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let translucent_focus = cx.focus_handle().tab_index(0).tab_stop(true);
        window.focus(&translucent_focus, cx);
        Self {
            app,
            main,
            focus_handle: cx.focus_handle(),
            translucent_focus,
            delete_focus: cx.focus_handle().tab_index(1).tab_stop(true),
            prompting: false,
        }
    }

    fn info(&self, cx: &App) -> Option<SettingsInfo> {
        self.app.upgrade().map(|app| app.read(cx).settings_info())
    }

    /// Run `f` on the main view with the main window.
    fn on_app(&self, cx: &mut App, f: impl FnOnce(&mut AppView, &mut Window, &mut Context<AppView>)) {
        let app = self.app.clone();
        let _ = self.main.update(cx, |_, window, cx| {
            let _ = app.update(cx, |this, cx| f(this, window, cx));
        });
    }

    fn toggle_translucent(&mut self, cx: &mut Context<Self>) {
        let Some(info) = self.info(cx) else { return };
        self.on_app(cx, |this, window, cx| this.set_translucent(!info.translucent, window, cx));
        cx.notify();
    }

    fn confirm_delete_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = self.info(cx) else { return };
        if self.prompting || !deletable(&info) {
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            "Delete all conversations?",
            Some(
                "Every saved conversation is removed from this Mac and cannot be restored. Responses in progress stop.",
            ),
            &[PromptButton::ok("Delete All"), PromptButton::cancel("Cancel")],
            cx,
        );
        self.prompting = true;
        cx.spawn_in(window, async move |this, cx| {
            let choice = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.prompting = false;
                if choice == Ok(0) {
                    this.on_app(cx, |app, window, cx| app.delete_all(window, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Return or Space on the focused control.
    fn pressed(event: &KeyDownEvent) -> bool {
        let m = &event.keystroke.modifiers;
        let plain = !(m.platform || m.control || m.alt || m.shift || m.function);
        plain && !event.is_held && matches!(event.keystroke.key.as_str(), "enter" | "space")
    }

    fn appearance(&self, info: &SettingsInfo, window: &Window, cx: &mut Context<Self>) -> Div {
        let toggled = if info.translucent { Toggled::True } else { Toggled::False };
        let focused = self.translucent_focus.is_focused(window);
        let check = div()
            .flex_none()
            .size(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .border_1()
            .border_color(theme::border_control())
            .when(info.translucent, |d| {
                d.bg(theme::accent()).child(Icon::Check.element().size(px(12.)).text_color(theme::on_accent()))
            });
        let checkbox = div()
            .id("translucent")
            .role(Role::CheckBox)
            .accessibility_id("translucent")
            .aria_label("Translucent window")
            .aria_toggled(toggled)
            .track_focus(&self.translucent_focus)
            .flex()
            .items_center()
            .gap(theme::SP2)
            .cursor_pointer()
            .child(ring(focused, check))
            .child(theme::LABEL.on(div()).text_color(theme::text_primary()).child("Translucent window"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_translucent(cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if Self::pressed(event) {
                    cx.stop_propagation();
                    this.toggle_translucent(cx);
                }
            }));
        section("Appearance").child(checkbox).when(info.forced_opaque, |d| {
            d.child(note(
                "The window stays opaque while Reduce transparency or Increase contrast is on in System Settings.",
            ))
        })
    }

    fn conversations(&self, info: &SettingsInfo, window: &Window, cx: &mut Context<Self>) -> Div {
        let usage = info.usage;
        let count = match usage.count {
            1 => "1 conversation saved".to_string(),
            n => format!("{n} conversations saved"),
        };
        let summary = format!("{count} \u{b7} {}", size_text(usage.bytes));
        let limits = format!(
            "Up to {} conversations and {} MB. Nothing is deleted on its own.",
            store::COUNT_MAX,
            store::TOTAL_MAX / (1024 * 1024)
        );
        let delete = if deletable(info) {
            let focused = self.delete_focus.is_focused(window);
            ring(
                focused,
                button("delete-all", "Delete All Conversations\u{2026}")
                    .track_focus(&self.delete_focus)
                    .text_color(theme::danger())
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_delete_all(window, cx)))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if Self::pressed(event) {
                            cx.stop_propagation();
                            this.confirm_delete_all(window, cx);
                        }
                    })),
            )
            .into_any_element()
        } else {
            disabled("delete-all", "Delete All Conversations\u{2026}").into_any_element()
        };
        let mut body = section("Conversations")
            .child(theme::LABEL.on(div()).id("storage").role(Role::Label).aria_label(summary.clone()).child(summary))
            .child(note(&limits));
        if !info.saving {
            body = body.child(note("Conversations are not saved: the storage folder is not available."));
        }
        if info.unreadable > 0 {
            let text = match info.unreadable {
                1 => "1 file could not be read. It was skipped and left as it is.".to_string(),
                n => format!("{n} files could not be read. They were skipped and left as they are."),
            };
            body = body.child(note(&text));
        }
        body.child(div().pt(theme::SP1).child(delete))
    }

    fn connection(&self) -> Div {
        let row = |id: &'static str, name: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(theme::SP2)
                .child(theme::LABEL.on(div()).flex_1().text_color(theme::text_primary()).child(name))
                .child(disabled(id, "Connect"))
        };
        section("Connection")
            .child(row("connect-claude", "Claude Code"))
            .child(row("connect-chatgpt", "ChatGPT"))
            .child(note("Available in a later version"))
    }

    fn about(&self) -> Div {
        let version = format!("Version {}", env!("CARGO_PKG_VERSION"));
        section("About")
            .child(theme::LABEL.on(div()).text_color(theme::text_primary()).child(crate::app_view::APP_NAME))
            .child(note(&version))
            .child(note("Conversations are kept on this Mac only."))
    }
}

fn deletable(info: &SettingsInfo) -> bool {
    info.usage.count > 0 || info.conversations > 0
}

/// "820 KB", "1.3 MB".
fn size_text(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    match bytes {
        0 => "0 KB".into(),
        b if b < MB => format!("{} KB", b.div_ceil(KB)),
        b => format!("{}.{} MB", b / MB, (b % MB) * 10 / MB),
    }
}

fn section(title: &'static str) -> Div {
    div().flex().flex_col().gap(theme::SP2).pb(theme::SP4).child(
        theme::SECTION
            .on(div().id(title))
            .role(Role::Heading)
            .aria_label(title)
            .text_color(theme::text_secondary())
            .child(title),
    )
}

fn note(text: &str) -> Div {
    theme::META.on(div()).text_color(theme::text_secondary()).child(SharedString::from(text.to_string()))
}

fn button(id: &'static str, label: &'static str) -> Stateful<Div> {
    theme::LABEL
        .on(div().id(id))
        .role(Role::Button)
        .accessibility_id(id)
        .aria_label(label)
        .h(theme::CONTROL_H)
        .px(theme::SP3)
        .flex()
        .items_center()
        .rounded(theme::R_CONTROL)
        .bg(theme::bg_raised())
        .border_1()
        .border_color(theme::border_control())
        .text_color(theme::text_primary())
        .cursor_pointer()
}

fn disabled(id: &'static str, label: &'static str) -> DisabledButton {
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
        .child(label);
    DisabledButton::new(id, label, face)
}

/// Focus ring as in the main window: `accent.text` 2pt, 2pt outside the control.
fn ring(focused: bool, control: impl IntoElement) -> Div {
    div()
        .flex_none()
        .p(theme::FOCUS_RING)
        .rounded(theme::R_CONTROL + theme::FOCUS_RING)
        .border_2()
        .border_color(if focused { theme::accent_text() } else { theme::clear() })
        .child(control)
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = theme::BODY
            .on(div().id("settings-root"))
            .role(Role::Group)
            .aria_label("Settings")
            .key_context("RfCodeSettings")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &CloseWindow, window, _| window.remove_window()))
            .on_action(cx.listener(|this, _: &Quit, _, cx| {
                this.on_app(cx, |app, window, cx| app.begin_close(window, cx));
            }))
            .on_action(cx.listener(|_, _: &crate::app_view::FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &crate::app_view::FocusPrev, window, cx| window.focus_prev(cx)))
            .size_full()
            .font_family(theme::UI_FONT)
            .bg(theme::bg_window())
            .text_color(theme::text_primary())
            .px(theme::SP4 * 2.)
            .pt(theme::TITLEBAR)
            .pb(theme::SP4)
            .flex()
            .flex_col()
            .overflow_y_scroll();
        let Some(info) = self.info(cx) else {
            return root.child(note("RF Code is closing."));
        };
        root.child(self.appearance(&info, window, cx))
            .child(self.conversations(&info, window, cx))
            .child(self.connection())
            .child(self.about())
    }
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g4a_size_text() {
        assert_eq!(size_text(0), "0 KB");
        assert_eq!(size_text(1), "1 KB");
        assert_eq!(size_text(820 * 1024), "820 KB");
        assert_eq!(size_text(1024 * 1024 + 300 * 1024), "1.2 MB");
        assert_eq!(size_text(50 * 1024 * 1024), "50.0 MB");
    }
}
