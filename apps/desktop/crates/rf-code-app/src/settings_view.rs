//! The Settings window (⌘,, G4-A §1-2): Appearance (translucent window, saved), Conversations
//! (count, size, Delete All), Connection (G4-C: sign in, check, accounts) and About.
//!
//! It owns no state: it reads [`AppView::settings_info`] when drawn and changes things through
//! the main window's view, so the reducer stays the one place that decides. The main view asks it
//! to redraw when what it shows changes (no observer on every main-window redraw).

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, AnyWindowHandle, App, Context, Div, Entity, FocusHandle, Focusable, KeyDownEvent, PromptButton,
    PromptLevel, Role, SharedString, Stateful, Subscription, WeakEntity, Window, accesskit::Toggled, div, prelude::*,
    px,
};
use rf_code_state::{Account, ConnectTarget, Input, Provider, is_label};

use crate::a11y::DisabledButton;
use crate::app_view::{AppView, CloseWindow, Escape, NewLine, Quit, Submit};
use crate::composer_view::ComposerInput;
use crate::connection_view::{CHATGPT_NOTE, CLAUDE_NOTE, ConnectionInfo, NO_FOLDER, provider_name};
use crate::icons::Icon;
use crate::keys::{self, ReturnAction};
use crate::store::{self, Usage};
use crate::theme;

/// What the Settings window shows, read from the main view.
#[derive(Clone, Debug)]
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
    /// Settings › Connection (G4-C).
    pub connection: ConnectionInfo,
}

pub struct SettingsView {
    app: WeakEntity<AppView>,
    main: AnyWindowHandle,
    focus_handle: FocusHandle,
    translucent_focus: FocusHandle,
    delete_focus: FocusHandle,
    prompting: bool,
    /// Connection buttons by id, so each keeps its focus between redraws.
    buttons: HashMap<SharedString, FocusHandle>,
    /// The ChatGPT account being renamed and its field.
    rename: Option<(String, Entity<ComposerInput>)>,
    _closed: Subscription,
}

impl SettingsView {
    pub fn new(app: WeakEntity<AppView>, main: AnyWindowHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let translucent_focus = cx.focus_handle().tab_index(0).tab_stop(true);
        window.focus(&translucent_focus, cx);
        // Closing Settings (any way) cancels only the running sign-in attempt; it signs nothing
        // out (G4-C §4). Deferred: the main view is not updated inside this window's release.
        let closed = cx.on_release(|this: &mut Self, cx| {
            let (app, main) = (this.app.clone(), this.main);
            cx.defer(move |cx| {
                let _ = main.update(cx, |_, window, cx| {
                    let _ = app.update(cx, |app, cx| app.settings_closed(window, cx));
                });
            });
        });
        Self {
            app,
            main,
            focus_handle: cx.focus_handle(),
            translucent_focus,
            delete_focus: cx.focus_handle().tab_index(1).tab_stop(true),
            prompting: false,
            buttons: HashMap::new(),
            rename: None,
            _closed: closed,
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

    /// A connection change goes to the main view's reducer, which decides whether it runs.
    fn send(&self, input: Input, cx: &mut App) {
        self.on_app(cx, move |app, window, cx| app.connection_input(input, window, cx));
    }

    /// A focusable button (Return/Space press it), or a disabled one when `enabled` is false.
    fn act(
        &mut self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        enabled: bool,
        window: &Window,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let (id, label) = (id.into(), label.into());
        if !enabled {
            return disabled(id, label).into_any_element();
        }
        let focus =
            self.buttons.entry(id.clone()).or_insert_with(|| cx.focus_handle().tab_index(2).tab_stop(true)).clone();
        let run = Rc::new(run);
        let key = run.clone();
        ring(
            focus.is_focused(window),
            button(id, label)
                .track_focus(&focus)
                .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if Self::pressed(event) {
                        cx.stop_propagation();
                        key(this, window, cx);
                    }
                })),
        )
        .into_any_element()
    }

    fn connection(&mut self, info: &ConnectionInfo, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let body = section("Connection");
        if !info.folder {
            let row = |id: &'static str, name: &'static str| {
                provider_row(name, NO_FOLDER).child(disabled(id, "Connect").description(NO_FOLDER))
            };
            return body
                .child(note(NO_FOLDER))
                .child(row("connect-claude", "Claude Code"))
                .child(row("connect-chatgpt", "ChatGPT"));
        }
        let claude = self.claude(info, window, cx);
        let chatgpt = self.chatgpt(info, window, cx);
        let mut body = body.child(claude).child(chatgpt);
        if let Some(text) = info.outcome_line() {
            body = body.child(
                theme::META
                    .on(div().id("connection-outcome"))
                    .role(Role::Status)
                    .aria_label(text.clone())
                    .text_color(theme::text_primary())
                    .child(text),
            );
        }
        body
    }

    fn claude(&mut self, info: &ConnectionInfo, window: &Window, cx: &mut Context<Self>) -> Div {
        let p = Provider::ClaudeCode;
        let mut buttons = div().flex().flex_wrap().gap(theme::SP2);
        if info.signing_in(p) {
            buttons = buttons.child(self.act("cancel-claude", "Cancel", info.can_change, window, cx, |this, _, cx| {
                this.send(Input::CancelSignIn, cx)
            }));
        } else {
            if let Some(help) = info.start_help(p) {
                // BUG-G4C1-4: a locked provider's buttons are off and say why.
                buttons = buttons
                    .child(disabled("sign-in-claude", "Sign in to Claude Code").description(help))
                    .child(disabled("check-claude", "Check connection").description(help));
            } else {
                buttons = buttons
                    .child(self.act(
                        "sign-in-claude",
                        "Sign in to Claude Code",
                        info.can_sign_in(p),
                        window,
                        cx,
                        |this, _, cx| this.send(Input::SignIn { provider: Provider::ClaudeCode, local_id: None }, cx),
                    ))
                    .child(self.act(
                        "check-claude",
                        "Check connection",
                        info.can_start(p),
                        window,
                        cx,
                        |this, _, cx| this.send(Input::Connect(ConnectTarget::ClaudeCode { model: None }), cx),
                    ));
            }
        }
        if info.can_disconnect(p) {
            buttons = buttons.child(self.act("disconnect-claude", "Disconnect", true, window, cx, |this, _, cx| {
                this.send(Input::Disconnect(Provider::ClaudeCode), cx)
            }));
        }
        div()
            .flex()
            .flex_col()
            .gap(theme::SP2)
            .pb(theme::SP3)
            .child(provider_row(provider_name(p), &info.status_text(p)))
            .child(note(CLAUDE_NOTE))
            .child(buttons)
    }

    fn chatgpt(&mut self, info: &ConnectionInfo, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = Provider::ChatGpt;
        let mut buttons = div().flex().flex_wrap().gap(theme::SP2);
        if info.signing_in(p) {
            buttons =
                buttons.child(self.act("cancel-chatgpt", "Cancel", info.can_change, window, cx, |this, _, cx| {
                    this.send(Input::CancelSignIn, cx)
                }));
        } else if let Some(help) = info.start_help(p) {
            buttons = buttons.child(disabled("sign-in-chatgpt", "Sign in with ChatGPT").description(help));
        } else {
            buttons = buttons.child(self.act(
                "sign-in-chatgpt",
                "Sign in with ChatGPT",
                info.can_sign_in(p),
                window,
                cx,
                |this, _, cx| this.send(Input::SignIn { provider: Provider::ChatGpt, local_id: None }, cx),
            ));
        }
        if info.can_disconnect(p) {
            buttons = buttons.child(self.act("disconnect-chatgpt", "Disconnect", true, window, cx, |this, _, cx| {
                this.send(Input::Disconnect(Provider::ChatGpt), cx)
            }));
        }
        let mut block = div()
            .flex()
            .flex_col()
            .gap(theme::SP2)
            .child(provider_row(provider_name(p), &info.status_text(p)))
            .child(note(CHATGPT_NOTE))
            .child(buttons);
        match &info.accounts {
            Some(accounts) if accounts.is_empty() => block = block.child(note("No ChatGPT accounts on this Mac.")),
            Some(accounts) => {
                for (ix, account) in accounts.iter().enumerate() {
                    let row = self.account(info, ix, account, window, cx);
                    block = block.child(row);
                }
            }
            None => {}
        }
        block
    }

    fn account(
        &mut self,
        info: &ConnectionInfo,
        ix: usize,
        account: &Account,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut detail = account.email.clone().unwrap_or_default();
        if account.active {
            detail = if detail.is_empty() { "Active".into() } else { format!("{detail} \u{b7} Active") };
        }
        if !account.plan_enabled {
            detail = if detail.is_empty() {
                "This plan cannot be used here".into()
            } else {
                format!("{detail} \u{b7} This plan cannot be used here")
            };
        }
        let row = provider_row(&account.label, &detail);
        let manage = info.can_manage_accounts();
        let id = account.local_id.clone();
        if let Some((_, field)) = self.rename.as_ref().filter(|(local, _)| *local == account.local_id) {
            let field = field.clone();
            let save_id = id.clone();
            let edit = div()
                .flex()
                .items_center()
                .gap(theme::SP2)
                .child(
                    div()
                        .flex_1()
                        .px(theme::SP2)
                        .rounded(theme::R_CONTROL)
                        .border_1()
                        .border_color(theme::border_control())
                        .child(field),
                )
                .child(self.act(format!("rename-save-{ix}"), "Save", manage, window, cx, move |this, window, cx| {
                    this.save_rename(&save_id, window, cx)
                }))
                .child(self.act(format!("rename-cancel-{ix}"), "Cancel", true, window, cx, |this, _, cx| {
                    this.rename = None;
                    cx.notify();
                }));
            return div().flex().flex_col().gap(theme::SP1).pl(theme::SP3).child(row).child(edit);
        }
        let mut buttons = div().flex().flex_wrap().gap(theme::SP2);
        let can_use = manage && account.plan_enabled && info.can_start(Provider::ChatGpt);
        if account.active {
            let target = id.clone();
            buttons =
                buttons.child(self.act(format!("connect-{ix}"), "Connect", can_use, window, cx, move |this, _, cx| {
                    this.send(Input::Connect(ConnectTarget::ChatGpt { local_id: target.clone(), model: None }), cx)
                }));
        } else {
            let target = id.clone();
            buttons = buttons.child(self.act(format!("use-{ix}"), "Use", can_use, window, cx, move |this, _, cx| {
                this.send(Input::UseAccount(target.clone()), cx)
            }));
        }
        let target = id.clone();
        let label = account.label.clone();
        buttons = buttons.child(self.act(
            format!("rename-{ix}"),
            "Rename\u{2026}",
            manage,
            window,
            cx,
            move |this, window, cx| this.start_rename(&target, &label, window, cx),
        ));
        buttons =
            buttons.child(self.act(format!("sign-out-{ix}"), "Sign Out", manage, window, cx, move |this, _, cx| {
                this.send(Input::SignOutAccount(id.clone()), cx)
            }));
        div().flex().flex_col().gap(theme::SP1).pl(theme::SP3).child(row).child(buttons)
    }

    fn start_rename(&mut self, local_id: &str, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| ComposerInput::named("rename-account", "Account name", cx));
        field.update(cx, |f, cx| f.set_text(label, window, cx));
        window.focus(&field.focus_handle(cx), cx);
        self.rename = Some((local_id.to_string(), field));
        cx.notify();
    }

    /// Save the typed name when it is a valid label (one line, not empty, short).
    fn save_rename(&mut self, local_id: &str, _: &mut Window, cx: &mut Context<Self>) {
        let Some((_, field)) = self.rename.as_ref().filter(|(local, _)| local == local_id) else { return };
        let label = field.read(cx).text().trim().to_string();
        if !is_label(&label) {
            return;
        }
        self.rename = None;
        self.send(Input::RenameAccount { local_id: local_id.to_string(), label }, cx);
        cx.notify();
    }

    /// Return in the rename field saves (not while the input method composes).
    fn on_submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        let Some((local_id, field)) = self.rename.clone() else { return };
        if !field.focus_handle(cx).is_focused(window) {
            return;
        }
        let mut ime = field.read(cx).ime();
        if ime.inline_syllable && !ime.busy() {
            field.update(cx, |f, _| f.close_inline_syllable());
            ime.inline_syllable = true;
        }
        if keys::composer_return(ime, false, true) == ReturnAction::Submit {
            self.save_rename(&local_id, window, cx);
        }
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, field)) = &self.rename
            && !field.read(cx).ime().busy()
        {
            self.rename = None;
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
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

/// One Settings section. It keeps its own height (`flex_none`) so a long Connection section makes
/// the window's content taller and scrollable instead of squeezing the sections (BUG-G4C1-2).
fn section(title: &'static str) -> Div {
    div().flex_none().flex().flex_col().gap(theme::SP2).pb(theme::SP4).child(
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

/// A provider or account name with one line of state beside it.
fn provider_row(name: &str, state: &str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(theme::SP2)
        .child(
            theme::LABEL
                .on(div())
                .flex_none()
                .text_color(theme::text_primary())
                .child(SharedString::from(name.to_string())),
        )
        .child(
            theme::META
                .on(div())
                .flex_1()
                .text_color(theme::text_secondary())
                .child(SharedString::from(state.to_string())),
        )
}

fn button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    let (id, label): (SharedString, SharedString) = (id.into(), label.into());
    let face = theme::LABEL
        .on(div().id(id.clone()))
        .role(Role::Button)
        .accessibility_id(id)
        .h(theme::CONTROL_H)
        .px(theme::SP3)
        .flex()
        .items_center()
        .rounded(theme::R_CONTROL)
        .bg(theme::bg_raised())
        .border_1()
        .border_color(theme::border_control())
        .text_color(theme::text_primary())
        .cursor_pointer();
    with_button_label(face, label)
}

/// A button needs both its spoken name and a painted text child. Keep them paired.
fn with_button_label<B: StatefulInteractiveElement + ParentElement>(face: B, label: SharedString) -> B {
    face.aria_label(label.clone()).child(label)
}

fn disabled(id: impl Into<SharedString>, label: impl Into<SharedString>) -> DisabledButton {
    let label: SharedString = label.into();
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

/// The scrolling part of Settings, below the title bar: it takes the window's remaining height
/// (`flex_1` with no minimum, so it never grows past the window) and scrolls its sections when
/// they are taller (BUG-G4C1-2: the fixed 520x560 window clipped About with no scroll).
fn scroll_body() -> Stateful<Div> {
    div()
        .id("settings-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .px(theme::SP4 * 2.)
        .pb(theme::SP4)
        .flex()
        .flex_col()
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
            .on_action(cx.listener(Self::on_submit))
            .on_action(cx.listener(|_, _: &NewLine, _, _| {}))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(|_, _: &crate::app_view::FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &crate::app_view::FocusPrev, window, cx| window.focus_prev(cx)))
            .size_full()
            .font_family(theme::UI_FONT)
            .bg(theme::bg_window())
            .text_color(theme::text_primary())
            .pt(theme::TITLEBAR)
            .flex()
            .flex_col();
        let Some(info) = self.info(cx) else {
            return root.child(scroll_body().child(note("RF Code is closing.")));
        };
        let body = scroll_body()
            .child(self.appearance(&info, window, cx))
            .child(self.conversations(&info, window, cx))
            .child(self.connection(&info.connection, window, cx))
            .child(self.about());
        root.child(body)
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
    fn g4ab_delete_all_button_has_a_painted_label_as_well_as_an_accessible_name() {
        // Record the actual children supplied to GPUI, without opening a native window or
        // enabling GPUI test-support (which would add external dependencies).
        struct Face {
            visual: Div,
            children: Vec<AnyElement>,
        }
        impl InteractiveElement for Face {
            fn interactivity(&mut self) -> &mut gpui::Interactivity {
                self.visual.interactivity()
            }
        }
        impl StatefulInteractiveElement for Face {}
        impl ParentElement for Face {
            fn extend(&mut self, children: impl IntoIterator<Item = AnyElement>) {
                self.children.extend(children);
            }
        }
        let label = "Delete All Conversations\u{2026}";
        let mut face = with_button_label(Face { visual: div(), children: vec![] }, label.into());
        let mut node = gpui::accesskit::Node::new(Role::Button);
        gpui::Element::write_a11y_info(&face.visual, &mut node);
        assert_eq!(node.label(), Some(label));
        assert_eq!(face.children.len(), 1, "aria_label alone does not paint button text");
        assert_eq!(face.children[0].downcast_mut::<SharedString>().unwrap().as_ref(), label);
    }

    #[test]
    fn g4a_size_text() {
        assert_eq!(size_text(0), "0 KB");
        assert_eq!(size_text(1), "1 KB");
        assert_eq!(size_text(820 * 1024), "820 KB");
        assert_eq!(size_text(1024 * 1024 + 300 * 1024), "1.2 MB");
        assert_eq!(size_text(50 * 1024 * 1024), "50.0 MB");
    }

    #[test]
    fn bug_g4c1_2_sections_keep_their_height_and_the_body_scrolls() {
        // Before: the window root was the scroll box and its sections could shrink, so a long
        // Connection section squeezed About out of view and nothing scrolled.
        for title in ["Appearance", "Conversations", "Connection", "About"] {
            let mut s = section(title);
            assert_eq!(s.style().flex_shrink, Some(0.), "{title} must not shrink");
        }
        let mut body = scroll_body();
        let style = body.style();
        assert_eq!(style.overflow.y, Some(gpui::Overflow::Scroll));
        assert_eq!(style.flex_grow, Some(1.), "the body takes the window's remaining height");
        assert!(style.min_size.height.is_some(), "no content minimum, so it cannot grow past the window");
    }

    #[test]
    fn bug_g4c1_4_a_locked_button_is_disabled_and_says_why() {
        let button = disabled("check-claude", "Check connection").description(crate::connection_view::LOCKED);
        let mut node = gpui::accesskit::Node::new(Role::Button);
        gpui::Element::write_a11y_info(&button, &mut node);
        assert!(node.is_disabled());
        assert_eq!(node.label(), Some("Check connection"));
        assert_eq!(node.description(), Some("Locked in this version"));
    }
}
