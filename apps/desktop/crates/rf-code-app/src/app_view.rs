//! The window view: connection status, virtualized message list, approval card, composer, Stop.
//!
//! Every change goes through `AppState::reduce`; its commands go to the worker [`Bridge`]. The view
//! never calls `EngineClient` itself (ATLAS G2 §2-4). Engine events arrive through a background
//! task that blocks on the generation's `EventReceiver` and wakes the foreground only when an event
//! exists (no polling, no timer).

use std::borrow::Cow;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, ListAlignment, ListState, MouseButton, Role,
    SharedString, Subscription, Window, actions, div, list, prelude::*, px, rgb,
};
use rf_code_state::{
    AppState, Command, ConnectionState, Decision, EnginePhase, EngineStop, Failure, HandshakeStep, Input, Message,
    Notice, OptionKind, ReplyError, RequestId, StopReason,
};

use crate::a11y::DisabledButton;
use crate::batch;
use crate::bridge::{Bridge, SpawnReply};
use crate::composer_view::{ComposerInput, Edited};
use crate::keys::{self, ButtonKey, EscapeAction, ReturnAction};
use crate::rows::Rows;

actions!(rf_code, [Quit, CloseWindow, Submit, NewLine, Escape, FocusNext, FocusPrev]);

pub const APP_NAME: &str = "RF Code";
/// Termination-only wait for the worker (shutdown grace 1.5 s + hard limit 2 s, ATLAS G1-B).
const QUIT_WAIT: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Close {
    Open,
    /// `WindowClosing` sent; waiting for the worker to finish the engine.
    Closing,
    /// The engine is gone; the app may quit.
    Done,
}

pub struct AppView {
    focus_handle: FocusHandle,
    composer: Entity<ComposerInput>,
    deny_focus: FocusHandle,
    allow_focus: FocusHandle,
    state: AppState,
    bridge: Bridge,
    list: ListState,
    /// List rows: messages cut into ≤2 KiB pieces so only visible text is laid out (G2-N).
    rows: Rows,
    /// The approval that already received first focus (deny-first, once per request).
    focused_approval: Option<RequestId>,
    close: Close,
    #[cfg(feature = "dev-frames")]
    frames: crate::frames::Frames,
    _subscriptions: Vec<Subscription>,
}

impl AppView {
    pub fn new(bridge: Bridge, seed: AppState, start: Input, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(ComposerInput::new);
        let subscriptions = vec![
            cx.subscribe_in(&composer, window, |this, composer, _: &Edited, _, cx| {
                let text = composer.read(cx).text().to_string();
                this.state.reduce(Input::SetDraft(text));
                cx.notify();
            }),
            // GUARD3 G2-L3: an app switch (Cmd+Tab) keeps GPUI focus but the input method ends the
            // composition, and a click elsewhere moves focus: in both cases nothing stays open, so
            // the first Return after coming back is not swallowed.
            cx.on_blur(&composer.focus_handle(cx), window, |this, _, cx| {
                this.composer.update(cx, |c, cx| c.end_composition_on_blur(cx));
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.composer.update(cx, |c, cx| c.end_composition_on_blur(cx));
                }
            }),
            cx.on_app_quit(|this, _| {
                this.quit_safety_net();
                async {}
            }),
        ];

        // Close button / Cmd+W / Window > Close: never let GPUI remove the window before the engine
        // was told (GUARD3 G0 F3). The first request starts the close flow and returns false.
        let view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            view.update(cx, |this, cx| {
                if this.close == Close::Done {
                    return true;
                }
                this.begin_close(window, cx);
                false
            })
            .unwrap_or(true)
        });

        let mut rows = Rows::default();
        rows.sync(seed.messages().len(), |i| message_text(&seed.messages()[i]));
        let list = ListState::new(rows.len(), ListAlignment::Top, px(400.));
        list.set_follow_mode(gpui::FollowMode::Tail);
        window.focus(&composer.focus_handle(cx), cx);

        let mut this = Self {
            focus_handle: cx.focus_handle(),
            composer,
            deny_focus: cx.focus_handle().tab_index(1).tab_stop(true),
            allow_focus: cx.focus_handle().tab_index(3).tab_stop(true),
            state: seed,
            bridge,
            list,
            rows,
            focused_approval: None,
            close: Close::Open,
            #[cfg(feature = "dev-frames")]
            frames: crate::frames::Frames::new(),
            _subscriptions: subscriptions,
        };
        this.apply(start, window, cx);
        this
    }

    // ── state and engine ────────────────────────────────────────────────────────────────────

    fn apply(&mut self, input: Input, window: &mut Window, cx: &mut Context<Self>) {
        let commands = self.state.reduce(input);
        self.run(commands, window, cx);
        self.after_change(window, cx);
    }

    fn apply_batch(&mut self, inputs: Vec<Input>, window: &mut Window, cx: &mut Context<Self>) {
        for input in inputs {
            let commands = self.state.reduce(input);
            self.run(commands, window, cx);
        }
        self.after_change(window, cx);
    }

    fn run(&mut self, commands: Vec<Command>, window: &mut Window, cx: &mut Context<Self>) {
        for command in commands {
            let spawn = match command {
                Command::SpawnEngine { generation } => Some(generation),
                _ => None,
            };
            if let (Some(generation), Some(reply)) = (spawn, self.bridge.dispatch(command)) {
                self.pump(generation, reply, window, cx);
            }
        }
    }

    /// Deliver one generation's events. Each wait is a blocking `recv` on a background-executor
    /// thread; the foreground task sleeps until it returns. Everything already queued is taken in
    /// the same wake (bounded by `batch::DRAIN_BUDGET`/`DRAIN_MAX`) and consecutive chunks are
    /// merged, so the growing message is remeasured once per batch (G2-N). While the foreground
    /// applies a batch, the next events wait in the bounded client queue, whose backpressure
    /// reaches the engine instead of failing the run.
    fn pump(
        &mut self,
        generation: rf_code_state::Generation,
        reply: Receiver<SpawnReply>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let background = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let started = background.spawn(async move { reply.recv() }).await;
            let Ok(Ok(mut events)) = started else {
                let stopped =
                    Input::Engine { generation, event: rf_code_state::EngineEvent::Stopped(EngineStop::SpawnFailed) };
                let _ = this.update_in(cx, |this, window, cx| this.apply(stopped, window, cx));
                return;
            };
            loop {
                let (back, batch) = background
                    .spawn(async move {
                        let batch = match events.recv() {
                            Some(first) => batch::collect(
                                first,
                                || events.try_recv().ok(),
                                batch::DRAIN_BUDGET,
                                batch::DRAIN_MAX,
                                batch::DRAIN_MAX_BYTES,
                            ),
                            None => Vec::new(),
                        };
                        (events, batch)
                    })
                    .await;
                events = back;
                if batch.is_empty() {
                    return;
                }
                if this.update_in(cx, |this, window, cx| this.apply_batch(batch, window, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// List bookkeeping and deny-first focus after any state change.
    fn after_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let messages = self.state.messages();
        if let Some(edit) = self.rows.sync(messages.len(), |i| message_text(&messages[i])) {
            // Streaming grows the last row in place (remeasure keeps the scroll offset); full rows
            // and new messages are appended, which keeps a tail-anchored list at the end.
            if let Some(ix) = edit.remeasure {
                self.list.remeasure_items(ix..ix + 1);
            }
            self.list.splice(edit.insert_at..edit.old_len, edit.new_len - edit.insert_at);
        }
        #[cfg(feature = "dev-frames")]
        {
            if matches!(self.state.messages().last(), Some(Message::Agent { .. })) {
                self.frames.chunk();
            }
            if !matches!(self.state.phase(), EnginePhase::Streaming(_)) {
                let agent_bytes = self.state.messages().iter().rev().find_map(|m| match m {
                    Message::Agent { text, .. } => Some(text.len()),
                    _ => None,
                });
                self.frames.turn_ended(agent_bytes.unwrap_or(0));
            }
        }

        let pending = self.state.pending_approval().map(|p| p.request_id.clone());
        match (&pending, &self.focused_approval) {
            (Some(id), seen) if seen.as_ref() != Some(id) => {
                // A new approval card: first focus is Deny (ATLAS G2 §2-1).
                window.focus(&self.deny_focus, cx);
                self.focused_approval = pending.clone();
            }
            (None, Some(_)) => {
                if self.deny_focus.is_focused(window) || self.allow_focus.is_focused(window) {
                    window.focus(&self.composer.focus_handle(cx), cx);
                }
                self.focused_approval = None;
            }
            _ => {}
        }
        // A click on a non-focusable control (Stop, Send) moves focus to the window root: give it
        // back to the composer, but never take it from another control.
        if pending.is_none() && window.focused(cx).is_none_or(|f| f == self.focus_handle) {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn ime(&self, cx: &App) -> keys::Ime {
        self.composer.read(cx).ime()
    }

    /// IME state for a Return/Escape/Tab key. An open inline syllable only counts while the composer
    /// has focus (a stale one must not block Escape→Deny on the card), and only for one key: that
    /// key closes the syllable, as the Korean input method itself does.
    fn key_ime(&mut self, window: &Window, cx: &mut Context<Self>) -> keys::Ime {
        let mut ime = self.ime(cx);
        if !self.composer.focus_handle(cx).is_focused(window) {
            ime.inline_syllable = false;
        } else if ime.inline_syllable && !ime.busy() {
            self.composer.update(cx, |c, _| c.close_inline_syllable());
        }
        ime
    }

    fn turn_stoppable(&self) -> bool {
        matches!(self.state.phase(), EnginePhase::Streaming(turn) if !turn.cancelling)
    }

    fn allow_enabled(&self) -> bool {
        self.turn_stoppable()
            && self.state.pending_approval().is_some_and(|p| p.options.iter().any(|o| o.kind == OptionKind::AllowOnce))
    }

    fn resolve(&mut self, decision: Decision, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(request_id) = self.state.pending_approval().map(|p| p.request_id.clone()) {
            self.apply(Input::ResolveApproval { request_id, decision }, window, cx);
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ime(cx).busy() || !self.state.can_send() {
            return;
        }
        let commands = self.state.reduce(Input::Submit);
        let sent = commands.iter().any(|c| matches!(c, Command::Prompt { .. }));
        self.run(commands, window, cx);
        if sent {
            #[cfg(feature = "dev-frames")]
            self.frames.turn_started();
            self.composer.update(cx, |c, cx| c.clear(window, cx));
            self.list.scroll_to_end();
        }
        self.after_change(window, cx);
    }

    fn stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply(Input::StopTurn, window, cx);
    }

    // ── close (GUARD3 G0 F3) ────────────────────────────────────────────────────────────────

    /// Every close path: refuse/cancel/shutdown through the reducer, let the worker finish the
    /// engine, then quit. The UI thread only waits asynchronously.
    pub fn begin_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close != Close::Open {
            return;
        }
        self.close = Close::Closing;
        self.apply(Input::WindowClosing, window, cx);
        let done = self.bridge.finish();
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let _ = background.spawn(async move { done.recv() }).await;
            let _ = this.update(cx, |this, cx| {
                this.close = Close::Done;
                this.bridge.join();
                cx.quit();
            });
        })
        .detach();
    }

    /// Quit that did not come through `begin_close` (Dock menu, logout, `osascript quit`): GPUI
    /// cannot veto it and awaits `on_app_quit` futures for only 200 ms. This is the one place the
    /// main thread waits, bounded, and only while the app terminates.
    fn quit_safety_net(&mut self) {
        if self.close == Close::Done {
            return;
        }
        if self.close == Close::Open {
            self.close = Close::Closing;
            for command in self.state.reduce(Input::WindowClosing) {
                self.bridge.dispatch(command);
            }
        }
        // A second finish still waits for the worker: its reply sender is dropped only when the
        // worker exits.
        let _ = self.bridge.finish().recv_timeout(QUIT_WAIT);
        self.close = Close::Done;
    }

    // ── key routing (ATLAS G2 §2-1, GUARD3 G0 F6) ──────────────────────────────────────────

    fn on_submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        match keys::composer_return(self.key_ime(window, cx), false, self.state.can_send()) {
            ReturnAction::Submit => self.submit(window, cx),
            ReturnAction::Newline | ReturnAction::Ignore => {}
        }
    }

    fn on_newline(&mut self, _: &NewLine, window: &mut Window, cx: &mut Context<Self>) {
        if keys::composer_return(self.key_ime(window, cx), true, false) == ReturnAction::Newline {
            self.composer.update(cx, |c, cx| c.insert_newline(window, cx));
        }
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        let pending = self.state.pending_approval().is_some();
        match keys::escape(self.key_ime(window, cx), pending, self.turn_stoppable()) {
            EscapeAction::Deny => self.resolve(Decision::Deny, window, cx),
            EscapeAction::Stop => self.stop(window, cx),
            EscapeAction::Ignore => {}
        }
    }

    fn on_focus_next(&mut self, _: &FocusNext, window: &mut Window, cx: &mut Context<Self>) {
        if keys::tab_moves_focus(self.key_ime(window, cx)) {
            window.focus_next(cx);
        }
    }

    fn on_focus_prev(&mut self, _: &FocusPrev, window: &mut Window, cx: &mut Context<Self>) {
        if keys::tab_moves_focus(self.key_ime(window, cx)) {
            window.focus_prev(cx);
        }
    }

    fn button_key(event: &KeyDownEvent) -> ButtonKey<'_> {
        let m = &event.keystroke.modifiers;
        ButtonKey {
            key: event.keystroke.key.as_str(),
            held: event.is_held,
            modified: m.platform || m.control || m.alt || m.shift || m.function,
        }
    }

    // ── text ────────────────────────────────────────────────────────────────────────────────

    fn status(&self) -> (String, bool) {
        let connection = self.state.connection();
        match self.state.phase() {
            EnginePhase::Idle | EnginePhase::Starting { .. } | EnginePhase::OpeningSession { .. } => {
                ("Connecting to the engine…".into(), false)
            }
            EnginePhase::Ready => match connection {
                Some(c) if c.state == ConnectionState::Error => {
                    (format!("Provider not connected ({})", c.code.as_deref().unwrap_or("error")), true)
                }
                Some(c) if c.state == ConnectionState::Ready => {
                    (format!("Connected · {}", c.model.as_deref().unwrap_or("engine ready")), false)
                }
                _ => ("Engine ready · no provider connected".into(), false),
            },
            EnginePhase::Streaming(turn) if turn.cancelling => ("Stopping…".into(), false),
            EnginePhase::Streaming(turn) if turn.pending.is_some() => ("Waiting for your approval".into(), false),
            EnginePhase::Streaming(_) => ("Responding…".into(), false),
            EnginePhase::Failed(f) => (format!("Engine stopped: {}", failure_text(f)), true),
            EnginePhase::Closing | EnginePhase::Closed => ("Closing…".into(), false),
        }
    }

    fn render_message(&mut self, ix: usize, _: &mut Window, _: &mut Context<Self>) -> gpui::AnyElement {
        let Some(row) = self.rows.get(ix) else { return div().into_any_element() };
        let Some(message) = self.state.messages().get(row.msg) else { return div().into_any_element() };
        let (who, color) = match message {
            Message::User { .. } => ("You", rgb(0xe8e8e8)),
            Message::Agent { .. } => ("RF Code", rgb(0xe8e8e8)),
            Message::Notice(_) => ("Notice", rgb(0xd9b36c)),
        };
        let text = message_text(message);
        // Only this row's slice is copied and shaped, never the whole message.
        let slice = text.get(row.start..row.end).unwrap_or_default();
        let body: SharedString = if text.is_empty() { "…".into() } else { slice.to_string().into() };
        let first = row.start == 0;
        let label = if first { format!("{who}: {body}") } else { body.to_string() };
        let item = div()
            .id(("message", ix))
            .role(Role::ListItem)
            .aria_label(SharedString::from(label))
            .aria_position_in_set(ix + 1)
            .aria_size_of_set(self.rows.len())
            .w_full()
            .px_3()
            .flex()
            .flex_col();
        let item = if first {
            item.pt_1p5().child(div().text_size(px(11.)).text_color(rgb(0x9a9a9a)).child(who))
        } else {
            item
        };
        let item = if self.rows.is_last_of_message(ix) { item.pb_1p5() } else { item };
        item.child(div().w_full().text_color(color).child(body)).into_any_element()
    }
}

/// A message's full text; borrowed for user and agent text, so no per-frame copy of a long answer.
fn message_text(message: &Message) -> Cow<'_, str> {
    match message {
        Message::User { text, .. } | Message::Agent { text, .. } => Cow::Borrowed(text),
        Message::Notice(n) => Cow::Owned(notice_text(n)),
    }
}

fn failure_text(f: &Failure) -> String {
    match f {
        Failure::Handshake { step, error } => {
            let step = match step {
                HandshakeStep::Initialize => "start-up",
                HandshakeStep::NewSession => "opening a session",
            };
            format!("{step} failed ({})", reply_error_text(error))
        }
        Failure::UnexpectedReply => "unexpected reply".into(),
        Failure::DuplicateRequestId => "repeated approval request".into(),
        Failure::Stopped(stop) => match stop {
            EngineStop::Exited { code: Some(code) } => format!("exited with code {code}"),
            EngineStop::Exited { code: None } => "ended by a signal".into(),
            EngineStop::ProtocolViolation => "invalid message".into(),
            EngineStop::LineTooLong => "message too long".into(),
            EngineStop::BacklogFull => "too many pending messages".into(),
            EngineStop::WriteFailed => "could not write to the engine".into(),
            EngineStop::Killed => "did not stop in time".into(),
            EngineStop::SpawnFailed => "could not start".into(),
        },
    }
}

fn reply_error_text(e: &ReplyError) -> String {
    match e {
        ReplyError::Remote { code, message } => format!("error {code}: {message}"),
        ReplyError::Timeout => "timed out".into(),
        ReplyError::Closed => "connection closed".into(),
    }
}

fn notice_text(n: &Notice) -> String {
    match n {
        Notice::TurnCancelled => "Response stopped.".into(),
        Notice::TurnStopped(reason) => match reason {
            StopReason::MaxTokens => "Response ended: length limit reached.".into(),
            StopReason::Refusal => "Response ended: the model declined.".into(),
            StopReason::EndTurn | StopReason::Cancelled => "Response ended.".into(),
            StopReason::Other(other) => format!("Response ended: {other}."),
        },
        Notice::TurnFailed(e) => format!("The request failed: {}.", reply_error_text(e)),
        Notice::EngineFailed(f) => format!("Engine stopped: {}.", failure_text(f)),
    }
}

/// An enabled push button. Disabled buttons are [`DisabledButton`]s (F8).
fn button(id: &'static str, label: &'static str, primary: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .accessibility_id(id)
        .aria_label(label)
        .px_3()
        .py_1()
        .rounded_md()
        .text_size(px(13.))
        .cursor_pointer()
        .bg(if primary { rgb(0x2f6fed) } else { rgb(0x4a4a4a) })
        .text_color(rgb(0xffffff))
        .child(label)
}

fn disabled_button(id: &'static str, label: &'static str) -> DisabledButton {
    DisabledButton::new(
        id,
        label,
        div().px_3().py_1().rounded_md().text_size(px(13.)).bg(rgb(0x333333)).text_color(rgb(0x7a7a7a)).child(label),
    )
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "dev-frames")]
        self.frames.frame();
        let (status, is_error) = self.status();
        let failed = matches!(self.state.phase(), EnginePhase::Failed(_)) && self.close == Close::Open;
        let can_send = self.state.can_send() && !self.ime(cx).busy();
        let can_stop = self.turn_stoppable();
        let pending = self.state.pending_approval().cloned();
        let allow_enabled = self.allow_enabled();
        let deny_focused = self.deny_focus.is_focused(window);
        let allow_focused = self.allow_focus.is_focused(window);

        let messages = list(self.list.clone(), cx.processor(Self::render_message)).size_full();

        div()
            .id("root")
            .role(Role::Application)
            .aria_label(APP_NAME)
            .key_context("RfCode")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_submit))
            .on_action(cx.listener(Self::on_newline))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(Self::on_focus_next))
            .on_action(cx.listener(Self::on_focus_prev))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| this.begin_close(window, cx)))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.begin_close(window, cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1e1e1e))
            .text_color(rgb(0xe8e8e8))
            .text_size(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(0x333333))
                    .child(
                        div()
                            .id("status")
                            .role(Role::Status)
                            .accessibility_id("status")
                            .aria_label(SharedString::from(status.clone()))
                            .text_color(if is_error { rgb(0xff7b72) } else { rgb(0x9ad19a) })
                            .child(status),
                    )
                    .when(failed, |d| {
                        d.child(button("restart", "Restart engine", false).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.apply(Input::RestartEngine, window, cx);
                                window.focus(&this.composer.focus_handle(cx), cx);
                            },
                        )))
                    }),
            )
            .child(
                div()
                    .id("messages")
                    .role(Role::List)
                    .accessibility_id("messages")
                    .aria_label("Messages")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .py_1()
                    .child(messages),
            )
            .when_some(pending, |d, p| {
                let title = p.title.clone().unwrap_or_else(|| "Use a tool".into());
                let detail = p.target.clone();
                d.child(
                    div()
                        .id("approval")
                        .role(Role::Group)
                        .accessibility_id("approval")
                        .aria_label("Permission request")
                        .key_context("Approval")
                        .mx_3()
                        .mb_2()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(0x7a6a3a))
                        .bg(rgb(0x2e2a1e))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .id("approval-title")
                                .role(Role::Label)
                                .aria_label(SharedString::from(format!("RF Code wants to: {title}")))
                                .child(SharedString::from(format!("RF Code wants to: {title}"))),
                        )
                        .when_some(detail, |d, t| {
                            d.child(div().text_size(px(12.)).text_color(rgb(0xb0b0b0)).child(SharedString::from(t)))
                        })
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    button("deny", "Deny", false)
                                        .track_focus(&self.deny_focus)
                                        .border_2()
                                        .border_color(if deny_focused { rgb(0x4c8dff) } else { rgb(0x4a4a4a) })
                                        .on_click(
                                            cx.listener(|this, _, window, cx| this.resolve(Decision::Deny, window, cx)),
                                        )
                                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                            let focused = this.deny_focus.is_focused(window);
                                            if keys::deny_key(Self::button_key(event), focused) {
                                                cx.stop_propagation();
                                                this.resolve(Decision::Deny, window, cx);
                                            }
                                        })),
                                )
                                .child(if allow_enabled {
                                    button("allow", "Allow once", false)
                                        .track_focus(&self.allow_focus)
                                        .border_2()
                                        .border_color(if allow_focused { rgb(0x4c8dff) } else { rgb(0x4a4a4a) })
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
                                    disabled_button("allow", "Allow once").into_any_element()
                                }),
                        ),
                )
            })
            .child(
                div().flex().flex_col().gap_2().px_3().pb_3().child(self.composer.clone()).child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(if can_stop {
                            button("stop", "Stop", false)
                                .on_click(cx.listener(|this, _, window, cx| this.stop(window, cx)))
                                .into_any_element()
                        } else {
                            disabled_button("stop", "Stop").into_any_element()
                        })
                        .child(if can_send {
                            button("send", "Send", true)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit(window, cx);
                                    window.focus(&this.composer.focus_handle(cx), cx);
                                }))
                                .into_any_element()
                        } else {
                            disabled_button("send", "Send").into_any_element()
                        }),
                ),
            )
    }
}

impl Focusable for AppView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
