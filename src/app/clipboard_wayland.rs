//! Copying files on Wayland. It uses GPUI's connection, because only the program that has the
//! keyboard may change the clipboard, but its own queue, so neither sees the other's events.

use std::fs::File;
use std::io::Write;
use std::mem::ManuallyDrop;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

use gpui::Window;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use wayland_client::backend::Backend;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_callback, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source,
    wl_keyboard, wl_registry, wl_seat,
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child,
};

type Kinds = Vec<(&'static str, Vec<u8>)>;

struct State {
    kinds: Kinds,
    /// The number of when this app got the keyboard.
    serial: Option<u32>,
    /// The number of the last thing that happened at all.
    newest: Option<u32>,
    /// Has the clipboard changed?
    has_changed: bool,
    source: Option<wl_data_source::WlDataSource>,
    /// Something else is on the clipboard now.
    is_over: bool,
}

/// Files on the clipboard. Nobody gets them unless `answer` is called again and again.
pub struct Offer {
    pub paths: Vec<PathBuf>,
    /// Freed only while the connection is there. At the end of the app it may be gone first.
    queue: ManuallyDrop<EventQueue<State>>,
    state: State,
}

impl Offer {
    /// Gives the files to those who have asked. Returns whether they are still on the clipboard.
    pub fn answer(&mut self) -> bool {
        // GPUI has read the events already.
        let is_fine = self.queue.dispatch_pending(&mut self.state).is_ok();
        let _ = self.queue.flush();
        let goes_on = is_fine && !self.state.is_over;
        if !goes_on {
            // SAFETY: this is only called while the app runs, and never again after this.
            unsafe { ManuallyDrop::drop(&mut self.queue) };
        }
        goes_on
    }
}

/// Gives something to another program, which may take its time, or never read it.
pub fn send(to: OwnedFd, bytes: Vec<u8>) {
    std::thread::spawn(move || {
        let _ = File::from(to).write_all(&bytes);
    });
}

pub fn copy(kinds: Kinds, paths: Vec<PathBuf>, window: &Window) -> Result<Offer, String> {
    let handle = window.display_handle().map(|handle| handle.as_raw());
    let Ok(RawDisplayHandle::Wayland(handle)) = handle else {
        return Err("there is no Wayland.".into());
    };
    // SAFETY: GPUI keeps the connection for as long as the app runs, and `Offer` isn't used later.
    let backend = unsafe { Backend::from_foreign_display(handle.display.as_ptr().cast()) };
    offer(&Connection::from_backend(backend), kinds, paths).map_err(|error| error.to_string())
}

fn offer(
    connection: &Connection,
    kinds: Kinds,
    paths: Vec<PathBuf>,
) -> Result<Offer, Box<dyn std::error::Error>> {
    let (globals, mut queue) = registry_queue_init::<State>(connection)?;
    let here = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&here, 1..=5, ())?;
    let manager: wl_data_device_manager::WlDataDeviceManager = globals.bind(&here, 1..=3, ())?;
    let mut state = State {
        kinds,
        serial: None,
        newest: None,
        has_changed: false,
        source: None,
        is_over: false,
    };
    // Tells whether there is a keyboard, and then that this app has it.
    queue.roundtrip(&mut state)?;
    queue.roundtrip(&mut state)?;
    let serial = state
        .serial
        .ok_or("the window doesn’t have the keyboard.")?;
    let device = manager.get_data_device(&seat, &here, ());
    connection.display().sync(&here, ());
    // Tells what is on the clipboard now.
    queue.roundtrip(&mut state)?;
    // GNOME ignores a number older than that of the last copy, without a word. That happens if
    // text was copied since this app got the keyboard. Sway only takes numbers it gave to this
    // app, which the newest one may not be.
    for serial in [Some(serial), state.newest].into_iter().flatten() {
        let source = manager.create_data_source(&here, ());
        for (kind, _) in &state.kinds {
            source.offer((*kind).to_owned());
        }
        if let Some(refused) = state.source.replace(source.clone()) {
            refused.destroy();
        }
        state.has_changed = false;
        device.set_selection(Some(&source), serial);
        queue.roundtrip(&mut state)?;
        if state.has_changed {
            break;
        }
    }
    if device.version() >= 2 {
        device.release();
    }
    Ok(Offer {
        paths,
        queue: ManuallyDrop::new(queue),
        state,
    })
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        here: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event
            && let Ok(all) = capabilities.into_result()
            && all.contains(wl_seat::Capability::Keyboard)
        {
            seat.get_keyboard(here, ());
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        keyboard: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Enter { serial, .. } = event {
            state.serial = Some(serial);
            // Its other events are GPUI's business.
            if keyboard.version() >= 3 {
                keyboard.release();
            }
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for State {
    fn event(
        state: &mut Self,
        source: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                let kind = state.kinds.iter().find(|(kind, _)| *kind == mime_type);
                if let Some((_, bytes)) = kind {
                    send(fd, bytes.clone());
                }
            }
            wl_data_source::Event::Cancelled if state.source.as_ref() == Some(source) => {
                source.destroy();
                state.is_over = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Reading is GPUI's business.
        if let wl_data_device::Event::Selection { id: Some(offer) } = event {
            offer.destroy();
            state.has_changed = true;
        }
    }

    event_created_child!(State, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { callback_data } = event {
            state.newest = Some(callback_data);
        }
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

delegate_noop!(State: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(State: ignore wl_data_offer::WlDataOffer);
