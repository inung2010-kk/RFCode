//! Fixed raw-only IPC and native host. No generic method/argv/response relay.
#![forbid(unsafe_code)]
mod host;
mod recovery;
mod transport;
use host::Host;
use rf_ui_core::{
    control::ControlReply,
    dto::*,
    projection::{ChannelEnvelope, Page},
    runtime::Runtime,
};
use serde::Deserialize;
use std::sync::Arc;
use tauri::ipc::{JavaScriptChannelId, Request};
use tauri::{Manager, State, Webview};
pub const UI_COMMANDS: &[&str] = COMMANDS;
const RECOVERY_MENU_TITLE: &str = "View";
const RECOVERY_ITEM_TITLE: &str = "Recover Display";
struct App {
    runtime: Arc<Runtime>,
    host: Arc<Host>,
}
fn identity(webview: &Webview, state: &App) -> Result<u64, RejectCode> {
    state.host.verify(webview)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input<T> {
    request: T,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachInput {
    request: AttachRequest,
    channel: String,
}
fn input<T: serde::de::DeserializeOwned>(command: &str, raw: &Request<'_>) -> Result<T, RejectCode> {
    transport::request(command, raw)
}
#[tauri::command]
fn rf_ui_attach(webview: Webview, state: State<'_, App>, raw: Request<'_>) -> Result<ControlReply, RejectCode> {
    let id = identity(&webview, &state)?;
    let envelope: AttachInput = input("rf_ui_attach", &raw)?;
    transport::channel_id(&envelope.channel)?;
    let channel: tauri::ipc::Channel<ChannelEnvelope> =
        envelope.channel.parse::<JavaScriptChannelId>().map_err(|_| RejectCode::InvalidRequest)?.channel_on(webview);
    // Serialize channel replacement with publication so old generations cannot leak into a new callback.
    let mut slot = state.host.channel.lock().map_err(|_| RejectCode::Unavailable)?;
    let reply = state.runtime.control_attach(id, envelope.request);
    if let Some(snapshot) = &reply.envelope {
        *slot = Some((snapshot.attach_generation, channel));
    }
    drop(slot);
    if reply.channel_state == ChannelState::ReplaceRequired {
        state.host.recover(false);
    }
    Ok(reply)
}
#[tauri::command]
fn rf_ui_resync(webview: Webview, state: State<'_, App>, raw: Request<'_>) -> Result<ControlReply, RejectCode> {
    let id = identity(&webview, &state)?;
    let r: Input<ResyncRequest> = input("rf_ui_resync", &raw)?;
    {
        let reply = state.runtime.control_resync(id, r.request);
        if reply.channel_state == ChannelState::ReplaceRequired {
            state.host.recover(false);
        }
        Ok(reply)
    }
}
#[tauri::command]
fn rf_channel_ack(webview: Webview, state: State<'_, App>, raw: Request<'_>) -> AckReceipt {
    let result = (|| {
        let id = identity(&webview, &state)?;
        let r: Input<ChannelAckRequest> = input("rf_channel_ack", &raw)?;
        Ok(state.runtime.channel_ack(id, r.request))
    })();
    result.unwrap_or_else(|code| AckReceipt { acknowledged: false, code: Some(code) })
}
#[tauri::command]
fn rf_operation_ack(webview: Webview, state: State<'_, App>, raw: Request<'_>) -> Result<AckReceipt, RejectCode> {
    let id = identity(&webview, &state)?;
    let r: Input<AckRequest> = input("rf_operation_ack", &raw)?;
    Ok(state.runtime.ack(id, r.request))
}
#[tauri::command]
fn rf_conversation_page(webview: Webview, state: State<'_, App>, raw: Request<'_>) -> Result<Page, RejectCode> {
    let id = identity(&webview, &state)?;
    let r: Input<PageRequest> = input("rf_conversation_page", &raw)?;
    state.runtime.page(id, r.request)
}
macro_rules! mutation {
    ($name:ident,$ty:ty,$variant:ident) => {
        #[tauri::command]
        fn $name(webview: Webview, state: State<'_, App>, raw: Request<'_>) -> Result<OperationReceipt, RejectCode> {
            let id = identity(&webview, &state)?;
            let r: Input<$ty> = input(stringify!($name), &raw)?;
            Ok(state.runtime.dispatch(id, UiCommand::$variant(r.request)))
        }
    };
}
mutation!(rf_conversation_create, ActionRequest, ConversationCreate);
mutation!(rf_conversation_select, ActionRequest, ConversationSelect);
mutation!(rf_conversation_rename, RenameRequest, ConversationRename);
mutation!(rf_conversation_delete, ActionRequest, ConversationDelete);
mutation!(rf_project_choose, ActionRequest, ProjectChoose);
mutation!(rf_connection_check, ActionRequest, ConnectionCheck);
mutation!(rf_connection_disconnect, ActionRequest, ConnectionDisconnect);
mutation!(rf_prompt_submit, PromptRequest, PromptSubmit);
mutation!(rf_turn_stop, ActionRequest, TurnStop);
mutation!(rf_consent_review, ActionRequest, ConsentReview);
mutation!(rf_approval_review, ActionRequest, ApprovalReview);
mutation!(rf_request_dismiss, ActionRequest, RequestDismiss);
mutation!(rf_link_open, ActionRequest, LinkOpen);
mutation!(rf_preferences_update, PreferencesRequest, PreferencesUpdate);
fn handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    // Commands use concrete Wry Webview; test IPC uses the transport-only mock handler below.
    tauri::generate_handler![
        rf_ui_attach,
        rf_ui_resync,
        rf_channel_ack,
        rf_operation_ack,
        rf_conversation_page,
        rf_conversation_create,
        rf_conversation_select,
        rf_conversation_rename,
        rf_conversation_delete,
        rf_project_choose,
        rf_connection_check,
        rf_connection_disconnect,
        rf_prompt_submit,
        rf_turn_stop,
        rf_consent_review,
        rf_approval_review,
        rf_request_dismiss,
        rf_link_open,
        rf_preferences_update
    ]
}
/// Title of the standard Edit menu (BUG-G51-2).
pub const EDIT_MENU_TITLE: &str = "Edit";

/// The native menu bar: RF Code, Edit, View. BUG-G51-2: without an Edit menu that carries the
/// standard AppKit actions (undo:, redo:, cut:, copy:, paste:, selectAll:), WKWebView never receives
/// them, so ⌘A in the composer did not select all. The Edit items are Tauri predefined items: AppKit
/// sends their actions down the responder chain to the focused web view; no IPC command and no JS.
pub fn app_menu<R: tauri::Runtime, M: Manager<R>>(app: &M) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
    let stop = MenuItem::with_id(app, "rf-stop", "Stop", true, Some("CmdOrCtrl+."))?;
    let disconnect = MenuItem::with_id(app, "rf-disconnect", "Disconnect", true, None::<&str>)?;
    let recover = MenuItem::with_id(app, "rf-recover", RECOVERY_ITEM_TITLE, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "rf-quit", "Quit RF Code", true, Some("CmdOrCtrl+Q"))?;
    let actions = Submenu::with_items(app, "RF Code", true, &[&stop, &disconnect, &quit])?;
    let edit = Submenu::with_items(
        app,
        EDIT_MENU_TITLE,
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    let view = Submenu::with_items(app, RECOVERY_MENU_TITLE, true, &[&recover])?;
    Menu::with_items(app, &[&actions, &edit, &view])
}

/// Installs [`app_menu`] as the app's menu bar. `run()` calls only this, so the menu test that
/// installs it and reads `menu()` back checks what the app really shows (GUARD g51-2 L-1).
pub fn install_menu<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> tauri::Result<()> {
    app.set_menu(app_menu(app)?)?;
    Ok(())
}

pub fn run(context: tauri::Context<tauri::Wry>) {
    let builder = tauri::Builder::default()
        .invoke_handler(handler())
        .setup(|app| {
            let host = Arc::new(Host::new(app.handle().clone()));
            let runtime = Runtime::start(
                1,
                app.path().app_data_dir()?,
                app.path().home_dir()?,
                Box::new(|generation, cwd| {
                    rf_engine_client::EngineConfig::bundled(generation, cwd)
                        .and_then(rf_engine_client::EngineClient::spawn)
                        .map_err(|_| ())
                }),
                host.clone(),
            )?;
            *host.runtime.lock().map_err(|_| "host state")? = Some(Arc::downgrade(&runtime));
            app.manage(App { runtime, host });
            let identity = rf_ui_core::recovery::Identity { number: 1, alternate: false };
            let window = recovery::window(app.handle(), identity)?;
            {
                let state = app.state::<App>();
                state.host.register(&window, identity).map_err(|_| "native identity")?;
                state.host.watch(&window, identity);
            }
            window.show()?;
            install_menu(app.handle())?;
            Ok(())
        })
        .on_menu_event(|app, event| {
            let state = app.state::<App>();
            match event.id().as_ref() {
                "rf-stop" => state.runtime.native_safety(false),
                "rf-disconnect" => state.runtime.native_safety(true),
                "rf-quit" => state.runtime.begin_shutdown(),
                "rf-recover" => state.host.recover(true),
                _ => {}
            }
        });
    if let Ok(app) = builder.build(context) {
        app.run(|app, event| {
            if let tauri::RunEvent::ExitRequested { api, .. } = event {
                let state = app.state::<App>();
                if !state.runtime.finished() {
                    api.prevent_exit();
                    state.runtime.begin_shutdown();
                }
            }
        });
    }
}

#[cfg(test)]
mod framework_tests;
