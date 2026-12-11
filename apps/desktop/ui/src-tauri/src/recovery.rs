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
    failed_new_observed: Option<Identity>,
}
impl Registry {
    pub fn new() -> Self {
        Self { machine: Recovery::new(), views: Vec::with_capacity(2), failed_new_observed: None }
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
    pub fn watch(&self, window: &WebviewWindow, identity: Identity) {
        let app = self.app.clone();
        window.on_window_event(move |event| {
            let state = app.state::<crate::App>();
            match event {
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    state.runtime.begin_shutdown();
                }
                tauri::WindowEvent::Destroyed => {
                    state.host.observed_destroyed(identity);
                }
                _ => {}
            }
        });
    }
    fn observed_destroyed(&self, identity: Identity) {
        if let Ok(mut r) = self.registry.lock() {
            if r.machine.phase() == Phase::CleaningNew && r.machine.plan().is_some_and(|p| p.new == identity) {
                r.failed_new_observed = Some(identity);
            }
            for v in &mut r.views {
                if v.identity == identity {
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
    fn confirm_destroyed(&self) -> bool {
        let promoted = {
            let Ok(mut r) = self.registry.lock() else { return false };
            let Some(plan) = r.machine.plan() else { return false };
            if r.machine.phase() == Phase::CleaningNew {
                let observed = r.failed_new_observed == Some(plan.new);
                let absent = self.app.get_webview_window(label(plan.new)).is_none();
                if r.machine.failed_new_destroyed(plan.new, observed, absent) {
                    r.views.retain(|v| v.identity != plan.new);
                    r.failed_new_observed = None;
                }
                return false; // New cleanup never refunds old debt or promotes a renderer.
            }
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
                #[cfg(target_os = "macos")]
                if let Some(mtm) = rf_native_review_macos::MainThreadMarker::new() {
                    rf_native_review_macos::rebind_owner(mtm);
                }
            }
            return true;
        }
        false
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
            if host.confirm_destroyed() {
                return;
            }
            let retry = host.registry.lock().ok().and_then(|r| r.machine.retry_destroy(manual));
            if let Some(plan) = retry {
                if let Some(old) = app.get_webview_window(label(plan.old)) {
                    let _ = old.destroy(); // One attempt per explicit menu action; no new view or refund.
                }
                host.confirm_destroyed();
                return;
            }
            let cleanup = host.registry.lock().ok().and_then(|r| r.machine.retry_creation_cleanup(manual));
            if let Some(identity) = cleanup {
                if let Some(new) = app.get_webview_window(label(identity)) {
                    let _ = new.destroy();
                }
                host.confirm_destroyed();
                return;
            }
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
                    host.watch(&new, plan.new);
                    if host.register(&new, plan.new).is_err() {
                        if let Ok(mut r) = host.registry.lock() {
                            r.machine.registration_failed();
                        }
                        let _ = new.destroy();
                        host.confirm_destroyed();
                        return;
                    }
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
