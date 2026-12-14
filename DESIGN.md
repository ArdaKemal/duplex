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
| `surface::APP` | `#101211` | Window background |
| `surface::SIDEBAR` | `#131614` | Navigation |
| `surface::WORKSPACE` | `#161917` | Main content |
| `surface::ELEVATED` | `#1C201D` | Composer, inline forms, attachments |
| `surface::NODE` | `#202521` | Project nodes |
| `surface::HOVER` / `PRESSED` | `#272D28` / `#303731` | Their states |
| `surface::MODAL` / `POPOVER` | `#1E231F` / `#232824` | Dialogs; menus and tooltips |

Controls that sit on several surfaces use the translucent `wash` tokens instead.

### Borders

- Subtle `#232824`: hairlines between regions
- Default `#2B312D`: node and field edges
- Strong `#3B443E`: hovered nodes, inputs, the root node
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
- Shadows belong to nodes and to things that float: menus, dialogs, the lightbox.
- No gradients, glass, glow, large pills or nested outlines.

## Project graph

- [`graph.rs`](crates/app/src/board/graph.rs) holds layout, camera and connection routing as plain geometry with tests. [`canvas.rs`](crates/app/src/board/canvas.rs) draws it.
- The graph frames itself until someone zooms or pans. "Fit to view" returns to that.
- Wrapped rows use an even number of columns, which leaves a middle gutter for the trunk. A connection never crosses a node.
- Connections and grid dots snap to device pixels.
- Below 68% zoom a node shows its name and state only, at a size that can still be read. Zoom stops at 50%.
- The canvas takes the height its content needs, up to 46% of the window. The divider resizes it, a double-click resets it, and dragging it shut hides it.
- The wheel zooms at the pointer. Trackpads pan, and pinch or Ctrl-scroll zooms.

## Files

- Files are grouped by category: Code, Benchmarks & Data, Docs & Notes, Config & Build, Media & Assets, Other.
- The list is virtualized, and its rows are rebuilt only when the files or the filter change.
- Size, hash and state sit in fixed columns. A conflict replaces them with its choices.
- With a file open, the list narrows to name and state. In a narrow window the file takes its place.
- Every created or synced project gets a watched local folder automatically. Avoid manual folder linking.

## Motion

Hover 110 ms, selection 140 ms, panels 180 ms, all eased and never bouncing. Transitions go through `gpui_base`, which honors the system's reduced-motion setting. Nothing animates while idle.
