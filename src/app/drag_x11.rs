//! The part of XDND, the drag and drop of X11, that gives files away.
//!
//! It has its own connection and window, so it never meets GPUI, which only receives files. GPUI's
//! window still holds the pointer, so other programs don't notice it by themselves: they are
//! told where it is until the button is released.

use std::error::Error;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ClipOrdering, ColormapAlloc, ConfigureWindowAux, ConnectionExt,
    CreateGCAux, CreateWindowAux, EventMask, ImageFormat, ImageOrder, KeyButMask, PropMode,
    Rectangle, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, StackMode,
    VisualClass, Window, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;

use super::super::drag_picture::{LEFT, Picture, TOP};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        XdndAware,
        XdndProxy,
        XdndEnter,
        XdndPosition,
        XdndStatus,
        XdndLeave,
        XdndDrop,
        XdndFinished,
        XdndSelection,
        XdndActionCopy,
        CLIPBOARD,
        TARGETS,
        Files: b"text/uri-list",
    }
}

const VERSION: u32 = 5;
const STEP: Duration = Duration::from_millis(8);
/// How long an answer may take after the button was released.
const PATIENCE: Duration = Duration::from_secs(2);
/// How long the other program may take to ask for the files.
const LONGEST_DROP: Duration = Duration::from_secs(60);
/// More windows inside each other than any program has.
const DEEPEST: usize = 32;

/// A window that takes files.
#[derive(Clone, Copy, PartialEq)]
struct Target {
    window: Window,
    /// Who gets its messages. Usually the window itself.
    receiver: Window,
    version: u32,
}

struct Drag<'a> {
    x: &'a XCBConnection,
    atoms: Atoms,
    root: Window,
    /// Our own window, which nobody sees.
    source: Window,
    time: u32,
    files: Vec<u8>,
    target: Option<Target>,
    /// A position was sent, and the answer is still missing.
    is_waiting: bool,
    is_welcome: bool,
    is_finished: bool,
    label: Option<Label>,
}

/// A connection with a window that nobody sees, and the server's time. The window comes last but
/// one, after the screen's.
fn connect() -> Result<(XCBConnection, Atoms, Window, Window, u32)> {
    let (x, screen) = XCBConnection::connect(None)?;
    let root = x.setup().roots[screen].root;
    let atoms = Atoms::new(&x)?.reply()?;
    let source = x.generate_id()?;
    let events = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    let kind = WindowClass::INPUT_ONLY;
    x.create_window(0, source, root, -1, -1, 1, 1, 0, kind, 0, &events)?;
    // Every change tells the server's time, which the other messages need.
    let (name, text) = (AtomEnum::WM_NAME, AtomEnum::STRING);
    x.change_property8(PropMode::REPLACE, source, name, text, b"boomzip")?;
    x.flush()?;
    let time = loop {
        if let Event::PropertyNotify(event) = x.wait_for_event()? {
            break event.time;
        }
    };
    Ok((x, atoms, root, source, time))
}

/// Returns when the files were dropped somewhere, or not. `own` is the window they come from.
pub fn drag(own: Window, paths: &[PathBuf], picture: Option<&Picture>) -> Result<()> {
    let (x, atoms, root, source, time) = connect()?;
    x.set_selection_owner(source, atoms.XdndSelection, time)?;
    let mut drag = Drag {
        x: &x,
        atoms,
        root,
        source,
        time,
        files: list(paths),
        target: None,
        is_waiting: false,
        is_welcome: false,
        is_finished: false,
        // Without it, the files can be dropped all the same.
        label: picture.and_then(|picture| Label::new(&x, root, picture).ok()),
    };
    drag.run(own)
}

/// The picture at the pointer: a window that belongs to no program.
struct Label {
    window: Window,
    /// From the pointer.
    away: [i32; 2],
}

impl Label {
    fn new(x: &XCBConnection, root: Window, picture: &Picture) -> Result<Self> {
        const DEPTH: u8 = 32;
        let screen = x.setup().roots.iter().find(|screen| screen.root == root);
        let mut depths = screen.ok_or("no screen")?.allowed_depths.iter();
        let depth = depths.find(|depth| depth.depth == DEPTH);
        let mut visuals = depth.ok_or("nothing transparent")?.visuals.iter();
        let visual = visuals.find(|v| v.class == VisualClass::TRUE_COLOR && v.red_mask == 0xff0000);
        let visual = visual.ok_or("other colors")?.visual_id;

        // Only the label itself, without the room between it and the pointer.
        let away = [LEFT, TOP].map(|length| (length * picture.scale) as i32);
        let width = u16::try_from(picture.width - away[0])?;
        let height = u16::try_from(picture.height - away[1])?;
        let (colors, window) = (x.generate_id()?, x.generate_id()?);
        x.create_colormap(ColormapAlloc::NONE, colors, root, visual)?;
        let (image, context) = (x.generate_id()?, x.generate_id()?);
        x.create_pixmap(DEPTH, image, root, width, height)?;
        x.create_gc(context, image, &CreateGCAux::new())?;
        let line = picture.width as usize * 4;
        let lines = picture.pixels.chunks_exact(line).skip(away[1] as usize);
        // What isn't round corners, for screens that know no transparency.
        let mut solid = Vec::new();
        for (y, line) in (0..).zip(lines) {
            let line = line[away[0] as usize * 4..].as_chunks().0;
            let is_solid = |pixel: &[u8; 4]| pixel[3] > 0x7f;
            if let Some(start) = line.iter().position(is_solid)
                && let Some(end) = line.iter().rposition(is_solid)
            {
                let (start, long) = (i16::try_from(start)?, u16::try_from(end + 1 - start)?);
                solid.push(Rectangle {
                    x: start,
                    y,
                    width: long,
                    height: 1,
                });
            }
            // The server may count the other way round.
            let line: Vec<u8> = line
                .iter()
                .flat_map(|pixel| match x.setup().image_byte_order {
                    ImageOrder::LSB_FIRST => *pixel,
                    _ => u32::from_le_bytes(*pixel).to_be_bytes(),
                })
                .collect();
            let format = ImageFormat::Z_PIXMAP;
            x.put_image(format, image, context, width, 1, 0, y, 0, DEPTH, &line)?;
        }
        let look = CreateWindowAux::new()
            .background_pixmap(image)
            .border_pixel(0)
            .colormap(colors)
            .override_redirect(1);
        let kind = WindowClass::INPUT_OUTPUT;
        x.create_window(
            DEPTH, window, root, 0, 0, width, height, 0, kind, visual, &look,
        )?
        .check()?;
        // The mouse goes through it.
        let (set, order) = (shape::SO::SET, ClipOrdering::UNSORTED);
        x.shape_rectangles(set, shape::SK::INPUT, order, window, 0, 0, &[])?
            .check()?;
        let number = x
            .setup()
            .roots
            .iter()
            .position(|screen| screen.root == root);
        let mixer = format!("_NET_WM_CM_S{}", number.unwrap_or(0));
        let mixer = x.intern_atom(false, mixer.as_bytes())?.reply()?.atom;
        if x.get_selection_owner(mixer)?.reply()?.owner == x11rb::NONE {
            let whole = shape::SK::BOUNDING;
            x.shape_rectangles(set, whole, order, window, 0, 0, &solid)?
                .check()?;
        }
        let names = [
            b"_NET_WM_WINDOW_TYPE".as_slice(),
            b"_NET_WM_WINDOW_TYPE_DND",
        ];
        let [name, dragged] = names.map(|name| x.intern_atom(false, name));
        let (name, dragged) = (name?.reply()?.atom, dragged?.reply()?.atom);
        x.change_property32(PropMode::REPLACE, window, name, AtomEnum::ATOM, &[dragged])?;
        Ok(Self { window, away })
    }

    fn show(&self, x: &XCBConnection, pointer: (i16, i16)) -> Result<()> {
        let place = ConfigureWindowAux::new()
            .x(i32::from(pointer.0) + self.away[0])
            .y(i32::from(pointer.1) + self.away[1])
            .stack_mode(StackMode::ABOVE);
        x.configure_window(self.window, &place)?;
        x.map_window(self.window)?;
        x.flush()?;
        Ok(())
    }
}

/// The files as `text/uri-list`.
pub fn list(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::new();
    for path in paths {
        out.extend_from_slice(b"file://");
        for &byte in path.as_os_str().as_bytes() {
            if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
                out.push(byte);
            } else {
                out.extend_from_slice(format!("%{byte:02X}").as_bytes());
            }
        }
        out.extend_from_slice(b"\r\n");
    }
    out
}

impl Drag<'_> {
    fn run(&mut self, own: Window) -> Result<()> {
        let mut last = None;
        loop {
            self.answer()?;
            let pointer = self.x.query_pointer(self.root)?.reply()?;
            if !pointer.mask.contains(KeyButMask::BUTTON1) {
                break;
            }
            if let Some(label) = &self.label {
                label.show(self.x, (pointer.root_x, pointer.root_y))?;
            }
            let target = self.find(own)?;
            if target != self.target {
                self.leave()?;
                self.enter(target)?;
                last = None;
            }
            let position = (pointer.root_x, pointer.root_y);
            if self.target.is_some() && !self.is_waiting && last != Some(position) {
                let [x, y] = [position.0, position.1].map(|n| u32::from(n.max(0) as u16));
                let data = [0, x << 16 | y, self.time, self.atoms.XdndActionCopy];
                self.send(self.atoms.XdndPosition, data)?;
                self.is_waiting = true;
                last = Some(position);
            }
            sleep(STEP);
        }

        if let Some(label) = self.label.take() {
            self.x.destroy_window(label.window)?.check()?;
        }
        let released = Instant::now();
        while self.is_waiting && released.elapsed() < PATIENCE {
            self.answer()?;
            sleep(STEP);
        }
        if !self.is_welcome {
            return self.leave();
        }
        self.send(self.atoms.XdndDrop, [0, self.time, 0, 0])?;
        while !self.is_finished && released.elapsed() < LONGEST_DROP {
            self.answer()?;
            sleep(STEP);
        }
        Ok(())
    }

    /// The window at the pointer that takes files. Windows can disappear at any time, so errors
    /// about them only mean that there is none.
    fn find(&self, own: Window) -> Result<Option<Target>> {
        let mut window = self.root;
        for _ in 0..DEEPEST {
            let Ok(pointer) = self.x.query_pointer(window)?.reply() else {
                return Ok(None);
            };
            window = pointer.child;
            if window == own {
                return Ok(None);
            }
            if window == x11rb::NONE {
                break;
            }
            let target = self.target_at(window)?;
            if target.is_some() {
                return Ok(target);
            }
        }
        // Some desktops take files there.
        self.target_at(self.root)
    }

    fn target_at(&self, window: Window) -> Result<Option<Target>> {
        let proxy = self.number(window, self.atoms.XdndProxy, AtomEnum::WINDOW.into())?;
        // An old one may be left of a program that is gone. A real one points to itself.
        let receiver = match proxy {
            Some(p) if self.number(p, self.atoms.XdndProxy, AtomEnum::WINDOW.into())? == proxy => p,
            _ => window,
        };
        let version = self.number(receiver, self.atoms.XdndAware, AtomEnum::ATOM.into())?;
        Ok(version.filter(|&v| v >= 3).map(|version| Target {
            window,
            receiver,
            version: version.min(VERSION),
        }))
    }

    fn number(&self, window: Window, name: u32, kind: u32) -> Result<Option<u32>> {
        let property = self.x.get_property(false, window, name, kind, 0, 1)?;
        let property = property.reply().ok();
        Ok(property.and_then(|p| p.value32().and_then(|mut values| values.next())))
    }

    /// All messages start with our window.
    fn send(&self, kind: u32, [a, b, c, d]: [u32; 4]) -> Result<()> {
        if let Some(target) = self.target {
            let data = [self.source, a, b, c, d];
            let message = ClientMessageEvent::new(32, target.window, kind, data);
            let nobody = EventMask::NO_EVENT;
            // If the window is gone, the next look at the pointer notices it.
            self.x
                .send_event(false, target.receiver, nobody, message)?
                .ignore_error();
            self.x.flush()?;
        }
        Ok(())
    }

    fn enter(&mut self, target: Option<Target>) -> Result<()> {
        self.target = target;
        let version = target.map_or(0, |t| t.version);
        self.send(
            self.atoms.XdndEnter,
            [version << 24, self.atoms.Files, 0, 0],
        )
    }

    fn leave(&mut self) -> Result<()> {
        self.send(self.atoms.XdndLeave, [0; 4])?;
        self.target = None;
        self.is_waiting = false;
        self.is_welcome = false;
        Ok(())
    }

    /// Handles everything that has arrived.
    fn answer(&mut self) -> Result<()> {
        while let Some(event) = self.x.poll_for_event()? {
            match event {
                Event::ClientMessage(message) if message.format == 32 => {
                    let [from, flags, ..] = message.data.as_data32();
                    // A late answer from a window that the pointer has left doesn't count.
                    if self.target.is_none_or(|target| target.window != from) {
                        continue;
                    }
                    if message.type_ == self.atoms.XdndStatus {
                        self.is_waiting = false;
                        self.is_welcome = flags & 1 == 1;
                    } else if message.type_ == self.atoms.XdndFinished {
                        self.is_finished = true;
                    }
                }
                Event::SelectionRequest(request) => self.give(&request)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn give(&self, request: &SelectionRequestEvent) -> Result<()> {
        let kinds = [(self.atoms.Files, &self.files)];
        give(self.x, request, self.atoms.TARGETS, &kinds)
    }
}

/// Gives another program what it has asked for, or the list of what there is.
fn give<B: AsRef<[u8]>>(
    x: &XCBConnection,
    request: &SelectionRequestEvent,
    targets: u32,
    kinds: &[(u32, B)],
) -> Result<()> {
    // Old programs leave the property out.
    let property = match request.property {
        x11rb::NONE => request.target,
        property => property,
    };
    let (window, replace) = (request.requestor, PropMode::REPLACE);
    let wanted = kinds.iter().find(|(kind, _)| *kind == request.target);
    let done = if let Some((kind, bytes)) = wanted {
        let sent = x.change_property8(replace, window, property, *kind, bytes.as_ref())?;
        sent.check().is_ok()
    } else if request.target == targets {
        let all: Vec<_> = [targets]
            .into_iter()
            .chain(kinds.iter().map(|(kind, _)| *kind))
            .collect();
        let sent = x.change_property32(replace, window, property, AtomEnum::ATOM, &all)?;
        sent.check().is_ok()
    } else {
        false
    };
    let answer = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: request.time,
        requestor: window,
        selection: request.selection,
        target: request.target,
        property: if done { property } else { x11rb::NONE },
    };
    let sent = x.send_event(false, window, EventMask::NO_EVENT, answer)?;
    sent.ignore_error();
    x.flush()?;
    Ok(())
}

/// The files that another program drags over this app, as `text/uri-list`.
pub fn incoming() -> Result<Vec<u8>> {
    ask(|atoms| atoms.XdndSelection)
}

fn ask(selection: fn(&Atoms) -> u32) -> Result<Vec<u8>> {
    let (x, atoms, _, window, time) = connect()?;
    let (selection, files) = (selection(&atoms), atoms.Files);
    x.convert_selection(window, selection, files, files, time)?;
    x.flush()?;
    let start = Instant::now();
    while start.elapsed() < PATIENCE {
        match x.poll_for_event()? {
            Some(Event::SelectionNotify(event)) if event.property == x11rb::NONE => break,
            Some(Event::SelectionNotify(event)) => {
                let all = u32::MAX / 4;
                let list = x.get_property(true, window, event.property, files, 0, all)?;
                return Ok(list.reply()?.value);
            }
            Some(_) => {}
            None => sleep(STEP),
        }
    }
    Err("no files".into())
}

/// Puts files on the clipboard, in several ways. They stay there until something else is copied
/// or the app ends.
pub fn copy(kinds: Vec<(&'static str, Vec<u8>)>) -> Result<()> {
    let (x, atoms, _, source, time) = connect()?;
    let mut named = Vec::new();
    for (name, bytes) in kinds {
        let atom = x.intern_atom(false, name.as_bytes())?.reply()?.atom;
        named.push((atom, bytes));
    }
    x.set_selection_owner(source, atoms.CLIPBOARD, time)?;
    if x.get_selection_owner(atoms.CLIPBOARD)?.reply()?.owner != source {
        return Err("another program has the clipboard.".into());
    }
    std::thread::spawn(move || -> Result<()> {
        loop {
            match x.wait_for_event()? {
                Event::SelectionRequest(request) => give(&x, &request, atoms.TARGETS, &named)?,
                Event::SelectionClear(_) => return Ok(()),
                _ => {}
            }
        }
    });
    Ok(())
}

/// These need an X server, which CI has. The pointer is moved with XTEST.
#[cfg(test)]
mod tests {
    use super::*;
    use x11rb::protocol::xproto::{BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, MOTION_NOTIFY_EVENT};
    use x11rb::protocol::xtest::ConnectionExt as _;

    #[test]
    fn names_are_encoded() {
        let paths = ["/tmp/a b.txt".into(), "/tmp/ü%\n".into()];
        let expected = b"file:///tmp/a%20b.txt\r\nfile:///tmp/%C3%BC%25%0A\r\n";
        assert_eq!(list(&paths), expected);
    }

    /// Drags to a window that says yes or no, and returns what it got.
    fn drop_on(is_welcome: bool) -> Option<Vec<u8>> {
        let (x, screen) = XCBConnection::connect(None).ok()?;
        let root = x.setup().roots[screen].root;
        let atoms = Atoms::new(&x).unwrap().reply().unwrap();
        let window = |at: i16, is_target: bool| {
            let window = x.generate_id().unwrap();
            let look = CreateWindowAux::new().override_redirect(1);
            let kind = WindowClass::INPUT_ONLY;
            x.create_window(0, window, root, at, 0, 90, 90, 0, kind, 0, &look)
                .unwrap();
            if is_target {
                let (name, kind) = (atoms.XdndAware, AtomEnum::ATOM);
                x.change_property32(PropMode::REPLACE, window, name, kind, &[5])
                    .unwrap();
            }
            x.map_window(window).unwrap();
            window
        };
        let (own, other) = (window(0, true), window(100, true));
        let fake = |kind: u8, detail: u8, at: i16| {
            x.xtest_fake_input(kind, detail, 0, root, at, 20, 0)
                .unwrap();
            x.sync().unwrap();
        };
        fake(MOTION_NOTIFY_EVENT, 0, 20);
        fake(BUTTON_PRESS_EVENT, 1, 0);
        let dragging = std::thread::spawn(move || {
            // Blue, and so large that the pointer is over it once the room around it is left out.
            let picture = Picture {
                pixels: [0xff, 0, 0, 0xff].repeat(60 * 60),
                width: 60,
                height: 60,
                scale: 1.0,
            };
            drag(own, &["/tmp/file".into()], Some(&picture)).unwrap();
        });
        sleep(Duration::from_millis(100));
        fake(MOTION_NOTIFY_EVENT, 0, 120);

        let mut got = None;
        let start = Instant::now();
        while !dragging.is_finished() {
            assert!(start.elapsed() < Duration::from_secs(20), "it never ends");
            let Some(event) = x.poll_for_event().unwrap() else {
                sleep(STEP);
                continue;
            };
            let send = |to, kind, flag: u32| {
                let data = [other, flag, 0, 0, atoms.XdndActionCopy];
                let message = ClientMessageEvent::new(32, to, kind, data);
                x.send_event(false, to, EventMask::NO_EVENT, message)
                    .unwrap();
                x.flush().unwrap();
            };
            match event {
                Event::ClientMessage(message) => {
                    assert_eq!(message.window, other, "its own window is left alone");
                    let [source, _, time, ..] = message.data.as_data32();
                    if message.type_ == atoms.XdndPosition {
                        let format = ImageFormat::Z_PIXMAP;
                        let image = x.get_image(format, root, 140, 45, 1, 1, !0).unwrap();
                        let image = image.reply().unwrap().data;
                        assert_eq!(image[..3], [0xff, 0, 0], "the label is at the pointer");
                        send(source, atoms.XdndStatus, is_welcome.into());
                        fake(BUTTON_RELEASE_EVENT, 1, 0);
                    } else if message.type_ == atoms.XdndDrop {
                        let (selection, kind) = (atoms.XdndSelection, atoms.Files);
                        x.convert_selection(other, selection, kind, kind, time)
                            .unwrap();
                        x.flush().unwrap();
                    }
                }
                Event::SelectionNotify(event) => {
                    let property = x.get_property(true, other, event.property, atoms.Files, 0, 99);
                    got = Some(property.unwrap().reply().unwrap().value);
                    let source = x.get_selection_owner(atoms.XdndSelection).unwrap();
                    send(source.reply().unwrap().owner, atoms.XdndFinished, 1);
                }
                _ => {}
            }
        }
        dragging.join().unwrap();
        Some(got.unwrap_or_default())
    }

    #[test]
    fn copied_files_can_be_pasted() {
        let Ok((x, atoms, _, window, time)) = connect() else {
            assert!(std::env::var_os("CI").is_none(), "no X server");
            return;
        };
        let paste = |target: u32| {
            x.convert_selection(window, atoms.CLIPBOARD, target, atoms.Files, time)
                .unwrap();
            x.flush().unwrap();
            loop {
                if let Event::SelectionNotify(event) = x.wait_for_event().unwrap() {
                    if event.property == x11rb::NONE {
                        return None;
                    }
                    let any = AtomEnum::ANY;
                    let property = x.get_property(true, window, event.property, any, 0, 99);
                    return Some(property.unwrap().reply().unwrap().value);
                }
            }
        };
        copy(vec![
            ("text/uri-list", b"one".to_vec()),
            ("STRING", b"two".to_vec()),
        ])
        .unwrap();
        assert_eq!(paste(atoms.Files).unwrap(), b"one");
        assert_eq!(paste(AtomEnum::STRING.into()).unwrap(), b"two");
        assert_eq!(paste(atoms.TARGETS).unwrap().len(), 12);
        assert_eq!(paste(atoms.XdndDrop), None);
        // The next copy takes the place of the first.
        copy(vec![("text/uri-list", b"three".to_vec())]).unwrap();
        assert_eq!(paste(atoms.Files).unwrap(), b"three");
        assert_eq!(paste(AtomEnum::STRING.into()), None);
        // As a drag that comes in, which may be long.
        let list: Vec<u8> = (0..50_000).map(|n| b'a' + (n % 26) as u8).collect();
        copy(vec![
            ("STRING", b"no".to_vec()),
            ("text/uri-list", list.clone()),
        ])
        .unwrap();
        assert!(ask(|atoms| atoms.CLIPBOARD).unwrap() == list);
        copy(vec![("STRING", b"no".to_vec())]).unwrap();
        assert!(ask(|atoms| atoms.CLIPBOARD).is_err());
    }

    #[test]
    fn files_arrive_where_they_are_welcome() {
        // Both need the only pointer, so they can't run at the same time.
        for (is_welcome, expected) in [(true, &b"file:///tmp/file\r\n"[..]), (false, b"")] {
            match drop_on(is_welcome) {
                Some(got) => assert_eq!(got, expected),
                None => assert!(std::env::var_os("CI").is_none(), "no X server"),
            }
        }
    }
}
