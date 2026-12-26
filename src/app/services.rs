//! The entries in Finder's right-click menu. macOS calls them Services, and finds them through
//! `NSServices` in `Info.plist`.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSPasteboard};
use objc2_foundation::{NSArray, NSObject, NSString, NSURL};

use super::{Request, Sender};

define_class!(
    // SAFETY: `NSObject` can be subclassed, and nothing here needs `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BoomzipServices"]
    #[ivars = Sender]
    struct Services;

    // The names are those of `NSMessage` in `Info.plist`.
    impl Services {
        #[unsafe(method(extractFiles:userData:error:))]
        fn extract(&self, board: &NSPasteboard, _data: Option<&NSString>, _error: *mut AnyObject) {
            self.send(Request::Extract, board);
        }

        #[unsafe(method(compressFiles:userData:error:))]
        fn compress(&self, board: &NSPasteboard, _data: Option<&NSString>, _error: *mut AnyObject) {
            self.send(Request::Compress, board);
        }
    }
);

impl Services {
    fn send(&self, request: Request, board: &NSPasteboard) {
        let _ = self.ivars().unbounded_send((request, files_on(board)));
    }
}

pub fn files_on(board: &NSPasteboard) -> Vec<PathBuf> {
    let classes = NSArray::from_slice(&[NSURL::class()]);
    // SAFETY: `NSURL` can be read from a pasteboard, and there are no options.
    let found = unsafe { board.readObjectsForClasses_options(&classes, None) };
    let urls = found.into_iter().flatten();
    let paths = urls.filter_map(|url| url.downcast::<NSURL>().ok()?.to_file_path());
    paths.collect()
}

thread_local! {
    static SERVICES: RefCell<Option<Retained<Services>>> = const { RefCell::new(None) };
}

/// Requests go to `sender` from now on.
pub fn offer(sender: Sender) {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let this = Services::alloc(main).set_ivars(sender);
    // SAFETY: `init` is the designated initializer of `NSObject`.
    let services: Retained<Services> = unsafe { msg_send![super(this), init] };
    // SAFETY: it has the methods that `Info.plist` names.
    unsafe { NSApplication::sharedApplication(main).setServicesProvider(Some(&services)) };
    SERVICES.set(Some(services));
}
