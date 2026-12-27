//! The contrast themes of Windows, for people who need the colors they chose there.

use std::ffi::c_void;

use boomdesign::Theme;
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui::{Context, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT,
    GetSysColor,
};
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SPI_GETHIGHCONTRAST, SystemParametersInfoW, WM_NCDESTROY, WM_SETTINGCHANGE, WM_SYSCOLORCHANGE,
    WM_THEMECHANGED,
};

/// The colors of the theme, if one is on.
pub fn theme() -> Option<Theme> {
    let mut found = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        dwFlags: 0,
        lpszDefaultScheme: std::ptr::null_mut(),
    };
    let place = (&raw mut found).cast::<c_void>();
    // SAFETY: Windows fills the structure, which says how large it is.
    let known = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, found.cbSize, place, 0) };
    if known == 0 || found.dwFlags & HCF_HIGHCONTRASTON == 0 {
        return None;
    }
    // SAFETY: takes and gives plain numbers. Red is in the lowest byte.
    let color = |which| unsafe { GetSysColor(which) }.swap_bytes() >> 8;
    Some(Theme {
        ground: color(COLOR_WINDOW),
        text: color(COLOR_WINDOWTEXT),
        marked: color(COLOR_HIGHLIGHT),
        on_marked: color(COLOR_HIGHLIGHTTEXT),
        gray: color(COLOR_GRAYTEXT),
    })
}

/// Which of the window's listeners this is. Any number would do.
const LISTENER: usize = 0x62_7a;

/// Draws `window` again when the theme changes. GPUI only notices when light becomes dark or the
/// other way around, but a dark theme can follow on a dark look.
pub fn follow<T: 'static>(window: &Window, cx: &mut Context<T>) {
    let handle = HasWindowHandle::window_handle(window).map(|handle| handle.as_raw());
    // There is no real window in tests.
    let Ok(RawWindowHandle::Win32(handle)) = handle else {
        return;
    };
    // SAFETY: the window is there and belongs to this thread.
    let Some(mut changes) = (unsafe { changes_of(handle.hwnd.get() as HWND) }) else {
        return;
    };
    cx.spawn(async move |this, cx| {
        while changes.next().await.is_some() {
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        }
    })
    .detach();
}

/// Says each time when the colors may have changed, until the window ends.
///
/// # Safety
/// `window` has to be a window of this thread.
unsafe fn changes_of(window: HWND) -> Option<UnboundedReceiver<()>> {
    let (sender, changes) = unbounded();
    let sender = Box::into_raw(Box::new(sender));
    // SAFETY: `listen` gets the sender and frees it once, when the window ends. If it is never
    // called, that is done here.
    unsafe {
        if SetWindowSubclass(window, Some(listen), LISTENER, sender as usize) == 0 {
            drop(Box::from_raw(sender));
            return None;
        }
    }
    Some(changes)
}

/// Hears everything that Windows tells the window, and passes it on.
unsafe extern "system" fn listen(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    sender: usize,
) -> LRESULT {
    let sender = sender as *mut UnboundedSender<()>;
    match message {
        WM_SYSCOLORCHANGE | WM_THEMECHANGED | WM_SETTINGCHANGE => {
            // SAFETY: it is there until WM_NCDESTROY, and only borrowed on this thread.
            let _ = unsafe { &*sender }.unbounded_send(());
        }
        WM_NCDESTROY => {
            // SAFETY: the last message of a window. Nobody gets the sender after this.
            unsafe {
                RemoveWindowSubclass(window, Some(listen), LISTENER);
                drop(Box::from_raw(sender));
            }
        }
        _ => {}
    }
    // SAFETY: the same values that came in.
    unsafe { DefSubclassProc(window, message, w, l) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::channel::mpsc::TryRecvError;

    /// Computers that run tests have no contrast theme, but Windows has to understand the question.
    #[test]
    fn windows_is_asked_in_the_right_way() {
        let mut found = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            dwFlags: 0,
            lpszDefaultScheme: std::ptr::null_mut(),
        };
        let place = (&raw mut found).cast::<c_void>();
        // SAFETY: as in `theme`.
        let known = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, found.cbSize, place, 0) };
        assert_ne!(known, 0);
        assert_eq!(theme().is_some(), found.dwFlags & HCF_HIGHCONTRASTON != 0);
    }

    #[test]
    fn a_window_hears_of_new_colors_until_it_ends() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SendMessageW, WM_NULL,
        };
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let none = std::ptr::null_mut;
        // SAFETY: a plain window of a class that Windows brings, never shown, and used and ended
        // on this thread.
        unsafe {
            let empty = std::ptr::null();
            let window = CreateWindowExW(
                0,
                class.as_ptr(),
                empty,
                0,
                0,
                0,
                9,
                9,
                none(),
                none(),
                none(),
                empty.cast(),
            );
            assert!(!window.is_null());
            let mut changes = changes_of(window).unwrap();
            SendMessageW(window, WM_NULL, 0, 0);
            assert!(changes.try_recv().is_err(), "nothing has changed");
            for message in [WM_SYSCOLORCHANGE, WM_THEMECHANGED, WM_SETTINGCHANGE] {
                SendMessageW(window, message, 0, 0);
                assert_eq!(changes.try_recv(), Ok(()));
            }
            assert_ne!(DestroyWindow(window), 0);
            assert_eq!(changes.try_recv(), Err(TryRecvError::Closed));
        }
    }
}
