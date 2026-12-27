//! What is around the contents of a window. Its bar is also the title bar, on every system: macOS
//! puts its three buttons on it, and elsewhere the buttons are drawn here. On Linux, so are the
//! shadow, the round corners and the edges that resize the window, unless the desktop has its own
//! title bars.

use std::cell::Cell;

use gpui::{
    AnyElement, App, Bounds, CursorStyle, Decorations, Div, HitboxBehavior, MouseButton,
    MouseDownEvent, Pixels, Point, ResizeEdge, Role, Size, Stateful, Styled, Tiling,
    TitlebarOptions, Window, WindowBounds, WindowButton, WindowControlArea, WindowDecorations,
    WindowOptions, canvas, deferred, div, point, prelude::*, px, size,
};

use super::look::{CARD_CORNER, Colors, SMALL_CONTROL, TINY_ICON, icon};
use super::{CloseWindow, ID};

/// Room for the shadow, which also resizes the window.
const SHADOW: f32 = 12.0;
/// Room for the round buttons of macOS, next to the usual space.
const ROUND_BUTTONS: f32 = 78.0;
/// How wide each button is, on Windows and on Linux.
const WIDE_BUTTON: f32 = 46.0;
const SMALL_BUTTON: f32 = 36.0;
/// Space between the contents of a bar and the edges.
const EDGE: f32 = 8.0;

/// Who draws what.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Round buttons, drawn by the system.
    Mac,
    /// The system does the rest once it knows where the buttons are.
    Windows,
    /// Everything is drawn here, but nothing on the sides where the window touches something.
    Own(Tiling),
    /// The desktop puts its own title bar above the window.
    System,
}

#[cfg(test)]
thread_local! {
    /// Lets tests see the window of another system.
    pub static PRETEND: Cell<Option<&'static str>> = const { Cell::new(None) };
}

fn kind(window: &Window) -> Kind {
    #[cfg(test)]
    match PRETEND.get() {
        Some("windows") => return Kind::Windows,
        Some("linux") => return Kind::Own(Tiling::default()),
        _ => {}
    }
    if cfg!(target_os = "macos") {
        return Kind::Mac;
    }
    match window.window_decorations() {
        _ if cfg!(windows) => Kind::Windows,
        Decorations::Client { tiling } => Kind::Own(tiling),
        Decorations::Server => Kind::System,
    }
}

/// How to open a window that uses all this. On macOS, a small one can keep the usual title bar.
pub fn options(
    title: &'static str,
    [wanted, least]: [Size<Pixels>; 2],
    is_plain: bool,
    cx: &App,
) -> WindowOptions {
    // The shadow is part of the window.
    let around = match cfg!(target_os = "linux") {
        true => px(2.0 * SHADOW),
        false => px(0.0),
    };
    // Larger text needs more room, but the screen may not have it.
    super::text::follow(cx);
    let factor = super::text::factor();
    let screen = cx
        .primary_display()
        .map(|screen| screen.visible_bounds().size);
    let grow = |usual: Size<Pixels>, most: f32| {
        let fit = |usual: Pixels, screen: Option<Pixels>| match screen {
            Some(screen) => (usual * factor).min(screen * most).max(usual),
            None => usual * factor,
        };
        size(
            fit(usual.width, screen.map(|s| s.width)),
            fit(usual.height, screen.map(|s| s.height)),
        )
    };
    let [wanted, least] =
        [grow(wanted, 0.9), grow(least, 0.6)].map(|s| size(s.width + around, s.height + around));
    let area = Bounds::centered(None, wanted, cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(area)),
        window_min_size: Some(least),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: !(is_plain && cfg!(target_os = "macos")),
            traffic_light_position: (!is_plain).then(|| point(px(19.0), px(19.0))),
        }),
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some(ID.into()),
        ..Default::default()
    }
}

/// How large the window is without its shadow.
pub fn inside(window: &Window) -> Size<Pixels> {
    let all = window.viewport_size();
    let [top, right, bottom, left] = shadow(window);
    size(all.width - left - right, all.height - top - bottom)
}

/// From the top, clockwise.
fn shadow(window: &Window) -> [Pixels; 4] {
    let Kind::Own(tiling) = kind(window) else {
        return [px(0.0); 4];
    };
    let sides = [tiling.top, tiling.right, tiling.bottom, tiling.left];
    sides.map(|is_tiled| px(if is_tiled { 0.0 } else { SHADOW }))
}

/// How far a menu has to stay away from the edge of what the system calls the window.
pub fn margin(window: &Window) -> Pixels {
    let shadow = shadow(window);
    shadow.into_iter().fold(px(0.0), Pixels::max) + px(EDGE)
}

/// Rounds the corners of something that fills the whole window.
pub fn round<E: Styled>(element: E, window: &Window) -> E {
    let [tl, tr, br, bl] = corners(window);
    element
        .rounded_tl(tl)
        .rounded_tr(tr)
        .rounded_br(br)
        .rounded_bl(bl)
}

/// The same for something that only reaches one side. `is_left` says which.
pub fn round_side<E: Styled>(element: E, is_left: bool, window: &Window) -> E {
    let [tl, tr, br, bl] = corners(window);
    match is_left {
        true => element.rounded_tl(tl).rounded_bl(bl),
        false => element.rounded_tr(tr).rounded_br(br),
    }
}

/// The same for something that only reaches the upper corners it is said to.
pub fn round_top<E: Styled>(element: E, is_whole: bool, window: &Window) -> E {
    let [tl, tr, ..] = corners(window);
    let element = element.rounded_tr(tr);
    match is_whole {
        true => element.rounded_tl(tl),
        false => element,
    }
}

/// From the upper left one, clockwise.
fn corners(window: &Window) -> [Pixels; 4] {
    let [top, right, bottom, left] = shadow(window);
    let pairs = [(top, left), (top, right), (bottom, right), (bottom, left)];
    pairs.map(|(a, b)| match a > px(0.0) && b > px(0.0) {
        true => px(CARD_CORNER),
        false => px(0.0),
    })
}

/// The buttons at the left and right end of the bar, in order.
fn buttons(window: &Window, cx: &App) -> [Vec<WindowButton>; 2] {
    use WindowButton::{Close, Maximize, Minimize};
    match kind(window) {
        Kind::Mac | Kind::System => Default::default(),
        Kind::Windows => [vec![], vec![Minimize, Maximize, Close]],
        Kind::Own(_) => {
            let can = window.window_controls();
            let works = |button: &WindowButton| match button {
                Minimize => can.minimize,
                Maximize => can.maximize,
                Close => true,
            };
            let sides = match cx.button_layout() {
                Some(layout) => [layout.left.to_vec(), layout.right.to_vec()],
                None => [vec![], vec![Some(Minimize), Some(Maximize), Some(Close)]],
            };
            sides.map(|side| side.into_iter().flatten().filter(works).collect())
        }
    }
}

/// How much of the left and right end of a bar is taken.
fn taken(window: &Window, cx: &App) -> [Pixels; 2] {
    let width = match kind(window) {
        Kind::Mac if window.is_fullscreen() => return [px(0.0); 2],
        Kind::Mac => return [px(ROUND_BUTTONS), px(0.0)],
        Kind::System => return [px(0.0); 2],
        Kind::Windows => WIDE_BUTTON,
        Kind::Own(_) => SMALL_BUTTON,
    };
    buttons(window, cx).map(|side| px(side.len() as f32 * width))
}

/// How much narrower the buttons make a bar.
pub fn all_taken(window: &Window, cx: &App) -> Pixels {
    match kind(window) {
        // Sizes were chosen with these in mind.
        Kind::Mac => px(0.0),
        _ => taken(window, cx).into_iter().fold(px(0.0), |a, b| a + b),
    }
}

/// Makes a bar a title bar, with room for the buttons of the window if it reaches that far to the
/// left or right.
pub fn bar(bar: Div, [is_left, is_right]: [bool; 2], window: &Window, cx: &App) -> Div {
    let [left, right] = taken(window, cx);
    let bar = bar
        .pl(px(EDGE) + if is_left { left } else { px(0.0) })
        .pr(px(EDGE) + if is_right { right } else { px(0.0) });
    moves(bar, window)
}

/// Something that moves the window when it is dragged.
pub fn moves(area: Div, window: &Window) -> Div {
    thread_local! {
        /// The mouse was pressed here and may be about to move the window.
        static MAY_MOVE: Cell<bool> = const { Cell::new(false) };
    }
    let is_own = match kind(window) {
        Kind::System => return area,
        // Windows also knows what a double and a right click mean.
        Kind::Windows => return area.window_control_area(WindowControlArea::Drag),
        Kind::Mac => false,
        Kind::Own(_) => true,
    };
    let area = area
        .on_mouse_down(
            MouseButton::Left,
            move |event: &MouseDownEvent, window, _| {
                MAY_MOVE.set(event.click_count == 1);
                if event.click_count == 2 {
                    match is_own {
                        true => window.zoom_window(),
                        false => window.titlebar_double_click(),
                    }
                }
            },
        )
        .on_mouse_up(MouseButton::Left, |_, _, _| MAY_MOVE.set(false))
        .on_mouse_move(|event, window, _| {
            let is_down = event.pressed_button == Some(MouseButton::Left);
            if MAY_MOVE.take() && is_down {
                window.start_window_move();
            }
        });
    if !is_own {
        return area;
    }
    area.on_mouse_down(MouseButton::Right, |event: &MouseDownEvent, window, _| {
        window.show_window_menu(event.position);
    })
}

/// For what can be pressed on a bar. Without it, Windows would take a click for the start of a move.
pub fn on_bar<E: InteractiveElement>(element: E) -> E {
    match cfg!(any(windows, test)) {
        true => element.occlude(),
        false => element,
    }
}

/// Puts everything around the contents that the system doesn't. The result is the outermost
/// element, which gets shortcuts even if nothing inside has the focus. `height` is that of the bar, and
/// `is_covered` says that something lies over it.
pub fn around(
    contents: Stateful<Div>,
    height: f32,
    is_covered: bool,
    colors: Colors,
    window: &mut Window,
    cx: &App,
) -> Stateful<Div> {
    let contents = contents
        // A covered bar still moves the window.
        .when(is_covered, |contents| {
            let area = div().absolute().top_0().left_0().w_full();
            let area = moves(area.h(px(height.min(COVERED))), window);
            contents.child(deferred(area).with_priority(2))
        })
        .children(window_buttons(height, colors, window, cx));
    let Kind::Own(tiling) = kind(window) else {
        return contents;
    };
    window.set_client_inset(px(SHADOW));
    let [top, right, bottom, left] = shadow(window);
    let outline = round(div(), window)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .border_1()
        .border_color(colors.line);
    let contents = round(contents, window)
        .cursor(CursorStyle::Arrow)
        .occlude()
        .when(!tiling.is_tiled(), |contents| contents.shadow_lg())
        .child(outline);
    div()
        .id("frame")
        .size_full()
        .relative()
        .pt(top)
        .pr(right)
        .pb(bottom)
        .pl(left)
        .child(
            canvas(
                |area, window, _| window.insert_hitbox(area, HitboxBehavior::Normal),
                |area, hitbox, window, _| {
                    if let Some(edge) = edge_at(window.mouse_position(), area.size) {
                        window.set_cursor_style(cursor(edge), &hitbox);
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        // The pointer changes on its way along the edge.
        .on_mouse_move(|event, window, _| {
            if edge_at(event.position, window.viewport_size()).is_some() {
                window.refresh();
            }
        })
        .on_mouse_down(MouseButton::Left, |event, window, _| {
            if let Some(edge) = edge_at(event.position, window.viewport_size()) {
                window.start_window_resize(edge);
            }
        })
        .child(contents)
}

/// A sheet stays below this, so that the window can be moved and closed.
pub const COVERED: f32 = 44.0;

/// Whether something that lies over the whole window has to leave out the title bar.
pub fn has_bar(window: &Window) -> bool {
    kind(window) != Kind::System
}

/// Which edge is there. A corner is a bit longer than the shadow is wide.
fn edge_at(at: Point<Pixels>, all: Size<Pixels>) -> Option<ResizeEdge> {
    let near = |distance: Pixels| (distance < px(SHADOW), distance < px(2.0 * SHADOW));
    let (top, bottom) = (near(at.y), near(all.height - at.y));
    let (left, right) = (near(at.x), near(all.width - at.x));
    if !(top.0 || bottom.0 || left.0 || right.0) {
        return None;
    }
    Some(match (top.1, bottom.1, left.1, right.1) {
        (true, _, true, _) => ResizeEdge::TopLeft,
        (true, _, _, true) => ResizeEdge::TopRight,
        (_, true, true, _) => ResizeEdge::BottomLeft,
        (_, true, _, true) => ResizeEdge::BottomRight,
        _ if top.0 => ResizeEdge::Top,
        _ if bottom.0 => ResizeEdge::Bottom,
        _ if left.0 => ResizeEdge::Left,
        _ => ResizeEdge::Right,
    })
}

fn cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// The buttons at both ends, above everything else, so that a window can always be closed.
fn window_buttons(height: f32, colors: Colors, window: &Window, cx: &App) -> Vec<AnyElement> {
    let sides = buttons(window, cx).into_iter().zip([true, false]);
    let sides = sides.filter(|(side, _)| !side.is_empty());
    let sides = sides.map(|(side, is_left)| {
        let buttons = side.into_iter().map(|button| match kind(window) {
            Kind::Windows => wide_button(button, height, colors, window),
            _ => small_button(button, colors, window),
        });
        let buttons = div()
            .absolute()
            .top_0()
            .map(|place| match is_left {
                true => place.left_0(),
                false => place.right_0(),
            })
            .h(px(height))
            .flex()
            .items_center()
            .children(buttons);
        deferred(buttons).with_priority(3).into_any_element()
    });
    sides.collect()
}

fn name(button: WindowButton, window: &Window) -> &'static str {
    match button {
        WindowButton::Minimize => "Minimize",
        WindowButton::Maximize if window.is_maximized() => "Restore",
        WindowButton::Maximize => "Maximize",
        WindowButton::Close => "Close window",
    }
}

/// As on every window of Windows 11. Windows does what they are for, and shows its choice of
/// layouts at the one in the middle.
fn wide_button(
    button: WindowButton,
    height: f32,
    colors: Colors,
    window: &Window,
) -> Stateful<Div> {
    let (area, sign, picture) = match button {
        WindowButton::Minimize => (WindowControlArea::Min, "\u{e921}", "minus"),
        WindowButton::Maximize if window.is_maximized() => {
            (WindowControlArea::Max, "\u{e923}", "copy")
        }
        WindowButton::Maximize => (WindowControlArea::Max, "\u{e922}", "square"),
        WindowButton::Close => (WindowControlArea::Close, "\u{e8bb}", "close"),
    };
    let is_close = button == WindowButton::Close;
    let color = match window.is_window_active() {
        true => colors.text,
        false => colors.quiet,
    };
    div()
        .id(name(button, window))
        .role(Role::Button)
        .aria_label(name(button, window))
        .occlude()
        .window_control_area(area)
        .flex()
        .items_center()
        .justify_center()
        .w(px(WIDE_BUTTON))
        .h(px(height))
        .text_color(color)
        .hover(move |style| match is_close {
            true => style.bg(colors.danger).text_color(colors.on_accent),
            false => style.bg(colors.hover),
        })
        .map(|place| match cfg!(windows) {
            // The system's own signs. Windows 10 and 11 both have this font.
            true => place
                .font_family("Segoe MDL2 Assets")
                .text_size(px(SIGN))
                .child(sign),
            false => place.child(icon(picture, TINY_ICON, color)),
        })
}

/// The size of the system's signs on its own windows.
const SIGN: f32 = 10.0;

fn small_button(button: WindowButton, colors: Colors, window: &Window) -> Stateful<Div> {
    let picture = match button {
        WindowButton::Minimize => "minus",
        WindowButton::Maximize if window.is_maximized() => "copy",
        WindowButton::Maximize => "square",
        WindowButton::Close => "close",
    };
    let color = match window.is_window_active() {
        true => colors.text,
        false => colors.quiet,
    };
    let sign = div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(SMALL_CONTROL))
        .rounded_full()
        .bg(colors.control)
        .child(icon(picture, TINY_ICON, color));
    div()
        .id(name(button, window))
        .group("window-button")
        .role(Role::Button)
        .aria_label(name(button, window))
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .w(px(SMALL_BUTTON))
        .h_full()
        .child(sign.group_hover("window-button", move |style| style.bg(colors.hover)))
        .on_click(move |_, window, cx| match button {
            WindowButton::Minimize => window.minimize_window(),
            WindowButton::Maximize => window.zoom_window(),
            // The window may have to ask something first.
            WindowButton::Close => window.dispatch_action(Box::new(CloseWindow), cx),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_resize_and_the_inside_does_not() {
        let all = size(px(500.0), px(400.0));
        let at = |x, y| edge_at(point(px(x), px(y)), all);
        assert_eq!(at(250.0, 200.0), None);
        assert_eq!(at(20.0, 20.0), None, "a corner is not larger inside");
        assert_eq!(at(1.0, 1.0), Some(ResizeEdge::TopLeft));
        assert_eq!(at(20.0, 1.0), Some(ResizeEdge::TopLeft));
        assert_eq!(at(499.0, 380.0), Some(ResizeEdge::BottomRight));
        assert_eq!(at(499.0, 5.0), Some(ResizeEdge::TopRight));
        assert_eq!(at(3.0, 395.0), Some(ResizeEdge::BottomLeft));
        assert_eq!(at(250.0, 2.0), Some(ResizeEdge::Top));
        assert_eq!(at(250.0, 398.0), Some(ResizeEdge::Bottom));
        assert_eq!(at(2.0, 200.0), Some(ResizeEdge::Left));
        assert_eq!(at(498.0, 200.0), Some(ResizeEdge::Right));
    }
}
