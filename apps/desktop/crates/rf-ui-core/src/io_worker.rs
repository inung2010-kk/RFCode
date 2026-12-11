//! Disk I/O never runs on the controller/engine lane. Queue ownership is bounded.
use crate::{
    dto::{Handle, Preferences},
    store::Store,
};
use rf_code_state::{ConvId, Input};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender},
    thread::{self, JoinHandle},
};

pub enum Job {
    List,
    Save { operation: Option<Handle>, id: ConvId, bytes: Vec<u8> },
    Load { operation: Option<Handle>, id: ConvId },
    Delete { operation: Option<Handle>, id: ConvId },
    DeleteAll { operation: Option<Handle> },
    Preferences { operation: Handle, preferences: Preferences },
    Flush,
    Finish,
}
pub struct Done {
    pub operation: Option<Handle>,
    pub input: Option<Input>,
    pub preferences: Option<Preferences>,
    pub ok: bool,
}
pub struct Disk {
    pub tx: SyncSender<Job>,
    pub rx: Receiver<Done>,
    worker: Option<JoinHandle<()>>,
}
impl Disk {
    pub fn start(root: PathBuf) -> std::io::Result<Self> {
        let (tx, jobs) = mpsc::sync_channel(16);
        let (answers, rx) = mpsc::sync_channel(32);
        let worker = thread::Builder::new().name("rf-ui-disk".into()).spawn(move || {
            let mut store = Store::in_root(&root);
            let mut healthy = true;
            while let Ok(job) = jobs.recv() {
                let mut done = Done { operation: None, input: None, preferences: None, ok: true };
                match job {
                    Job::List => {
                        done.input = Some(Input::Restored(store.list().metas));
                        done.preferences = store.read_ui_preferences();
                    }
                    Job::Save { operation, id, bytes } => {
                        done.operation = operation;
                        done.ok = store.save(id, &bytes).is_ok();
                        done.input = Some(Input::ConversationSaved { id, ok: done.ok });
                    }
                    Job::Load { operation, id } => {
                        done.operation = operation;
                        let loaded = store.load(id);
                        done.ok = loaded.is_some();
                        done.input = Some(Input::Loaded {
                            id,
                            messages: loaded.as_ref().map(|s| s.messages.clone()),
                            workspace: loaded.and_then(|s| s.workspace),
                        });
                    }
                    Job::Delete { operation, id } => {
                        done.operation = operation;
                        done.ok = store.delete(id).is_ok();
                    }
                    Job::DeleteAll { operation } => {
                        done.operation = operation;
                        done.ok = store.delete_all().is_ok();
                    }
                    Job::Preferences { operation, preferences } => {
                        done.operation = Some(operation);
                        done.ok = store.save_ui_preferences(&preferences).is_ok();
                        if done.ok {
                            done.preferences = Some(preferences);
                        }
                    }
                    Job::Flush => {
                        done.ok = healthy;
                        done.input = Some(Input::SavesFlushed { ok: healthy });
                    }
                    Job::Finish => break,
                }
                healthy &= done.ok;
                if answers.send(done).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self { tx, rx, worker: Some(worker) })
    }
    pub fn join_if_finished(&mut self) -> bool {
        if self.worker.as_ref().is_some_and(|w| w.is_finished())
            && let Some(w) = self.worker.take()
        {
            return w.join().is_ok();
        }
        self.worker.is_none()
    }
}
