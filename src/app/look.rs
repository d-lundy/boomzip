//! Colors, sizes, icons and buttons. `docs/design.md` says when to use which.

use std::borrow::Cow;

use gpui::{
    App, AssetSource, Background, Context, Div, ElementId, FocusHandle, FontWeight, Hsla,
    KeyDownEvent, Role, SharedString, Stateful, Svg, Toggled, Window, WindowAppearance, div,
    linear_color_stop, linear_gradient, prelude::*, px, rgb, svg,
};

use boomzip::Kind;

/// Text: notes and columns, everything else, the title of a sheet, and the start screen.
pub const SMALL: f32 = 12.0;
pub const BODY: f32 = 13.0;
pub const TITLE: f32 = 16.0;
pub const HERO: f32 = 20.0;

/// Corners: check marks, what lies in a control, controls and rows, and cards.
pub const MARK_CORNER: f32 = 4.0;
pub const INNER_CORNER: f32 = 6.0;
pub const CORNER: f32 = 8.0;
pub const CARD_CORNER: f32 = 12.0;

/// The height of everything that can be pressed, and of the quiet ones that are only text.
pub const CONTROL: f32 = 32.0;
pub const SMALL_CONTROL: f32 = 24.0;

/// Pictures: next to small text, in controls, before a message, and in an empty place.
pub const TINY_ICON: f32 = 12.0;
pub const ICON: f32 = 16.0;
pub const STATUS_ICON: f32 = 20.0;
pub const EMPTY_ICON: f32 = 32.0;

/// Everything the window is painted with, for light or dark.
#[derive(Clone, Copy)]
pub struct Colors {
    /// Behind the bars.
    pub window: Hsla,
    /// Behind the list and in text fields.
    pub list: Hsla,
    /// Cards, menus and sheets, which lie above the rest.
    pub raised: Hsla,
    /// Between areas and around cards. See-through, like `control` and `hover`, so that they look
    /// the same on all of the above.
    pub line: Hsla,
    /// Around what can be filled in, so that it is easy to see.
    pub edge: Hsla,
    /// Around what the keyboard would press.
    pub focus: Hsla,
    pub text: Hsla,
    pub quiet: Hsla,
    pub control: Hsla,
    pub hover: Hsla,
    /// The one of several choices that is on.
    pub chosen: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub selected: Hsla,
    pub error: Hsla,
    /// For buttons that take something away.
    pub danger: Hsla,
    pub good: Hsla,
    is_dark: bool,
}

impl Colors {
    pub fn of(window: &Window) -> Self {
        let is_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        #[cfg(debug_assertions)]
        let is_dark = match std::env::var_os("BOOMZIP_LOOK") {
            Some(look) => look == "dark",
            None => is_dark,
        };
        Self::new(is_dark)
    }

    fn new(is_dark: bool) -> Self {
        let pick =
            |light: u32, dark: u32| -> Hsla { rgb(if is_dark { dark } else { light }).into() };
        let veil = |light: f32, dark: f32| match is_dark {
            true => gpui::white().opacity(dark),
            false => pick(0x18181b, 0).opacity(light),
        };
        Self {
            window: pick(0xf6f6f8, 0x1f1f23),
            list: pick(0xffffff, 0x18181b),
            raised: pick(0xffffff, 0x2a2a30),
            line: veil(0.12, 0.13),
            edge: pick(0x8a8a96, 0x777784),
            focus: pick(0x2563eb, 0x7db0ff),
            text: pick(0x18181b, 0xf4f4f6),
            quiet: pick(0x5a5a64, 0xb8b8c2),
            control: veil(0.07, 0.10),
            hover: veil(0.12, 0.14),
            chosen: pick(0xffffff, 0x63636f),
            accent: pick(0x2563eb, 0x2f6feb),
            on_accent: rgb(0xffffff).into(),
            selected: pick(0xdce8fe, 0x233a66),
            error: pick(0xb3261e, 0xff8a80),
            danger: pick(0xc62828, 0xc93a34),
            good: pick(0x15803d, 0x4ade80),
            is_dark,
        }
    }

    /// The same with another color for main buttons.
    pub fn with_main(self, accent: Hsla) -> Self {
        Self { accent, ..self }
    }

    /// The picture and color for a kind of item. `ending` is that of its name, in any case.
    pub fn face(&self, kind: Kind, ending: &str) -> (&'static str, Hsla) {
        match kind {
            Kind::Folder => ("folder", self.paint("folder")),
            Kind::Link => ("link", self.paint("link")),
            Kind::File => {
                let family = family(ending);
                (family, self.paint(family))
            }
        }
    }

    /// The color that goes with a picture.
    pub fn paint(&self, picture: &str) -> Hsla {
        let (light, dark) = match picture {
            "folder" => (0x2563eb, 0x6ba3ff),
            "image" => (0x9333ea, 0xc792ff),
            "film" => (0xdb2777, 0xff8cc3),
            "music" => (0xe11d48, 0xff8a9f),
            "pack" => (0xb45309, 0xf7b955),
            "table" => (0x15803d, 0x62d58a),
            "text" => (0x475569, 0xa9bbd3),
            "code" => (0x0f766e, 0x5fd4c5),
            _ => (0x5a5a64, 0xb8b8c2),
        };
        rgb(if self.is_dark { dark } else { light }).into()
    }
}

/// What kind of file has this ending, by the name of its picture.
pub fn family(ending: &str) -> &'static str {
    // None of the known ones is longer. Without a String, a million files are no problem.
    let mut small = [0; 8];
    let Some(small) = small.get_mut(..ending.len()) else {
        return "file";
    };
    small.copy_from_slice(ending.as_bytes());
    small.make_ascii_lowercase();
    match &*small {
        b"png" | b"jpg" | b"jpeg" | b"gif" | b"webp" | b"heic" | b"tif" | b"tiff" | b"bmp"
        | b"svg" | b"ico" | b"raw" | b"psd" => "image",
        b"mp4" | b"mov" | b"mkv" | b"avi" | b"webm" | b"m4v" => "film",
        b"mp3" | b"wav" | b"flac" | b"m4a" | b"aac" | b"ogg" | b"aiff" => "music",
        b"zip" | b"7z" | b"rar" | b"tar" | b"gz" | b"tgz" | b"bz2" | b"xz" | b"zst" | b"jar"
        | b"dmg" | b"iso" | b"cab" | b"deb" | b"rpm" => "pack",
        b"csv" | b"tsv" | b"xls" | b"xlsx" | b"numbers" | b"ods" => "table",
        b"txt" | b"md" | b"pdf" | b"doc" | b"docx" | b"rtf" | b"pages" | b"odt" | b"log" => "text",
        b"rs" | b"js" | b"ts" | b"tsx" | b"jsx" | b"py" | b"rb" | b"go" | b"c" | b"h" | b"cpp"
        | b"cs" | b"java" | b"swift" | b"kt" | b"php" | b"sh" | b"html" | b"css" | b"json"
        | b"toml" | b"yaml" | b"yml" | b"xml" | b"sql" => "code",
        _ => "file",
    }
}

/// What the files with a picture are called together.
pub fn family_name(picture: &str) -> &'static str {
    match picture {
        "image" => "Images",
        "film" => "Videos",
        "music" => "Audio",
        "pack" => "Archives",
        "table" => "Tables",
        "text" => "Documents",
        "code" => "Code",
        _ => "Other",
    }
}

/// The icons, built into the program. From Lucide (lucide.dev), ISC license.
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        macro_rules! pictures {
            ($($name:literal)*) => {
                match path {
                    $($name => include_bytes!(concat!("icons/", $name, ".svg")),)*
                    _ => return Ok(None),
                }
            };
        }
        let bytes: &[u8] = pictures!(
            "alert" "archive" "back" "check" "close" "code" "copy" "done"
            "down" "download" "eye" "eye-off" "file" "film" "folder" "folder-open"
            "image" "link" "lock" "minus" "more" "music" "next" "pack"
            "plus" "search" "sliders" "square" "table" "text" "trash" "up"
        );
        Ok(Some(bytes.into()))
    }

    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

pub fn icon(name: &'static str, size: f32, color: Hsla) -> Svg {
    svg()
        .path(name)
        .size(px(size))
        .flex_none()
        .text_color(color)
}

/// A button. `main` marks the one most people want.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    main: bool,
    colors: Colors,
) -> Stateful<Div> {
    let label = label.into();
    let (fill, hover, text, ring) = if main {
        (
            colors.accent,
            colors.accent.opacity(0.85),
            colors.on_accent,
            colors.text,
        )
    } else {
        (colors.control, colors.hover, colors.text, colors.focus)
    };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .focusable()
        .tab_stop(true)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(CONTROL))
        .px(px(12.0))
        .rounded(px(CORNER))
        .font_weight(FontWeight::MEDIUM)
        .border_2()
        .border_color(gpui::transparent_black())
        .bg(fill)
        .text_color(text)
        .hover(move |style| style.bg(hover))
        .focus_visible(move |style| style.border_color(ring))
        .when(!label.is_empty(), |button| button.child(label))
}

/// A button with only a picture. `label` is for screen readers, and up to a colon also shown with
/// the `keys` when the pointer rests on it. Without `keys`, nothing is shown: for a button whose
/// menu is open.
pub fn icon_button(
    id: impl Into<ElementId>,
    picture: &'static str,
    label: impl Into<SharedString>,
    keys: Option<&'static str>,
    colors: Colors,
) -> Stateful<Div> {
    let label = label.into();
    let shown = SharedString::from(label.split(": ").next().unwrap_or_default().to_owned());
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .when_some(keys.filter(|keys| !keys.is_empty()), |button, keys| {
            button.aria_keyshortcuts(keys)
        })
        .when_some(keys, |button, keys| {
            button.tooltip(move |_, cx| cx.new(|_| Tip(shown.clone(), keys)).into())
        })
        .focusable()
        .tab_stop(true)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(CONTROL))
        .rounded(px(CORNER))
        .border_2()
        .border_color(gpui::transparent_black())
        .hover(move |style| style.bg(colors.hover))
        .focus_visible(move |style| style.border_color(colors.focus))
        .child(icon(picture, ICON, colors.text))
}

/// A quiet button that is only text, for what few people need.
pub fn text_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    colors: Colors,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.into())
        .focusable()
        .tab_stop(true)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.0))
        .h(px(SMALL_CONTROL))
        .px(px(4.0))
        .rounded(px(INNER_CORNER))
        .border_2()
        .border_color(gpui::transparent_black())
        .text_color(colors.quiet)
        .hover(move |style| style.bg(colors.control).text_color(colors.text))
        .focus_visible(move |style| style.border_color(colors.focus))
}

/// A few choices next to each other, of which one is on. Like everywhere, Tab goes to the group
/// and the arrow keys go through it.
pub fn choices<V: 'static, T: Copy + PartialEq + 'static, const N: usize>(
    label: &'static str,
    all: [(T, &'static str); N],
    chosen: T,
    choose: fn(&mut V, T, &mut Context<V>),
    colors: Colors,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    let focus = group_focus(label, window, cx);
    let has_focus = focus.is_focused(window);
    let at = all.iter().position(|(value, _)| *value == chosen);
    let at = at.unwrap_or(0);
    div()
        .id(label)
        .role(Role::RadioGroup)
        .aria_label(label)
        .track_focus(&focus)
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
            let to = match event.keystroke.key.as_str() {
                "left" | "up" => (at + N - 1) % N,
                "right" | "down" => (at + 1) % N,
                _ => return,
            };
            cx.stop_propagation();
            choose(this, all[to].0, cx);
        }))
        .flex()
        .gap(px(2.0))
        .p(px(1.0))
        .border_2()
        .border_color(gpui::transparent_black())
        .focus_visible(move |style| style.border_color(colors.focus))
        .rounded(px(CORNER))
        .bg(colors.control)
        .children(all.into_iter().enumerate().map(|(i, (value, name))| {
            let on = value == chosen;
            div()
                .id(name)
                .role(Role::RadioButton)
                .aria_label(name)
                .aria_toggled(Toggled::from(on))
                // The group has the focus, and this is what is read.
                .when(on && has_focus, |choice| choice.aria_active_descendant())
                .aria_position_in_set(i + 1)
                .aria_size_of_set(N)
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .h(px(26.0))
                .rounded(px(INNER_CORNER))
                .when(on, |choice| {
                    choice
                        .bg(colors.chosen)
                        .shadow_sm()
                        .font_weight(FontWeight::MEDIUM)
                })
                .when(!on, |choice| {
                    choice
                        .text_color(colors.quiet)
                        .hover(move |style| style.text_color(colors.text))
                })
                .child(name)
                .on_click(cx.listener(move |this, _, _, cx| {
                    choose(this, value, cx);
                }))
        }))
}

/// Stays the same as long as the group is shown.
pub fn group_focus(id: &'static str, window: &mut Window, cx: &mut App) -> FocusHandle {
    let kept = window.use_keyed_state(SharedString::from(format!("focus {id}")), cx, |_, cx| {
        cx.focus_handle().tab_stop(true)
    });
    kept.read(cx).clone()
}

/// For a button whose words change with a click. GPUI may show those from before it otherwise.
pub fn tip(text: &'static str, cx: &mut gpui::App) -> gpui::AnyView {
    cx.new(|_| Tip(text.into(), "")).into()
}

/// What a button does, shown when the pointer rests on it.
struct Tip(SharedString, &'static str);

impl Render for Tip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::of(window);
        // Below the pointer, not under it.
        div().pt(px(16.0)).child(
            div()
                .flex()
                .gap(px(8.0))
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(INNER_CORNER))
                .border_1()
                .border_color(colors.line)
                .bg(colors.raised)
                .shadow_sm()
                .text_size(px(SMALL))
                .text_color(colors.text)
                .child(self.0.clone())
                .when(!self.1.is_empty(), |tip| {
                    tip.child(div().text_color(colors.quiet).child(self.1))
                }),
        )
    }
}

/// What a place says that has nothing to show. A button can follow.
pub fn empty(picture: &'static str, text: Stateful<Div>, colors: Colors) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .p(px(16.0))
        .text_color(colors.quiet)
        .child(icon(picture, EMPTY_ICON, colors.quiet.opacity(0.6)))
        .child(text)
}

/// The blue of the app's icon.
pub fn brand(angle: f32) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(rgb(0x5b9bff), 0.0),
        linear_color_stop(rgb(0x2360e0), 1.0),
    )
}

/// A picture on a soft square of its own color, at the start of a row.
pub fn tile(picture: &'static str, color: Hsla) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(24.0))
        .rounded(px(INNER_CORNER))
        .bg(color.opacity(0.14))
        .child(icon(picture, ICON, color))
}

#[cfg(test)]
mod tests {
    use super::{Colors, family};
    use gpui::{Hsla, Rgba};

    fn over(top: Hsla, below: Hsla) -> Rgba {
        let (top, below) = (Rgba::from(top), Rgba::from(below));
        let mix = |t: f32, b: f32| t * top.a + b * (1.0 - top.a);
        Rgba {
            r: mix(top.r, below.r),
            g: mix(top.g, below.g),
            b: mix(top.b, below.b),
            a: 1.0,
        }
    }

    fn contrast(one: Rgba, other: Rgba) -> f32 {
        let light = |c: Rgba| {
            let part = |c: f32| match c <= 0.04045 {
                true => c / 12.92,
                false => ((c + 0.055) / 1.055).powf(2.4),
            };
            0.2126 * part(c.r) + 0.7152 * part(c.g) + 0.0722 * part(c.b) + 0.05
        };
        let (one, other) = (light(one), light(other));
        one.max(other) / one.min(other)
    }

    /// As WCAG AA asks: 4.5 for text, 3 for what shows where something is.
    #[test]
    fn everything_can_be_seen() {
        for is_dark in [false, true] {
            let c = Colors::new(is_dark);
            let plain = |color: Hsla| over(color, color);
            for below in [c.window, c.list, c.raised] {
                let on = |top: Hsla, fill: Hsla| {
                    let fill = over(fill, below);
                    contrast(plain(top), fill)
                };
                let nothing = gpui::transparent_black();
                for fill in [nothing, c.control, c.hover] {
                    assert!(on(c.text, fill) >= 4.5, "text, dark: {is_dark}");
                    let quiet = on(c.quiet, fill);
                    assert!(quiet >= 4.5, "quiet, dark: {is_dark}, {quiet}");
                    assert!(on(c.focus, fill) >= 3.0, "focus, dark: {is_dark}");
                }
                assert!(on(c.error, nothing) >= 4.5, "error, dark: {is_dark}");
                assert!(on(c.good, nothing) >= 3.0, "good, dark: {is_dark}");
                let edge = on(c.edge, nothing);
                assert!(edge >= 3.0, "edge, dark: {is_dark}, {edge}");
            }
            for (top, below) in [
                (c.text, c.selected),
                (c.quiet, c.selected),
                (c.on_accent, c.accent),
                (c.on_accent, c.danger),
            ] {
                let seen = contrast(plain(top), plain(below));
                assert!(seen >= 4.5, "dark: {is_dark}, {seen}");
            }
        }
    }

    /// New sizes have to come from the scheme.
    #[test]
    fn sizes_come_from_the_scheme() {
        const SOURCES: [&str; 10] = [
            include_str!("view.rs"),
            include_str!("sheet.rs"),
            include_str!("jobs.rs"),
            include_str!("preview.rs"),
            include_str!("quick.rs"),
            include_str!("field.rs"),
            include_str!("files.rs"),
            include_str!("frame.rs"),
            include_str!("settings_window.rs"),
            include_str!("updates.rs"),
        ];
        const SPACES: [f32; 9] = [1.0, 2.0, 4.0, 6.0, 8.0, 12.0, 16.0, 20.0, 24.0];
        let sizes = |source: &'static str, what: &str| -> Vec<&'static str> {
            let parts = source.split(what).skip(1);
            parts.map(|part| part.split(')').next().unwrap()).collect()
        };
        for source in SOURCES {
            for what in [".text_size(px(", ".rounded(px("] {
                for size in sizes(source, what) {
                    assert!(size.parse::<f32>().is_err(), "{what}{size}");
                }
            }
            for what in [".gap(px(", ".p(px(", ".px(px(", ".py(px("] {
                for size in sizes(source, what) {
                    let known = size.parse().is_ok_and(|size: f32| SPACES.contains(&size));
                    assert!(known || size.parse::<f32>().is_err(), "{what}{size}");
                }
            }
        }
    }

    #[test]
    fn files_are_known_by_their_ending() {
        assert_eq!(family("JPG"), "image");
        assert_eq!(family("numbers"), "table");
        for other in ["", "é", "日本語", "averylongending"] {
            assert_eq!(family(other), "file");
        }
    }
}
