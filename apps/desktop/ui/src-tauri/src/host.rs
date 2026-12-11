use rf_native_review::{Binding, Content};
use rf_ui_core::{
    dto::{Decimal, Handle},
    projection::ChannelEnvelope,
    runtime::{NativeHost, Runtime},
};
use std::sync::{Arc, Mutex, Weak};
use tauri::{AppHandle, Manager, ipc::Channel};
pub struct Host {
    pub(crate) automatic_recovery: std::sync::atomic::AtomicBool,
    pub(crate) app: AppHandle,
    pub(crate) registry: Mutex<crate::recovery::Registry>,
    pub runtime: Mutex<Option<Weak<Runtime>>>,
    pub channel: Mutex<Option<(Decimal, Channel<ChannelEnvelope>)>>,
}
impl Host {
    pub fn new(app: AppHandle) -> Self {
        Self {
            automatic_recovery: std::sync::atomic::AtomicBool::new(false),
            app,
            registry: Mutex::new(crate::recovery::Registry::new()),
            runtime: Mutex::new(None),
            channel: Mutex::new(None),
        }
    }
    pub(crate) fn runtime(&self) -> Option<Arc<Runtime>> {
        self.runtime.lock().ok()?.as_ref()?.upgrade()
    }
}
impl NativeHost for Host {
    fn review(&self, operation: Handle, binding: Binding, content: Content) -> bool {
        let Some(runtime) = self.runtime() else { return false };
        self.app
            .run_on_main_thread(move || {
                #[cfg(target_os = "macos")]
                {
                    let Some(mtm) = rf_native_review_macos::MainThreadMarker::new() else {
                        runtime.native_failed(operation);
                        return;
                    };
                    let owner = runtime.clone();
                    let b = binding.clone();
                    let gate = Arc::new(rf_native_review::CompletionGate::default());
                    let callback_gate = gate.clone();
                    if rf_native_review_macos::open(
                        mtm,
                        binding,
                        content,
                        Box::new(move |result| {
                            let terminal = !matches!(&result, Ok(rf_native_review::Choice::VisitRequestUrl));
                            if callback_gate.claim(terminal) {
                                match result {
                                    Ok(choice) => owner.native_answer(operation, b.clone(), choice),
                                    Err(_) => owner.native_failed(operation),
                                }
                            }
                        }),
                    )
                    .is_err()
                        && gate.claim(true)
                    {
                        runtime.native_failed(operation);
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = (binding, content);
                    runtime.native_failed(operation);
                }
            })
            .is_ok()
    }
    fn close_review(&self, binding: Binding) {
        let _ = self.app.run_on_main_thread(move || {
            #[cfg(target_os = "macos")]
            if let Some(mtm) = rf_native_review_macos::MainThreadMarker::new() {
                rf_native_review_macos::close(mtm, &binding);
            }
        });
    }
    fn pick_project(&self, operation: Handle) -> bool {
        let Some(runtime) = self.runtime() else { return false };
        self.app
            .run_on_main_thread(move || {
                #[cfg(target_os = "macos")]
                {
                    let path = rfd::FileDialog::new().pick_folder();
                    runtime.picked(operation, path);
                }
                #[cfg(not(target_os = "macos"))]
                runtime.native_failed(operation);
            })
            .is_ok()
    }
    fn open_external(&self, url: &str) -> bool {
        // Broker already validated http(s), no credentials or control bytes. No shell interpolation.
        std::process::Command::new("/usr/bin/open").arg("--").arg(url).status().is_ok_and(|status| status.success())
    }
    fn events(&self, events: Vec<ChannelEnvelope>) {
        let Ok(mut slot) = self.channel.lock() else { return };
        let Some((generation, channel)) = slot.as_ref() else { return };
        for event in events {
            if event.envelope.attach_generation != *generation {
                continue;
            }
            if channel.send(event).is_err() {
                *slot = None;
                if let Some(runtime) = self.runtime() {
                    runtime.renderer_suspended();
                }
                break;
            }
        }
    }
    fn replace_required(&self) {
        self.recover(false);
    }
    fn shutdown_finished(&self, verified: bool) {
        if verified {
            self.app.exit(0);
        } else if let Some(window) = self.app.get_webview_window("main") {
            let _ = window.set_title("RF Code · Cleanup not verified");
        }
    }
}
