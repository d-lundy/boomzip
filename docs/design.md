# The design of boomzip and boomrust

Both apps use this scheme, so that they look and behave like one family. The code is in
[look.rs](../src/app/look.rs) and [motion.rs](../src/app/motion.rs). When this page and the code
differ, one of them is wrong: change both, in both apps.

![The list, light and dark](design/list.png)
![A question and the start screen](design/sheet.png)

## The idea

1. **The user's files are the subject.** Surfaces are gray. Color means something, or it isn't there.
2. **One main button.** Blue filled, once per window or sheet. It says what will happen: "Extract
   All", never "OK".
3. **Few values.** Four text sizes, four corners, one spacing scale. If a size isn't below, use the
   nearest one. Don't add one.
4. **Quiet until needed.** Rare options are in a menu or behind "More options".
5. **It feels like the system.** System font, light and dark, reduced motion, usual shortcuts.

## Colors

Use the role, never a hex value in a view. `Colors::of(window)` picks light or dark.

| Role | Light | Dark | For |
| --- | --- | --- | --- |
| `window` | `f6f6f8` | `1f1f23` | bars, sidebars, the area behind a picture that is edited |
| `list` | `ffffff` | `18181b` | content, and inside text fields |
| `raised` | `ffffff` | `2a2a30` | cards, menus, sheets, floating panels |
| `text` | `18181b` | `f4f4f6` | text and icons |
| `quiet` | `5a5a64` | `b8b8c2` | labels, notes, columns, shortcuts |
| `control` | `18181b` at 7% | white at 10% | gray buttons, tracks |
| `hover` | `18181b` at 12% | white at 14% | gray buttons under the pointer, the chosen menu item |
| `line` | `18181b` at 12% | white at 13% | between areas, around cards |
| `edge` | `8a8a96` | `777784` | around text fields and empty check marks |
| `chosen` | `ffffff` | `63636f` | the choice that is on, in a row of choices |
| `accent` | `2563eb` | `2f6feb` | the main button, check marks and switches that are on |
| `on_accent` | `ffffff` | `ffffff` | on `accent` and `danger` |
| `focus` | `2563eb` | `7db0ff` | the ring around what the keyboard would press |
| `selected` | `dce8fe` | `233a66` | selected rows, and a place where files can be dropped |
| `error` | `b3261e` | `ff8a80` | text and icons that say what went wrong |
| `danger` | `c62828` | `c93a34` | the main button when it takes something away |
| `good` | `15803d` | `4ade80` | the icon of something that worked |

- `control`, `hover` and `line` are see-through, so they are equally visible on every surface.
- Behind a sheet: black at 40%. Something that can't be used now: 40% opacity.
- The brand gradient goes from `5b9bff` to `2360e0`. Only for the app icons, the
  mark in a title bar, the large tile on a start screen and progress. What lies on it is white.

Kinds of files have a color. It is used for the icon, and at 14% for the tile behind it.

| Kind | Light | Dark | | Kind | Light | Dark |
| --- | --- | --- | --- | --- | --- | --- |
| folder | `2563eb` | `6ba3ff` | | archive | `b45309` | `f7b955` |
| image | `9333ea` | `c792ff` | | table | `15803d` | `62d58a` |
| video | `db2777` | `ff8cc3` | | document | `475569` | `a9bbd3` |
| audio | `e11d48` | `ff8a9f` | | code | `0f766e` | `5fd4c5` |

## Text

The system font. Fixed width (Menlo, Consolas, DejaVu Sans Mono) only for the contents of files.

| Name | Size | Weight | For |
| --- | --- | --- | --- |
| `SMALL` | 12 | regular | notes, labels above fields, column heads, places, tooltips |
| `BODY` | 13 | regular; medium on buttons and for the choice that is on; semibold for where you are | everything else |
| `TITLE` | 16 | semibold | the title of a sheet or page |
| `HERO` | 20 | semibold | one line on a start or first-run screen |

Quiet text is `quiet` or `SMALL`, often both. Nothing is smaller than 12.

## Sizes

| What | Values |
| --- | --- |
| Space | 2, 4, 8, 12, 16, 20, 24. 6 is only for evening out a 2 px ring. |
| Corners | `MARK_CORNER` 4 check marks · `INNER_CORNER` 6 what lies in a control, tiles, text buttons, tooltips · `CORNER` 8 buttons, fields, rows, menu items · `CARD_CORNER` 12 cards, menus, sheets, panels |
| Heights | `CONTROL` 32 buttons, fields, choices · `SMALL_CONTROL` 24 text buttons · menu item 28 · row 34 · bar 52 · column heads 28 |
| Icons | `TINY_ICON` 12 in small text and check marks · `ICON` 16 in controls and tiles · `STATUS_ICON` 20 before a message · `EMPTY_ICON` 32 in an empty place |
| Shadows | `sm` the choice that is on, tooltips · `lg` menus and floating panels · `xl` sheets |

**Everything lines up 16 px from the edge of the window**: titles, column heads, the tiles in rows,
the text at the bottom, the icons in the bar. A highlight reaches 8 px further out.

An inner corner is the outer one minus the space between: a menu has 12, its space is 4, its items
have 8.

## Controls

Every one has a role and a name for screen readers, can be reached with Tab and pressed with Return
or Space, and shows its focus with a **2 px ring in `focus`** (`text` on the main button). The ring's
place is always there, as a transparent border, so nothing moves.

| Control | Looks like |
| --- | --- |
| Button | 32 high, 12 + 2 at the sides, corner 8, medium. Gray `control`, `hover` under the pointer. The main one is `accent` with `on_accent`, 85% under the pointer. |
| Icon button | 32 × 32, icon 16, no fill, `hover` under the pointer. Always with a tooltip. |
| Text button | 24 high, `quiet`, `control` and `text` under the pointer. For what few people need. |
| Text field | 32 high, `list` inside, 1 px `edge`, with focus 2 px `focus`. An icon at its start is 16 and `quiet`. The hint is `quiet`. |
| Choices (2 to 5) | One 32 high track in `control` with 3 px space. The one that is on: `chosen`, shadow `sm`, medium. The others: `quiet`. Tab goes to the group, arrows go through it. |
| Check mark | 16 × 16, corner 4, `edge`. On: `accent` with a 12 px check. For options in a sheet. |
| Switch | 36 × 20, round, knob 16. On: `accent`; off: `edge`; knob white. For settings that take effect at once. |
| Tooltip | `raised`, `line`, corner 6, shadow `sm`, `SMALL`, 8 and 4 px space. Says what the button does, with its shortcut in `quiet` if it has one. None while the button's own menu is open. |

## Parts of a window

| Part | Looks like |
| --- | --- |
| Bar | 52 high, `window`. It is also the title bar, so empty places move the window. On macOS, 86 px are free for the round buttons. Where you are is semibold; the way there is `quiet`. |
| Window buttons | At the end of the bar, over everything, also over a sheet. Windows: 46 wide and as high as the bar, the system's own signs, `hover`, and `danger` for closing. Linux: 24 px circles in `control`, 36 apart, in the order the desktop says. In a window that isn't in front they are `quiet`. |
| Edge of a Linux window | Corner 12, a `line`, shadow `lg`. The 12 px around it resize the window. None where the window touches the edge of the screen. |
| Row | 34 high: 1 px space, 32 of highlight, corner 8. Tile 24 with a 16 icon, 8 px, name, then columns in `SMALL` and `quiet`. Numbers and dates are aligned right. |
| Dragging in the list | Where it can be dropped is filled with `selected`. What was cut stays in its place at 50% until it is pasted. |
| Sheet | 460 wide, corner 12, 20 px inside, 16 px between title, content and buttons. Labels stand above fields with 4 px. Rows are 16 px apart. |
| Menu | 280 wide, 4 px inside, items 28 with the shortcut at the right in `quiet`. A line between groups. "…" when more is asked. |
| Message | A card at the bottom: status icon 20, what happened, one button, close. It doesn't cover anything and stays until it is closed. |
| Progress | 6 px, round, brand gradient on `control`. How far and how long at the right, in `SMALL` and `quiet`. |
| Empty place | Icon 32 at 60%, a sentence in `quiet`, and a button if something can be done. |
| Floating panel | `raised`, `line`, corner 12, 4 px inside, 2 px between buttons, shadow `lg`. |
| Settings | Pages at the left on `window`, content on `list`. Groups are cards with a `line`; each row is at least 48 high and has its name, a `SMALL` note, and the control at the right. The version is the last row of the first page. |
| Keys | Caps in `raised` with a `line`, corner 6, medium. |

A tool that is on, in a floating panel, is filled with `control` and its icon is `accent` (`focus` in
dark).

### Sheets

- The title is the question or the task, and names the thing: "Delete “a.txt” from this archive?"
  Long names lose their middle, so that the question can always be read.
- Buttons are at the right: Cancel, then the main one. A different way out is at the far left.
- Return does what was asked for. The exception is a question that Return itself opened about
  something risky: there, Cancel is the main button.
- What can't be undone says so, and its button is `danger`.

## Motion

Things move to show where they come from, once, and never while nothing happens. All use
`ease_out_quint`, and none run if the system asks for less motion.

| Name | Time | For |
| --- | --- | --- |
| `fade` | 200 ms | the cover behind a sheet, a preview |
| `rise` | 240 ms | sheets from 16 px, messages from 14 px, menus from −6 px |
| `slide` | 260 ms | going into a folder and back |
| `grow` | 600 ms | a bar that shows shares |

Hover and focus change at once.

## Words

- Short, whole sentences. Say what happened and what to do, not what the program did inside.
- Buttons and menu items are in title case and start with a verb. Everything else is in sentence case.
- "can’t", not "unable to". No "please", "sorry", "oops" or "!".
- “Curly quotes” around names, and a real "…".

## Can everyone use it?

- Text has a contrast of at least 4.5, and rings, field edges and status icons at least 3, on every
  surface and in both looks. `everything_can_be_seen` in look.rs tests it.
- Color never says something alone. There is always a word or an icon too.
- Everything works with the keyboard. Tab stays inside a sheet or menu, and Escape closes it. What can be
  dragged can also be cut and pasted, or has a button.
- Every text that is shown is in the tree for screen readers. On Windows and Linux, the name of a plain
  text is its value, not its label.
- A list or a row of choices keeps the focus, and the item in it that is on is the active descendant.
- Messages and errors are live: they are read when they appear, errors at once.
- Everything works in the smallest window. Columns go first, then labels; the main button never.

## Icons

[Lucide](https://lucide.dev), unchanged, 24 × 24 with a 2 px line, in one color. Each app has its own
app icon and may show it large on its start screen.

**Not in boomzip: a picture of a zipper.**

## What may differ

The app icon, what the windows contain, and colors that belong to the content: in boomrust, the
colors people draw with, and marks that have to be visible on any picture. Everything else is the same.

## Only in boomrust

- **The editor's dock** is a floating panel with up to three rows of 40. Rows have a `line` between
  them. Tools are icon buttons.
- **A number, color or font** that can be typed looks like a text field, also before the click.
- **Options in the dock** are check marks, because a gray word alone would look like a label.
- **Lines and handles on a picture** are `accent` with a white edge, so that they show on any picture.
- **The small capture screen in Settings** is a picture and has its own sizes. So does the real
  capture screen, which is drawn without GPUI. The real one uses the dark `accent`.

## Before a change is done

1. Look at it in light and dark, and in the smallest window.
2. Go through it with only the keyboard. Is the ring always visible?
3. No hex values, and no sizes that aren't above. `sizes_come_from_the_scheme` tests most of it.
4. Is there still only one main button?
