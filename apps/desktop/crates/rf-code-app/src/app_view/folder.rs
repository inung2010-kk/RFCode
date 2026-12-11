//! Opening a folder (G4-B §1-§2, ATLAS option A): ⌘O chooser, busy confirmation, the switch's
//! app steps (flush saves, wait for the old engine), recent folders, and the folder cards.
//!
//! The chooser is the only way a folder is opened. A recent folder only names what to pick; the
//! chooser opens at the macOS default location and its answer is what counts. The choice is checked
//! by `rf-path-policy` on a background thread, never on the UI thread, and the engine's
//! `_rf/workspace/open` answer is final.

use gpui::{
    AnyElement, Context, Div, PathPromptOptions, PromptLevel, Role, SharedString, Stateful, Window, div, prelude::*, px,
};
use rf_code_state::{Folder, FolderStatus, Input, SendBlock};

use super::chrome::neutral_button;
use super::{AppView, Close, StorageProblem, folder_prompt, now_ms};
use crate::folders::{self, RecentFolders};
use crate::icons::Icon;
use crate::store::Job;
use crate::theme;

impl AppView {
    pub(super) fn on_open_folder(&mut self, _: &super::OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        let hint = self.state.active().workspace().and_then(Folder::name).map(str::to_owned);
        self.choose_folder(hint, window, cx);
    }

    /// Open the folder chooser (one at a time). `hint` is the name the window shows meanwhile; the
    /// chooser's prompt is its button title, so the hint cannot go into the chooser (option A).
    pub(super) fn choose_folder(&mut self, hint: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.choosing || self.prompting || self.close != Close::Open {
            return;
        }
        self.choosing = true;
        self.hint = hint;
        self.folder_refusal = None;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        let background = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let picked = paths.await.ok().and_then(Result::ok).flatten().and_then(folders::single_path);
            let checked = match picked {
                // Blocking file-system calls: on a background thread.
                Some(path) => Some(
                    background
                        .spawn(async move {
                            let home = std::env::home_dir().ok_or(rf_code_state::WorkspaceError::Unavailable)?;
                            folders::validate(&path, &home)
                        })
                        .await,
                ),
                None => None,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.choosing = false;
                this.hint = None;
                match checked {
                    None => {}
                    Some(Err(error)) => this.folder_refusal = Some(folders::refusal_text(error)),
                    Some(Ok(folder)) => this.open_checked(folder, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// A checked folder: open it, after asking when something is running (Cancel is the default).
    fn open_checked(&mut self, folder: Folder, window: &mut Window, cx: &mut Context<Self>) {
        if self.close != Close::Open {
            return;
        }
        if !self.state.busy() {
            self.apply(Input::OpenFolder { folder, now_ms: now_ms() }, window, cx);
            return;
        }
        // NSAlert rewrites a button titled Cancel to Escape, losing Return even when it is
        // first. Scope this app-owned modal to this prompt only: Cancel keeps both keys and
        // the highlighted default; native deletion prompts elsewhere keep their renderer.
        cx.set_prompt_builder(folder_prompt::render);
        let answer = window.prompt(
            PromptLevel::Warning,
            "Stop active sessions and open this folder?",
            Some("Running responses stop and waiting requests are denied. Conversations stay in their folders."),
            &folder_prompt::buttons(),
            cx,
        );
        cx.reset_prompt_builder();
        self.prompting = true;
        cx.spawn_in(window, async move |this, cx| {
            let choice = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.prompting = false;
                if choice == Ok(folder_prompt::STOP_AND_OPEN) && this.close == Close::Open {
                    this.apply(Input::OpenFolder { folder, now_ms: now_ms() }, window, cx);
                } else {
                    this.after_change(window, cx);
                }
            });
        })
        .detach();
    }

    /// Switch step 2: the file thread ran every save queued so far. The state goes on once each
    /// of them was answered by `ConversationSaved` and none failed (G4B-H1).
    pub(super) fn flush_saves(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = &self.store else {
            // Nothing is saved this launch (already reported): nothing to wait for. Applied on the
            // next turn of the loop, never inside the reduce that asked for it.
            cx.spawn_in(window, async move |this, cx| {
                let _ = this.update_in(cx, |this, window, cx| this.apply(Input::SavesFlushed { ok: true }, window, cx));
            })
            .detach();
            return;
        };
        let answer = store.request(Job::Flush);
        self.await_store(answer, window, cx, |this, (), window, cx| {
            let was_aborted = this.state.switch_aborted();
            this.apply(Input::SavesFlushed { ok: true }, window, cx);
            this.note_switch_aborted(was_aborted);
        });
    }

    /// A save of this switch failed and the state stopped it: say so, once. `was_aborted` is
    /// `switch_aborted()` read before the answer was applied (G4B1-L1).
    pub(super) fn note_switch_aborted(&mut self, was_aborted: bool) {
        if switch_just_aborted(was_aborted, self.state.switch_aborted()) {
            self.storage_problem = Some(StorageProblem::SwitchAborted);
        }
    }

    // ── recent folders ──────────────────────────────────────────────────────────────────────

    /// The list from disk (read once, after the first frame, on the file thread).
    pub(super) fn recent_read(&mut self, list: RecentFolders, window: &mut Window, cx: &mut Context<Self>) {
        self.recent = list;
        self.recent_loaded = true;
        if let Some(open) = self.state.folder().filter(|f| f.status == FolderStatus::Bound) {
            // A folder was opened before the list arrived: record it now.
            let folder = open.folder.clone();
            self.recent.touch(&folder, now_ms());
            self.save_recent(window, cx);
        }
        cx.notify();
    }

    /// After every change: a folder the engine verified goes first in the list (once per open).
    pub(super) fn note_recent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.state.folder() else { return };
        if open.status != FolderStatus::Bound || self.recent_run == Some(open.run) {
            return;
        }
        self.recent_run = Some(open.run);
        if !self.recent_loaded {
            // Never write a list that was not read yet; `recent_read` records it.
            return;
        }
        let folder = open.folder.clone();
        self.recent.touch(&folder, now_ms());
        self.save_recent(window, cx);
    }

    fn save_recent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = &self.store else { return };
        let bytes = self.recent.encode();
        let answer = store.request(|reply| Job::SaveRecent(bytes, reply));
        self.await_store(answer, window, cx, |this, result, _, cx| {
            if let Err(e) = result {
                this.storage_problem = Some(StorageProblem::RecentNotSaved(e));
                cx.notify();
            }
        });
    }

    fn remove_recent(&mut self, folder: &Folder, window: &mut Window, cx: &mut Context<Self>) {
        self.recent.remove(folder);
        self.save_recent(window, cx);
        cx.notify();
    }

    // ── drawing ─────────────────────────────────────────────────────────────────────────────

    /// No folder open and nothing in the conversation (PIXEL G4-B): "Open a folder to start.",
    /// Open Folder… ⌘O, and the recent folders under it.
    pub(super) fn no_folder_state(&self, cx: &mut Context<Self>) -> Div {
        let rows: Vec<AnyElement> =
            self.recent.entries().iter().enumerate().map(|(ix, e)| self.recent_row(ix, &e.folder, cx)).collect();
        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(theme::SP3)
            .px(theme::SP4)
            .child(
                theme::TITLE
                    .on(div().id("empty-heading"))
                    .role(Role::Heading)
                    .aria_label("Open a folder to start.")
                    .text_color(theme::text_primary())
                    .child("Open a folder to start."),
            )
            .child(open_folder_button("open-folder", true, cx))
            .when(!rows.is_empty(), |d| {
                d.child(
                    div()
                        .id("recent-folders")
                        .role(Role::List)
                        .accessibility_id("recent-folders")
                        .aria_label("Recent folders")
                        .mt(theme::SP3)
                        .w(px(360.))
                        .flex()
                        .flex_col()
                        .child(
                            theme::SECTION
                                .on(div())
                                .px(theme::SP2)
                                .pb(theme::SP1)
                                .text_color(theme::text_secondary())
                                .child("Recent"),
                        )
                        .children(rows),
                )
            })
    }

    /// One recent folder: a click opens the chooser with its name as the hint; × removes it from
    /// the list (only from the list).
    fn recent_row(&self, ix: usize, folder: &Folder, cx: &mut Context<Self>) -> AnyElement {
        let name = folder.name().unwrap_or("/").to_owned();
        let parent = folder.path.rsplit_once('/').map(|(p, _)| p).filter(|p| !p.is_empty()).unwrap_or("/").to_owned();
        let hint = name.clone();
        let removed = folder.clone();
        div()
            .id(("recent", ix))
            .group("recent-row")
            .role(Role::Button)
            .aria_label(SharedString::from(format!("Open {name}, in {parent}")))
            .h(theme::SESSION_ROW_SHORT)
            .px(theme::SP2)
            .flex()
            .items_center()
            .gap(theme::SP2)
            .rounded(theme::R_CONTROL)
            .cursor_pointer()
            .hover(|s| s.bg(theme::bg_raised()))
            .on_click(cx.listener(move |this, _, window, cx| this.choose_folder(Some(hint.clone()), window, cx)))
            .child(Icon::Folder.element().size(theme::ICON).text_color(theme::text_secondary()))
            .child(theme::LABEL.on(div()).flex_none().text_color(theme::text_primary()).child(name.clone()))
            .child(
                theme::META.on(div()).flex_1().min_w_0().truncate().text_color(theme::text_secondary()).child(parent),
            )
            .child(
                div()
                    .id(("recent-remove", ix))
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!("Remove {name} from recent folders")))
                    .flex_none()
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::R_CHIP)
                    .invisible()
                    .group_hover("recent-row", |s| s.visible())
                    .hover(|s| s.bg(theme::bg_panel()))
                    .child(Icon::Close.element().size(theme::ICON_META).text_color(theme::text_secondary()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.remove_recent(&removed, window, cx);
                    })),
            )
            .into_any_element()
    }

    /// The cards above the composer about the folder: why this conversation cannot send here, a
    /// refused choice, and the hint while the chooser is open.
    pub(super) fn folder_cards(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut cards = Vec::new();
        if self.choosing
            && let Some(name) = &self.hint
        {
            let text = format!("In the window that opened, choose the folder \u{201c}{name}\u{201d}.");
            cards.push(card("folder-hint", text).into_any_element());
        }
        if let Some(text) = self.folder_refusal {
            cards.push(
                card("folder-refused", text.to_string())
                    .child(neutral_button("folder-refused-dismiss", "Dismiss").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.folder_refusal = None;
                            cx.notify();
                        },
                    )))
                    .into_any_element(),
            );
        }
        let empty = self.state.messages().is_empty();
        let block = if self.state.switching() { None } else { self.state.send_block() };
        match block {
            Some(SendBlock::NoFolder) if !empty => cards.push(
                card("folder-block", "Choose folder to continue".into())
                    .child(open_folder_button("folder-block-open", false, cx))
                    .into_any_element(),
            ),
            Some(SendBlock::ChooseFolder) => cards.push(
                card("folder-block", "Choose folder to continue".into())
                    .child(open_folder_button("folder-block-open", false, cx))
                    .into_any_element(),
            ),
            Some(SendBlock::FolderChanged) => cards.push(
                card("folder-block", "Folder changed. Choose it again.".into())
                    .child(open_folder_button("folder-block-open", false, cx))
                    .into_any_element(),
            ),
            Some(SendBlock::NeedsBinding) => cards.push(
                card("folder-block", "This conversation was saved without a folder.".into())
                    .child(
                        neutral_button("continue-here", "Continue this conversation in this folder")
                            .on_click(cx.listener(|this, _, window, cx| this.apply(Input::ContinueHere, window, cx))),
                    )
                    .into_any_element(),
            ),
            _ => {}
        }
        cards
    }
}

/// A non-modal folder card: text, then its button.
fn card(id: &'static str, text: String) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Group)
        .accessibility_id(id)
        .aria_label(SharedString::from(text.clone()))
        .p(theme::SP3)
        .rounded(theme::R_CARD)
        .bg(theme::bg_panel())
        .border_1()
        .border_color(theme::border_subtle())
        .flex()
        .items_center()
        .gap(theme::SP2)
        .child(Icon::Folder.element().size(theme::ICON).text_color(theme::text_secondary()))
        .child(div().flex_1().min_w_0().text_color(theme::text_primary()).child(text))
}

/// Open Folder… (with ⌘O shown on the first screen).
fn open_folder_button(id: &'static str, shortcut: bool, cx: &mut Context<AppView>) -> Stateful<Div> {
    neutral_button(id, "Open Folder\u{2026}")
        .aria_keyshortcuts("Meta+O")
        .gap(theme::SP2)
        .when(shortcut, |d| d.child(theme::META.on(div()).text_color(theme::text_secondary()).child("\u{2318}O")))
        .on_click(cx.listener(|this, _, window, cx| this.on_open_folder(&super::OpenFolder, window, cx)))
}

/// G4B1-L1: only the answer that stops a switch shows its card. The state keeps
/// `switch_aborted` until the next folder choice, so later answers (a normal save, or a save that
/// failed and set its own card) must neither bring back a closed card nor cover a newer one.
fn switch_just_aborted(was_aborted: bool, aborted: bool) -> bool {
    !was_aborted && aborted
}

#[cfg(test)]
mod tests {
    use super::switch_just_aborted;

    #[test]
    fn g4b2_only_the_answer_that_stops_a_switch_shows_its_card() {
        assert!(switch_just_aborted(false, true));
        assert!(!switch_just_aborted(false, false));
        // Still stopped from before: a closed card stays closed, a newer save error stays shown.
        assert!(!switch_just_aborted(true, true));
        // A new choice cleared it (never true -> false inside one answer, but harmless).
        assert!(!switch_just_aborted(true, false));
    }
}
