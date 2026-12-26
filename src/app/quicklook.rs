//! Quick Look, the preview that Finder shows for the space bar. Only on macOS.
//!
//! The panel asks the window's responder chain who controls it, so a small object joins that chain.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::path::Path;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSEvent, NSEventType, NSResponder, NSWindow};
use objc2_foundation::NSURL;

#[link(name = "Quartz", kind = "framework")]
unsafe extern "C" {}

struct State {
    file: RefCell<Option<Retained<NSURL>>>,
    /// The window that the panel belongs to.
    window: RefCell<Option<Retained<NSWindow>>>,
}

define_class!(
    // SAFETY: `NSResponder` can be subclassed, and nothing here needs `Drop`.
    #[unsafe(super(NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[name = "BoomzipPreviewController"]
    #[ivars = State]
    struct Controller;

    // The signatures are those of `QLPreviewPanelController`, `QLPreviewPanelDataSource` and
    // `QLPreviewPanelDelegate`.
    impl Controller {
        #[unsafe(method(acceptsPreviewPanelControl:))]
        fn accepts(&self, _panel: &AnyObject) -> Bool {
            Bool::YES
        }

        #[unsafe(method(beginPreviewPanelControl:))]
        fn begin(&self, panel: &AnyObject) {
            let me: &AnyObject = self;
            // SAFETY: both take any object. The controller lives as long as the app.
            unsafe {
                let () = msg_send![panel, setDataSource: me];
                let () = msg_send![panel, setDelegate: me];
            }
        }

        #[unsafe(method(endPreviewPanelControl:))]
        fn end(&self, panel: &AnyObject) {
            let nobody: Option<&AnyObject> = None;
            // SAFETY: as above.
            unsafe {
                let () = msg_send![panel, setDataSource: nobody];
                let () = msg_send![panel, setDelegate: nobody];
            }
        }

        #[unsafe(method(numberOfPreviewItemsInPreviewPanel:))]
        fn count(&self, _panel: &AnyObject) -> isize {
            self.ivars().file.borrow().is_some().into()
        }

        // `NSURL` is a `QLPreviewItem`.
        #[unsafe(method_id(previewPanel:previewItemAtIndex:))]
        fn item(&self, _panel: &AnyObject, _index: isize) -> Option<Retained<NSURL>> {
            self.ivars().file.borrow().clone()
        }

        /// The arrow keys still move through the list.
        #[unsafe(method(previewPanel:handleEvent:))]
        fn handle(&self, _panel: &AnyObject, event: &NSEvent) -> Bool {
            const UP: u16 = 126;
            const DOWN: u16 = 125;
            if event.r#type() != NSEventType::KeyDown || !matches!(event.keyCode(), UP | DOWN) {
                return Bool::NO;
            }
            let window = self.ivars().window.borrow().clone();
            let Some(first) = window.and_then(|window| window.firstResponder()) else {
                return Bool::NO;
            };
            first.keyDown(event);
            Bool::YES
        }
    }
);

thread_local! {
    static CONTROLLER: RefCell<Option<Retained<Controller>>> = const { RefCell::new(None) };
}

fn controller(main: MainThreadMarker) -> Retained<Controller> {
    CONTROLLER.with_borrow_mut(|kept| {
        let make = || {
            let state = State {
                file: RefCell::new(None),
                window: RefCell::new(None),
            };
            let this = Controller::alloc(main).set_ivars(state);
            // SAFETY: `init` is the designated initializer of `NSResponder`.
            unsafe { msg_send![super(this), init] }
        };
        kept.get_or_insert_with(make).clone()
    })
}

fn panel() -> Option<Retained<AnyObject>> {
    // SAFETY: a class method without arguments that returns the one panel there is.
    unsafe { msg_send![class!(QLPreviewPanel), sharedPreviewPanel] }
}

/// Shows a file in the panel. Returns false if that isn't possible.
pub fn show(path: &Path) -> bool {
    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    let Some(file) = NSURL::from_file_path(path) else {
        return false;
    };
    let controller = controller(main);
    controller.ivars().file.replace(Some(file));
    let Some(panel) = panel() else { return false };
    if is_open() {
        // SAFETY: takes nothing, returns nothing.
        unsafe {
            let () = msg_send![&*panel, reloadData];
        }
        return true;
    }
    let Some(window) = NSApplication::sharedApplication(main).keyWindow() else {
        return false;
    };
    // SAFETY: the controller is never freed, so the chain can point to it.
    unsafe {
        let next = window.nextResponder();
        let me: &NSResponder = &controller;
        if !next.as_deref().is_some_and(|next| std::ptr::eq(next, me)) {
            controller.setNextResponder(next.as_deref());
            window.setNextResponder(Some(me));
        }
    }
    controller.ivars().window.replace(Some(window));
    let nobody: Option<&AnyObject> = None;
    // SAFETY: the standard way to show a window.
    unsafe {
        let () = msg_send![&*panel, makeKeyAndOrderFront: nobody];
    }
    true
}

pub fn is_open() -> bool {
    // SAFETY: neither call takes anything, and both return a BOOL.
    unsafe {
        let exists: bool = msg_send![class!(QLPreviewPanel), sharedPreviewPanelExists];
        exists && panel().is_some_and(|panel| msg_send![&*panel, isVisible])
    }
}

pub fn close() {
    let nobody: Option<&AnyObject> = None;
    if is_open()
        && let Some(panel) = panel()
    {
        // SAFETY: the standard way to hide a window.
        unsafe {
            let () = msg_send![&*panel, orderOut: nobody];
        }
    }
    if let Some(main) = MainThreadMarker::new() {
        // Lets go of the window.
        controller(main).ivars().window.replace(None);
    }
}

/// Presses a key in whichever window of this app is in front, the panel included.
#[cfg(debug_assertions)]
pub fn press(code: u16, text: &str) {
    use objc2_app_kit::NSEventModifierFlags;
    use objc2_foundation::{NSPoint, NSString};

    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main);
    let window = app.keyWindow().map_or(0, |window| window.windowNumber());
    let text = NSString::from_str(text);
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind, NSPoint::ZERO, NSEventModifierFlags::empty(), 0.0, window, None, &text, &text, false, code,
        );
        if let Some(event) = event {
            app.postEvent_atStart(&event, false);
        }
    }
}
