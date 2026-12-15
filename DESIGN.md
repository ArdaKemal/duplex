# Duplex Visual Design System — Cactus

A dark, quiet, native-feeling workspace. Neutral green-gray surfaces carry the structure and cactus green marks only what is selected, primary or alive. Everything visual lives in [`crates/app/src/design`](crates/app/src/design); update this guide whenever a convention changes.

| Module | Holds |
| --- | --- |
| [`tokens.rs`](crates/app/src/design/tokens.rs) | Color, radius, size, motion and shadow tokens, with a contrast test |
| [`typography.rs`](crates/app/src/design/typography.rs) | The type scale, applied with `.type_style(Type::…)` |
| [`icons.rs`](crates/app/src/design/icons.rs) | The embedded icon set and the `icon(…)` element |
| [`controls.rs`](crates/app/src/design/controls.rs) | `control`, buttons, navigation items, toolbars, fields, menus, tooltips, errors, drop overlay |
| [`status.rs`](crates/app/src/design/status.rs) | Sync states: icon, color and label |
| [`identity.rs`](crates/app/src/design/identity.rs) | Project icon and color, derived from the project name |
| [`avatar.rs`](crates/app/src/design/avatar.rs) | Avatars and overlapping member stacks |
| [`theme.rs`](crates/app/src/design/theme.rs) | Fonts, and the tokens projected onto gpui-component |

## Colors

Views use semantic tokens and never name a raw color.

### Surfaces

Depth comes from luminance first. Each layer is slightly lighter than the one below it.

| Token | Value | Use |
| --- | --- | --- |
| `surface::CANVAS` | `#0E110F` | The project graph, recessed below the workspace |
| `surface::APP` | `#0B0D0C` | Recessed outer tray behind floating pane sheets |
| `surface::SIDEBAR` | `#0E110F` | Quiet left rail seated on the tray |
| `surface::PANE_L0_INACTIVE` / `PANE_L0_ACTIVE` | `#101411` / `#131815` | Node canvas (L0), receded vs active |
| `surface::PANE_L1_INACTIVE` / `PANE_L1_ACTIVE` | `#141815` / `#191F1B` | Project workspace sheet (L1), receded vs active |
| `surface::PANE_L2_INACTIVE` / `PANE_L2_ACTIVE` | `#171C18` / `#1E2420` | Detail sheet (L2: files, chat, agent chat), receded vs active |
| `surface::WORKSPACE` | `#171C19` | Full-screen sheets (Users, workspace chat) |
| `surface::ELEVATED` | `#232925` | Composer, inline forms, attachments |
| `surface::NODE` | `#202521` | Project nodes |
| `surface::HOVER` / `PRESSED` | `#272D28` / `#303731` | Their states |
| `surface::MODAL` / `POPOVER` | `#1E231F` / `#232824` | Dialogs; menus and tooltips |

Controls that sit on several surfaces use the translucent `wash` tokens instead.

### Borders

- Subtle `#232824`: hairlines between inactive regions
- Default `#2B312D`: node and field edges
- Pane inactive `#202622`: muted 1 px rim around inactive floating pane sheets
- Pane active `#343E37`: crisp 1 px rim around the active floating pane sheet
- Strong `#3B443E`: hovered nodes, resized dividers, inputs, the root node
- Connection `#39443C`, and the accent mixed into the canvas at 62% for the selected branch
- Focus `#D5F0B3`: keyboard focus only, lighter than the accent so it never reads as selection

### Text

- Primary `#EFF2EF`, secondary `#A4ADA6`, muted `#8B958D`
- Disabled `#59625C`: unavailable or decorative content only, since it does not meet text contrast
- Metadata on a selected surface moves up from muted to secondary

Every text and semantic color keeps at least 4.5:1 on the surfaces it is used on. A test enforces this.

### Accent

- Base `#A3D65C`, hover `#B1E36B`, pressed `#8FBE4D`, text on accent `#15200E`
- Selection is the accent at 15% with primary text and a green icon, never a solid fill

### Semantic

Success `#42C9A0`, warning `#E3AB55`, error `#EF796F`, info `#77A9EB`, collaboration `#A894E8`.

## Typography

Segoe UI Variable Text, then Segoe UI. Monospace is Cascadia Mono, then Consolas. Fonts are matched by exact family name against what is installed: `Segoe UI Variable` alone is not a family and silently falls back to something else.

| Style | Size / line | Weight |
| --- | --- | --- |
| Workspace | 16 / 22 | Semibold |
| Section | 14 / 20 | Semibold |
| Project | 14 / 20 | Medium |
| Message | 14 / 21 | Regular |
| Body | 13 / 19 | Regular |
| Nav, Button | 13 / 18 | Medium |
| Meta | 12 / 16 | Regular |
| Label | 12 / 16 | Medium |
| Status | 11 / 16 | Medium |

Build hierarchy with weight and color before size.

## Geometry

- Spacing is a 4 px scale: 2, 4, 8, 12, 16, 20, 24, 32, 40, 48.
- Radii: control 4, button 5, navigation 6, node and popover 8, dialog 12.
- Sidebar 232, main toolbar 48, secondary toolbar 44, rows 32, buttons 28, in-row buttons 24.
- Icons 16, small icons 14, avatars 22.
- Text in a toolbar starts 20 px in. Rows reach past that margin by their own padding, so labels still line up with it.

## Icons

- Lucide outlines only, at one stroke weight, embedded as SVG. No Unicode symbols.
- An icon takes the color of the text around it unless it is given one, so it follows hover and disabled states.
- Icon-only buttons always have a tooltip.
- The logo is two offset lanes on a green tile. Do not redraw it.

## Components

- Build anything clickable on `control`. It provides eased hover and selection, a pressed fill, the focus ring, Enter and Space, and keeps clicks from stealing focus from an input or the editor.
- One solid green button per screen. Creation inside a panel is tonal, everything else is ghost or secondary.
- Actions that belong to a row appear on hover or keyboard focus and never move the layout.
- Add tooltips with `.tip(…)`. On a control, the tooltip stays closed once it has been pressed, so it never covers the dialog or menu it opened.
- Status is a colored icon with plain text. Settled states recede, and only states that want attention color their label. No badges behind them.
- Members are avatars, active people first. People who are away are gray. Overflow folds into `+N`, and the tooltip lists everyone.
- Project identity colors are independent of selection and of semantic colors.
- Shadows belong to nodes, active vertical panes (`pane_active_shadow()`, soft leftward ambient depth), and things that float: menus, dialogs, the lightbox.
- No gradients, glass, glow, large pills or nested outlines.

## Vertical panes & project graph

- The workspace is layered horizontally as `Sidebar | L0 | L1 | L2`:
  - **L0** is the project node graph (`board/graph.rs` + `board/canvas.rs`).
  - **L1** opens when a project is selected and shows its files, filters, and actions.
  - **L2** is the detail layer for files (live editor), channel chat, or Agent Chat.
- [`panes.rs`](crates/app/src/panes.rs) resolves pane visibility and widths as plain geometry with tests:
  - When maximized (or wide enough), all three content panes (`L0 | L1 | L2`) sit side by side whenever L2 is open.
  - At standard unmaximized widths, two panes sit side by side (`L1 | L2` when viewing detail, or `L0 | L1` when L0 is focused).
  - Vertical 1 px hairlines resize `L0` and `L1`; double-clicking resets their width.
- Inactive pane sheets sit recessed with a muted `#202622` 1 px rim; the active sheet lifts in luminance with a `#343E37` 1 px rim, a 1 px top inner catchlight, and soft ambient depth onto the `#0B0D0C` tray.
- The graph frames itself until someone zooms or pans. "Fit to view" returns to that.
- Wrapped rows use an even number of columns, which leaves a middle gutter for the trunk. A connection never crosses a node.
- Connections and grid dots snap to device pixels.
- Below 68% zoom a node shows its name and state only, at a size that can still be read. Zoom stops at 50%.
- The wheel zooms at the pointer. Trackpads pan, and pinch or Ctrl-scroll zooms.

## Files

- Files are grouped by category: Code, Benchmarks & Data, Docs & Notes, Config & Build, Media & Assets, Other.
- The list is virtualized, and its rows are rebuilt only when the files or the filter change.
- Size, hash and state sit in fixed columns. A conflict replaces them with its choices.
- When L1 narrows below 480 px, the list drops size and hash columns to keep names and states readable.
- Every created or synced project gets a watched local folder automatically. Avoid manual folder linking.

## Motion

Hover 110 ms, selection 140 ms, panels 180 ms, all eased and never bouncing. Transitions go through `gpui_base`, which honors the system's reduced-motion setting. Nothing animates while idle.
