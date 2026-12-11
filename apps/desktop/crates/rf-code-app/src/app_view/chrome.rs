//! Window chrome and cards (PIXEL G3 v0.1 §3/§6, v0.3 §2/§4): inset sidebar, titlebar, status
//! bar, composer card, approval card, engine-error card and the empty state.

use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, Focusable, KeyDownEvent, MouseButton, Role, SharedString, Stateful, Window, div, list,
    prelude::*, px, uniform_list,
};
use rf_code_state::{AppState, ConnectionBlock, Decision, EnginePhase, SendBlock};

use super::{AppView, Tone, failure_text, session_time};
use crate::a11y::DisabledButton;
use crate::icons::Icon;
use crate::keys;
use crate::theme::{self, Chrome};

/// Every top-level area of the window.
impl AppView {
    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.chrome;
        div().flex_none().h_full().p(theme::SIDEBAR_INSET).child(
            div()
                .id("sidebar")
                .role(Role::Group)
                .accessibility_id("sidebar")
                .aria_label("Sessions")
                .w(theme::SIDEBAR_WIDTH)
                .h_full()
                .flex()
                .flex_col()
                .rounded(theme::R_CARD)
                .bg(chrome.inset())
                .border_1()
                .border_color(chrome.inset_border())
                .px(theme::SIDEBAR_PAD)
                .pb(theme::SIDEBAR_PAD)
                // Top row: the traffic lights sit at its left (TitlebarOptions); the toggle and
                // New session at its right (v0.3 §4).
                .child(
                    div()
                        .flex_none()
                        .h(theme::TITLEBAR - theme::SIDEBAR_INSET)
                        .flex()
                        .items_start()
                        .justify_end()
                        .gap(theme::SP1)
                        .child(self.sidebar_toggle(cx))
                        .child(icon_button("new-session", "New session", Icon::NewSession).on_click(cx.listener(
                            |this, _, window, cx| this.on_new_conversation(&super::NewConversation, window, cx),
                        ))),
                )
                .child(self.workspace_label(chrome))
                .child(
                    theme::SECTION
                        .on(div())
                        .px(theme::SP2)
                        .pt(theme::SP3)
                        .pb(theme::SP1)
                        .text_color(chrome.quiet_text())
                        .child("Sessions"),
                )
                .child(
                    div()
                        .id("sessions")
                        .role(Role::List)
                        .accessibility_id("sessions")
                        .aria_label("Sessions")
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(
                            // Only the visible rows are built (200 saved conversations stay cheap).
                            uniform_list(
                                "session-rows",
                                self.state.conversations().len(),
                                cx.processor(|this, range, _, cx| this.session_rows(range, cx)),
                            )
                            .track_scroll(&self.sessions_scroll)
                            .flex_1()
                            .min_h_0(),
                        ),
                )
                .child(settings(cx)),
        )
    }

    fn sidebar_toggle(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let label = if self.sidebar_open { "Hide sidebar" } else { "Show sidebar" };
        icon_button("sidebar-toggle", label, Icon::Sidebar)
            .on_click(cx.listener(|this, _, window, cx| this.on_toggle_sidebar(&super::ToggleSidebar, window, cx)))
    }

    /// Read-only: the open folder's name, "RF Code" with no folder (G4-B §3.3).
    fn workspace_label(&self, chrome: Chrome) -> Stateful<Div> {
        let (name, label) = match &self.workspace.folder {
            Some(folder) => (folder.clone(), format!("Workspace: {folder}")),
            None => (super::APP_NAME.to_string(), super::APP_NAME.to_string()),
        };
        let folder = self.workspace.folder.is_some();
        theme::LABEL
            .on(div().id("workspace"))
            .role(Role::Label)
            .aria_label(SharedString::from(label))
            .h(theme::CONTROL_H)
            .px(theme::SP2)
            .flex()
            .items_center()
            .gap(theme::SP2)
            .text_color(theme::text_primary())
            .when(folder, |d| d.child(Icon::Folder.element().size(theme::ICON).text_color(chrome.quiet_text())))
            .child(div().min_w_0().truncate().child(name))
    }

    /// Session rows `range`: title and time on one 32pt line. The selected row has `bg.raised` and the accent bar; a responding one
    /// shows a static dot instead of the time.
    fn session_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let now = super::now_ms();
        let active = self.state.active_id();
        let conversations = self.state.conversations();
        range
            .filter_map(|ix| conversations.get(ix))
            .map(|c| {
                let id = c.id();
                let selected = id == active;
                let title = c.title().unwrap_or("New session").to_string();
                let streaming = c.turn().is_some();
                let (short, spoken) = session_time(c.updated_ms(), now, self.utc_offset);
                let label = format!("{title}, {}", if streaming { "in progress".into() } else { spoken });
                let time = if streaming {
                    // A static progress dot, no animation (v0.3 §2-c).
                    div().flex_none().size(px(6.)).rounded_full().bg(theme::accent_text()).into_any_element()
                } else {
                    theme::META
                        .on(div())
                        .flex_none()
                        .text_color(theme::text_secondary())
                        .child(short)
                        .into_any_element()
                };
                let delete_label = SharedString::from(format!("Delete {title}"));
                div()
                    .id(("session-slot", id.0))
                    .h(theme::SESSION_ROW_SHORT + px(2.))
                    .pb(px(2.))
                    .child(
                        div()
                            .id(("session", id.0))
                            .group("session-row")
                            .role(Role::Button)
                            .aria_label(SharedString::from(label))
                            .aria_selected(selected)
                            .when(selected, |d| d.accessibility_id("session-current"))
                            .relative()
                            .h(theme::SESSION_ROW_SHORT)
                            .rounded(theme::R_CONTROL)
                            .when(selected, |d| d.bg(theme::bg_raised()))
                            .when(!selected, |d| d.hover(|s| s.bg(theme::bg_raised())))
                            .pl(theme::SP3)
                            .pr(theme::SP1)
                            .flex()
                            .items_center()
                            .gap(theme::SP2)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| this.select(id, window, cx)))
                            .when(selected, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .top(theme::SP2)
                                        .bottom(theme::SP2)
                                        .w(theme::SELECTED_BAR)
                                        .rounded_full()
                                        .bg(theme::accent()),
                                )
                            })
                            .child(
                                theme::LABEL
                                    .on(div())
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme::text_primary())
                                    .child(title),
                            )
                            .child(time)
                            .child(
                                // Shown on hover; the menu item Conversation › Delete Session… is
                                // the keyboard path. Both ask first.
                                hover_delete_button(("session-delete", id.0), delete_label, "session-row").on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.confirm_delete(id, window, cx);
                                    }),
                                ),
                            ),
                    )
                    .into_any_element()
            })
            .collect()
    }

    pub(super) fn render_main(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let chrome = self.chrome;
        let title = self.session_title().unwrap_or_else(|| super::APP_NAME.into());
        let empty = self.state.messages().is_empty();
        let show_jump = self.scrolled_up && !empty;
        let messages = list(self.list.clone(), cx.processor(Self::render_row)).size_full();
        let column = || div().w_full().max_w(theme::CONVERSATION_MAX + theme::SP4 * 2.).px(theme::SP4);

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            // Titlebar band over the conversation column.
            .child(
                div()
                    .flex_none()
                    .h(theme::TITLEBAR)
                    .flex()
                    .items_center()
                    .gap(theme::SP2)
                    .px(theme::SP4)
                    // No fill: the root already paints `chrome.bar()`. A second layer would stack
                    // α0.90 twice (≈0.99) and hide the blur (G3 T7).
                    .border_b_1()
                    .border_color(chrome.divider())
                    .when(!self.sidebar_open, |d| d.pl(theme::TRAFFIC_LIGHTS_W).child(self.sidebar_toggle(cx)))
                    .child(
                        theme::TITLE
                            .on(div().id("title"))
                            .role(Role::Heading)
                            .aria_label(SharedString::from(title.clone()))
                            .min_w_0()
                            .truncate()
                            .text_color(theme::text_primary())
                            .child(title),
                    ),
            )
            // Conversation: always opaque (v0.2 option B).
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .bg(theme::bg_window())
                    .child(
                        div()
                            .id("messages")
                            .role(Role::List)
                            .accessibility_id("messages")
                            .aria_label("Messages")
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(messages)
                            .when(empty && self.state.folder().is_none(), |d| d.child(self.no_folder_state(cx)))
                            .when(empty && self.state.folder().is_some(), |d| d.child(self.empty_state(cx)))
                            .when(show_jump, |d| d.child(self.jump_button(cx))),
                    )
                    .child(
                        div().flex_none().w_full().flex().justify_center().pb(theme::SP3).child(
                            column()
                                .flex()
                                .flex_col()
                                .gap(theme::SP2)
                                .when(self.failed(), |d| d.child(self.error_card(window, cx)))
                                .when_some(self.storage_problem.as_ref().map(|p| p.text()), |d, text| {
                                    d.child(self.storage_card(text, cx))
                                })
                                .children(self.folder_cards(cx))
                                .when(self.state.pending_approval().is_some(), |d| {
                                    d.child(self.approval_card(window, cx))
                                })
                                .when(self.state.codex_stalled(), |d| d.child(self.codex_stall_card(cx)))
                                .when(self.state.codex_pending().is_some(), |d| d.child(self.codex_card(window, cx)))
                                .child(self.composer_card(window, cx)),
                        ),
                    ),
            )
            .child(self.status_bar(chrome))
    }

    fn status_bar(&self, chrome: Chrome) -> Div {
        let status = self.status();
        let dot = div().flex_none().size(px(6.)).rounded_full();
        let dot = match status.tone {
            Tone::Good => dot.bg(theme::success()),
            Tone::Quiet => dot.bg(theme::text_secondary()),
            // Hollow while something is in progress.
            Tone::Busy => dot.border_1().border_color(theme::accent_text()),
            Tone::Danger => dot.bg(theme::danger()),
        };
        theme::META
            .on(div())
            .flex_none()
            .h(theme::STATUS_BAR)
            .flex()
            .items_center()
            .gap(theme::SP2)
            .px(theme::SP4)
            // No fill: the root paints `chrome.bar()` (see the titlebar band).
            .border_t_1()
            .border_color(chrome.divider())
            .child(dot)
            .child(
                div()
                    .id("status")
                    .role(Role::Status)
                    .accessibility_id("status")
                    .aria_label(SharedString::from(status.label))
                    .min_w_0()
                    .truncate()
                    .text_color(if status.tone == Tone::Danger { theme::danger() } else { theme::text_secondary() })
                    .child(status.text),
            )
            .child(div().flex_1())
            .when_some(self.workspace.branch.clone(), |d, branch| {
                d.child(
                    div()
                        .id("status-branch")
                        .role(Role::Label)
                        .aria_label(SharedString::from(format!("Branch: {branch}")))
                        .flex()
                        .items_center()
                        .gap(theme::SP1)
                        .text_color(theme::text_secondary())
                        .child(Icon::Branch.element().size(theme::ICON_META).text_color(theme::text_secondary()))
                        .child(branch),
                )
            })
    }

    /// v0.1 §3 empty state, the "Connecting" notice and the no-provider card (ATLAS 2026-12-11).
    fn empty_state(&self, cx: &mut Context<Self>) -> Div {
        let phase = self.state.phase();
        let connecting = matches!(phase, EnginePhase::Idle | EnginePhase::Starting { .. })
            || (matches!(phase, EnginePhase::Ready)
                && self.state.session_id().is_none()
                && self.state.active().is_loaded());
        // G4-C: the card follows Send's rule; a sign-in or check in progress says so in the bar.
        let block = self.state.connection_block();
        let no_provider = matches!(phase, EnginePhase::Ready)
            && matches!(block, Some(ConnectionBlock::NoProvider | ConnectionBlock::Unavailable));
        let card = match block {
            Some(ConnectionBlock::Unavailable) => "The AI provider is not available.",
            _ => "No AI provider connected.",
        };
        let place: Vec<String> = self.workspace.folder.iter().chain(self.workspace.branch.iter()).cloned().collect();
        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(theme::SP3)
            .px(theme::SP4)
            .when(connecting, |d| {
                d.child(
                    theme::META
                        .on(div())
                        .absolute()
                        .top(theme::SP3)
                        .text_color(theme::text_secondary())
                        .child("Connecting to the engine…"),
                )
            })
            .child(
                // A heading in the accessibility tree too (GUARD3 G3-L4).
                theme::TITLE
                    .on(div().id("empty-heading"))
                    .role(Role::Heading)
                    .aria_label("What should we work on?")
                    .text_color(theme::text_primary())
                    .child("What should we work on?"),
            )
            .when(!place.is_empty(), |d| {
                d.child(theme::META.on(div()).text_color(theme::text_secondary()).child(place.join("  ·  ")))
            })
            .when(no_provider, |d| {
                d.child(
                    div()
                        .id("provider")
                        .role(Role::Group)
                        .accessibility_id("provider")
                        .aria_label(card)
                        .mt(theme::SP3)
                        .p(theme::SP3)
                        .rounded(theme::R_CARD)
                        .bg(theme::bg_panel())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .flex()
                        .flex_col()
                        .gap(theme::SP2)
                        .child(theme::LABEL.on(div()).text_color(theme::text_primary()).child(card))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme::SP2)
                                .child(
                                    neutral_button("open-settings", "Open Settings")
                                        .aria_keyshortcuts("Command+Comma")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.on_open_settings(&super::OpenSettings, window, cx)
                                        })),
                                )
                                .child(
                                    theme::META
                                        .on(div())
                                        .text_color(theme::text_secondary())
                                        .child("Connect Claude Code in Settings."),
                                ),
                        ),
                )
            })
    }

    fn error_card(&self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let reason = match self.state.phase() {
            EnginePhase::Failed(f) => failure_text(f),
            _ => String::new(),
        };
        let text = format!("Engine stopped: {reason}.");
        let focused = self.restart_focus.is_focused(window);
        div()
            .id("engine-error")
            .role(Role::Group)
            .accessibility_id("engine-error")
            .aria_label(SharedString::from(text.clone()))
            .p(theme::SP3)
            .rounded(theme::R_CARD)
            .bg(theme::bg_panel())
            .flex()
            .gap(theme::SP2)
            .child(Icon::Close.element().size(theme::ICON).mt(px(2.)).text_color(theme::danger()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(theme::SP1)
                    .child(div().text_color(theme::text_primary()).child(text))
                    .child(
                        theme::META.on(div()).text_color(theme::text_secondary()).child("Your conversation is kept."),
                    )
                    .child(
                        div().flex().justify_end().child(ring(
                            focused,
                            neutral_button("restart", "Restart engine")
                                .track_focus(&self.restart_focus)
                                .on_click(cx.listener(|this, _, window, cx| this.restart(window, cx)))
                                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                    // Return/Space on the focused button, as for Deny.
                                    let focused = this.restart_focus.is_focused(window);
                                    if keys::deny_key(Self::button_key(event), focused) {
                                        cx.stop_propagation();
                                        this.restart(window, cx);
                                    }
                                })),
                        )),
                    ),
            )
    }

    /// A conversation-file problem: non-modal, kept until dismissed or solved (G4-A §1-2).
    fn storage_card(&self, text: String, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("storage-problem")
            .role(Role::Group)
            .accessibility_id("storage-problem")
            .aria_label(SharedString::from(text.clone()))
            .p(theme::SP3)
            .rounded(theme::R_CARD)
            .bg(theme::bg_panel())
            .border_1()
            .border_color(theme::border_subtle())
            .flex()
            .items_center()
            .gap(theme::SP2)
            .child(div().flex_1().min_w_0().text_color(theme::text_primary()).child(text))
            .child(
                neutral_button("storage-dismiss", "Dismiss")
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss_storage_problem(cx))),
            )
    }

    /// v0.1 §6.3: deny-first, both buttons neutral, no shortcut that allows (F6/F8 kept).
    fn approval_card(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(p) = self.state.pending_approval() else { return div().into_any_element() };
        let title = format!("RF Code wants to: {}", p.title.clone().unwrap_or_else(|| "Use a tool".into()));
        let target = p.target.clone();
        let allowable = p.options.iter().any(|o| o.kind == rf_code_state::OptionKind::AllowOnce);
        let allow_enabled = self.allow_enabled();
        let deny_focused = self.deny_focus.is_focused(window);
        let allow_focused = self.allow_focus.is_focused(window);

        let deny = neutral_button("deny", "Deny")
            .track_focus(&self.deny_focus)
            .on_click(cx.listener(|this, _, window, cx| this.resolve(Decision::Deny, window, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let focused = this.deny_focus.is_focused(window);
                if keys::deny_key(Self::button_key(event), focused) {
                    cx.stop_propagation();
                    this.resolve(Decision::Deny, window, cx);
                }
            }));
        let allow = if allow_enabled {
            neutral_button("allow", "Allow once")
                .track_focus(&self.allow_focus)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.allow_enabled() {
                        this.resolve(Decision::AllowOnce, window, cx)
                    }
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let focused = this.allow_focus.is_focused(window);
                    if keys::allow_key(Self::button_key(event), focused, this.allow_enabled()) {
                        cx.stop_propagation();
                        this.resolve(Decision::AllowOnce, window, cx);
                    }
                }))
                .into_any_element()
        } else {
            disabled_neutral("allow", "Allow once").into_any_element()
        };

        div()
            .id("approval")
            .role(Role::Group)
            .accessibility_id("approval")
            .aria_label("Permission request")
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
                    .child(
                        theme::LABEL
                            .on(div().id("approval-title"))
                            .role(Role::Label)
                            .aria_label(SharedString::from(title.clone()))
                            .text_color(theme::warn_text())
                            .child(title),
                    )
                    .when_some(target, |d, t| {
                        d.child(theme::CODE.on(div()).font(theme::code_font()).text_color(theme::warn_text()).child(t))
                    })
                    .when(!allowable, |d| {
                        d.child(
                            theme::META
                                .on(div())
                                .text_color(theme::warn_text())
                                .child("This request can't be allowed once."),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::SP2)
                            .mt(theme::SP1)
                            .child(ring(deny_focused, deny))
                            .child(ring(allow_focused, allow))
                            .child(div().flex_1())
                            .child(theme::META.on(div()).text_color(theme::warn_text()).child("Esc = Deny")),
                    ),
            )
            .into_any_element()
    }

    /// Composer card (v0.3 §2-d): read-only context chips, the text field, the model chip when the
    /// engine names one, and Send or Stop in the same corner.
    fn composer_card(&self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let enabled = self.composer_enabled();
        let focused = enabled && self.composer.focus_handle(cx).is_focused(window);
        let field = if enabled {
            self.composer.clone().into_any_element()
        } else {
            let shown = if self.state.pending_approval().is_some() {
                "Waiting for your decision".to_string()
            } else if self.state.draft().is_empty() {
                crate::composer_view::PLACEHOLDER.to_string()
            } else {
                self.state.draft().to_string()
            };
            DisabledButton::new(
                "composer",
                crate::composer_view::LABEL,
                div().w_full().text_color(theme::text_secondary()).line_clamp(1).child(shown),
            )
            .role(Role::MultilineTextInput)
            .into_any_element()
        };
        let chips: Vec<AnyElement> = [
            self.workspace
                .folder
                .as_ref()
                .map(|f| chip("chip-folder", Some(Icon::Folder), f, format!("Workspace: {f}"))),
            self.workspace.branch.as_ref().map(|b| chip("chip-branch", Some(Icon::Branch), b, format!("Branch: {b}"))),
        ]
        .into_iter()
        .flatten()
        .collect();
        let model = self.model().map(|m| chip("chip-model", None, m, format!("Model: {m}")));

        div()
            .id("composer-card")
            .p(theme::SP3)
            .rounded(theme::R_CARD)
            .bg(theme::bg_panel())
            .border_1()
            .border_color(if focused { theme::accent_text() } else { theme::border_subtle() })
            .flex()
            .flex_col()
            .gap(theme::SP2)
            .when(!chips.is_empty(), |d| d.child(div().flex().gap(theme::SP2).children(chips)))
            .child(field)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::SP2)
                    .children(model)
                    .child(div().flex_1())
                    .child(self.send_or_stop(cx)),
            )
    }

    /// Stop while a turn runs, Send otherwise, in the same spot (v0.1 §3).
    fn send_or_stop(&self, cx: &mut Context<Self>) -> AnyElement {
        let circle =
            || div().flex_none().size(theme::SEND_BUTTON).rounded_full().flex().items_center().justify_center();
        if self.state.turn().is_some() {
            if self.turn_stoppable() {
                return circle()
                    .id("stop")
                    .role(Role::Button)
                    .accessibility_id("stop")
                    .aria_label("Stop")
                    .aria_keyshortcuts("Escape")
                    .cursor_pointer()
                    .bg(theme::bg_raised())
                    .border_1()
                    .border_color(theme::border_control())
                    .on_click(cx.listener(|this, _, window, cx| this.stop(window, cx)))
                    .child(Icon::Stop.element().size(theme::ICON).text_color(theme::text_primary()))
                    .into_any_element();
            }
            let face = circle()
                .bg(theme::bg_raised())
                .child(Icon::Stop.element().size(theme::ICON).text_color(theme::text_secondary()));
            return DisabledButton::new("stop", "Stop", face).into_any_element();
        }
        if self.state.can_send() && !self.ime(cx).busy() {
            return circle()
                .id("send")
                .role(Role::Button)
                .accessibility_id("send")
                .aria_label("Send")
                .aria_keyshortcuts("Return")
                .cursor_pointer()
                .bg(theme::accent())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.submit(window, cx);
                    window.focus(&this.composer.focus_handle(cx), cx);
                }))
                .child(Icon::Send.element().size(theme::ICON).text_color(theme::on_accent()))
                .into_any_element();
        }
        let face = circle()
            .bg(theme::bg_raised())
            .child(Icon::Send.element().size(theme::ICON).text_color(theme::text_secondary()));
        // G4-C: the reason is read with the disabled Send (`AXHelp`).
        let send = DisabledButton::new("send", "Send", face);
        match send_help(&self.state) {
            Some(text) => send.description(text).into_any_element(),
            None => send.into_any_element(),
        }
    }
}

/// Why Send is disabled, for `AXHelp`. A lost or rechecked folder comes before the connection
/// (G4C1-L1): losing the folder also ends the connection, and "Connect a provider" would point
/// at the wrong fix. No folder at all says nothing here; the first screen explains it.
fn send_help(state: &AppState) -> Option<&'static str> {
    match state.send_block() {
        Some(SendBlock::FolderChanged) => Some("Folder changed"),
        Some(SendBlock::Checking) => Some("Checking folder"),
        _ if state.folder().is_some() => state.connection_block().map(|block| block.text()),
        _ => None,
    }
}

/// Sidebar bottom: Settings (⌘,).
fn settings(cx: &mut Context<AppView>) -> Stateful<Div> {
    theme::LABEL
        .on(div().id("settings"))
        .role(Role::Button)
        .accessibility_id("settings")
        .aria_label("Settings")
        .flex_none()
        .h(theme::CONTROL_H)
        .px(theme::SP2)
        .flex()
        .items_center()
        .justify_between()
        .rounded(theme::R_CONTROL)
        .cursor_pointer()
        .hover(|s| s.bg(theme::bg_raised()))
        .text_color(theme::text_secondary())
        .child("Settings")
        .child(theme::META.on(div()).child("\u{2318},"))
        .on_click(cx.listener(|this, _, window, cx| this.on_open_settings(&super::OpenSettings, window, cx)))
}

/// An icon-only button: 24pt hit area, `bg.raised` on hover.
/// Opacity hides only the pixels. Visibility::Hidden would skip GPUI's paint-time click
/// registration, leaving an AX button whose synthetic press cannot reach its handler.
pub(super) fn hover_delete_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    group: &'static str,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex_none()
        .size(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::R_CHIP)
        .visible()
        .opacity(0.)
        .group_hover(group, |s| s.opacity(1.))
        .hover(|s| s.bg(theme::bg_panel()))
        .child(Icon::Close.element().size(theme::ICON_META).text_color(theme::text_secondary()))
}

fn icon_button(id: &'static str, label: &'static str, icon: Icon) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .accessibility_id(id)
        .aria_label(label)
        .flex_none()
        .size(theme::ICON_BUTTON)
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::R_CHIP)
        .cursor_pointer()
        .hover(|s| s.bg(theme::bg_raised()))
        .child(icon.element().size(theme::ICON).text_color(theme::text_secondary()))
}

/// A neutral push button (`bg.raised` + `border.control`). Disabled ones are [`disabled_neutral`]
/// (GUARD3 F8: `AXEnabled=false`).
pub(super) fn neutral_button(id: &'static str, label: &'static str) -> Stateful<Div> {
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
        .child(label)
}

fn disabled_neutral(id: &'static str, label: &'static str) -> DisabledButton {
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

/// Focus ring: `accent.text` 2pt, 2pt outside the control; the slot is always there, so focus
/// never moves anything.
pub(super) fn ring(focused: bool, control: impl IntoElement) -> Div {
    div()
        .flex_none()
        .p(theme::FOCUS_RING)
        .rounded(theme::R_CONTROL + theme::FOCUS_RING * 2.)
        .border_2()
        .border_color(if focused { theme::accent_text() } else { theme::clear() })
        .child(control)
}

/// A read-only chip: no border, no ⌄, so it does not look like a button (v0.3 §2-d).
fn chip(id: &'static str, icon: Option<Icon>, text: &str, label: String) -> AnyElement {
    theme::META
        .on(div().id(id))
        .role(Role::Label)
        .aria_label(SharedString::from(label))
        .h(px(22.))
        .px(theme::SP2)
        .flex()
        .items_center()
        .gap(theme::SP1)
        .rounded(theme::R_CHIP)
        .bg(theme::bg_raised())
        .text_color(theme::text_secondary())
        .when_some(icon, |d, i| d.child(i.element().size(theme::ICON_META).text_color(theme::text_secondary())))
        .child(text.to_string())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_code_state::{Command, EngineEvent, Folder, FolderIdentity, Input, OpId, ReplyBody, WorkspaceInfo};

    fn folder(ino: &str) -> Folder {
        Folder {
            path: "/Users/example/Projects/App".into(),
            identity: FolderIdentity {
                dev: "1".into(),
                ino: ino.into(),
                birth_sec: "1700000000".into(),
                birth_nsec: 0,
            },
        }
    }

    fn op(commands: &[Command], pick: impl Fn(&Command) -> Option<OpId>) -> OpId {
        commands.iter().find_map(pick).expect("expected command")
    }

    fn reply(state: &mut AppState, op: OpId, body: ReplyBody) -> Vec<Command> {
        let generation = state.generation();
        state.reduce(Input::Engine { generation, event: EngineEvent::Reply { op, result: Ok(body) } })
    }

    /// Real reducer, synthetic replies: the engine answers open with `answered` as its folder.
    fn opened(answered: Folder) -> AppState {
        let mut state = AppState::new();
        state.reduce(Input::OpenFolder { folder: folder("42"), now_ms: 0 });
        let out = state.reduce(Input::SavesFlushed { ok: true });
        let init = op(&out, |c| match c {
            Command::Initialize { op, .. } => Some(*op),
            _ => None,
        });
        let out = reply(&mut state, init, ReplyBody::Initialized);
        let open = op(&out, |c| match c {
            Command::OpenWorkspace { op, .. } => Some(*op),
            _ => None,
        });
        reply(&mut state, open, ReplyBody::WorkspaceOpened(WorkspaceInfo { folder: answered, branch: None }));
        state
    }

    #[test]
    fn g4c1_l1_send_help_names_the_folder_before_the_connection() {
        // The engine bound another folder: lost, and the connection status is gone with it.
        let lost = opened(folder("43"));
        assert_eq!(lost.send_block(), Some(SendBlock::FolderChanged));
        assert_eq!(lost.connection_block(), Some(ConnectionBlock::NoProvider));
        assert_eq!(send_help(&lost), Some("Folder changed"));

        // The bound folder is being checked again.
        let mut checking = opened(folder("42"));
        // Bound, connection bootstrap still in flight: the connection's own reason.
        let before = send_help(&checking);
        assert!(before.is_some() && before != Some("Checking folder"), "{before:?}");
        checking.reduce(Input::RefreshFolder);
        assert_eq!(checking.send_block(), Some(SendBlock::Checking));
        assert_eq!(send_help(&checking), Some("Checking folder"));

        // No folder: nothing extra on Send.
        assert_eq!(send_help(&AppState::new()), None);
    }

    #[test]
    fn g4ab_hover_delete_controls_remain_visible_to_gpui_before_hover() {
        for (id, label, group) in [
            ("recent-remove", "Remove Project from recent folders", "recent-row"),
            ("session-delete", "Delete Conversation", "session-row"),
        ] {
            let mut button = hover_delete_button((id, 7usize), label, group);
            assert_eq!(button.style().visibility, Some(gpui::Visibility::Visible));
            assert_eq!(button.style().opacity, Some(0.));
            assert_eq!(gpui::Element::a11y_role(&button), Some(Role::Button));
            let mut node = gpui::accesskit::Node::new(Role::Button);
            gpui::Element::write_a11y_info(&button, &mut node);
            assert_eq!(node.label(), Some(label));
        }
    }
}
