//! RF Code desktop app, first GPUI screen slice (ATLAS G2-A). English UI, macOS only.
//!
//! One window: connection status, virtualized transcript, approval card (Deny / Allow once),
//! multi-line IME composer, Send / Stop. Engine work runs on the worker in [`bridge`]; the reducer
//! in `rf-code-state` decides everything.

mod a11y;
mod app_view;
mod batch;
mod bridge;
mod composer;
mod composer_view;
#[cfg(feature = "dev-frames")]
mod frames;
mod keys;
mod rows;

use std::time::Instant;

use gpui::{
    App, Bounds, KeyBinding, Menu, MenuItem, OsAction, QuitMode, SystemMenuType, TitlebarOptions, WindowBounds,
    WindowOptions, prelude::*, px, size,
};
use gpui_platform::application;
use rf_code_state::{AppState, EnginePhase, Input};
use rf_engine_client::{EngineClient, EngineConfig};

use app_view::{APP_NAME, AppView, CloseWindow, Escape, FocusNext, FocusPrev, NewLine, Quit, Submit};
use bridge::Bridge;

struct Options {
    log_startup_timing: bool,
    #[cfg_attr(not(feature = "dev-seed"), allow(dead_code))]
    seed_messages: usize,
}

fn options() -> Options {
    let mut options = Options { log_startup_timing: false, seed_messages: 0 };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--log-startup-timing" => options.log_startup_timing = true,
            "--seed-messages" => options.seed_messages = args.next().and_then(|n| n.parse().ok()).unwrap_or(0),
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
/// in the default build). Driven through the pure reducer with made-up generation-1 events; no
/// engine runs for it. Ends in `Failed`, so the window restarts a real engine as generation 2.
#[cfg(feature = "dev-seed")]
fn seeded_state(messages: usize) -> AppState {
    use rf_code_state::{EngineEvent, EngineStop, ReplyBody, StopReason};
    let mut state = AppState::new();
    if messages == 0 {
        return state;
    }
    state.reduce(Input::StartEngine);
    let generation = state.generation();
    let engine = |event| Input::Engine { generation, event };
    if let EnginePhase::Starting { op } = state.phase().clone() {
        state.reduce(engine(EngineEvent::Reply { op, result: Ok(ReplyBody::Initialized) }));
    }
    if let EnginePhase::OpeningSession { op } = state.phase().clone() {
        let created = ReplyBody::SessionCreated { session_id: "seed".into() };
        state.reduce(engine(EngineEvent::Reply { op, result: Ok(created) }));
    }
    for n in 0..messages.div_ceil(2) {
        state.reduce(Input::SetDraft(format!("Seeded question {n}: how does the scroll behave?")));
        state.reduce(Input::Submit);
        if let EnginePhase::Streaming(turn) = state.phase().clone() {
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
    AppState::new()
}

fn set_menus(cx: &mut App) {
    use composer_view::{Copy, Cut, Paste, SelectAll};
    cx.set_menus([
        Menu::new(APP_NAME).items([
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Quit RF Code", Quit),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::separator(),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("Window").items([MenuItem::action("Close Window", CloseWindow)]),
    ]);
}

fn bind_keys(cx: &mut App) {
    use composer_view::*;
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrev, None),
        KeyBinding::new("escape", Escape, None),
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

    application().with_quit_mode(QuitMode::LastWindowClosed).run(move |cx: &mut App| {
        bind_keys(cx);
        set_menus(cx);
        // Quit with no window to route it (the view handles it otherwise): GPUI then runs the
        // view's `on_app_quit` safety net.
        cx.on_action(|_: &Quit, cx| cx.quit());

        // The working directory for the engine. G2-A has no project picker yet; the temp dir keeps
        // the fake engine away from user files. The real choice comes with the workspace UI.
        let factory: bridge::EngineFactory = Box::new(|generation| {
            let config = EngineConfig::bundled(generation, std::env::temp_dir()).map_err(|e| e.to_string())?;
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

        let bounds = Bounds::centered(None, size(px(720.), px(640.)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some(APP_NAME.into()), ..Default::default() }),
                ..Default::default()
            },
            move |window, cx| {
                if log_timing {
                    window.on_next_frame(move |_, _| log_first_frame(started));
                }
                let start = if matches!(seed.phase(), EnginePhase::Failed(_)) {
                    Input::RestartEngine
                } else {
                    Input::StartEngine
                };
                cx.new(|cx| AppView::new(bridge, seed, start, window, cx))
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
