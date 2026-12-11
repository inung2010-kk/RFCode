//! RF Code desktop app (ATLAS G3 screen). English UI, macOS only, dark theme.
//!
//! One window, two columns: an inset sidebar with the current session, and the conversation with
//! its approval card, composer and status bar. Engine work runs on the worker in [`bridge`]; the
//! reducer in `rf-code-state` decides everything. Colors and sizes come from [`theme`] only.

mod a11y;
mod app_view;
mod batch;
mod bridge;
#[cfg(test)]
mod c1_e2e;
mod codex_view;
mod composer;
mod composer_view;
mod connection_view;
mod folders;
#[cfg(feature = "dev-frames")]
mod frames;
mod icons;
mod keys;
mod markdown;
mod menus;
mod rows;
mod settings_view;
mod store;
mod theme;
mod workspace;

use std::time::Instant;

use gpui::{
    App, Bounds, KeyBinding, QuitMode, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use gpui_platform::application;
use rf_code_state::AppState;
#[cfg(feature = "dev-seed")]
use rf_code_state::{EnginePhase, Input};
use rf_engine_client::{EngineClient, EngineConfig};

use app_view::{
    APP_NAME, AppView, CloseWindow, Escape, FocusComposer, FocusNext, FocusPrev, NewConversation, NewLine,
    NextConversation, OpenFolder, OpenSettings, PreviousConversation, Quit, StopTurn, Submit, ToggleSidebar,
};
use bridge::Bridge;

struct Options {
    log_startup_timing: bool,
    /// `--opaque`: start with View › Translucent Window off (for the ON/OFF measurements).
    translucent: bool,
    #[cfg_attr(not(feature = "dev-seed"), allow(dead_code))]
    seed_messages: usize,
    /// `--data-dir PATH`: keep conversations and settings under PATH instead of
    /// `~/Library/Application Support/RF Code` (measurements and tests; an absolute path only).
    data_dir: Option<std::path::PathBuf>,
}

fn options() -> Options {
    let mut options = Options { log_startup_timing: false, translucent: true, seed_messages: 0, data_dir: None };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--log-startup-timing" => options.log_startup_timing = true,
            "--opaque" => options.translucent = false,
            "--seed-messages" => options.seed_messages = args.next().and_then(|n| n.parse().ok()).unwrap_or(0),
            "--data-dir" => {
                options.data_dir = args.next().map(std::path::PathBuf::from).filter(|p| p.is_absolute());
            }
            _ => {}
        }
    }
    options
}

/// Numbers only: process start to first frame, and the wall clock, for the measurement table.
#[allow(clippy::print_stderr)]
fn log_first_frame(started: Instant) {
    let since_epoch =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    eprintln!("rf-code-app first_frame_ms={} epoch_ms={since_epoch}", started.elapsed().as_millis());
}

/// Synthetic transcript for the 1,000-message memory/scroll measurement (feature `dev-seed`, not
/// in the default build). Driven through the pure reducer with made-up generation-1 events in a
/// made-up folder; no engine runs for it and none starts (the folder does not exist). Ends in
/// `Failed`; ⌘O opens a real folder (and a real engine) as usual.
#[cfg(feature = "dev-seed")]
fn seeded_state(messages: usize) -> AppState {
    use rf_code_state::{EngineEvent, EngineStop, Folder, FolderIdentity, ReplyBody, StopReason, WorkspaceInfo};
    let mut state = AppState::new();
    if messages == 0 {
        return state;
    }
    let folder = Folder {
        path: "/RF Code seed".into(),
        identity: FolderIdentity { dev: "0".into(), ino: "1".into(), birth_sec: "0".into(), birth_nsec: 0 },
    };
    state.reduce(Input::OpenFolder { folder: folder.clone(), now_ms: 0 });
    state.reduce(Input::SavesFlushed { ok: true });
    let generation = state.generation();
    let engine = |event| Input::Engine { generation, event };
    if let EnginePhase::Starting { op } = state.phase().clone() {
        state.reduce(engine(EngineEvent::Reply { op, result: Ok(ReplyBody::Initialized) }));
    }
    if let EnginePhase::Binding { op } = state.phase().clone() {
        let opened = ReplyBody::WorkspaceOpened(WorkspaceInfo { folder, branch: Some("seed".into()) });
        state.reduce(engine(EngineEvent::Reply { op, result: Ok(opened) }));
    }
    if let rf_code_state::Session::Opening { op } = state.active().session().clone() {
        let created = ReplyBody::SessionCreated { session_id: "seed".into() };
        state.reduce(engine(EngineEvent::Reply { op, result: Ok(created) }));
    }
    for n in 0..messages.div_ceil(2) {
        state.reduce(Input::SetDraft(format!("Seeded question {n}: how does the scroll behave?")));
        state.reduce(Input::Submit { now_ms: 0 });
        if let Some(turn) = state.turn().cloned() {
            let text = format!("Seeded answer {n}. ").repeat(1 + n % 6);
            state.reduce(engine(EngineEvent::AgentChunk { session_id: "seed".into(), text }));
            let done = ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn };
            state.reduce(engine(EngineEvent::Reply { op: turn.op, result: Ok(done) }));
        }
    }
    state.reduce(engine(EngineEvent::Stopped(EngineStop::Exited { code: Some(0) })));
    state
}

#[cfg(not(feature = "dev-seed"))]
fn seeded_state(_: usize) -> AppState {
    AppState::at(app_view::now_ms())
}

fn bind_keys(cx: &mut App) {
    use composer_view::*;
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrev, None),
        KeyBinding::new("escape", Escape, None),
        KeyBinding::new("cmd-0", ToggleSidebar, None),
        KeyBinding::new("cmd-l", FocusComposer, None),
        KeyBinding::new("cmd-.", StopTurn, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-n", NewConversation, None),
        KeyBinding::new("cmd-o", OpenFolder, None),
        KeyBinding::new("cmd-[", PreviousConversation, None),
        KeyBinding::new("cmd-]", NextConversation, None),
        KeyBinding::new("enter", Submit, Some("Composer")),
        KeyBinding::new("shift-enter", NewLine, Some("Composer")),
        KeyBinding::new("backspace", Backspace, Some("Composer")),
        KeyBinding::new("delete", Delete, Some("Composer")),
        KeyBinding::new("left", Left, Some("Composer")),
        KeyBinding::new("right", Right, Some("Composer")),
        KeyBinding::new("shift-left", SelectLeft, Some("Composer")),
        KeyBinding::new("shift-right", SelectRight, Some("Composer")),
        KeyBinding::new("cmd-a", SelectAll, Some("Composer")),
        KeyBinding::new("cmd-v", Paste, Some("Composer")),
        KeyBinding::new("cmd-c", Copy, Some("Composer")),
        KeyBinding::new("cmd-x", Cut, Some("Composer")),
        KeyBinding::new("home", Home, Some("Composer")),
        KeyBinding::new("end", End, Some("Composer")),
    ]);
}

fn main() {
    let started = Instant::now();
    let options = options();

    application().with_assets(icons::Assets).with_quit_mode(QuitMode::LastWindowClosed).run(move |cx: &mut App| {
        bind_keys(cx);
        // Quit with no window to route it (the view handles it otherwise): GPUI then runs the
        // view's `on_app_quit` safety net.
        cx.on_action(|_: &Quit, cx| cx.quit());

        // The engine starts only for a chosen folder, with that folder as its working directory
        // (G4-B §1). No folder, no engine: the temp folder is never a working folder.
        let factory: bridge::EngineFactory = Box::new(|generation, cwd| {
            let config = EngineConfig::bundled(generation, cwd.to_path_buf()).map_err(|e| e.to_string())?;
            EngineClient::spawn(config).map_err(|e| e.to_string())
        });
        let bridge = match Bridge::start(factory) {
            Ok(bridge) => bridge,
            Err(_) => {
                cx.quit();
                return;
            }
        };
        let seed = seeded_state(options.seed_messages);
        let log_timing = options.log_startup_timing;
        // Conversation files: their own thread, started now, asked for the list after the first
        // frame. No folder (no home) or no thread: the app runs and says nothing is saved.
        let root = options.data_dir.clone().or_else(store::Store::data_root);
        // Settings › Translucent window, saved; `--opaque` turns it off for this launch only.
        let settings = root.as_deref().map(store::Settings::read).unwrap_or_default();
        let translucent = options.translucent && settings.translucent;
        let store = root.and_then(|root| store::StoreWorker::start(store::Store::in_root(&root)).ok());

        let bounds = Bounds::centered(None, size(px(theme::WINDOW_W), px(theme::WINDOW_H)), cx);
        let (lights_x, lights_y) = theme::TRAFFIC_LIGHTS;
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(theme::WINDOW_MIN_W), px(theme::WINDOW_MIN_H))),
                titlebar: Some(TitlebarOptions {
                    title: Some(APP_NAME.into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(lights_x), px(lights_y))),
                }),
                ..Default::default()
            },
            move |window, cx| {
                if log_timing {
                    window.on_next_frame(move |_, _| log_first_frame(started));
                }
                let launch = app_view::Launch { bridge, seed, translucent, store };
                cx.new(|cx| AppView::new(launch, window, cx))
            },
        );
        cx.spawn(async move |cx| {
            if window.await.is_err() {
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.activate(true);
    });
}
