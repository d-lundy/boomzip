# The design of boomzip

boomzip and [boomrust](https://github.com/d-lundy/boomrust) share one design. Its rules, colors and
sizes are in [boomdesign](https://github.com/d-lundy/boomdesign/blob/main/design.md), and boomzip takes
the values from there. This page has only what is not shared.

![The list, light and dark](design/list.png)
![A question and the start screen](design/sheet.png)

## Colors for kinds of files

Each is used for the icon, and at 14% for the tile behind it.

| Kind | Light | Dark | | Kind | Light | Dark |
| --- | --- | --- | --- | --- | --- | --- |
| folder | `2563eb` | `6ba3ff` | | archive | `b45309` | `f7b955` |
| image | `9333ea` | `c792ff` | | table | `15803d` | `62d58a` |
| video | `db2777` | `ff8cc3` | | document | `475569` | `a9bbd3` |
| audio | `e11d48` | `ff8a9f` | | code | `0f766e` | `5fd4c5` |

They are in [look.rs](../src/app/look.rs).

## Only in boomzip

- **The icon** shows layers pressed thinner. Never a picture of a zipper.
- **Versions** are the last row of the first page in Settings.

## Not as the shared design says yet

- With a contrast theme of Windows, boomzip keeps its own colors.
