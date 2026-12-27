//! A text field for one line. GPUI has none of its own.

use std::ops::Range;

use gpui::accesskit::{Node, TextPosition, TextSelection};
use gpui::{
    A11ySubtreeBuilder, App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, PaintQuad, Pixels,
    Point, Role, ShapedLine, SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window,
    actions, div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use super::look::{CORNER, Colors, ICON, icon};
use super::{SelectAll, text};

actions!(
    field,
    [
        Left,
        Right,
        WordLeft,
        WordRight,
        Start,
        End,
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
        SelectStart,
        SelectEnd,
        Backspace,
        Delete,
        DeleteWord,
        Cut,
        Copy,
        Paste,
    ]
);

/// Takes the place of each character of a hidden password.
const DOT: &str = "•";

/// Sent after the text changed.
pub struct Edited;

pub struct Field {
    label: SharedString,
    /// Shown while there is no text.
    pub placeholder: SharedString,
    /// At the start.
    pub picture: Option<&'static str>,
    text: String,
    /// Shows dots, and never gives the text to the clipboard or a screen reader.
    pub secret: bool,
    focus: FocusHandle,
    selected: Range<usize>,
    /// The cursor is at the start of the selection.
    reversed: bool,
    /// What an input method is still composing.
    marked: Option<Range<usize>>,
    /// How far long text is scrolled.
    scroll: Pixels,
    drawn: Option<(ShapedLine, Bounds<Pixels>)>,
    dragging: bool,
}

impl EventEmitter<Edited> for Field {}

impl Focusable for Field {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Field {
    pub fn new(label: impl Into<SharedString>, secret: bool, cx: &mut Context<Self>) -> Self {
        Self {
            label: label.into(),
            placeholder: SharedString::default(),
            picture: None,
            text: String::new(),
            secret,
            focus: cx.focus_handle().tab_stop(true),
            selected: 0..0,
            reversed: false,
            marked: None,
            scroll: px(0.0),
            drawn: None,
            dragging: false,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.text.clear();
        self.selected = 0..0;
        self.reversed = false;
        self.marked = None;
        cx.notify();
    }

    /// Fills in a text, of which the first `selected` bytes are selected.
    pub fn set(&mut self, text: String, selected: usize) {
        self.text = text;
        self.selected = 0..selected;
        self.reversed = false;
        self.marked = None;
    }

    fn cursor(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    fn before(&self, at: usize) -> usize {
        let mut all = self.text[..at].grapheme_indices(true);
        all.next_back().map_or(0, |(start, _)| start)
    }

    fn after(&self, at: usize) -> usize {
        let next = self.text[at..].graphemes(true).next();
        at + next.map_or(0, str::len)
    }

    fn word_before(&self, at: usize) -> usize {
        if self.secret {
            return 0; // Where words end would tell something about the password.
        }
        let mut words = self.text[..at].unicode_word_indices();
        words.next_back().map_or(0, |(start, _)| start)
    }

    fn word_after(&self, at: usize) -> usize {
        if self.secret {
            return self.text.len();
        }
        let word = self.text[at..].unicode_word_indices().next();
        word.map_or(self.text.len(), |(start, word)| at + start + word.len())
    }

    fn move_to(&mut self, at: usize, cx: &mut Context<Self>) {
        self.selected = at..at;
        self.reversed = false;
        cx.notify();
    }

    fn select_to(&mut self, at: usize, cx: &mut Context<Self>) {
        let other = if self.reversed {
            self.selected.end
        } else {
            self.selected.start
        };
        self.selected = at.min(other)..at.max(other);
        self.reversed = at < other;
        cx.notify();
    }

    fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, text, window, cx);
    }

    /// Deletes the selection. Without one, everything between the cursor and `to`.
    fn delete_to(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            self.select_to(to, cx);
        }
        self.insert("", window, cx);
    }

    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        if self.selected.is_empty() || self.secret {
            return false;
        }
        let text = self.text[self.selected.clone()].to_owned();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    /// What is drawn.
    fn shown(&self) -> String {
        if self.secret {
            DOT.repeat(self.text.chars().count())
        } else {
            self.text.clone()
        }
    }

    /// The characters and the cursor, so that a screen reader follows both while someone types.
    fn spoken(&self) -> impl FnOnce(&mut A11ySubtreeBuilder) + 'static {
        let shown = self.shown();
        let lengths = characters(&shown);
        let index = |at| character_at(&lengths, at);
        let (start, end) = (self.selected.start, self.selected.end);
        let (start, end) = (index(self.to_shown(start)), index(self.to_shown(end)));
        let (anchor, focus) = match self.reversed {
            true => (end, start),
            false => (start, end),
        };
        let words = match self.secret {
            true => Vec::new(), // Where words end would tell something about the password.
            // A run of text has room for 255. The end of a very long one is one word.
            false => {
                let words = shown.unicode_word_indices();
                words
                    .filter_map(|(at, _)| index(at).try_into().ok())
                    .collect()
            }
        };
        move |builder| {
            let id = builder.synthetic_node_id("text");
            let mut run = Node::new(Role::TextRun);
            run.set_value(shown);
            run.set_character_lengths(lengths);
            run.set_word_starts(words);
            builder.push_child(id, run);
            let place = |character_index| TextPosition {
                node: id,
                character_index,
            };
            builder.parent_node().set_text_selection(TextSelection {
                anchor: place(anchor),
                focus: place(focus),
            });
        }
    }

    /// Where in the drawn text a place in the real text is.
    fn to_shown(&self, at: usize) -> usize {
        if self.secret {
            self.text[..at].chars().count() * DOT.len()
        } else {
            at
        }
    }

    fn real_index(&self, at: usize) -> usize {
        if self.secret {
            let mut characters = self.text.char_indices();
            characters
                .nth(at / DOT.len())
                .map_or(self.text.len(), |(at, _)| at)
        } else {
            at
        }
    }

    fn at_position(&self, position: Point<Pixels>) -> usize {
        match &self.drawn {
            Some((line, bounds)) if !self.text.is_empty() => {
                let x = position.x - bounds.left() + self.scroll;
                self.real_index(line.closest_index_for_x(x))
                    .min(self.text.len())
            }
            _ => 0,
        }
    }

    fn pressed(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.dragging = true;
        let at = self.at_position(event.position);
        match event.click_count {
            1 if event.modifiers.shift => self.select_to(at, cx),
            1 => self.move_to(at, cx),
            2 => {
                let end = self.word_after(at);
                let start = self.word_before(end);
                self.move_to(start, cx);
                self.select_to(end, cx);
            }
            _ => {
                self.move_to(0, cx);
                self.select_to(self.text.len(), cx);
            }
        }
    }

    fn index_of_utf16(&self, at: usize) -> usize {
        let mut units = 0;
        for (index, character) in self.text.char_indices() {
            if units >= at {
                return index;
            }
            units += character.len_utf16();
        }
        self.text.len()
    }

    fn to_utf16(&self, at: usize) -> usize {
        self.text[..at].encode_utf16().count()
    }

    fn range_of_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let start = self.index_of_utf16(range.start);
        start..self.index_of_utf16(range.end).max(start)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.to_utf16(range.start)..self.to_utf16(range.end)
    }

    /// Puts `text` in place of `range`, and returns where it went.
    fn replace(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Range<usize> {
        let range = range
            .map(|range| self.range_of_utf16(&range))
            .or(self.marked.take())
            .unwrap_or(self.selected.clone());
        // There is only one line.
        let text = text.replace(['\n', '\r', '\t'], " ");
        self.text.replace_range(range.clone(), &text);
        let end = range.start + text.len();
        self.selected = end..end;
        self.reversed = false;
        cx.emit(Edited);
        cx.notify();
        range.start..end
    }
}

/// How the system's input methods talk to the field. They count in UTF-16.
impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.secret {
            return None;
        }
        let range = self.range_of_utf16(&range);
        actual.replace(self.range_to_utf16(&range));
        Some(self.text[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected),
            reversed: self.reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(range, text, cx);
        self.marked = None;
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new = self.replace(range, text, cx);
        if let Some(selected) = selected {
            let start = self.to_utf16(new.start);
            let selected = start + selected.start..start + selected.end;
            let selected = self.range_of_utf16(&selected);
            self.selected = selected.start.min(new.end)..selected.end.min(new.end);
        }
        self.marked = (!new.is_empty()).then_some(new);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_of_utf16(&range);
        let (line, _) = self.drawn.as_ref()?;
        let x = |at| bounds.left() + line.x_for_index(self.to_shown(at)) - self.scroll;
        Some(Bounds::from_corners(
            point(x(range.start), bounds.top()),
            point(x(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.to_utf16(self.at_position(point)))
    }
}

/// How many bytes each character has, for a screen reader. Longer ones than it knows are split.
fn characters(text: &str) -> Vec<u8> {
    let mut lengths = Vec::new();
    for character in text.graphemes(true) {
        match u8::try_from(character.len()) {
            Ok(length) => lengths.push(length),
            Err(_) => lengths.extend(character.chars().map(|c| c.len_utf8() as u8)),
        }
    }
    lengths
}

/// Which character starts at this byte.
fn character_at(lengths: &[u8], byte: usize) -> usize {
    let mut end = 0;
    let is_before = |length: &&u8| {
        end += usize::from(**length);
        end <= byte
    };
    lengths.iter().take_while(is_before).count()
}

/// Draws the text, the selection and the cursor.
struct Line {
    field: Entity<Field>,
    colors: Colors,
}

struct Prepared {
    line: ShapedLine,
    scroll: Pixels,
    mark: PaintQuad,
}

impl Element for Line {
    type RequestLayoutState = ();
    type PrepaintState = Option<Prepared>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Prepared> {
        let field = self.field.read(cx);
        let style = window.text_style();
        let shown = field.shown();
        let marked = field.marked.clone().unwrap_or(0..0);
        let marked = field.to_shown(marked.start)..field.to_shown(marked.end);
        let line = UnderlineStyle {
            color: Some(style.color),
            thickness: px(1.0),
            wavy: false,
        };
        // Selected letters only sometimes have another color.
        let other = self.colors.selected_text();
        let chosen = field.selected.clone();
        let chosen = field.to_shown(chosen.start)..field.to_shown(chosen.end);
        let chosen = if other.is_some() { chosen } else { 0..0 };
        let mut edges = [
            0,
            marked.start,
            marked.end,
            chosen.start,
            chosen.end,
            shown.len(),
        ];
        edges.sort_unstable();
        let runs: Vec<_> = edges
            .windows(2)
            .filter(|edge| edge[0] < edge[1])
            .map(|edge| TextRun {
                len: edge[1] - edge[0],
                font: style.font(),
                color: match other {
                    Some(other) if chosen.contains(&edge[0]) => other,
                    _ => style.color,
                },
                background_color: None,
                underline: marked.contains(&edge[0]).then_some(line),
                strikethrough: None,
            })
            .collect();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(shown.into(), font_size, &runs, None);

        // Keeps the cursor in sight.
        let x = |at| line.x_for_index(field.to_shown(at));
        let (cursor, room) = (x(field.cursor()), bounds.size.width - px(2.0));
        let most = (line.width - room).max(px(0.0));
        let scroll = field
            .scroll
            .clamp(cursor - room, cursor)
            .clamp(px(0.0), most);
        let left = bounds.left() - scroll;
        let (from, width, color) = if field.selected.is_empty() {
            (left + cursor, px(1.5), self.colors.accent)
        } else {
            let (from, to) = (x(field.selected.start), x(field.selected.end));
            (left + from, to - from, self.colors.selected)
        };
        let mark = fill(
            Bounds::new(point(from, bounds.top()), size(width, bounds.size.height)),
            color,
        );
        Some(Prepared { line, scroll, mark })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepared: &mut Option<Prepared>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(Prepared { line, scroll, mark }) = prepared.take() else {
            return;
        };
        let focus = self.field.read(cx).focus.clone();
        let input = ElementInputHandler::new(bounds, self.field.clone());
        window.handle_input(&focus, input, cx);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if focus.is_focused(window) {
                window.paint_quad(mark);
            }
            let origin = point(bounds.left() - scroll, bounds.top());
            let height = window.line_height();
            // Only fails when the graphics card does. The next frame tries again.
            let _ = line.paint(origin, height, gpui::TextAlign::Left, None, window, cx);
        });
        self.field.update(cx, |field, _| {
            field.scroll = scroll;
            field.drawn = Some((line, bounds));
        });
    }
}

impl Render for Field {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::of(window);
        let focused = self.focus.is_focused(window);
        // Together always the same, so that the text stays where it is.
        let (line, space) = if focused { (2.0, 8.0) } else { (1.0, 9.0) };
        div()
            .id("field")
            .role(if self.secret {
                Role::PasswordInput
            } else {
                Role::TextInput
            })
            .aria_label(self.label.clone())
            .when(!self.secret, |field| field.aria_value(self.text.clone()))
            .when(!self.placeholder.is_empty(), |field| {
                field.aria_placeholder(self.placeholder.clone())
            })
            .a11y_synthetic_children(self.spoken())
            .key_context("Field")
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .flex()
            .items_center()
            .h(px(text::control()))
            .w_full()
            .px(px(space))
            .rounded(px(CORNER))
            .border(px(line))
            .border_color(if focused { colors.focus } else { colors.edge })
            .bg(colors.list)
            .line_height(px(text::fit(18.0, 18.0)))
            .on_action(cx.listener(|this, _: &Left, _, cx| {
                let at = match this.selected.is_empty() {
                    true => this.before(this.cursor()),
                    false => this.selected.start,
                };
                this.move_to(at, cx);
            }))
            .on_action(cx.listener(|this, _: &Right, _, cx| {
                let at = match this.selected.is_empty() {
                    true => this.after(this.cursor()),
                    false => this.selected.end,
                };
                this.move_to(at, cx);
            }))
            .on_action(cx.listener(|this, _: &WordLeft, _, cx| {
                this.move_to(this.word_before(this.cursor()), cx);
            }))
            .on_action(cx.listener(|this, _: &WordRight, _, cx| {
                this.move_to(this.word_after(this.cursor()), cx);
            }))
            .on_action(cx.listener(|this, _: &Start, _, cx| this.move_to(0, cx)))
            .on_action(cx.listener(|this, _: &End, _, cx| this.move_to(this.text.len(), cx)))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                this.select_to(this.before(this.cursor()), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                this.select_to(this.after(this.cursor()), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectWordLeft, _, cx| {
                this.select_to(this.word_before(this.cursor()), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectWordRight, _, cx| {
                this.select_to(this.word_after(this.cursor()), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectStart, _, cx| this.select_to(0, cx)))
            .on_action(cx.listener(|this, _: &SelectEnd, _, cx| {
                this.select_to(this.text.len(), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.move_to(0, cx);
                this.select_to(this.text.len(), cx);
            }))
            .on_action(cx.listener(|this, _: &Backspace, window, cx| {
                this.delete_to(this.before(this.cursor()), window, cx);
            }))
            .on_action(cx.listener(|this, _: &Delete, window, cx| {
                this.delete_to(this.after(this.cursor()), window, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteWord, window, cx| {
                this.delete_to(this.word_before(this.cursor()), window, cx);
            }))
            .on_action(cx.listener(|this, _: &Copy, _, cx| {
                this.copy(cx);
            }))
            .on_action(cx.listener(|this, _: &Cut, window, cx| {
                if this.copy(cx) {
                    this.insert("", window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Paste, window, cx| {
                if let Some(text) = super::clipboard::text(cx) {
                    // Copied text often ends with a line break that nobody sees.
                    this.insert(text.trim_end_matches(['\n', '\r']), window, cx);
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pressed))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.dragging && event.pressed_button == Some(MouseButton::Left) {
                    this.select_to(this.at_position(event.position), cx);
                }
            }))
            .relative()
            .children(self.picture.map(|name| {
                div()
                    .flex_none()
                    .mr(px(8.0))
                    .child(icon(name, ICON, colors.quiet))
            }))
            .when(
                self.text.is_empty() && !self.placeholder.is_empty(),
                |field| {
                    field.child(
                        div()
                            .absolute()
                            .left(px(space + if self.picture.is_some() { 24.0 } else { 0.0 }))
                            .text_color(colors.hint)
                            .child(self.placeholder.clone()),
                    )
                },
            )
            .child(Line {
                field: cx.entity(),
                colors,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_for_a_screen_reader() {
        let lengths = characters("aé\u{1F469}\u{200D}\u{1F680}b");
        assert_eq!(lengths, [1, 2, 11, 1]);
        let places = [0, 1, 3, 14, 15].map(|byte| character_at(&lengths, byte));
        assert_eq!(places, [0, 1, 2, 3, 4]);
        // One letter with more marks than fit into a number of this size.
        let long = format!("e{}", "\u{301}".repeat(200));
        assert_eq!(characters(&long).len(), 201);
        assert_eq!(characters("").len(), 0);
    }
}
