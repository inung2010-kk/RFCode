use crate::host::Host;
use rf_ui_core::{
    dto::RejectCode,
    recovery::{Identity, Phase, Recovery},
};
use std::{borrow::Cow, sync::Mutex};
use tauri::{Manager, Webview, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
struct NativeIdentity(u64);
impl tauri::Resource for NativeIdentity {
    fn name(&self) -> Cow<'_, str> {
        Cow::Borrowed("rf-native-identity")
    }
}
struct Registered {
    identity: Identity,
    resource: u32,
    observed_destroyed: bool,
}
pub struct Registry {
    machine: Recovery,
    views: Vec<Registered>,
}
impl Registry {
    pub fn new() -> Self {
        Self { machine: Recovery::new(), views: Vec::with_capacity(2) }
    }
}
pub fn label(identity: Identity) -> &'static str {
    if identity.alternate { "main-recovery" } else { "main" }
}
pub fn window(app: &tauri::AppHandle, identity: Identity) -> tauri::Result<WebviewWindow> {
    WebviewWindowBuilder::new(app, label(identity), WebviewUrl::App("index.html".into()))
        .visible(false)
        .title("RF Code")
        .inner_size(1280., 800.)
        .min_inner_size(900., 600.)
        .disable_drag_drop_handler()
        .on_navigation(|url| {
            (url.scheme() == "tauri" && url.host_str() == Some("localhost"))
                || (url.scheme() == "http" && url.host_str() == Some("tauri.localhost"))
        })
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .build()
}
impl Host {
    pub fn register(&self, window: &WebviewWindow, identity: Identity) -> Result<(), RejectCode> {
        let resource = window.resources_table().add(NativeIdentity(identity.number));
        let mut registry = self.registry.lock().map_err(|_| RejectCode::Unavailable)?;
        if registry.views.len() >= 2 {
            return Err(RejectCode::Capacity);
        }
        registry.views.push(Registered { identity, resource, observed_destroyed: false });
        Ok(())
    }
    pub fn verify(&self, webview: &Webview) -> Result<u64, RejectCode> {
        let url = webview.url().map_err(|_| RejectCode::Unavailable)?;
        if !((url.scheme() == "tauri" && url.host_str() == Some("localhost"))
            || (url.scheme() == "http" && url.host_str() == Some("tauri.localhost")))
        {
            return Err(RejectCode::Unavailable);
        }
        let registry = self.registry.lock().map_err(|_| RejectCode::Unavailable)?;
        let active = registry.machine.active().ok_or(RejectCode::Unavailable)?;
        let record = registry.views.iter().find(|v| v.identity == active).ok_or(RejectCode::Unavailable)?;
        if webview.label() != label(active) || webview.window().label() != label(active) {
            return Err(RejectCode::Unavailable);
        }
        let table = webview.resources_table();
        let native = table.get::<NativeIdentity>(record.resource).map_err(|_| RejectCode::Unavailable)?;
        if native.0 != active.number {
            return Err(RejectCode::Unavailable);
        }
        Ok(1) // stable logical domain owner
    }
    pub fn watch(&self, window: &WebviewWindow) {
        let app = self.app.clone();
        let name = window.label().to_string();
        window.on_window_event(move |event| {
            let state = app.state::<crate::App>();
            match event {
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    state.runtime.begin_shutdown();
                }
                tauri::WindowEvent::Destroyed => {
                    state.host.observed_destroyed(&name);
                }
                _ => {}
            }
        });
    }
    fn observed_destroyed(&self, name: &str) {
        if let Ok(mut r) = self.registry.lock() {
            for v in &mut r.views {
                if label(v.identity) == name {
                    v.observed_destroyed = true;
                }
            }
        }
        let app = self.app.clone();
        let _ = self.app.run_on_main_thread(move || {
            let state = app.state::<crate::App>();
            state.host.confirm_destroyed();
        });
    }
    fn confirm_destroyed(&self) {
        let promoted = {
            let Ok(mut r) = self.registry.lock() else { return };
            let Some(plan) = r.machine.plan() else { return };
            let observed = r.views.iter().any(|v| v.identity == plan.old && v.observed_destroyed);
            let absent = self.app.get_webview_window(label(plan.old)).is_none();
            let promoted = r.machine.destroyed(plan.old, observed, absent);
            if promoted.is_some() {
                r.views.retain(|v| v.identity != plan.old);
            }
            promoted
        };
        if let Some(identity) = promoted {
            // Only native Destroyed + independent manager absence can erase old framework debt.
            if let Some(runtime) = self.runtime() {
                runtime.webview_destroyed();
            }
            if let Some(window) = self.app.get_webview_window(label(identity)) {
                let _ = window.eval("window.location.reload()");
                let _ = window.show();
                let _ = window.set_focus();
            }
        }
    }
    pub fn recover(&self, manual: bool) {
        if !manual && self.automatic_recovery.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        let app = self.app.clone();
        let _ = self.app.run_on_main_thread(move || {
            let state = app.state::<crate::App>();
            let host = &state.host;
            // A manual retry first rechecks an existing two-window replacement, never creates a third.
            host.confirm_destroyed();
            let plan = {
                let Ok(mut r) = host.registry.lock() else { return };
                let Some(p) = r.machine.begin(manual) else { return };
                p
            };
            if let Some(runtime) = host.runtime() {
                runtime.renderer_suspended();
            }
            if let Ok(mut c) = host.channel.lock() {
                *c = None;
            }
            match window(&app, plan.new) {
                Ok(new) => {
                    if host.register(&new, plan.new).is_err() {
                        let _ = new.destroy();
                        if app.get_webview_window(label(plan.new)).is_none()
                            && let Ok(mut r) = host.registry.lock()
                        {
                            r.machine.creation_failed();
                        }
                        return;
                    }
                    host.watch(&new);
                    if let Ok(mut r) = host.registry.lock() {
                        r.machine.created(plan.new);
                    }
                    if let Some(old) = app.get_webview_window(label(plan.old))
                        && old.destroy().is_err()
                    {
                        let _ = new.set_title("RF Code · Display recovery needs native retry");
                    }
                }
                Err(_) => {
                    if app.get_webview_window(label(plan.new)).is_none()
                        && let Ok(mut r) = host.registry.lock()
                    {
                        r.machine.creation_failed();
                    }
                    if let Some(old) = app.get_webview_window(label(plan.old)) {
                        let _ = old.set_title("RF Code · Display recovery failed");
                    }
                }
            }
        });
    }
}
#[allow(dead_code)]
fn _assert_registry_send_sync(_: Mutex<Registry>) {
    let _ = Phase::Idle;
}
