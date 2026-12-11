//! The composer: a GPUI text input over [`Composer`], with the platform IME protocol.
//!
//! Nothing typed here is logged (GUARD3 G0 F7). Return/Escape/Tab are not handled here: they bubble
//! to the window view, which asks `keys` with [`ComposerInput::ime`].

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, GlobalElementId, InspectorElementId, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Role, ShapedLine, SharedString, Style, TextRun,
    UTF16Selection, UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, relative, size,
};

use crate::composer::Composer;
use crate::keys::Ime;
use crate::theme;

actions!(composer, [Backspace, Delete, Left, Right, SelectLeft, SelectRight, SelectAll, Home, End, Paste, Cut, Copy]);

/// Placeholder and accessible name (PIXEL G3 v0.1 §4.2, §6).
pub const PLACEHOLDER: &str = "Message RF Code";
pub const LABEL: &str = "Message RF Code";
const MAX_VISIBLE_ROWS: usize = 8;

/// The text changed (typing, IME, paste, clear).
pub struct Edited;

pub struct ComposerInput {
    focus_handle: FocusHandle,
    composer: Composer,
    last_lines: Vec<(usize, ShapedLine)>,
    last_bounds: Option<Bounds<Pixels>>,
    line_height: Pixels,
    selecting: bool,
    /// Accessibility id and name: the composer's, or another one-line field's (G4-C rename).
    name: (&'static str, &'static str),
}

impl EventEmitter<Edited> for ComposerInput {}

impl ComposerInput {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
            composer: Composer::new(),
            last_lines: Vec::new(),
            last_bounds: None,
            line_height: theme::BODY.line,
            selecting: false,
            name: ("composer", LABEL),
        }
    }

    /// The same text field under another accessibility id and name (Settings › Rename).
    pub fn named(id: &'static str, label: &'static str, cx: &mut Context<Self>) -> Self {
        Self { name: (id, label), ..Self::new(cx) }
    }

    pub fn text(&self) -> &str {
        self.composer.text()
    }

    pub fn ime(&self) -> Ime {
        Ime {
            composing: self.composer.is_composing(),
            committed_this_event: self.composer.same_event_commit_active(),
            inline_syllable: self.composer.inline_syllable_open(),
        }
    }

    /// The IME consumed the key that ends an inline syllable; the next press acts normally.
    pub fn close_inline_syllable(&mut self) {
        self.composer.close_inline_syllable();
    }

    /// Focus left the composer or the window went inactive (GUARD3 G2-L3).
    pub fn end_composition_on_blur(&mut self, cx: &mut Context<Self>) {
        self.composer.end_composition_on_blur();
        cx.notify();
    }

    pub fn insert_newline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.insert("\n");
        self.changed(window, cx);
    }

    /// Show another conversation's draft (any open composition ends first).
    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.end_composition_on_blur();
        self.composer.clear();
        if !text.is_empty() {
            self.composer.insert(text);
        }
        self.changed(window, cx);
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.clear();
        self.changed(window, cx);
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Edited);
        cx.notify();
    }

    fn moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer.backspace() {
            self.changed(window, cx);
        }
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer.delete_forward() {
            self.changed(window, cx);
        }
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.left();
        self.moved(window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.right();
        self.moved(window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.composer.previous_boundary(self.composer.cursor());
        self.composer.select_to(to);
        self.moved(window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.composer.next_boundary(self.composer.cursor());
        self.composer.select_to(to);
        self.moved(window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.select_all();
        self.moved(window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.composer.line_start(self.composer.cursor());
        self.composer.move_to(to);
        self.moved(window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.composer.line_end(self.composer.cursor());
        self.composer.move_to(to);
        self.moved(window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer.is_composing() {
            return;
        }
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.composer.insert(&text);
            self.changed(window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let selected = self.composer.selected_text();
        if !selected.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected.to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.composer.selected_text().to_string();
        if !selected.is_empty() && !self.composer.is_composing() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected));
            self.composer.insert("");
            self.changed(window, cx);
        }
    }

    fn index_for_position(&self, position: Point<Pixels>) -> usize {
        let Some(bounds) = self.last_bounds else { return 0 };
        if self.last_lines.is_empty() || position.y < bounds.top() {
            return 0;
        }
        let row = ((position.y - bounds.top()) / self.line_height).floor().max(0.) as usize;
        match self.last_lines.get(row) {
            Some((start, line)) => start + line.closest_index_for_x(position.x - bounds.left()),
            None => self.composer.text().len(),
        }
    }

    fn row_for_offset(&self, offset: usize) -> usize {
        self.last_lines.iter().rposition(|(start, _)| *start <= offset).unwrap_or(0)
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.selecting = true;
        let i = self.index_for_position(event.position);
        if event.modifiers.shift {
            self.composer.select_to(i);
        } else {
            self.composer.move_to(i);
        }
        self.moved(window, cx);
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            let i = self.index_for_position(event.position);
            self.composer.select_to(i);
            self.moved(window, cx);
        }
    }
}

impl EntityInputHandler for ComposerInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (text, actual) = self.composer.text_for_range_utf16(range_utf16);
        actual_range.replace(actual);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.composer.range_to_utf16(&self.composer.selected_range()),
            reversed: self.composer.selection_reversed(),
        })
    }

    fn set_selected_text_range(&mut self, range_utf16: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.set_selected_range_utf16(range_utf16);
        self.moved(window, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.composer.len_utf16())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.composer.marked_range().map(|r| self.composer.range_to_utf16(&r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.unmark();
        self.changed(window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(epoch) = self.composer.replace_text_in_range_utf16(range_utf16, new_text) {
            // Same-event guard (GUARD3 G0 F6): a Korean 2-set Return/Escape/Tab first commits the
            // syllable here, then the same key is dispatched as a key binding inside the same
            // `handleEvent:` call. Effects (`defer`) flush between those two steps, so the guard is
            // cleared by a foreground task instead: it runs on the next main-queue turn, after the
            // whole platform event returned, and before any later key event. No timer.
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |input, _| input.composer.clear_same_event_commit(epoch));
            })
            .detach();
        }
        self.changed(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer.replace_and_mark_text_in_range_utf16(range_utf16, new_text, new_selected_range_utf16);
        self.changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.last_lines.is_empty() {
            return Some(Bounds::new(bounds.origin, size(px(2.), self.line_height)));
        }
        let range = self.composer.range_from_utf16(&range_utf16);
        let row = self.row_for_offset(range.start);
        let (start, line) = &self.last_lines[row];
        let x0 = line.x_for_index(range.start.saturating_sub(*start).min(line.len()));
        let x1 = line.x_for_index(range.end.saturating_sub(*start).min(line.len()));
        let top = bounds.top() + self.line_height * row as f32;
        Some(Bounds::from_corners(
            point(bounds.left() + x0, top),
            point(bounds.left() + x1.max(x0), top + self.line_height),
        ))
    }

    fn character_index_for_point(&mut self, p: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        let offset = self.index_for_position(p);
        Some(self.composer.offset_to_utf16(offset))
    }
}

struct ComposerElement {
    input: Entity<ComposerInput>,
}

struct Prepaint {
    lines: Vec<(usize, ShapedLine)>,
    selection: Vec<PaintQuad>,
    caret: Option<PaintQuad>,
}

fn runs_for_line(line: Range<usize>, marked: Option<&Range<usize>>, base: &TextRun) -> Vec<TextRun> {
    let len = line.len();
    let Some(m) = marked else { return vec![TextRun { len, ..base.clone() }] };
    let ms = m.start.clamp(line.start, line.end) - line.start;
    let me = m.end.clamp(line.start, line.end) - line.start;
    let underline = UnderlineStyle { color: Some(base.color), thickness: px(1.), wavy: false };
    [
        TextRun { len: ms, ..base.clone() },
        TextRun { len: me - ms, underline: Some(underline), ..base.clone() },
        TextRun { len: len - me, ..base.clone() },
    ]
    .into_iter()
    .filter(|r| r.len > 0)
    .collect()
}

impl gpui::Element for ComposerElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let rows = self.input.read(cx).composer.text().split('\n').count().clamp(1, MAX_VISIBLE_ROWS);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (window.line_height() * rows as f32).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        let input = self.input.read(cx);
        let c = &input.composer;
        let text = c.text();
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let lh = window.line_height();
        let base = TextRun {
            len: 0,
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let mut lines = Vec::new();
        if text.is_empty() {
            let placeholder: SharedString = if input.name.0 == "composer" { PLACEHOLDER } else { input.name.1 }.into();
            let run = TextRun { len: placeholder.len(), color: theme::text_secondary().into(), ..base.clone() };
            lines.push((0, window.text_system().shape_line(placeholder, font_size, &[run], None)));
        } else {
            let marked = c.marked_range();
            let mut start = 0;
            // Show the last rows when the draft is taller than the composer.
            let all: Vec<&str> = text.split('\n').collect();
            let skip = all.len().saturating_sub(MAX_VISIBLE_ROWS);
            for (i, part) in all.iter().enumerate() {
                let range = start..start + part.len();
                if i >= skip {
                    let runs = runs_for_line(range.clone(), marked.as_ref(), &base);
                    let shaped =
                        window.text_system().shape_line(SharedString::from(part.to_string()), font_size, &runs, None);
                    lines.push((start, shaped));
                }
                start = range.end + 1;
            }
        }

        let row_of = |o: usize| lines.iter().rposition(|(s, _)| *s <= o).unwrap_or(0);
        let x_of = |o: usize| -> Pixels {
            if text.is_empty() {
                return px(0.);
            }
            let (s, l) = &lines[row_of(o)];
            l.x_for_index(o.saturating_sub(*s).min(l.len()))
        };
        let sel = c.selected_range();
        let mut selection = Vec::new();
        let mut caret = None;
        if sel.is_empty() {
            let row = if text.is_empty() { 0 } else { row_of(sel.start) };
            caret = Some(fill(
                Bounds::new(point(bounds.left() + x_of(sel.start), bounds.top() + lh * row as f32), size(px(2.), lh)),
                theme::accent_text(),
            ));
        } else {
            for (i, (s, l)) in lines.iter().enumerate() {
                let e = s + l.len();
                let a = sel.start.max(*s);
                let b = sel.end.min(e);
                if a > b || (a == b && sel.end <= e) {
                    continue;
                }
                let x0 = l.x_for_index(a - s);
                let x1 = if sel.end > e { l.width + px(6.) } else { l.x_for_index(b - s) };
                selection.push(fill(
                    Bounds::from_corners(
                        point(bounds.left() + x0, bounds.top() + lh * i as f32),
                        point(bounds.left() + x1, bounds.top() + lh * (i + 1) as f32),
                    ),
                    theme::selection(),
                ));
            }
        }
        Prepaint { lines, selection, caret }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);
        for quad in prepaint.selection.drain(..) {
            window.paint_quad(quad);
        }
        let lh = window.line_height();
        for (i, (_, line)) in prepaint.lines.iter().enumerate() {
            let origin = point(bounds.left(), bounds.top() + lh * i as f32);
            let _ = line.paint(origin, lh, gpui::TextAlign::Left, None, window, cx);
        }
        if focus_handle.is_focused(window)
            && let Some(caret) = prepaint.caret.take()
        {
            window.paint_quad(caret);
        }
        let empty = self.input.read(cx).composer.text().is_empty();
        let lines = std::mem::take(&mut prepaint.lines);
        self.input.update(cx, |input, _| {
            input.last_lines = if empty { Vec::new() } else { lines };
            input.last_bounds = Some(bounds);
            input.line_height = lh;
        });
    }
}

impl Render for ComposerInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id(self.name.0)
            .role(if self.name.0 == "composer" { Role::MultilineTextInput } else { Role::TextInput })
            .accessibility_id(self.name.0)
            .aria_label(self.name.1)
            .aria_value(SharedString::from(self.composer.text().to_string()))
            .aria_placeholder(if self.name.0 == "composer" { PLACEHOLDER } else { self.name.1 })
            .aria_keyshortcuts(if self.name.0 == "composer" {
                "Return sends, Shift+Return adds a line"
            } else {
                "Return saves, Escape cancels"
            })
            .key_context("Composer")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .text_color(theme::text_primary())
            .text_size(theme::BODY.size)
            .line_height(theme::BODY.line)
            .child(ComposerElement { input: cx.entity() })
    }
}

impl Focusable for ComposerInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
