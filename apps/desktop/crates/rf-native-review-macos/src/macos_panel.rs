//! Single audited AppKit boundary. All owned objects live and drop on the main thread.
#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]
#[cfg(target_os = "macos")]
mod macos {
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSButton, NSEvent, NSEventType, NSPanel, NSScrollView, NSSecureTextField,
        NSTextField, NSTextView, NSView, NSWindow, NSWindowDelegate, NSWindowOcclusionState, NSWindowStyleMask,
    };
    use objc2_foundation::{
        MainThreadMarker, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
    };
    use rf_native_review::{Binding, Choice, Content, Facts, Presenter, ReviewError, Source};
    use std::{
        cell::{Cell, RefCell},
        panic::{AssertUnwindSafe, catch_unwind},
        rc::Rc,
        time::Instant,
    };
    type Callback = Rc<dyn Fn(Result<Choice, ReviewError>)>;
    struct State {
        presenter: Presenter,
        panel: Option<Panel>,
        clock: Instant,
        next: u64,
    }
    struct Panel {
        window: Retained<NSPanel>,
        delegate: Retained<Delegate>,
        buttons: Vec<Retained<Button>>,
        inputs: Vec<(String, Retained<NSTextField>)>,
        binding: Binding,
        owner_number: isize,
        callback: Callback,
        generation: u64,
    }
    thread_local! {static STATE:RefCell<State>=RefCell::new(State{presenter:Presenter::new(),panel:None,clock:Instant::now(),next:0});static RETIRED:RefCell<Option<Panel>>=const{RefCell::new(None)};static AX:Cell<Option<(u64,u64)>>=const{Cell::new(None)};static BUSY:Cell<bool>=const{Cell::new(false)};}
    struct AxScope(Option<(u64, u64)>);
    impl Drop for AxScope {
        fn drop(&mut self) {
            AX.with(|m| m.set(self.0));
        }
    }
    #[derive(Default)]
    struct ButtonIvars {
        generation: Cell<u64>,
        control: Cell<u64>,
        down: Cell<Option<u64>>,
        focus: Cell<bool>,
    }
    define_class!(
     // SAFETY: NSButton has no additional subclass invariants; state is main-thread confined.
     #[unsafe(super=NSButton)] #[thread_kind=MainThreadOnly] #[name="RFCodeReviewButtonG51"] #[ivars=ButtonIvars] struct Button;
     // SAFETY: NSObjectProtocol has no additional requirements.
     unsafe impl NSObjectProtocol for Button {}
     impl Button{
      // SAFETY: NSButton mouseDown: is void(NSEvent*) on main thread; boundary catches unwind.
      #[unsafe(method(mouseDown:))] fn mouse_down(&self,event:&NSEvent){boundary(||{
       let now=now();self.ivars().down.set(Some(now));
       // SAFETY: Forward the exact AppKit event to NSButton's matching selector on main thread.
       unsafe{let _:()=msg_send![super(self),mouseDown:event];}
       self.ivars().down.set(None);
      });}
      // SAFETY: NSResponder becomeFirstResponder is BOOL(void); callback catches unwind.
      #[unsafe(method(becomeFirstResponder))] fn become_first(&self)->bool{
       // SAFETY: Superclass signature is BOOL and there are no arguments.
       catch_unwind(AssertUnwindSafe(||{let ok:bool=unsafe{msg_send![super(self),becomeFirstResponder]};self.ivars().focus.set(ok);ok})).unwrap_or_else(|_|{fail_current();false})
      }
      // SAFETY: NSResponder resignFirstResponder is BOOL(void); callback catches unwind.
      #[unsafe(method(resignFirstResponder))] fn resign_first(&self)->bool{
       self.ivars().focus.set(false);
       // SAFETY: Superclass signature is BOOL and there are no arguments.
       catch_unwind(AssertUnwindSafe(||unsafe{msg_send![super(self),resignFirstResponder]})).unwrap_or_else(|_|{fail_current();false})
      }
      // SAFETY: NSAccessibility setAccessibilityFocused: is void(BOOL); callback catches unwind.
      #[unsafe(method(setAccessibilityFocused:))] fn ax_focus(&self,focused:bool){boundary(||{
       self.ivars().focus.set(focused);
       // SAFETY: Forward BOOL to the inherited accessibility setter on this NSButton.
       unsafe{let _:()=msg_send![super(self),setAccessibilityFocused:focused];}
      });}
      // SAFETY: NSAccessibility accessibilityPerformPress is BOOL(void); AX scope ends after super.
      #[unsafe(method(accessibilityPerformPress))] fn ax_press(&self)->bool{
       let previous=AX.with(|m|m.replace(Some((self.ivars().generation.get(),self.ivars().control.get()))));let _scope=AxScope(previous);
       // SAFETY: Matching inherited BOOL-returning accessibility selector. Scope clears after super.
       catch_unwind(AssertUnwindSafe(||unsafe{msg_send![super(self),accessibilityPerformPress]})).unwrap_or_else(|_|{fail_current();false})
      }
      // SAFETY: Fixed target/action selector is void(nullable NSObject*); no unwind crosses AppKit.
      #[unsafe(method(rfReviewActivate:))] fn activate(&self,_sender:Option<&NSObject>){boundary(||activate(self));}
     }
    );
    define_class!(
        // SAFETY: NSObject has no subclass invariants; delegate is main-thread-only and retained.
        #[unsafe(super=NSObject)]
        #[thread_kind=MainThreadOnly]
        #[name = "RFCodeReviewDelegateG51"]
        struct Delegate;
        // SAFETY: NSObjectProtocol imposes no additional requirements.
        unsafe impl NSObjectProtocol for Delegate {}
        impl Delegate {
            // SAFETY: Fixed delayed-perform selector is void(nullable NSObject*); run loop retains self.
      #[unsafe(method(rfReviewDispose:))]
            fn dispose_after_action(&self, _sender: Option<&NSObject>) {
                boundary(|| {
                    let panel = RETIRED.with(|p| p.borrow_mut().take());
                    if let Some(panel) = panel { dispose(self.mtm(), panel); }
                });
            }
        }
        // SAFETY: All delegate signatures match NSWindowDelegate and do not unwind through FFI.
        unsafe impl NSWindowDelegate for Delegate {
            // SAFETY: NSWindowDelegate windowDidBecomeKey: is void(NSNotification*); boundary catches unwind.
      #[unsafe(method(windowDidBecomeKey:))]
            fn became_key(&self, _n: &NSNotification) {
                boundary(|| observe(self.mtm()));
            }
            // SAFETY: NSWindowDelegate windowDidResignKey: is void(NSNotification*); boundary catches unwind.
      #[unsafe(method(windowDidResignKey:))]
            fn resigned_key(&self, _n: &NSNotification) {
                boundary(|| disarm(self.mtm()));
            }
            // SAFETY: NSWindowDelegate windowShouldClose: is BOOL(NSWindow*); boundary catches unwind.
      #[unsafe(method(windowShouldClose:))]
            fn should_close(&self, _window: &NSWindow) -> bool {
                boundary(|| cancel_current(self.mtm()));
                false
            }
        }
    );
    fn now() -> u64 {
        STATE.with(|s| s.borrow().clock.elapsed().as_millis().min(u128::from(u64::MAX)) as u64)
    }
    fn boundary(f: impl FnOnce()) {
        if catch_unwind(AssertUnwindSafe(f)).is_err() {
            fail_current();
        }
    }
    fn fail_current() {
        let _ = catch_unwind(AssertUnwindSafe(fail_current_inner));
    }
    fn fail_current_inner() {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let panel = STATE.with(|s| {
            let mut s = s.borrow_mut();
            let binding = s.panel.as_ref().map(|p| p.binding.clone());
            if let Some(b) = binding {
                s.presenter.invalidate(&b);
            }
            let n = s.clock.elapsed().as_millis() as u64;
            s.presenter.closed(n);
            s.panel.take()
        });
        if let Some(p) = panel {
            let _ = catch_unwind(AssertUnwindSafe(|| (p.callback)(Err(ReviewError::Stale))));
            defer_dispose(mtm, p);
        }
    }
    fn disarm(mtm: MainThreadMarker) {
        let facts = Facts {
            app_active: false,
            panel_key: false,
            visible: false,
            unobstructed_by_own_windows: false,
            content_revision: 0,
            fresh_press: false,
            released_prior_input: false,
            repeat: false,
            explicit_focus: false,
            source: Source::Unknown,
        };
        let n = now();
        STATE.with(|s| s.borrow_mut().presenter.observe(facts, n));
        let _ = mtm;
    }
    fn facts(mtm: MainThreadMarker, panel: &Panel, button: Option<&Button>) -> Facts {
        let app = NSApplication::sharedApplication(mtm);
        let current = app.currentEvent();
        let mut source = Source::Unknown;
        let mut fresh = false;
        let mut focused = false;
        if let Some(b) = button {
            let generation = b.ivars().generation.get();
            let control = b.ivars().control.get();
            if generation == panel.generation && AX.with(|m| m.get()) == Some((generation, control)) {
                source = Source::ExplicitAx;
                fresh = true;
                focused = b.ivars().focus.get();
            } else if let Some(event) = current {
                if event.r#type() == NSEventType::LeftMouseUp && event.windowNumber() == panel.window.windowNumber() {
                    source = Source::Pointer;
                    fresh = b.ivars().down.get().is_some_and(|t| {
                        t >= STATE
                            .with(|s| s.borrow().presenter.current().and_then(|r| r.armed_at()).unwrap_or(u64::MAX))
                    });
                } else if matches!(event.r#type(), NSEventType::KeyDown | NSEventType::KeyUp) {
                    source = Source::Keyboard;
                }
            }
        }
        let own_windows = app.windows();
        let key = app.keyWindow().is_some_and(|w| w.windowNumber() == panel.window.windowNumber());
        Facts {
            app_active: app.isActive(),
            panel_key: key && panel.window.isKeyWindow(),
            visible: panel.window.isVisible()
                && panel.window.occlusionState().contains(NSWindowOcclusionState::Visible),
            unobstructed_by_own_windows: key
                && !(0..own_windows.count()).any(|index| {
                    let w = own_windows.objectAtIndex(index);
                    if !w.isVisible()
                        || w.windowNumber() == panel.window.windowNumber()
                        || w.windowNumber() == panel.owner_number
                    {
                        return false;
                    }
                    let a = w.frame();
                    let b = panel.window.frame();
                    a.origin.x < b.origin.x + b.size.width
                        && a.origin.x + a.size.width > b.origin.x
                        && a.origin.y < b.origin.y + b.size.height
                        && a.origin.y + a.size.height > b.origin.y
                }),
            content_revision: panel.binding.revision,
            fresh_press: fresh,
            released_prior_input: NSEvent::pressedMouseButtons() == 0,
            repeat: false,
            explicit_focus: focused,
            source,
        }
    }
    fn observe(mtm: MainThreadMarker) {
        let f = STATE.with(|s| s.borrow().panel.as_ref().map(|p| facts(mtm, p, None)));
        if let Some(f) = f {
            let n = now();
            STATE.with(|s| s.borrow_mut().presenter.observe(f, n));
        }
    }
    fn activate(button: &Button) {
        if BUSY.with(|b| b.replace(true)) {
            return;
        }
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                BUSY.with(|b| b.set(false));
            }
        }
        let _guard = Guard;
        let mtm = button.mtm();
        let n = now();
        let selection = STATE.with(|s| {
            let state = s.borrow();
            let p = state.panel.as_ref()?;
            if button.ivars().generation.get() != p.generation {
                return None;
            }
            let index = button.ivars().control.get();
            let review = state.presenter.current()?;
            let f = facts(mtm, p, Some(button));
            let choice = if index == u64::MAX {
                Choice::Dismiss
            } else if index == u64::MAX - 1 {
                Choice::VisitRequestUrl
            } else {
                match &review.content {
                    Content::Consent { .. } => Choice::Continue,
                    Content::Delete { .. } => Choice::Delete,
                    Content::Link { .. } => Choice::OpenLink,
                    Content::Request(request) => {
                        let values = p
                            .inputs
                            .iter()
                            .map(|(name, input)| (name.clone(), input.stringValue().to_string()))
                            .collect::<Vec<_>>();
                        let accept =
                            request.choices.get(index as usize).is_some_and(|c| c.action.as_deref() == Some("accept"))
                                || request.choices.is_empty();
                        let fields =
                            if accept { rf_native_review::parse_fields(&review.content, &values).ok()? } else { None };
                        Choice::Index { index: index as usize, fields }
                    }
                }
            };
            Some((p.binding.clone(), choice, f))
        });
        if let Some((binding, choice, f)) = selection {
            let result = STATE.with(|s| s.borrow_mut().presenter.choose(&binding, choice, f, n));
            if let Ok(choice) = result {
                if matches!(choice, Choice::VisitRequestUrl) {
                    STATE.with(|s| {
                        deliver_outside_borrow(s, |state| state.panel.as_ref().map(|p| p.callback.clone()), Ok(choice))
                    });
                } else {
                    finish(mtm, Ok(choice));
                }
            }
        }
    }
    fn deliver_outside_borrow<T>(
        state: &RefCell<T>,
        select: impl FnOnce(&T) -> Option<Callback>,
        result: Result<Choice, ReviewError>,
    ) {
        let callback = {
            let state = state.borrow();
            select(&state)
        };
        if let Some(callback) = callback {
            callback(result);
        }
    }
    fn deliver_terminal(callback: &Callback, result: Result<Choice, ReviewError>) -> bool {
        catch_unwind(AssertUnwindSafe(|| callback(result))).is_ok()
    }
    fn finish(mtm: MainThreadMarker, result: Result<Choice, ReviewError>) {
        let p = STATE.with(|s| {
            let mut s = s.borrow_mut();
            let n = s.clock.elapsed().as_millis() as u64;
            s.presenter.closed(n);
            s.panel.take()
        });
        if let Some(p) = p {
            // Never invoke a terminal callback twice, even when it panics after delivery.
            deliver_terminal(&p.callback, result);
            defer_dispose(mtm, p);
        }
    }
    fn cancel_current(mtm: MainThreadMarker) {
        let b = STATE.with(|s| s.borrow().panel.as_ref().map(|p| p.binding.clone()));
        if let Some(b) = b {
            STATE.with(|s| s.borrow_mut().presenter.invalidate(&b));
            finish(mtm, Ok(Choice::Dismiss));
        }
    }
    fn defer_dispose(_mtm: MainThreadMarker, p: Panel) {
        // Hide immediately in any run-loop mode. Only ownership release is delayed.
        p.window.setDelegate(None);
        p.window.orderOut(None);
        let delegate = p.delegate.clone();
        RETIRED.with(|retired| {
            let mut retired = retired.borrow_mut();
            assert!(retired.is_none(), "single retired panel");
            *retired = Some(p);
        });
        // SAFETY: NSObject's delayed perform retains the delegate until a later run-loop turn.
        // The fixed selector exists above, accepts nil, and returns void. No Button action,
        // RefCell borrow or BUSY/AX scope remains on the stack when disposal runs.
        unsafe {
            let _: () = msg_send![&*delegate, performSelector: sel!(rfReviewDispose:),
                withObject: None::<&NSObject>, afterDelay: 0.0f64];
        }
    }
    fn dispose(_mtm: MainThreadMarker, mut p: Panel) {
        for b in &p.buttons {
            // SAFETY: Clear weak target before releasing any retained target/control.
            unsafe {
                b.setTarget(None);
            }
            // SAFETY: Clearing a selector cannot invoke it; target is already nil.
            unsafe {
                b.setAction(None);
            }
        }
        p.window.setDelegate(None);
        p.window.orderOut(None);
        p.window.close();
        for (_, input) in &p.inputs {
            input.setStringValue(&NSString::from_str(""));
        }
        p.buttons.clear();
        p.inputs.clear();
        drop(p.delegate);
        drop(p.window);
    }
    fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
    }
    fn add(parent: &NSView, child: &NSView) {
        // Both retained views are main-thread-owned for at least the insertion lifetime.
        parent.addSubview(child);
    }
    fn button(mtm: MainThreadMarker, label: &str, generation: u64, control: u64, frame: NSRect) -> Retained<Button> {
        let allocated = Button::alloc(mtm).set_ivars(ButtonIvars::default());
        // SAFETY: NSButton initWithFrame preserves the allocated subclass and initializes it once.
        let b: Retained<Button> = unsafe { msg_send![super(allocated),initWithFrame:frame] };
        b.ivars().generation.set(generation);
        b.ivars().control.set(control);
        b.setTitle(&NSString::from_str(label));
        b.setKeyEquivalent(&NSString::from_str(""));
        // SAFETY: Button retains itself through Panel; action never outlives that owner.
        unsafe {
            b.setTarget(Some(&b));
        }
        // SAFETY: Fixed selector signature is defined in Button, takes the sender and returns void.
        unsafe {
            b.setAction(Some(sel!(rfReviewActivate:)));
        }
        b
    }
    pub fn open(
        mtm: MainThreadMarker,
        binding: Binding,
        content: Content,
        callback: Box<dyn Fn(Result<Choice, ReviewError>)>,
    ) -> Result<bool, ReviewError> {
        if RETIRED.with(|p| p.borrow().is_some()) {
            return Err(ReviewError::Busy);
        }
        let app = NSApplication::sharedApplication(mtm);
        if !app.isActive() {
            return Err(ReviewError::NotArmed);
        }
        let owner = app.mainWindow().filter(|w| w.isKeyWindow() && w.isVisible()).ok_or(ReviewError::NotArmed)?;
        let n = now();
        let fresh = STATE.with(|s| s.borrow_mut().presenter.open(binding.clone(), content.clone(), n))?;
        if !fresh {
            return Ok(false);
        }
        let generation = STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.next = s.next.checked_add(1).ok_or(ReviewError::Stale)?;
            Ok(s.next)
        })?;
        let result = catch_unwind(AssertUnwindSafe(|| {
            // MainThreadMarker and NSPanel retain ownership; releasedWhenClosed is disabled next.
            let window = NSPanel::initWithContentRect_styleMask_backing_defer(
                NSPanel::alloc(mtm),
                rect(0., 0., 760., 680.),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            );
            // SAFETY: Panel owns a Retained; prevent AppKit releasing it on close.
            unsafe {
                window.setReleasedWhenClosed(false);
            }
            window.setTitle(&NSString::from_str("RF Code · Native review"));
            let root = window.contentView().expect("panel content");
            let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), rect(16., 280., 728., 370.));
            scroll.setHasVerticalScroller(true);
            let text = NSTextView::initWithFrame(NSTextView::alloc(mtm), rect(0., 0., 700., 370.));
            text.setEditable(false);
            text.setSelectable(true);
            text.setString(&NSString::from_str(&rf_native_review::description(&content)));
            scroll.setDocumentView(Some(&text));
            add(&root, &scroll);
            let field_specs = rf_native_review::fields(&content);
            let labels = match &content {
                Content::Consent { .. } => vec!["Continue".to_string()],
                Content::Link { .. } => vec!["Open link".to_string()],
                Content::Delete { .. } => vec!["Delete".to_string()],
                Content::Request(r) => {
                    if r.choices.is_empty() && r.form {
                        vec!["Submit".into()]
                    } else {
                        r.choices.iter().map(|c| c.label.clone()).collect()
                    }
                }
            };
            let height = (field_specs.len() * 100 + labels.len() * 42 + 62).max(180) as f64;
            let doc = NSView::initWithFrame(NSView::alloc(mtm), rect(0., 0., 700., height));
            let controls = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), rect(16., 60., 728., 210.));
            controls.setHasVerticalScroller(true);
            controls.setDocumentView(Some(&doc));
            add(&root, &controls);
            let mut inputs = Vec::new();
            let mut y = height - 70.;
            for field in field_specs {
                let label = NSTextField::labelWithString(&NSString::from_str(&field.label), mtm);
                label.setFrame(rect(0., y, 680., 60.));
                add(&doc, &label);
                y -= 28.;
                let input: Retained<NSTextField> = if field.secret {
                    NSSecureTextField::initWithFrame(NSSecureTextField::alloc(mtm), rect(0., y, 680., 26.)).into_super()
                } else {
                    NSTextField::initWithFrame(NSTextField::alloc(mtm), rect(0., y, 680., 26.))
                };
                add(&doc, &input);
                inputs.push((field.name, input));
                y -= 72.;
            }
            let mut buttons = Vec::new();
            if matches!(&content,Content::Request(r) if matches!(&r.ask,rf_code_state::CodexAsk::Mcp(m) if matches!(m.mode,rf_code_state::McpMode::Url{..})))
            {
                let open = button(mtm, "Open link", generation, u64::MAX - 1, rect(0., y, 680., 32.));
                add(&doc, &open);
                buttons.push(open);
                y -= 42.;
            }
            for (i, label) in labels.iter().enumerate() {
                let b = button(mtm, label, generation, i as u64, rect(0., y, 680., 32.));
                add(&doc, &b);
                buttons.push(b);
                y -= 42.;
            }
            let cancel = button(mtm, "Dismiss", generation, u64::MAX, rect(16., 14., 180., 32.));
            add(&root, &cancel);
            window.setInitialFirstResponder(Some(&cancel));
            buttons.push(cancel);
            let allocated = Delegate::alloc(mtm).set_ivars(());
            // SAFETY: Matching NSObject initializer, exactly once for this allocated delegate.
            let delegate: Retained<Delegate> = unsafe { msg_send![super(allocated), init] };
            window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            let parent = owner.frame();
            let mouse = NSEvent::mouseLocation();
            let x = parent.origin.x + (parent.size.width - 760.) / 2.;
            let mut y = parent.origin.y + (parent.size.height - 680.) / 2.;
            if mouse.x >= x && mouse.x <= x + 760. && mouse.y >= y && mouse.y <= y + 280. {
                y += 300.;
            }
            window.setFrameOrigin(NSPoint::new(x, y));
            let panel = Panel {
                window,
                delegate,
                buttons,
                inputs,
                binding,
                owner_number: owner.windowNumber(),
                callback: Rc::from(callback),
                generation,
            };
            let w = panel.window.clone();
            STATE.with(|s| s.borrow_mut().panel = Some(panel));
            w.makeKeyAndOrderFront(None);
            observe(mtm);
            true
        }));
        if result.is_err() {
            fail_current();
            return Err(ReviewError::Stale);
        }
        Ok(true)
    }
    /// Native recovery changes only the actual owner, not request identity or deadline.
    pub fn rebind_owner(mtm: MainThreadMarker) -> bool {
        let app = NSApplication::sharedApplication(mtm);
        let owner = app.mainWindow().filter(|w| w.isVisible() && w.isKeyWindow());
        let Some(owner) = owner else {
            fail_current();
            return false;
        };
        let window = STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.presenter.owner_replaced();
            state.panel.as_mut().map(|p| {
                p.owner_number = owner.windowNumber();
                p.window.clone()
            })
        });
        if let Some(window) = window {
            window.makeKeyAndOrderFront(None);
            observe(mtm); // New 600ms interval, same binding/content and original deadline.
        }
        true
    }
    pub fn close(mtm: MainThreadMarker, binding: &Binding) {
        let matches = STATE.with(|s| s.borrow().panel.as_ref().is_some_and(|p| &p.binding == binding));
        if matches {
            STATE.with(|s| s.borrow_mut().presenter.invalidate(binding));
            let p = STATE.with(|s| {
                let mut s = s.borrow_mut();
                let n = s.clock.elapsed().as_millis() as u64;
                s.presenter.closed(n);
                s.panel.take()
            });
            if let Some(p) = p {
                defer_dispose(mtm, p);
            }
        }
    }
    #[cfg(test)]
    mod callback_tests {
        use super::*;
        #[test]
        fn a_panicking_terminal_callback_is_not_invoked_again() {
            let count = Rc::new(Cell::new(0));
            let calls = count.clone();
            let callback: Callback = Rc::new(move |_| {
                calls.set(calls.get() + 1);
                panic!("synthetic callback panic")
            });
            assert!(!deliver_terminal(&callback, Err(ReviewError::Stale)));
            assert_eq!(count.get(), 1);
        }
        #[test]
        fn visit_callback_can_reenter_and_mutably_borrow_state() {
            let state = Rc::new(RefCell::new(0));
            let target = state.clone();
            let callback: Callback = Rc::new(move |_| {
                *target.borrow_mut() += 1;
            });
            deliver_outside_borrow(&state, |_| Some(callback.clone()), Ok(Choice::VisitRequestUrl));
            assert_eq!(*state.borrow(), 1);
        }
    }
}
#[cfg(target_os = "macos")]
pub use macos::{close, open, rebind_owner};
#[cfg(target_os = "macos")]
pub use objc2_foundation::MainThreadMarker;

#[cfg(all(test, target_os = "macos"))]
mod thread_tests {
    #[test]
    fn worker_cannot_acquire_main_thread_capability() {
        assert!(std::thread::spawn(|| super::MainThreadMarker::new().is_none()).join().unwrap());
    }
}
