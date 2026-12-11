//! The window view (G3): inset sidebar, conversation column (titlebar, virtualized message list,
//! approval card, composer card) and status bar.
//!
//! Every change goes through `AppState::reduce`; its commands go to the worker [`Bridge`]. The view
//! never calls `EngineClient` itself (ATLAS G2 §2-4). Engine events arrive through a background
//! task that blocks on the generation's `EventReceiver` and wakes the foreground only when an event
//! exists (no polling). The only timers are the 1 s "Working" clock while a turn streams and the
//! one-shot "Copied" reset; nothing runs while idle.
//!
//! Drawing lives in [`chrome`] (sidebar, titlebar, status bar, composer, approval and state cards)
//! and [`conversation`] (message rows); every color and size comes from [`crate::theme`].

mod chrome;
mod codex_card;
mod conversation;
mod folder;
mod folder_prompt;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, KeyDownEvent, ListAlignment, ListState, PromptButton,
    PromptLevel, Role, ScrollStrategy, Subscription, Task, TitlebarOptions, UniformListScrollHandle, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowOptions, actions, div, prelude::*, px, size,
};
use rf_code_state::{
    AppState, Command, ConnectionBlock, ConnectionState, ConvId, Decision, EnginePhase, EngineStop, ExecutionPolicy,
    Failure, HandshakeStep, Input, Message, Notice, OptionKind, ReplyError, RequestId, StopReason,
};

use crate::batch;
use crate::bridge::{Bridge, SpawnReply};
use crate::codex_view;
use crate::composer_view::{ComposerInput, Edited};
use crate::connection_view::{self, ConnectionInfo};
use crate::keys::{self, ButtonKey, EscapeAction, ReturnAction};
use crate::rows::{Rows, Source};
use crate::settings_view::{SettingsInfo, SettingsView};
use crate::store::{self, Cap, Job, SaveError, Settings, StoreWorker, Usage};
use crate::theme::{self, Chrome};
use crate::workspace::Workspace;
use rf_display_options::{DisplayOptions, Watch};

actions!(
    rf_code,
    [
        Quit,
        CloseWindow,
        Submit,
        NewLine,
        Escape,
        FocusNext,
        FocusPrev,
        ToggleSidebar,
        ToggleTranslucency,
        FocusComposer,
        StopTurn,
        OpenSettings,
        NewConversation,
        PreviousConversation,
        NextConversation,
        DeleteConversation,
        OpenFolder
    ]
);

pub const APP_NAME: &str = "RF Code";
/// Termination-only wait for the worker (shutdown grace 1.5 s + hard limit 2 s, ATLAS G1-B).
const QUIT_WAIT: Duration = Duration::from_secs(4);
/// The "Working m:ss" header ticks once a second, only while a turn streams (v0.1 §5).
const WORKING_TICK: Duration = Duration::from_secs(1);
/// How long a code card says "Copied".
const COPIED_FOR: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Close {
    Open,
    /// `WindowClosing` sent; waiting for the worker to finish the engine.
    Closing,
    /// The engine is gone; the app may quit.
    Done,
}

/// Status bar color and dot.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Good,
    Quiet,
    Busy,
    Danger,
}

/// A conversation-file problem the user should know about (non-modal card, dismissible).
#[derive(Clone, Debug, PartialEq, Eq)]
enum StorageProblem {
    /// Files at launch that are not readable conversations (skipped, left as they are).
    Unreadable(usize),
    /// A cap is reached: this save was refused (nothing is deleted on its own).
    Full(Cap),
    /// The disk refused a save.
    SaveFailed(String),
    /// The disk refused a delete.
    DeleteFailed(String),
    /// No conversation folder (no home folder) or no file thread: nothing is saved this launch.
    Unavailable,
    /// A save failed during a folder switch: the switch stopped, the old folder stays (G4-B §2).
    SwitchAborted,
    /// The recent-folders list could not be written (the folder itself is open).
    RecentNotSaved(String),
}

impl StorageProblem {
    /// A delete went through: a full store that has room again, or unreadable files after
    /// Delete All (`all`, which removes them too), no longer needs the card.
    fn cleared_by_delete(&self, usage: Usage, all: bool) -> bool {
        match self {
            Self::Full(_) => usage.full().is_none(),
            Self::Unreadable(_) => all,
            _ => false,
        }
    }
}

impl StorageProblem {
    fn text(&self) -> String {
        match self {
            Self::Unreadable(1) => "1 saved conversation could not be read. It was skipped and left as it is.".into(),
            Self::Unreadable(n) => {
                format!("{n} saved conversations could not be read. They were skipped and left as they are.")
            }
            Self::Full(Cap::Count) => format!(
                "Conversation storage is full ({} conversations). New messages are not saved until you delete some.",
                store::COUNT_MAX
            ),
            Self::Full(Cap::Total) => format!(
                "Conversation storage is full ({} MB). New messages are not saved until you delete some.",
                store::TOTAL_MAX / (1024 * 1024)
            ),
            Self::Full(Cap::File) => format!(
                "This conversation is too long to save (over {} MB). Its newest messages are not saved.",
                store::FILE_MAX / (1024 * 1024)
            ),
            Self::SaveFailed(e) => format!("The conversation could not be saved: {e}."),
            Self::DeleteFailed(e) => format!("The conversation file could not be deleted: {e}."),
            Self::Unavailable => "Conversations are not saved: the storage folder is not available.".into(),
            Self::SwitchAborted => {
                "The folder was not opened: a conversation could not be saved. The current folder stays open.".into()
            }
            Self::RecentNotSaved(e) => format!("The recent folders list could not be saved: {e}."),
        }
    }
}

/// What `main` hands the window.
pub struct Launch {
    pub bridge: Bridge,
    pub seed: AppState,
    pub translucent: bool,
    /// The conversation-file thread; `None` when there is no folder for it.
    pub store: Option<StoreWorker>,
}

struct Status {
    text: String,
    /// What VoiceOver reads ("Engine: Connected, <model>").
    label: String,
    tone: Tone,
}

pub struct AppView {
    focus_handle: FocusHandle,
    composer: Entity<ComposerInput>,
    deny_focus: FocusHandle,
    allow_focus: FocusHandle,
    restart_focus: FocusHandle,
    state: AppState,
    bridge: Bridge,
    list: ListState,
    /// List rows: messages cut into ≤2 KiB pieces on Markdown block lines, so only visible text is
    /// laid out (G2-N, G3).
    rows: Rows,
    /// The approval that already received first focus (deny-first, once per request).
    focused_approval: Option<RequestId>,
    /// The engine failure already moved focus to Restart engine (once per failure).
    focused_failure: bool,
    close: Close,
    /// Read-only folder and branch, from the state only (G4-B §3.3).
    workspace: Workspace,
    /// The folder chooser is open (one at a time).
    choosing: bool,
    /// The recent folder whose name the window shows while the chooser is open: a hint only, the
    /// chooser decides (ATLAS option A).
    hint: Option<String>,
    /// Why the chosen folder was refused (dismissible).
    folder_refusal: Option<&'static str>,
    /// Recent folders (read after the first frame).
    recent: crate::folders::RecentFolders,
    /// The folder run already recorded in the recent list.
    recent_run: Option<rf_code_state::FolderRunId>,
    /// The list was read from disk (only then is it written back).
    recent_loaded: bool,
    sidebar_open: bool,
    /// How titlebar, sidebar and status bar are drawn now (G3-2): see [`AppView::wanted_chrome`].
    chrome: Chrome,
    /// View › Translucent Window (on by default; not saved across launches in G3).
    translucent_choice: bool,
    /// Reduce transparency / Increase contrast, kept current by the system's change notification.
    display: DisplayOptions,
    _display_watch: Watch,
    /// The window is in full screen (always opaque there).
    fullscreen: bool,
    /// The user scrolled away from the end: show Jump to latest.
    scrolled_up: bool,
    /// Rows arrived while scrolled up: a dot on Jump to latest.
    unseen: bool,
    /// When each running turn (any conversation) started (header "Working m:ss"). Turn numbers
    /// are unique across conversations.
    clocks: HashMap<u64, Instant>,
    /// How long each finished turn took (header "Worked 1m 56s"). 16 bytes a turn.
    worked: Vec<(u64, Duration)>,
    /// The 1 s clock for the shown conversation's turn; dropped (cancelled) when it ends or another
    /// conversation is shown.
    ticker: Option<(u64, Task<()>)>,
    /// G4-C2: when the app started; the reducer's clock (`Input::Tick`) counts from here.
    epoch: Instant,
    /// G4-C2: ticks the reducer once a second while a Codex turn runs (60 s answers, stall
    /// watchdog). Dropped when none runs.
    codex_clock: Option<Task<()>>,
    /// G4-C2: one focus per Codex card choice, so each is a tab stop.
    codex_focus: Vec<FocusHandle>,
    /// The code card (message, fence row start) that says "Copied", and the reset it waits for.
    copied: Option<(usize, usize)>,
    copy_epoch: u64,
    /// The message of the "Engine stopped" notice while the engine error card says the same thing;
    /// all its rows are drawn empty until a restart (GUARD3 G3-L4: the text showed twice). A
    /// message, not a row: a long engine error is more than one row (GUARD3 G4-0-L3).
    hidden_notice: Option<usize>,
    /// The conversation the message list and composer show now.
    shown: ConvId,
    sessions_scroll: UniformListScrollHandle,
    /// Local offset from UTC for the session times ("today" vs "Dec 6"); read again on activation.
    utc_offset: i64,
    /// A delete confirmation is open (one at a time).
    prompting: bool,
    settings_window: Option<WindowHandle<SettingsView>>,
    /// What Settings › Connection last showed: it is redrawn only when this changes.
    settings_connection: Option<ConnectionInfo>,
    /// The Settings window is being opened (a second ⌘, waits for it).
    settings_opening: bool,
    /// Conversation files (G4-A). Taken when the window closes, after the last save is queued.
    store: Option<StoreWorker>,
    /// Files and bytes on disk (Settings › Storage).
    usage: Usage,
    /// Files skipped at launch because they could not be read.
    unreadable_files: usize,
    storage_problem: Option<StorageProblem>,
    #[cfg(feature = "dev-frames")]
    frames: crate::frames::Frames,
    _subscriptions: Vec<Subscription>,
}

impl AppView {
    pub fn new(launch: Launch, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Launch { bridge, seed, translucent, store } = launch;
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
                } else {
                    // Session times are not ticked while idle; coming back redraws them.
                    this.utc_offset = rf_display_options::utc_offset_seconds();
                    // The open folder is checked once more on every return (no polling, §2).
                    this.apply(Input::RefreshFolder, window, cx);
                }
            }),
            // Full screen in or out: the window resizes, so this is the change notification.
            cx.observe_window_bounds(window, |this, window, cx| {
                let fullscreen = window.is_fullscreen();
                if this.fullscreen != fullscreen {
                    this.fullscreen = fullscreen;
                    this.apply_chrome(window, cx);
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
        rows.sync(seed.messages().len(), |i| source(&seed, i));
        let list = ListState::new(rows.len(), ListAlignment::Top, gpui::px(400.));
        list.set_follow_mode(gpui::FollowMode::Tail);
        // Wheel scrolling only (the list calls this with its state borrowed: no list calls here).
        let view = cx.entity().downgrade();
        list.set_scroll_handler(move |event, _, cx| {
            let up = !event.is_following_tail && event.visible_range.end < event.count;
            let _ = view.update(cx, |this, cx| {
                if this.scrolled_up != up {
                    this.scrolled_up = up;
                    if !up {
                        this.unseen = false;
                    }
                    cx.notify();
                }
            });
        });
        // Reduce transparency / Increase contrast: AppKit calls back when either changes (no
        // polling); the task ends when the view, and with it the watch, is dropped.
        let (display_watch, mut display_changes) = Watch::start();
        cx.spawn_in(window, async move |this, cx| {
            while display_changes.changed().await {
                let applied = this.update_in(cx, |this, window, cx| {
                    this.display = rf_display_options::current();
                    this.apply_chrome(window, cx);
                    this.refresh_settings(cx);
                });
                if applied.is_err() {
                    return;
                }
            }
        })
        .detach();
        // The composer is absent from the first, no-folder frame. Focus the attached root so
        // menu validation and shortcuts can reach its action handlers before the first click.
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let workspace = Workspace::of(&seed);
        let mut this = Self {
            focus_handle,
            composer,
            deny_focus: cx.focus_handle().tab_index(1).tab_stop(true),
            allow_focus: cx.focus_handle().tab_index(3).tab_stop(true),
            restart_focus: cx.focus_handle().tab_index(4).tab_stop(true),
            shown: seed.active_id(),
            state: seed,
            bridge,
            list,
            rows,
            focused_approval: None,
            focused_failure: false,
            close: Close::Open,
            workspace,
            choosing: false,
            hint: None,
            folder_refusal: None,
            recent: crate::folders::RecentFolders::default(),
            recent_run: None,
            recent_loaded: false,
            sidebar_open: true,
            chrome: Chrome::Opaque,
            translucent_choice: translucent,
            display: rf_display_options::current(),
            _display_watch: display_watch,
            fullscreen: window.is_fullscreen(),
            scrolled_up: false,
            unseen: false,
            clocks: HashMap::new(),
            worked: Vec::new(),
            ticker: None,
            epoch: Instant::now(),
            codex_clock: None,
            codex_focus: (0..8).map(|i| cx.focus_handle().tab_index(1 + i).tab_stop(true)).collect(),
            copied: None,
            copy_epoch: 0,
            hidden_notice: None,
            sessions_scroll: UniformListScrollHandle::new(),
            utc_offset: rf_display_options::utc_offset_seconds(),
            prompting: false,
            settings_window: None,
            settings_connection: None,
            settings_opening: false,
            storage_problem: store.is_none().then_some(StorageProblem::Unavailable),
            store,
            usage: Usage::default(),
            unreadable_files: 0,
            #[cfg(feature = "dev-frames")]
            frames: crate::frames::Frames::new(),
            _subscriptions: subscriptions,
        };
        this.apply_chrome(window, cx);
        this.update_menus(cx);
        // No folder, no engine: it starts when a folder is chosen (G4-B §1).
        this.after_change(window, cx);
        // Saved titles after the first frame: the window never waits for the disk (§1-2).
        cx.on_next_frame(window, |this, window, cx| this.list_saved(window, cx));
        this
    }

    // ── translucency (G3-2, option B) ───────────────────────────────────────────────────────

    /// Translucent only when the user wants it, the system allows it, and not in full screen.
    fn wanted_chrome(&self) -> Chrome {
        if self.translucent_choice && !self.display.force_opaque() && !self.fullscreen {
            Chrome::Translucent
        } else {
            Chrome::Opaque
        }
    }

    /// Bring the window background and the chrome tint in line with [`Self::wanted_chrome`].
    fn apply_chrome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self.wanted_chrome();
        if wanted != self.chrome {
            self.chrome = wanted;
            window.set_background_appearance(match wanted {
                Chrome::Translucent => WindowBackgroundAppearance::Blurred,
                Chrome::Opaque => WindowBackgroundAppearance::Opaque,
            });
            cx.notify();
        }
        self.update_menus(cx);
    }

    fn update_menus(&self, cx: &mut App) {
        crate::menus::set(
            cx,
            crate::menus::MenuState {
                sidebar_open: self.sidebar_open,
                translucent: self.translucent_choice,
                translucency_allowed: !self.display.force_opaque() && !self.fullscreen,
            },
        );
    }

    fn on_toggle_translucency(&mut self, _: &ToggleTranslucency, window: &mut Window, cx: &mut Context<Self>) {
        if self.display.force_opaque() || self.fullscreen {
            return;
        }
        self.set_translucent(!self.translucent_choice, window, cx);
    }

    /// View menu or Settings: the choice is saved; the system options still win while on.
    pub(crate) fn set_translucent(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.translucent_choice == on {
            return;
        }
        self.translucent_choice = on;
        if let Some(store) = &self.store {
            store.send(Job::SaveSettings(Settings { translucent: on }.encode()));
        }
        self.apply_chrome(window, cx);
        self.refresh_settings(cx);
    }

    // ── state and engine ────────────────────────────────────────────────────────────────────

    fn apply(&mut self, input: Input, window: &mut Window, cx: &mut Context<Self>) {
        let commands = self.state.reduce(input);
        self.run(commands, window, cx);
        self.after_change(window, cx);
    }

    fn apply_batch(&mut self, inputs: Vec<Input>, window: &mut Window, cx: &mut Context<Self>) {
        // G4-C2: the clock first, so deadlines are judged at the time the batch is handled. A
        // tick is not activity.
        let tick = self.state.reduce(Input::Tick { mono_ms: self.mono_ms() });
        self.run(tick, window, cx);
        for input in inputs {
            let commands = self.state.reduce(input);
            self.run(commands, window, cx);
        }
        self.after_change(window, cx);
    }

    fn run(&mut self, commands: Vec<Command>, window: &mut Window, cx: &mut Context<Self>) {
        for command in commands {
            if command.generation().is_none() {
                // Files, not the engine: never sent to the worker.
                self.app_command(command, window, cx);
                continue;
            }
            if let Command::ShutdownEngine { generation } = command {
                // The worker answers once the child is gone; a folder switch waits for that (§4).
                let gone = self.bridge.shutdown(command);
                self.await_store(gone, window, cx, move |this, (), window, cx| {
                    this.apply(Input::EngineShutDown { generation }, window, cx);
                });
                continue;
            }
            let spawn = match command {
                Command::SpawnEngine { generation, .. } => Some(generation),
                _ => None,
            };
            if let (Some(generation), Some(reply)) = (spawn, self.bridge.dispatch(command)) {
                self.pump(generation, reply, window, cx);
            }
        }
    }

    // ── conversation files (G4-A §1-2) ──────────────────────────────────────────────────────

    /// Ask the file thread for the saved titles and times; the reducer adds them to the list.
    fn list_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = &self.store else { return };
        let answer = store.request(Job::List);
        self.await_store(answer, window, cx, |this, listing, window, cx| {
            this.usage = listing.usage;
            this.unreadable_files = listing.unreadable;
            if let Some(cap) = listing.usage.full() {
                this.storage_problem = Some(StorageProblem::Full(cap));
            } else if listing.unreadable > 0 {
                this.storage_problem = Some(StorageProblem::Unreadable(listing.unreadable));
            }
            this.apply(Input::Restored(listing.metas), window, cx);
            this.refresh_settings(cx);
        });
        let Some(store) = &self.store else { return };
        let recent = store.request(Job::ReadRecent);
        self.await_store(recent, window, cx, |this, list, window, cx| this.recent_read(list, window, cx));
    }

    /// Queue one file job for an app command. The answer, if any, is awaited by the caller.
    fn queue_store(&self, command: &Command) -> Option<StoreAnswer> {
        let store = self.store.as_ref()?;
        Some(match *command {
            Command::SaveConversation(id) => {
                // Encoded here, so the file thread never sees the state; only at turn end and close.
                let bytes = store::encode(self.state.conversation(id)?);
                StoreAnswer::Saved(id, store.request(|reply| Job::Save(id, bytes, reply)))
            }
            Command::LoadConversation(id) => StoreAnswer::Loaded(id, store.request(|reply| Job::Load(id, reply))),
            Command::DeleteStored(id) => StoreAnswer::Deleted(store.request(|reply| Job::Delete(id, reply)), false),
            Command::DeleteAllStored => StoreAnswer::Deleted(store.request(Job::DeleteAll), true),
            _ => return None,
        })
    }

    /// Conversation files: never sent to the engine worker, never awaited on the UI thread.
    fn app_command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if let Command::FlushSaves = command {
            self.flush_saves(window, cx);
            return;
        }
        let Some(answer) = self.queue_store(&command) else {
            match command {
                // No file thread: the conversation cannot be read.
                Command::LoadConversation(id) => {
                    self.apply(Input::Loaded { id, messages: None, workspace: None }, window, cx)
                }
                // No file thread (already reported) or the conversation is gone: nothing to
                // write, nothing a switch should wait for. Answered on the next turn of the
                // loop, never inside the reduce that asked for it.
                Command::SaveConversation(id) => {
                    cx.spawn_in(window, async move |this, cx| {
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.apply(Input::ConversationSaved { id, ok: true }, window, cx)
                        });
                    })
                    .detach();
                }
                _ => {}
            }
            return;
        };
        match answer {
            StoreAnswer::Saved(id, answer) => self.await_store(answer, window, cx, move |this, result, window, cx| {
                let ok = result.is_ok();
                match result {
                    Ok(usage) => this.usage = usage,
                    Err(SaveError::Full(cap)) => this.storage_problem = Some(StorageProblem::Full(cap)),
                    Err(SaveError::Io(e)) => this.storage_problem = Some(StorageProblem::SaveFailed(e)),
                }
                // G4B-H1: only this save's answer reaches the state; a failed one stays changed
                // and stops a folder switch waiting for it.
                let was_aborted = this.state.switch_aborted();
                this.apply(Input::ConversationSaved { id, ok }, window, cx);
                this.note_switch_aborted(was_aborted);
                this.refresh_settings(cx);
                cx.notify();
            }),
            StoreAnswer::Loaded(id, answer) => self.await_store(answer, window, cx, move |this, stored, window, cx| {
                let (messages, workspace) = match stored {
                    Some(store::Stored { messages, workspace }) => (Some(messages), workspace),
                    None => (None, None),
                };
                this.apply(Input::Loaded { id, messages, workspace }, window, cx);
            }),
            StoreAnswer::Deleted(answer, all) => self.await_store(answer, window, cx, move |this, result, _, cx| {
                match result {
                    Ok(usage) => {
                        this.usage = usage;
                        if all {
                            // Delete All removed the unreadable files too: nothing is left to report.
                            this.unreadable_files = 0;
                        }
                        if this.storage_problem.as_ref().is_some_and(|p| p.cleared_by_delete(usage, all)) {
                            this.storage_problem = None;
                        }
                    }
                    Err(e) => this.storage_problem = Some(StorageProblem::DeleteFailed(e)),
                }
                this.refresh_settings(cx);
                cx.notify();
            }),
        }
    }

    /// Wait for a file answer on a background thread, then hand it to `then` on the UI thread.
    fn await_store<T: Send + 'static>(
        &self,
        answer: Receiver<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let background = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            // The thread stopped (window closing): nothing to show.
            let Ok(value) = background.spawn(async move { answer.recv() }).await else { return };
            let _ = this.update_in(cx, |this, window, cx| then(this, value, window, cx));
        })
        .detach();
    }

    fn dismiss_storage_problem(&mut self, cx: &mut Context<Self>) {
        self.storage_problem = None;
        cx.notify();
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

    /// List bookkeeping, turn clock and first focus (deny-first, Restart on failure) after any
    /// state change.
    fn after_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let switched = self.state.active_id() != self.shown;
        if switched {
            self.show_active(window, cx);
        }
        let state = &self.state;
        if let Some(edit) = self.rows.sync(state.messages().len(), |i| source(state, i)) {
            // Streaming grows the last row in place (remeasure keeps the scroll offset); full rows
            // and new messages are appended, which keeps a tail-anchored list at the end.
            if let Some(ix) = edit.remeasure {
                self.list.remeasure_items(ix..ix + 1);
            }
            self.list.splice(edit.insert_at..edit.old_len, edit.new_len - edit.insert_at);
            if self.scrolled_up {
                self.unseen = true;
            }
        }
        self.workspace = Workspace::of(&self.state);
        if self.settings_window.is_some() {
            let shown = ConnectionInfo::of(&self.state);
            if self.settings_connection.as_ref() != Some(&shown) {
                self.settings_connection = Some(shown);
                self.refresh_settings(cx);
            }
        }
        self.note_recent(window, cx);
        let hidden = (self.failed()
            && matches!(self.state.messages().last(), Some(Message::Notice(Notice::EngineFailed(_)))))
        .then(|| self.state.messages().len() - 1);
        if hidden != self.hidden_notice {
            for msg in [self.hidden_notice, hidden].into_iter().flatten() {
                let rows = self.rows.range_of(msg);
                if !rows.is_empty() {
                    self.list.remeasure_items(rows);
                }
            }
            self.hidden_notice = hidden;
        }
        #[cfg(feature = "dev-frames")]
        {
            if matches!(self.state.messages().last(), Some(Message::Agent { .. })) {
                self.frames.chunk();
            }
            if self.state.turn().is_none() {
                let agent_bytes = self.state.messages().iter().rev().find_map(|m| match m {
                    Message::Agent { text, .. } => Some(text.len()),
                    _ => None,
                });
                self.frames.turn_ended(agent_bytes.unwrap_or(0));
            }
        }

        if switched {
            self.list.scroll_to_end();
            self.list.set_follow_mode(gpui::FollowMode::Tail);
        }
        self.track_turns(cx);
        self.track_codex_clock(window, cx);

        // A GPUI modal owns focus until it answers. Background engine updates must not move
        // focus to an approval or an input behind the folder-switch confirmation.
        if window.has_active_prompt() {
            cx.notify();
            return;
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
                    self.focus_content(window, cx);
                }
                self.focused_approval = None;
            }
            _ => {}
        }
        let failed = self.failed();
        if failed && !self.focused_failure {
            // The composer is disabled while the engine is stopped: Restart engine takes focus.
            window.focus(&self.restart_focus, cx);
        }
        self.focused_failure = failed;
        // A click on a non-focusable control (Stop, Send, Copy) moves focus to the window root:
        // give it back to the rendered content, but never take it from another control.
        if pending.is_none() && !failed && window.focused(cx).is_none_or(|f| f == self.focus_handle) {
            self.focus_content(window, cx);
        }
        cx.notify();
    }

    /// Milliseconds since the app started (monotonic).
    fn mono_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// G4-C2: tick the reducer once a second while a Codex turn runs; nothing ticks otherwise.
    fn track_codex_clock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let running = self.state.codex_running();
        if !running {
            self.codex_clock = None;
            return;
        }
        if self.codex_clock.is_some() {
            return;
        }
        let background = cx.background_executor().clone();
        self.codex_clock = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                background.timer(WORKING_TICK).await;
                let more = this.update_in(cx, |this, window, cx| {
                    let tick = Input::Tick { mono_ms: this.mono_ms() };
                    this.apply(tick, window, cx);
                    this.state.codex_running()
                });
                if !matches!(more, Ok(true)) {
                    return;
                }
            }
        }));
    }

    /// Start and stop the turn clocks of every conversation, and tick the shown one's header once
    /// a second while its turn runs (nothing ticks otherwise).
    fn track_turns(&mut self, cx: &mut Context<Self>) {
        let running: Vec<u64> = self.state.conversations().iter().filter_map(|c| c.turn().map(|t| t.number)).collect();
        for number in &running {
            self.clocks.entry(*number).or_insert_with(Instant::now);
        }
        let worked = &mut self.worked;
        self.clocks.retain(|number, started| {
            let alive = running.contains(number);
            if !alive {
                worked.push((*number, started.elapsed()));
            }
            alive
        });
        let shown = self.state.turn().map(|t| t.number);
        if self.ticker.as_ref().map(|(n, _)| *n) != shown {
            self.ticker = shown.map(|number| (number, self.start_ticker(number, cx)));
        }
    }

    /// Redraw once a second while turn `number` is the shown one; the task ends with it.
    fn start_ticker(&mut self, number: u64, cx: &mut Context<Self>) -> Task<()> {
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                background.timer(WORKING_TICK).await;
                let ticking = this.update(cx, |this, cx| {
                    cx.notify();
                    this.state.turn().is_some_and(|t| t.number == number)
                });
                if !matches!(ticking, Ok(true)) {
                    return;
                }
            }
        })
    }

    // ── conversations (G4-A §1-2) ───────────────────────────────────────────────────────────

    /// The active conversation changed: show its messages from the top of a fresh list and its
    /// draft in the composer. Rows of the previous one are dropped (rebuilt when shown again).
    fn show_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = self.state.active_id();
        self.rows = Rows::default();
        self.list.reset(0);
        self.hidden_notice = None;
        self.scrolled_up = false;
        self.unseen = false;
        self.copied = None;
        self.focused_approval = None;
        let draft = self.state.draft().to_string();
        self.composer.update(cx, |c, cx| c.set_text(&draft, window, cx));
        if let Some(ix) = self.state.conversations().iter().position(|c| c.id() == self.shown) {
            self.sessions_scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        if self.composer_enabled() && self.state.pending_approval().is_none() {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
    }

    fn select(&mut self, id: ConvId, window: &mut Window, cx: &mut Context<Self>) {
        self.apply(Input::SelectConversation(id), window, cx);
    }

    fn on_new_conversation(&mut self, _: &NewConversation, window: &mut Window, cx: &mut Context<Self>) {
        if self.close != Close::Open {
            return;
        }
        self.apply(Input::NewConversation { now_ms: now_ms() }, window, cx);
        if self.composer_enabled() {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
    }

    /// ⌘[ / ⌘]: the conversation above / below in the list.
    fn step_conversation(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let list = self.state.conversations();
        let Some(ix) = list.iter().position(|c| c.id() == self.state.active_id()) else { return };
        let next = if down { ix.checked_add(1) } else { ix.checked_sub(1) };
        if let Some(id) = next.and_then(|n| list.get(n)).map(|c| c.id()) {
            self.select(id, window, cx);
        }
    }

    fn on_previous_conversation(&mut self, _: &PreviousConversation, window: &mut Window, cx: &mut Context<Self>) {
        self.step_conversation(false, window, cx);
    }

    fn on_next_conversation(&mut self, _: &NextConversation, window: &mut Window, cx: &mut Context<Self>) {
        self.step_conversation(true, window, cx);
    }

    fn on_delete_conversation(&mut self, _: &DeleteConversation, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.state.active_id();
        self.confirm_delete(id, window, cx);
    }

    /// Delete one conversation after the user confirms (a blank one needs no question).
    pub(super) fn confirm_delete(&mut self, id: ConvId, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompting || self.close != Close::Open {
            return;
        }
        let Some(conversation) = self.state.conversation(id) else { return };
        if conversation.is_blank() {
            self.apply(Input::DeleteConversation { id, now_ms: now_ms() }, window, cx);
            return;
        }
        let title: String = conversation.title().unwrap_or("New session").chars().take(60).collect();
        let running = conversation.turn().is_some();
        let detail = if running {
            "Its response stops. It is removed from this Mac and cannot be restored."
        } else {
            "It is removed from this Mac and cannot be restored."
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Delete \u{201c}{title}\u{201d}?"),
            Some(detail),
            &[PromptButton::ok("Delete"), PromptButton::cancel("Cancel")],
            cx,
        );
        self.prompting = true;
        cx.spawn_in(window, async move |this, cx| {
            let choice = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.prompting = false;
                if choice == Ok(0) {
                    this.apply(Input::DeleteConversation { id, now_ms: now_ms() }, window, cx);
                }
            });
        })
        .detach();
    }

    /// Settings › Delete All Conversations (confirmed in the Settings window).
    pub(crate) fn delete_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close == Close::Open {
            self.apply(Input::DeleteAllConversations { now_ms: now_ms() }, window, cx);
        }
    }

    // ── settings window (G4-A §1-2) ─────────────────────────────────────────────────────────

    pub(crate) fn settings_info(&self) -> SettingsInfo {
        SettingsInfo {
            translucent: self.translucent_choice,
            forced_opaque: self.display.force_opaque(),
            saving: self.store.is_some(),
            usage: self.usage,
            unreadable: self.unreadable_files,
            conversations: self.state.conversations().iter().filter(|c| !c.is_blank()).count(),
            connection: ConnectionInfo::of(&self.state),
        }
    }

    /// A Settings › Connection button (G4-C): the reducer decides whether it does anything.
    pub(crate) fn connection_input(&mut self, input: Input, window: &mut Window, cx: &mut Context<Self>) {
        if self.close == Close::Open {
            self.apply(input, window, cx);
            cx.notify();
        }
    }

    /// The Settings window closed: only the running sign-in attempt is cancelled (no sign-out).
    pub(crate) fn settings_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_window = None;
        self.settings_connection = None;
        self.connection_input(Input::CancelSignIn, window, cx);
    }

    fn refresh_settings(&self, cx: &mut App) {
        if let Some(handle) = self.settings_window {
            let _ = handle.update(cx, |_, _, cx| cx.notify());
        }
    }

    fn on_open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_opening {
            return;
        }
        if let Some(handle) = self.settings_window
            && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
        {
            return;
        }
        // G4-C: opening Settings asks the engine once for its connections (no polling).
        self.connection_input(Input::CheckConnections, window, cx);
        let app = cx.entity().downgrade();
        let main = window.window_handle();
        let bounds = Bounds::centered(None, size(px(theme::SETTINGS_W), px(theme::SETTINGS_H)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("Settings".into()), ..Default::default() }),
                is_resizable: false,
                is_minimizable: false,
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| SettingsView::new(app, main, window, cx)),
        );
        self.settings_opening = true;
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            let _ = this.update(cx, |this, _| {
                this.settings_opening = false;
                this.settings_window = opened.ok();
            });
        })
        .detach();
    }

    /// The engine stopped for an engine reason (Restart engine helps). A folder that is no longer
    /// the chosen one is not that: it shows the folder card instead (G4-B §2).
    fn failed(&self) -> bool {
        matches!(self.state.phase(), EnginePhase::Failed(f) if !matches!(f, Failure::Workspace(_)))
            && self.close == Close::Open
    }

    /// The composer takes text: not while an approval waits, the engine is stopped or no folder is
    /// open (v0.1 §3, G4-B §1).
    fn composer_enabled(&self) -> bool {
        content_focus_target(&self.state, self.failed()) == ContentFocus::Composer
    }

    /// Use the same availability decision as composer_card: a hidden input has no dispatch node.
    fn focus_content(&self, window: &mut Window, cx: &mut Context<Self>) {
        let target = match content_focus_target(&self.state, self.failed()) {
            ContentFocus::Composer => self.composer.focus_handle(cx),
            ContentFocus::Window => self.focus_handle.clone(),
        };
        window.focus(&target, cx);
    }

    fn restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply(Input::RestartEngine, window, cx);
        self.focus_content(window, cx);
    }

    fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.list.scroll_to_end();
        self.list.set_follow_mode(gpui::FollowMode::Tail);
        self.scrolled_up = false;
        self.unseen = false;
        cx.notify();
    }

    fn copy_code(&mut self, msg: usize, open_start: usize, open_end: usize, cx: &mut Context<Self>) {
        let Some(Message::Agent { text, .. }) = self.state.messages().get(msg) else { return };
        let code = crate::rows::code_block(text, open_end, is_open(&self.state, msg));
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.to_string()));
        self.copied = Some((msg, open_start));
        self.copy_epoch += 1;
        let epoch = self.copy_epoch;
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            background.timer(COPIED_FOR).await;
            let _ = this.update(cx, |this, cx| {
                if this.copy_epoch == epoch {
                    this.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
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
        self.state.turn().is_some_and(|turn| !turn.cancelling)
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
        let commands = self.state.reduce(Input::Submit { now_ms: now_ms() });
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
        // Queues the last saves (only conversations that changed) before the file thread stops.
        self.apply(Input::WindowClosing, window, cx);
        let done = self.bridge.finish();
        // No more file jobs; the queued saves finish while the engine stops.
        let store = self.store.as_mut().map(StoreWorker::close);
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let _ = background
                .spawn(async move {
                    let _ = done.recv();
                    if let Some(store) = store {
                        store.wait(QUIT_WAIT);
                    }
                })
                .await;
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
                if command.generation().is_none() {
                    // Queued only: the file thread finishes it below.
                    drop(self.queue_store(&command));
                } else {
                    self.bridge.dispatch(command);
                }
            }
        }
        // A second finish still waits for the worker: its reply sender is dropped only when the
        // worker exits.
        let started = Instant::now();
        let _ = self.bridge.finish().recv_timeout(QUIT_WAIT);
        // Also after `begin_close`: its saves may still be running when the app terminates.
        if let Some(store) = self.store.as_mut() {
            store.finish(QUIT_WAIT.saturating_sub(started.elapsed()).max(Duration::from_millis(500)));
        }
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
        // G4-C2: Escape on a Codex question declines it (never an allow).
        let codex = self.state.codex_pending().map(|p| p.request.request_id.clone());
        let pending = self.state.pending_approval().is_some() || codex.is_some();
        match keys::escape(self.key_ime(window, cx), pending, self.turn_stoppable()) {
            EscapeAction::Deny if codex.is_some() => {
                if let Some(request_id) = codex {
                    self.apply(Input::DismissCodex { request_id }, window, cx);
                }
            }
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

    fn on_toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        self.update_menus(cx);
        cx.notify();
    }

    fn on_focus_composer(&mut self, _: &FocusComposer, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer_enabled() {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
    }

    fn on_stop_turn(&mut self, _: &StopTurn, window: &mut Window, cx: &mut Context<Self>) {
        if self.turn_stoppable() {
            self.stop(window, cx);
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

    /// Status bar text. While no provider is connected, every engine state says so, so a
    /// simulated reply is never mistaken for a real AI answer (ATLAS 2026-12-11).
    fn status(&self) -> Status {
        let connection = self.state.connection();
        let provider = self.state.connection_block().is_none();
        let plain = |text: String, tone| Status { label: format!("Engine: {text}"), text, tone };
        let busy = |text: &str| {
            let text = if provider { text.to_string() } else { format!("{text} · no provider") };
            plain(text, Tone::Busy)
        };
        if self.state.switching() {
            return plain("Opening folder…".into(), Tone::Busy);
        }
        match self.state.phase() {
            EnginePhase::Idle if self.state.folder().is_none() => plain("No folder open".into(), Tone::Quiet),
            EnginePhase::Idle | EnginePhase::Starting { .. } => plain("Connecting…".into(), Tone::Busy),
            EnginePhase::Binding { .. } => plain("Opening folder…".into(), Tone::Busy),
            EnginePhase::Switching => plain("Opening folder…".into(), Tone::Busy),
            EnginePhase::Failed(Failure::Workspace(_)) => plain("Folder changed".into(), Tone::Danger),
            EnginePhase::Ready => match (self.state.turn(), connection) {
                (Some(turn), _) if turn.cancelling => busy("Stopping…"),
                (Some(turn), _) if turn.pending.is_some() => busy("Waiting for your approval"),
                (Some(_), _) if self.state.codex_pending().is_some() => busy("Waiting for your answer"),
                (Some(_), _) if self.state.codex_stalled() => plain("No activity from Codex".into(), Tone::Danger),
                (Some(_), _) => busy("Responding…"),
                (None, _) if self.state.send_block() == Some(rf_code_state::SendBlock::Checking) => {
                    plain("Checking folder…".into(), Tone::Busy)
                }
                (None, connection) => self.idle_status(connection, plain),
            },
            EnginePhase::Failed(_) => plain("Engine stopped".into(), Tone::Danger),
            EnginePhase::Closing | EnginePhase::Closed => plain("Closing…".into(), Tone::Quiet),
        }
    }

    /// The ready engine with no turn running in the shown conversation.
    fn idle_status(
        &self,
        connection: Option<&rf_code_state::ConnectionStatus>,
        plain: impl Fn(String, Tone) -> Status,
    ) -> Status {
        if self.state.session_id().is_none() && self.state.active().is_loaded() && !self.state.active().is_unreadable()
        {
            return plain("Opening conversation…".into(), Tone::Busy);
        }
        // G4-C: Send's own rule decides what the bar says; a sign-in is not a connection.
        match (self.state.connection_block(), connection) {
            (Some(ConnectionBlock::NoProvider), _) | (_, None) => {
                plain("Engine ready · no provider".into(), Tone::Quiet)
            }
            (Some(ConnectionBlock::Unavailable), Some(c)) if c.state == ConnectionState::Error => plain(
                format!("Provider not connected ({})", connection_view::code_text(c.code.as_deref())),
                Tone::Danger,
            ),
            (Some(block), _) => {
                let tone = if block == ConnectionBlock::Unavailable { Tone::Danger } else { Tone::Busy };
                plain(block.text().into(), tone)
            }
            (None, Some(c)) => {
                let test = self.state.active_capability().is_some_and(|k| k.policy == ExecutionPolicy::Fixture);
                let name = if test { "Test connection" } else { "Connected" };
                match c.model.as_deref() {
                    Some(model) => Status {
                        text: format!("{name} · {model}"),
                        label: format!("Engine: {name}, {model}"),
                        tone: Tone::Good,
                    },
                    None => plain(name.into(), Tone::Good),
                }
            }
        }
    }

    /// The model the engine reported for a connected provider; no chip without it (v0.3 §2-d).
    fn model(&self) -> Option<&str> {
        self.state.connection().filter(|c| c.state == ConnectionState::Ready).and_then(|c| c.model.as_deref())
    }

    /// The shown conversation's title: the start of its first question (the view adds the
    /// ellipsis by grapheme).
    fn session_title(&self) -> Option<String> {
        self.state.active().title().map(str::to_owned)
    }

    fn header_meta(&self, turn: u64) -> Option<String> {
        if let (Some(t), Some(started)) = (self.state.turn(), self.clocks.get(&turn))
            && t.number == turn
        {
            if t.cancelling {
                return Some("Stopping…".into());
            }
            let s = started.elapsed().as_secs();
            return Some(format!("Working {}:{:02}", s / 60, s % 60));
        }
        self.worked.iter().rev().find(|(n, _)| *n == turn).map(|(_, d)| format!("Worked {}", duration_text(*d)))
    }
}

/// A queued file job's answer.
enum StoreAnswer {
    Saved(rf_code_state::ConvId, Receiver<Result<Usage, SaveError>>),
    Loaded(rf_code_state::ConvId, Receiver<Option<store::Stored>>),
    /// One delete, or Delete All (`true`).
    Deleted(Receiver<Result<Usage, String>>, bool),
}

/// Rows source for message `ix`: agent text is Markdown, everything else is shown as typed.
fn source(state: &AppState, ix: usize) -> Source<'_> {
    let message = &state.messages()[ix];
    Source { text: message_text(message), markdown: matches!(message, Message::Agent { .. }), open: is_open(state, ix) }
}

/// Message `ix` is the agent text of the streaming turn: it may still grow.
fn is_open(state: &AppState, ix: usize) -> bool {
    let messages = state.messages();
    ix + 1 == messages.len()
        && matches!((&messages[ix], state.turn()), (Message::Agent { turn, .. }, Some(t)) if t.number == *turn)
}

/// Wall-clock milliseconds since the Unix epoch (conversation times; 0 if the clock is before 1970).
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// "45s", "1m 56s", "2h 5m".
fn duration_text(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {}m", s / 3600, (s % 3600) / 60),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContentFocus {
    Window,
    Composer,
}

/// Both rendering and focus routing must agree on whether the text input is attached.
fn content_focus_target(state: &AppState, engine_failed: bool) -> ContentFocus {
    if state.folder().is_some() && state.pending_approval().is_none() && !engine_failed {
        ContentFocus::Composer
    } else {
        ContentFocus::Window
    }
}

/// Session row time (PIXEL v0.3 §2-c): elapsed when it was today ("now", "4m", "2h"), the date
/// before that ("Dec 6", with the year when it is not this year). Short form and the spoken form.
fn session_time(then_ms: u64, now_ms: u64, utc_offset: i64) -> (String, String) {
    const MONTHS: [(&str, &str); 12] = [
        ("Jan", "January"),
        ("Feb", "February"),
        ("Mar", "March"),
        ("Apr", "April"),
        ("May", "May"),
        ("Jun", "June"),
        ("Jul", "July"),
        ("Aug", "August"),
        ("Sep", "September"),
        ("Oct", "October"),
        ("Nov", "November"),
        ("Dec", "December"),
    ];
    let local_day = |ms: u64| (i64::try_from(ms / 1000).unwrap_or(i64::MAX) + utc_offset).div_euclid(86_400);
    let (then_day, today) = (local_day(then_ms), local_day(now_ms));
    if then_day >= today {
        let s = now_ms.saturating_sub(then_ms) / 1000;
        return match s {
            0..60 => ("now".into(), "just now".into()),
            60..120 => ("1m".into(), "1 minute ago".into()),
            120..3600 => (format!("{}m", s / 60), format!("{} minutes ago", s / 60)),
            3600..7200 => ("1h".into(), "1 hour ago".into()),
            _ => (format!("{}h", s / 3600), format!("{} hours ago", s / 3600)),
        };
    }
    let (year, month, day) = civil_date(then_day);
    let (short, long) = MONTHS[(month - 1) as usize];
    if year == civil_date(today).0 {
        (format!("{short} {day}"), format!("{long} {day}"))
    } else {
        (format!("{short} {day}, {year}"), format!("{long} {day}, {year}"))
    }
}

/// Year, month (1-12) and day of a day count since 1970-01-01 (proleptic Gregorian; H. Hinnant's
/// `civil_from_days`).
fn civil_date(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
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
                HandshakeStep::OpenWorkspace => "opening the folder",
            };
            format!("{step} failed ({})", reply_error_text(error))
        }
        Failure::UnexpectedReply => "unexpected reply".into(),
        Failure::Workspace(_) => "the folder is no longer the one you chose".into(),
        Failure::DuplicateRequestId => "repeated approval request".into(),
        Failure::Incompatible => "it uses a connection protocol this version of RF Code does not support".into(),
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
        ReplyError::Workspace(e) => format!("folder error {}", e.code()),
        ReplyError::Connection { code, data: Some(data) } => format!("connection error {code} ({data})"),
        ReplyError::Connection { code, data: None } => format!("connection error {code}"),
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
        Notice::RequestFailed => "The request failed.".into(),
        Notice::ContextNotCarried => "Earlier messages in this conversation are not sent to the AI again.".into(),
        Notice::SessionLimit => {
            "Too many conversations are responding at once. This one opens when one of them finishes.".into()
        }
        Notice::SessionFailed(e) => format!("This conversation could not start: {}.", reply_error_text(e)),
        Notice::Unreadable => "This conversation's file could not be read. It was left as it is.".into(),
        Notice::Codex(note) => codex_view::note_text(note),
        Notice::CodexRefused { kind, why } => codex_view::refused_text(kind, why),
        Notice::CodexSubtaskWaiting => codex_view::SUBTASK_WAITING.into(),
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "dev-frames")]
        self.frames.frame();
        let sidebar = self.sidebar_open.then(|| self.render_sidebar(cx));
        let main = self.render_main(window, cx);
        theme::BODY
            .on(div().id("root"))
            .role(Role::Application)
            .aria_label(APP_NAME)
            .key_context("RfCode")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_submit))
            .on_action(cx.listener(Self::on_newline))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(Self::on_focus_next))
            .on_action(cx.listener(Self::on_focus_prev))
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_toggle_translucency))
            .on_action(cx.listener(Self::on_focus_composer))
            .on_action(cx.listener(Self::on_stop_turn))
            .on_action(cx.listener(Self::on_new_conversation))
            .on_action(cx.listener(Self::on_previous_conversation))
            .on_action(cx.listener(Self::on_next_conversation))
            .on_action(cx.listener(Self::on_delete_conversation))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_open_folder))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| this.begin_close(window, cx)))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.begin_close(window, cx)))
            .size_full()
            .flex()
            .font_family(theme::UI_FONT)
            .bg(self.chrome.bar())
            .text_color(theme::text_primary())
            .children(sidebar)
            .child(main)
    }
}

impl Focusable for AppView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g4ab_no_folder_focus_stays_on_the_attached_window_before_and_after_updates() {
        let mut state = AppState::new();
        assert_eq!(content_focus_target(&state, false), ContentFocus::Window);
        for input in [Input::SetDraft("restored draft".into()), Input::Restored(vec![]), Input::RefreshFolder] {
            state.reduce(input);
            assert_eq!(content_focus_target(&state, false), ContentFocus::Window);
        }
    }

    #[test]
    fn g4ab_rendered_composer_can_take_focus_but_a_failed_input_cannot() {
        let mut state = AppState::new();
        state.reduce(Input::OpenFolder {
            folder: rf_code_state::Folder {
                path: "/synthetic/project".into(),
                identity: rf_code_state::FolderIdentity {
                    dev: "1".into(),
                    ino: "42".into(),
                    birth_sec: "0".into(),
                    birth_nsec: 0,
                },
            },
            now_ms: 0,
        });
        state.reduce(Input::SavesFlushed { ok: true });
        assert_eq!(content_focus_target(&state, false), ContentFocus::Composer);
        assert_eq!(content_focus_target(&state, true), ContentFocus::Window);
    }

    #[test]
    fn g4a1_delete_all_clears_the_unreadable_card() {
        let empty = Usage::default();
        assert!(StorageProblem::Unreadable(3).cleared_by_delete(empty, true));
        assert!(!StorageProblem::Unreadable(3).cleared_by_delete(empty, false), "one delete keeps it");
        assert!(StorageProblem::Full(Cap::Count).cleared_by_delete(empty, false));
        assert!(!StorageProblem::SaveFailed("x".into()).cleared_by_delete(empty, true));
    }

    const DAY: u64 = 86_400_000;
    /// 2026-12-11 12:00 UTC.
    const NOON: u64 = 1_796_990_400_000;

    #[test]
    fn g4a_civil_dates() {
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(-1), (1969, 12, 31));
        assert_eq!(civil_date(11_016), (2000, 2, 29));
        assert_eq!(civil_date((NOON / DAY) as i64), (2026, 12, 11));
    }

    #[test]
    fn g4a_session_time_today_is_elapsed_earlier_is_a_date() {
        assert_eq!(session_time(NOON, NOON + 5_000, 0).0, "now");
        assert_eq!(session_time(NOON, NOON + 4 * 60_000, 0), ("4m".into(), "4 minutes ago".into()));
        assert_eq!(session_time(NOON - 2 * 3_600_000, NOON, 0).0, "2h");
        assert_eq!(session_time(NOON - 5 * DAY, NOON, 0), ("Dec 6".into(), "December 6".into()));
        assert_eq!(session_time(NOON - 365 * DAY, NOON, 0).0, "Dec 11, 2025");
        // The local day decides, not the UTC day.
        let late = NOON - 13 * 3_600_000; // 23:00 UTC the day before
        assert_eq!(session_time(late, NOON, 0).0, "Dec 10");
        assert_eq!(session_time(late, NOON, 9 * 3600).0, "13h", "08:00 and 21:00 the same day in UTC+9");
        // A clock that went back: never a negative time.
        assert_eq!(session_time(NOON + 60_000, NOON, 0).0, "now");
    }

    #[test]
    fn g4ab_spoken_session_times_use_singular_until_the_second_whole_unit() {
        for (elapsed_ms, short, spoken) in [
            (59_999, "now", "just now"),
            (60_000, "1m", "1 minute ago"),
            (119_999, "1m", "1 minute ago"),
            (120_000, "2m", "2 minutes ago"),
            (3_599_999, "59m", "59 minutes ago"),
            (3_600_000, "1h", "1 hour ago"),
            (7_199_999, "1h", "1 hour ago"),
            (7_200_000, "2h", "2 hours ago"),
        ] {
            assert_eq!(session_time(NOON, NOON + elapsed_ms, 0), (short.into(), spoken.into()), "{elapsed_ms}");
        }
    }
}
