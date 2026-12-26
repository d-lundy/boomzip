//! Dragging files out on Wayland. GPUI could do it too, but without a picture at the pointer.
//!
//! It uses GPUI's connection, because the drag starts from GPUI's window, but its own queues, so
//! neither sees the other's events.

use std::cell::RefCell;
use std::error::Error;
use std::fs::File;
use std::io::Write;
use std::mem::ManuallyDrop;
use std::os::fd::{AsFd, FromRawFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer,
    wl_data_source, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop, event_created_child,
};

use super::super::clipboard_wayland::send;
use super::super::drag_picture::Picture;
use super::x11::list;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const FILES: &str = "text/uri-list";
/// The left button, as Linux counts them.
const LEFT: u32 = 0x110;
/// How long an answer may take after the button was released.
const PATIENCE: Duration = Duration::from_secs(2);
/// How long the other program may take to ask for the files.
const LONGEST_DROP: Duration = Duration::from_secs(60);

fn connection(window: &Window) -> Option<Connection> {
    let handle = window.display_handle().ok()?.as_raw();
    let RawDisplayHandle::Wayland(handle) = handle else {
        return None;
    };
    // SAFETY: GPUI keeps the connection for as long as the app runs, and nothing here is used
    // later.
    let backend = unsafe { Backend::from_foreign_display(handle.display.as_ptr().cast()) };
    Some(Connection::from_backend(backend))
}

/// Knows whether the left button is down. A drag has to name the press it comes from, and GPUI
/// doesn't tell.
struct Mouse {
    /// Never freed: at the end of the app, the connection may be gone first.
    queue: ManuallyDrop<EventQueue<Button>>,
    button: Button,
}

#[derive(Default)]
struct Button {
    pointer: Option<wl_pointer::WlPointer>,
    /// The number of the press, until the button is released.
    pressed: Option<u32>,
}

thread_local! {
    /// The inner one is missing if there is no Wayland.
    static MOUSE: RefCell<Option<Option<Mouse>>> = const { RefCell::new(None) };
}

/// Has to be called whenever the mouse moves, or its events would pile up.
pub fn follow_mouse(window: &Window) {
    MOUSE.with_borrow_mut(|mouse| {
        if let Some(mouse) = mouse.get_or_insert_with(|| Mouse::new(window)) {
            let _ = mouse.queue.dispatch_pending(&mut mouse.button);
        }
    });
}

fn pressed() -> Option<u32> {
    MOUSE.with_borrow_mut(|mouse| {
        let mouse = mouse.as_mut()?.as_mut()?;
        let _ = mouse.queue.dispatch_pending(&mut mouse.button);
        mouse.button.pressed
    })
}

impl Mouse {
    fn new(window: &Window) -> Option<Self> {
        let (globals, mut queue) = registry_queue_init::<Button>(&connection(window)?).ok()?;
        let seat: wl_seat::WlSeat = globals.bind(&queue.handle(), 1..=5, ()).ok()?;
        let mut button = Button::default();
        // Tells whether there is a mouse.
        queue.roundtrip(&mut button).ok()?;
        drop(seat);
        Some(Self {
            queue: ManuallyDrop::new(queue),
            button,
        })
    }
}

/// Files that are over other programs now. They get nothing unless `answer` is called again and
/// again.
pub struct Drag {
    /// Freed only while the connection is there. At the end of the app it may be gone first.
    queue: ManuallyDrop<EventQueue<State>>,
    state: State,
    press: u32,
    source: wl_data_source::WlDataSource,
    device: wl_data_device::WlDataDevice,
    icon: Option<Icon>,
}

struct State {
    files: Vec<u8>,
    released: Option<Instant>,
    is_over: bool,
}

struct Icon {
    surface: wl_surface::WlSurface,
    buffer: wl_buffer::WlBuffer,
}

impl Drag {
    /// Fails if this isn't possible, and then nothing has happened yet.
    pub fn start(window: &Window, paths: &[PathBuf], picture: Option<&Picture>) -> Result<Self> {
        let press = pressed().ok_or("the button isn’t down")?;
        let connection = connection(window).ok_or("there is no Wayland")?;
        let handle = HasWindowHandle::window_handle(window)?.as_raw();
        let RawWindowHandle::Wayland(handle) = handle else {
            return Err("the window isn’t Wayland’s".into());
        };
        // SAFETY: it is the surface of GPUI's window, which is there as long as `window` is.
        let id = unsafe {
            let surface = handle.surface.as_ptr().cast();
            ObjectId::from_ptr(wl_surface::WlSurface::interface(), surface)?
        };
        let origin = wl_surface::WlSurface::from_id(&connection, id)?;

        let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
        let here = queue.handle();
        let seat: wl_seat::WlSeat = globals.bind(&here, 1..=5, ())?;
        // Older ones don't tell when it is over.
        let manager: wl_data_device_manager::WlDataDeviceManager =
            globals.bind(&here, 3..=3, ())?;
        let icon = picture.and_then(|picture| {
            let compositor: wl_compositor::WlCompositor = globals.bind(&here, 3..=6, ()).ok()?;
            let shm: wl_shm::WlShm = globals.bind(&here, 1..=1, ()).ok()?;
            Some((Icon::new(picture, &compositor, &shm, &here).ok()?, picture))
        });

        let source = manager.create_data_source(&here, ());
        source.offer(FILES.to_owned());
        // The files are temporary, so they can only be copied.
        source.set_actions(wl_data_device_manager::DndAction::Copy);
        let device = manager.get_data_device(&seat, &here, ());
        let surface = icon.as_ref().map(|(icon, _)| &icon.surface);
        device.start_drag(Some(&source), &origin, surface, press);
        // Only now the compositor knows what it is for.
        if let Some((icon, picture)) = &icon {
            icon.show(picture);
        }
        let mut state = State {
            files: list(paths),
            released: None,
            is_over: false,
        };
        queue.dispatch_pending(&mut state)?;
        queue.flush()?;
        Ok(Self {
            queue: ManuallyDrop::new(queue),
            state,
            press,
            source,
            device,
            icon: icon.map(|(icon, _)| icon),
        })
    }

    /// Gives the files to those who have asked. Returns whether somebody still may.
    pub fn answer(&mut self) -> bool {
        // GPUI has read the events already.
        let is_fine = self.queue.dispatch_pending(&mut self.state).is_ok();
        // This app only hears of it if the button was released before the drag could start.
        if self.state.released.is_none() && pressed() != Some(self.press) {
            self.state.released = Some(Instant::now());
        }
        let is_late = |at: Instant| at.elapsed() > LONGEST_DROP;
        let goes_on = is_fine && !self.state.is_over && !self.state.released.is_some_and(is_late);
        if goes_on {
            let _ = self.queue.flush();
        }
        goes_on
    }

    /// Whether the files are still at the pointer.
    pub fn is_held(&self) -> bool {
        let is_late = |at: Instant| at.elapsed() > PATIENCE;
        !self.state.is_over && !self.state.released.is_some_and(is_late)
    }

    /// Only while the app runs.
    pub fn end(mut self) {
        self.source.destroy();
        self.device.release();
        if let Some(icon) = self.icon.take() {
            icon.surface.destroy();
            icon.buffer.destroy();
        }
        let _ = self.queue.flush();
        // SAFETY: `self` is gone after this.
        unsafe { ManuallyDrop::drop(&mut self.queue) };
    }
}

impl Icon {
    fn new(
        picture: &Picture,
        compositor: &wl_compositor::WlCompositor,
        shm: &wl_shm::WlShm,
        here: &QueueHandle<State>,
    ) -> Result<Self> {
        // SAFETY: the name ends with zero, and the number is checked before it is used.
        let mut memory = unsafe {
            let file = libc::memfd_create(c"boomzip".as_ptr(), libc::MFD_CLOEXEC);
            if file < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            File::from_raw_fd(file)
        };
        memory.write_all(&picture.pixels)?;
        let size = i32::try_from(picture.pixels.len())?;
        let pool = shm.create_pool(memory.as_fd(), size, here, ());
        let (width, height) = (picture.width, picture.height);
        let format = wl_shm::Format::Argb8888;
        let buffer = pool.create_buffer(0, width, height, width * 4, format, here, ());
        pool.destroy();
        let surface = compositor.create_surface(here, ());
        Ok(Self { surface, buffer })
    }

    fn show(&self, picture: &Picture) {
        self.surface.set_buffer_scale(picture.scale as i32);
        self.surface.attach(Some(&self.buffer), 0, 0);
        self.surface.damage(0, 0, i32::MAX, i32::MAX);
        self.surface.commit();
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Button {
    fn event(
        button: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        here: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities { capabilities } = event else {
            return;
        };
        let all = capabilities.into_result();
        let has_mouse = all.is_ok_and(|all| all.contains(wl_seat::Capability::Pointer));
        if !has_mouse {
            button.pressed = None;
            if let Some(pointer) = button.pointer.take()
                && pointer.version() >= 3
            {
                pointer.release();
            }
        } else if button.pointer.is_none() {
            button.pointer = Some(seat.get_pointer(here, ()));
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Button {
    fn event(
        button: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button {
            serial,
            button: LEFT,
            state,
            ..
        } = event
        {
            let is_down = state == WEnum::Value(wl_pointer::ButtonState::Pressed);
            button.pressed = is_down.then_some(serial);
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } if mime_type == FILES => {
                send(fd, state.files.clone());
            }
            wl_data_source::Event::DndDropPerformed => state.released = Some(Instant::now()),
            wl_data_source::Event::DndFinished | wl_data_source::Event::Cancelled => {
                state.is_over = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // What comes in is GPUI's business.
        if let wl_data_device::Event::Selection { id: Some(offer) }
        | wl_data_device::Event::Enter {
            id: Some(offer), ..
        } = event
        {
            offer.destroy();
        }
    }

    event_created_child!(State, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Button {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(State: ignore wl_data_offer::WlDataOffer);
delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
