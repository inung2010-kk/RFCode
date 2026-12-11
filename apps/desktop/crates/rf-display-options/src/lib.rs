//! macOS accessibility display options for the RF Code window (ATLAS G3-2, decision iii).
//!
//! The window is translucent only while neither *Reduce transparency* nor *Increase contrast* is
//! on. This crate reads the two options from `NSWorkspace` and reports their changes from
//! `NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification`: the system calls us when the
//! user flips a switch in System Settings, so nothing is polled.
//!
//! It is the only desktop crate allowed `unsafe`, and it uses only the `objc2` crates and versions
//! already in the desktop `Cargo.lock` (through GPUI). The `unsafe` here is calling Objective-C
//! methods whose signatures `objc2-app-kit` / `objc2-foundation` generated from Apple's headers.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

/// The two display options that turn translucency off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayOptions {
    /// System Settings › Accessibility › Display › Reduce transparency.
    pub reduce_transparency: bool,
    /// System Settings › Accessibility › Display › Increase contrast.
    pub increase_contrast: bool,
}

impl DisplayOptions {
    /// The window must be opaque, whatever the user chose in the View menu.
    pub fn force_opaque(self) -> bool {
        self.reduce_transparency || self.increase_contrast
    }
}

/// The options now. Cheap: two property reads on the shared workspace.
pub fn current() -> DisplayOptions {
    platform::current()
}

/// The local time zone's offset from UTC now, in seconds (east positive), from
/// `NSTimeZone.localTimeZone`. For "today" and dates in the conversation list; 0 off macOS.
pub fn utc_offset_seconds() -> i64 {
    platform::utc_offset_seconds()
}

/// Watches for option changes while it lives; dropping it unregisters the observer and ends
/// [`Changes::changed`]. Create and drop it on the main thread (it owns an AppKit observer).
pub struct Watch {
    signal: Arc<Signal>,
    /// `None` only inside `drop`, which unregisters it before closing the signal.
    observer: Option<platform::Observer>,
}

impl Watch {
    /// Registers the observer. The returned [`Changes`] can move into an async task.
    pub fn start() -> (Watch, Changes) {
        let signal = Arc::new(Signal::default());
        let notify = signal.clone();
        let observer = platform::Observer::register(Box::new(move || notify.raise()));
        (Watch { signal: signal.clone(), observer: Some(observer) }, Changes { signal })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Unregister first, so no notification can raise the signal after it closed (GUARD3 G3-L2).
        drop(self.observer.take());
        self.signal.close();
    }
}

/// The receiving end of a [`Watch`]. One consumer: [`Changes::changed`] takes `&mut self`, so two
/// futures can never share (and overwrite) the single waker slot (GUARD3 G3-L2).
pub struct Changes {
    signal: Arc<Signal>,
}

impl Changes {
    /// Resolves to `true` after the options changed (several changes since the last call count as
    /// one), or `false` once the [`Watch`] is dropped. Read [`current`] after `true`.
    pub fn changed(&mut self) -> Next<'_> {
        Next { signal: &self.signal }
    }
}

/// Future returned by [`Changes::changed`].
pub struct Next<'a> {
    signal: &'a Signal,
}

impl Future for Next<'_> {
    type Output = bool;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<bool> {
        let mut state = self.signal.lock();
        if state.pending {
            state.pending = false;
            Poll::Ready(true)
        } else if state.closed {
            Poll::Ready(false)
        } else {
            state.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

#[derive(Default)]
struct Signal {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    pending: bool,
    closed: bool,
    waker: Option<Waker>,
}

impl Signal {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn raise(&self) {
        let waker = {
            let mut state = self.lock();
            state.pending = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn close(&self) {
        let waker = {
            let mut state = self.lock();
            state.closed = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSWorkspace, NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification};
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSObject};

    use super::DisplayOptions;

    pub fn utc_offset_seconds() -> i64 {
        use objc2::runtime::AnyObject;
        use objc2::{class, msg_send, msg_send_id};
        // SAFETY: `+[NSTimeZone localTimeZone]` takes no arguments and returns an NSTimeZone
        // (Foundation, macOS 10.0+) that the caller does not own (autoreleased, Cocoa naming
        // rules). `msg_send_id!` applies the matching retain semantics for that selector: it
        // retains the result and checks it is non-null before making the `Retained`, so `zone`
        // owns a valid reference. `-secondsFromGMT` takes no arguments and returns NSInteger
        // (isize). NSTimeZone is immutable and thread-safe.
        let seconds: isize = unsafe {
            let zone: Retained<AnyObject> = msg_send_id![class!(NSTimeZone), localTimeZone];
            msg_send![&*zone, secondsFromGMT]
        };
        seconds as i64
    }

    pub fn current() -> DisplayOptions {
        // SAFETY: `sharedWorkspace` is a class method returning the retained singleton; the two
        // `accessibilityDisplayShould…` getters take no arguments and return BOOL, as declared in
        // NSAccessibility.h (macOS 10.10+). NSWorkspace is documented as usable from any thread.
        unsafe {
            let workspace = NSWorkspace::sharedWorkspace();
            DisplayOptions {
                reduce_transparency: workspace.accessibilityDisplayShouldReduceTransparency(),
                increase_contrast: workspace.accessibilityDisplayShouldIncreaseContrast(),
            }
        }
    }

    /// One block observer on the workspace notification center; removed on drop.
    pub struct Observer {
        center: Retained<NSNotificationCenter>,
        token: Retained<NSObject>,
    }

    impl Observer {
        pub fn register(on_change: Box<dyn Fn() + Send + Sync>) -> Self {
            let block = RcBlock::new(move |_: NonNull<NSNotification>| on_change());
            // SAFETY: the notification name is an AppKit constant (a static NSString, valid for
            // the process). `addObserverForName:object:queue:usingBlock:` copies the block, so the
            // local `RcBlock` may drop at the end of this scope; the closure owns only an
            // `Arc`-shared, thread-safe signal, so running it on any queue is sound. The returned
            // token is kept until `drop` removes it.
            unsafe {
                let center = NSWorkspace::sharedWorkspace().notificationCenter();
                let token = center.addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                    None,
                    None,
                    &block,
                );
                Observer { center, token }
            }
        }
    }

    impl Drop for Observer {
        fn drop(&mut self) {
            // SAFETY: `token` is the object `addObserverForName:…` returned for this center;
            // removing it once is the documented way to unregister a block observer.
            unsafe { self.center.removeObserver(&self.token) };
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::DisplayOptions;

    pub fn utc_offset_seconds() -> i64 {
        0
    }

    pub fn current() -> DisplayOptions {
        DisplayOptions::default()
    }

    pub struct Observer;

    impl Observer {
        pub fn register(_: Box<dyn Fn() + Send + Sync>) -> Self {
            Observer
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_offset_is_a_real_zone() {
        // Every zone in use is within UTC-12..UTC+14.
        let offset = utc_offset_seconds();
        assert!((-12 * 3600..=14 * 3600).contains(&offset), "{offset}");
    }
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Wake;

    struct CountWake(AtomicUsize);
    impl Wake for CountWake {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn poll(changes: &mut Changes, wake: &Arc<CountWake>) -> Poll<bool> {
        let waker = Waker::from(wake.clone());
        let mut cx = Context::from_waker(&waker);
        let mut next = changes.changed();
        Pin::new(&mut next).poll(&mut cx)
    }

    #[test]
    fn either_option_forces_opaque() {
        assert!(!DisplayOptions::default().force_opaque());
        assert!(DisplayOptions { reduce_transparency: true, increase_contrast: false }.force_opaque());
        assert!(DisplayOptions { reduce_transparency: false, increase_contrast: true }.force_opaque());
    }

    #[test]
    fn changes_coalesce_wake_and_end_on_drop() {
        let wake = Arc::new(CountWake(AtomicUsize::new(0)));
        let (watch, mut changes) = Watch::start();
        assert_eq!(poll(&mut changes, &wake), Poll::Pending);
        watch.signal.raise();
        watch.signal.raise();
        assert_eq!(wake.0.load(Ordering::SeqCst), 1, "the parked task is woken once");
        assert_eq!(poll(&mut changes, &wake), Poll::Ready(true));
        assert_eq!(poll(&mut changes, &wake), Poll::Pending, "two changes are one");
        drop(watch);
        assert_eq!(wake.0.load(Ordering::SeqCst), 2, "drop wakes the task to end it");
        assert_eq!(poll(&mut changes, &wake), Poll::Ready(false));
    }

    #[test]
    fn current_reads_without_panicking() {
        let _ = current();
    }
}
