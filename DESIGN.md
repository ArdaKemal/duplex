# Duplex Visual Design System

A black workspace with charcoal panels and graphite controls. Reserve color for identity, status and feature icons. Everything visual lives in [`crates/app/src/design`](crates/app/src/design); update this guide whenever a convention changes.

| Module | Holds |
| --- | --- |
| [`palette.rs`](crates/app/src/design/palette.rs) | `Palette`, built-in embedded TOML themes (`duplex`, `zen-inspired`, `chalk`), shared TOML schema, active palette |
| [`tokens.rs`](crates/app/src/design/tokens.rs) | Dynamic color accessors, radius, size, motion and shadow tokens, with contrast tests across all built-in themes |
| [`typography.rs`](crates/app/src/design/typography.rs) | The type scale, applied with `.type_style(Type::…)` |
| [`icons.rs`](crates/app/src/design/icons.rs) | The embedded icon set and the `icon(…)` element |
| [`controls.rs`](crates/app/src/design/controls.rs) | `control`, buttons, navigation items, toolbars, fields, menus, tooltips, errors, drop overlay |
| [`status.rs`](crates/app/src/design/status.rs) | Sync states: icon, color and label |
| [`identity.rs`](crates/app/src/design/identity.rs) | Project icon and color, derived from the project name |
| [`avatar.rs`](crates/app/src/design/avatar.rs) | Avatars and overlapping member stacks |
| [`theme.rs`](crates/app/src/design/theme.rs) | Fonts, custom TOML theme discovery, and the active palette projected onto gpui-component |

## Themes

Themes are defined in TOML using the same schema for built-in and custom palettes:

- **Duplex** ([`duplex.toml`](crates/app/themes/duplex.toml), default): dark obsidian tray with charcoal panels, graphite primary actions, and high-contrast ink.
- **Zen Inspired** ([`zen-inspired.toml`](crates/app/themes/zen-inspired.toml)): warm oatmeal paper stage (`#E9E4D8`), cream sheets (`#F4EFE4`), and ink-black primary actions (`#2E2E2E`).
- **Chalk** ([`chalk.toml`](crates/app/themes/chalk.toml)): cool blue-gray paper stage (`#F3F7FC`), bright paper sheets (`#F9FCFF`), and slate primary actions (`#101723`).
- **Custom themes**: drop `.toml` files into the `themes` folder in Duplex's app data directory (`%LOCALAPPDATA%\Duplex` on Windows, `~/Library/Application Support/Duplex` on macOS, `$XDG_DATA_HOME/Duplex` or `~/.local/share/Duplex` on Linux). Set `base = "duplex" | "zen-inspired" | "chalk"`, optional `mode = "dark" | "light"`, and override any keys under `[surface]`, `[border]`, `[text]`, `[accent]`, or `[semantic]`.

All three built-in themes follow the same stepped surface elevation, quiet ink-like primary actions (`accent::action_foreground()` on `accent::action()`), and WCAG AA (>= 4.5:1) / primary action (>= 7:1) contrast guarantees. Light themes soften shadows and darken project/avatar hues so they stay legible on paper surfaces.

## Colors

Views use semantic tokens and never name a raw color.

### Surfaces

The black tray frames progressively lighter sheets. Use a subtle vertical shift in luminance for the graph and node faces. Keep toolbars, selections and reading surfaces solid.

| Token | Value | Use |
| --- | --- | --- |
| `surface::APP` | `#000000` | Recessed tray |
| `surface::SIDEBAR` | `#161616` | Solid navigation and profile surface |
| `surface::CANVAS` | `#070707` | Editor and recessed fields |
| `surface::PANE_L0_INACTIVE` / `PANE_L0_ACTIVE` | `#070707` / `#0A0A0A` | Graph |
| `surface::PANE_L0_BAR` / `PANE_L0_BAR_ACTIVE` | `#101010` / `#121212` | Toolbars |
| `surface::PANE_L1_INACTIVE` / `PANE_L1_ACTIVE` | `#0E0E0E` / `#121212` | Project files |
| `surface::PANE_L2_INACTIVE` / `PANE_L2_ACTIVE` | `#101010` / `#141414` | Detail sheets |
| `surface::WORKSPACE` | `#111111` | Users and workspace chat |
| `surface::ELEVATED` | `#1B1B1B` | Composers, forms, attachments |
| `surface::NODE` | `#191919` | Project nodes |
| `surface::HOVER` / `PRESSED` | `#242424` / `#2C2C2C` | Interaction states |
| `surface::MODAL` / `POPOVER` | `#1B1B1B` / `#232323` | Dialogs, menus and tooltips |

Use translucent `wash` tokens for controls that sit on multiple surfaces.

### Borders and type

- Use `#222222` for hairlines, `#2F2F2F` for standard edges and `#424242` for strong edges (in the default Duplex theme).
- Pane rims lift from `#242424` to `#2C2C2C` on activation.
- Graph branches use `#383838`. Highlight the selected branch with 32% gray over the canvas.
- Keyboard focus has a high-contrast inner ring (`#FFFFFF` on dark, ink on light).
- Primary text is `#E4E4E4`, secondary `#B6B6B6` and muted `#9A9A9A` in Duplex. Reserve `#707070` for decorative and disabled content.
- Test readable text at 4.5:1 or better and primary actions at 7:1 or better across every built-in theme.

### Accent and status

- Primary action `#2C2C2C`, hover `#363636`, pressed `#232323` and foreground `#E8E8E8` in Duplex; ink/slate fills with paper foreground in Zen Inspired and Chalk.
- Selection uses a 7.5% wash without a border. Selected nodes have a muted `#525252` rim in Duplex.
- Success `#6BBD9D`, warning `#DBB679`, error `#E68E8E`, info `#87B5DC`, collaboration `#80BDC4` (dark) with matching deeper paper-safe values in Zen Inspired and Chalk.

## Typography

The platform system font first: Segoe UI Variable Text, then Segoe UI on Windows; `.SystemUIFont` on macOS; Inter/Noto Sans elsewhere. Monospace is Cascadia Mono then Consolas on Windows, SF Mono/Menlo on macOS, JetBrains Mono elsewhere. Fonts are matched by exact family name against what is installed: `Segoe UI Variable` alone is not a family and silently falls back to something else.

| Style | Size / line | Weight |
| --- | --- | --- |
| Workspace | 18 / 24 | Semibold |
| Section | 15 / 21 | Semibold |
| Project | 14 / 20 | Semibold |
| Message | 14 / 21 | Regular |
| Body | 13 / 19 | Regular |
| Nav | 13 / 18 | Medium |
| Button | 13 / 18 | Semibold |
| Meta | 12 / 16 | Regular |
| Label | 12 / 16 | Medium |
| Status | 11 / 16 | Medium |

Build hierarchy with weight and color before size.

## Geometry

- Spacing is a 4 px scale: 2, 4, 8, 12, 16, 20, 24, 32, 40, 48.
- Radii: controls, buttons and navigation 6, popover 8, nodes and panes 10, dialog 16.
- Sidebar 232, main toolbar 50, secondary toolbar 44, rows 32, buttons 30, in-row buttons 24.
- Icons 16, small icons 14, avatars 22.
- Text in a toolbar starts 20 px in. Rows reach past that margin by their own padding, so labels still line up with it.

## Icons

- Lucide outlines only, at one stroke weight, embedded as SVG. No Unicode symbols.
- An icon takes the color of the text around it unless it is given one, so it follows hover and disabled states.
- Icon-only buttons always have a tooltip.
- The logo is two offset lanes on a graphite tile. Do not redraw it.

## Components

- Build anything clickable on `control`. It provides eased hover and selection, a pressed fill, the focus ring, Enter and Space, and keeps clicks from stealing focus from an input or the editor.
- One graphite primary button per screen. Creation inside a panel is tonal, everything else is ghost or secondary.
- Actions that belong to a row appear on hover or keyboard focus and never move the layout.
- Add tooltips with `.tip(…)`. On a control, the tooltip stays closed once it has been pressed, so it never covers the dialog or menu it opened.
- Destructive context-menu items (deletes and revokes) use `destructive_menu_item` (or `destructive_menu_item_disabled` when they can be disabled, so they mute instead of staying red), always sit last after a separator, and are colored with the semantic error token so they stand apart from the rest of the menu.
- Status is a colored icon with plain text. Settled states recede, and only states that want attention color their label. No badges behind them.
- Members are avatars, active people first. People who are away are gray. Overflow folds into `+N`, and the tooltip lists everyone. Project cards, sidebar project rows and the project pane toolbar show only people currently inside the project.
- Project identity colors are independent of selection and of semantic colors.
- Use a short contact shadow under nodes and composers. Reserve wider shadows for floating menus, dialogs and the lightbox. Keep panes and gallery cards flat.
- Use the shared shade helper for subtle vertical lighting. Avoid glass, glow and large pills.

## Chat

- Chat histories (channel and Agent Chat) show a themed vertical scrollbar that overlays the right edge.
- Consecutive messages from one person group under a single author line unless more than 5 minutes pass between them; a longer silence starts a new group.
- The hovered message is highlighted across its row, and its reply/edit/delete actions are full-size (30 px) buttons in a floating pill, so the target row stays identifiable at wide widths.

## Workspace gallery

- The sidebar profile pairs the display name with the current workspace below an inset divider. Settings has its own control.
- Use two columns at standard widths and three from 1080 px. Cards show a workspace identity, account and role, project or channel preview, and counts. Use a check and “Current” for the active workspace.
- Escape returns to the previous view. Switching preserves open editors, drafts and pane positions per workspace.

## Users

- Center the directory in an 800 px column. Use flat 64 px rows with a 36 px avatar or device icon, and hairlines between rows.
- Use the same display initials and identity color in the directory and sidebar. Group presence and device details below the name. Keep roles and actions on the right.
- Hover a member avatar or device icon to see its short ID.
- Show the current route beside online peers. Use Direct, Relayed, or Direct + relay for a member with both kinds of connections.

## Vertical panes & project graph

- The workspace is layered horizontally as `Sidebar | L0 | L1 | L2`:
  - **L0** is the project node graph (`board/graph.rs` + `board/canvas.rs`).
  - **L1** opens when a project is selected and shows its files, filters, and actions.
  - **L2** is the detail layer for files (live editor), channel chat, or Agent Chat.
- [`panes.rs`](crates/app/src/panes.rs) resolves pane visibility and widths as plain geometry with tests:
  - When maximized (or wide enough), all three content panes (`L0 | L1 | L2`) sit side by side whenever L2 is open.
  - At standard unmaximized widths, two panes sit side by side (`L1 | L2` when viewing detail, or `L0 | L1` when L0 is focused).
  - Vertical 1 px hairlines resize `L0` and `L1`; double-clicking resets their width.
- Use a single 1 px rim per sheet, `#242424` when inactive and `#2B2B2B` when active. The surface and rim carry focus without an inset highlight.
- The graph frames itself until someone zooms or pans. "Fit to view" returns to that.
- Wrapped rows use an even number of columns, which leaves a middle gutter for the trunk. A connection never crosses a node.
- Connections and grid dots snap to device pixels. Every fourth intersection on both axes has a registration mark. Zoom controls stay in the toolbar.
- Each 228 × 112 node groups its icon, name and file metadata above a footer with sync state and members.
- Below 68% zoom a node shows its name and state only, at a size that can still be read. Zoom stops at 50%.
- The wheel zooms at the pointer in fixed 10% steps per notch: fractional deltas from high-resolution wheels accumulate until a whole notch has arrived, and excess from a flick is dropped rather than queued. Trackpads pan, pinch or Ctrl-scroll zooms continuously, and Shift or horizontal wheels pan sideways.

## Files

- Files are grouped by category: Code, Benchmarks & Data, Docs & Notes, Config & Build, Media & Assets, Other.
- The list is virtualized, and its rows are rebuilt only when the files or the filter change.
- Size, hash and state sit in fixed columns. A conflict replaces them with its choices.
- Narrow project panes move actions below the title. Narrow detail panes use icon tabs with tooltips.
- When L1 narrows below 480 px, the list drops size and hash columns to keep names and states readable.
- Every created or synced project gets a watched local folder automatically. Avoid manual folder linking.

## Motion

Hover 110 ms, selection 140 ms, panels 180 ms, all eased and never bouncing. Transitions go through `gpui_base`, which honors the system's reduced-motion setting. Nothing animates while idle.
