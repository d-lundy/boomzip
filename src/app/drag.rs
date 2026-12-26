//! Dragging files out to other programs, where GPUI can't: on Windows, and on Linux. With
//! Wayland, GPUI could, but without a picture at the pointer.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{App, Bounds, Context, Pixels, Point, Window};

use super::view::Shell;

/// How long after a drag its files are forgotten.
const FORGET_AFTER: Duration = Duration::from_millis(100);

#[cfg(target_os = "linux")]
fn incoming() -> Vec<PathBuf> {
    let list = x11::incoming().unwrap_or_default();
    let list = String::from_utf8_lossy(&list);
    list.lines().filter_map(super::file_path).collect()
}

#[cfg(not(target_os = "linux"))]
fn incoming() -> Vec<PathBuf> {
    Vec::new()
}

/// Whether GPUI leaves this to us.
fn is_needed(cx: &App) -> bool {
    cfg!(windows) || cfg!(target_os = "linux") && matches!(cx.compositor_name(), "X11" | "Wayland")
}

/// What happens to the drag that is going on.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Way {
    #[default]
    Inside,
    /// It left the window, but the files were not ready.
    TooEarly,
    /// The system has it, until the button is released.
    Outside,
}

/// Has to know of the press before a drag begins.
pub fn follow_mouse<E: gpui::InteractiveElement>(root: E) -> E {
    #[cfg(target_os = "linux")]
    let root = root.on_mouse_move(|_, window, cx| {
        if cx.compositor_name() == "Wayland" {
            wayland::follow_mouse(window);
        }
    });
    root
}

impl Shell {
    /// Reads the files that another program drags over the window. On X11, GPUI takes the first
    /// form it can read, which may not be the list of files, and only 4 KB of it.
    pub fn read_incoming(&mut self, cx: &mut Context<Self>) {
        if self.files.incoming.is_some() || cx.compositor_name() != "X11" {
            return;
        }
        let read = cx.background_executor().spawn(async { incoming() });
        self.files.incoming = Some(read);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FORGET_AFTER).await;
                // The next drag brings other files.
                let is_there = this.update(cx, |this, cx| {
                    if !cx.has_active_drag() {
                        this.files.incoming = None;
                    }
                    this.files.incoming.is_some()
                });
                if !is_there.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    pub fn is_dragging_out(&self) -> bool {
        self.files.way == Way::Outside
    }

    /// Follows the pointer, and gives the files to the system when it leaves the window.
    pub fn drag_moved(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if !is_needed(cx) || self.files.way == Way::Outside {
            return;
        }
        if Bounds::new(Point::default(), window.viewport_size()).contains(&at) {
            self.files.way = Way::Inside;
            return;
        }
        // Waiting for the files again with every move would make the window stand still.
        if self.files.way == Way::Inside {
            self.files.way = Way::TooEarly;
            if let Some(paths) = self.dragged_files() {
                start(self, paths, at, window, cx);
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn start(_: &mut Shell, _: Vec<PathBuf>, _: Point<Pixels>, _: &mut Window, _: &mut Context<Shell>) {
}

#[cfg(windows)]
fn start(
    shell: &mut Shell,
    paths: Vec<PathBuf>,
    position: Point<Pixels>,
    window: &mut Window,
    cx: &mut Context<Shell>,
) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = HasWindowHandle::window_handle(window).map(|handle| handle.as_raw());
    let Ok(RawWindowHandle::Win32(handle)) = handle else {
        return;
    };
    shell.files.way = Way::Outside;
    // Windows keeps the thread until the drag ends and handles the window's messages meanwhile,
    // so nothing of the app may be in use. That is the case between two steps of a task.
    cx.spawn_in(window, async move |this, cx| {
        // The window won't see the button being released.
        let _ = cx.update(|window, cx| window.dispatch_event(released(position), cx));
        shell::drag(handle.hwnd.get(), &paths);
        let _ = this.update(cx, |this, cx| {
            this.files.way = Way::Inside;
            cx.notify();
        });
    })
    .detach();
}

/// Everything here comes from the shell itself: the data, the picture at the pointer, and what
/// the keys do.
#[cfg(windows)]
pub mod shell {
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, IDropSource};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        BHID_DataObject, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
        SHParseDisplayName,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
    use windows::core::PCWSTR;

    /// What the shell calls a file. Freed when dropped.
    struct Item(*mut ITEMIDLIST);

    impl Drop for Item {
        fn drop(&mut self) {
            // SAFETY: it came from `SHParseDisplayName` and is freed only here.
            unsafe { ILFree(Some(self.0)) }
        }
    }

    /// The files as every program on Windows understands them.
    pub fn data(paths: &[PathBuf]) -> windows::core::Result<IDataObject> {
        let mut items = Vec::new();
        for path in paths {
            let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            let mut item = std::ptr::null_mut();
            // SAFETY: the path ends with zero, and `item` can be written.
            unsafe { SHParseDisplayName(PCWSTR(path.as_ptr()), None, &raw mut item, 0, None)? };
            items.push(Item(item));
        }
        let list: Vec<_> = items.iter().map(|item| item.0.cast_const()).collect();
        // SAFETY: all items are valid until the end of this function, and the array copies them.
        unsafe { SHCreateShellItemArrayFromIDLists(&list)?.BindToHandler(None, &BHID_DataObject) }
    }

    /// Returns when the button is released.
    pub fn drag(window: isize, paths: &[PathBuf]) {
        // SAFETY: these only return numbers.
        let is_pressed = unsafe {
            let is_swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
            let button = if is_swapped { VK_RBUTTON } else { VK_LBUTTON };
            GetAsyncKeyState(button.0.into()) < 0
        };
        // Without this, the files would land wherever the pointer is by now.
        if !is_pressed {
            return;
        }
        if let Ok(data) = data(paths) {
            // SAFETY: GPUI has prepared this thread for OLE. A window that is gone is an error.
            // The files are temporary, so they can only be copied.
            let _ = unsafe {
                let window = HWND(window as *mut _);
                SHDoDragDrop(Some(window), &data, None::<&IDropSource>, DROPEFFECT_COPY)
            };
        }
    }
}

#[cfg(target_os = "linux")]
fn start(
    shell: &mut Shell,
    paths: Vec<PathBuf>,
    position: Point<Pixels>,
    window: &mut Window,
    cx: &mut Context<Shell>,
) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    if cx.compositor_name() == "Wayland" {
        return start_on_wayland(shell, &paths, position, window, cx);
    }

    let handle = HasWindowHandle::window_handle(window).map(|handle| handle.as_raw());
    let Ok(RawWindowHandle::Xcb(handle)) = handle else {
        return;
    };
    shell.files.way = Way::Outside;
    let picture = shell.files.picture();
    let drag = cx
        .background_executor()
        .spawn(async move { x11::drag(handle.window.get(), &paths, picture.as_ref()) });
    cx.spawn(async move |this, cx| {
        // Without a connection there is nobody to drop anything on.
        let _ = drag.await;
        let _ = this.update(cx, |this, _| this.files.way = Way::Inside);
    })
    .detach();
}

#[cfg(target_os = "linux")]
fn start_on_wayland(
    shell: &mut Shell,
    paths: &[PathBuf],
    position: Point<Pixels>,
    window: &mut Window,
    cx: &mut Context<Shell>,
) {
    let picture = shell.files.picture();
    let Ok(mut drag) = wayland::Drag::start(window, paths, picture.as_ref()) else {
        // Then GPUI does it right after this.
        shell.files.way = Way::Inside;
        return;
    };
    shell.files.way = Way::Outside;
    cx.spawn_in(window, async move |this, cx| {
        // The window won't see the button being released.
        let _ = cx.update(|window, cx| window.dispatch_event(released(position), cx));
        // GPUI reads what the compositor sends, but only this app knows what is for the files.
        while drag.answer() && drag.is_held() {
            cx.background_executor()
                .timer(Duration::from_millis(8))
                .await;
        }
        let _ = this.update(cx, |this, cx| {
            this.files.way = Way::Inside;
            cx.notify();
        });
        // Whoever got them may still ask for the files.
        while drag.answer() {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
        }
        drag.end();
    })
    .detach();
}

/// The left button, which was released somewhere else.
#[cfg(any(windows, target_os = "linux"))]
fn released(position: Point<Pixels>) -> gpui::PlatformInput {
    gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
        button: gpui::MouseButton::Left,
        position,
        modifiers: gpui::Modifiers::default(),
        click_count: 1,
    })
}

#[cfg(target_os = "linux")]
#[path = "drag_wayland.rs"]
pub mod wayland;

#[cfg(target_os = "linux")]
#[path = "drag_x11.rs"]
pub mod x11;
