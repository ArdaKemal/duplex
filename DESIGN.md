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
| [`bot.rs`](crates/app/src/design/bot.rs) | Each person's pixel bot and identity color, from `duplex-creature` |
| [`theme.rs`](crates/app/src/design/theme.rs) | Fonts, custom TOML theme discovery, and the active palette projected onto gpui-component |

## Themes

Themes are defined in TOML using the same schema for built-in and custom palettes:

- **Duplex** ([`duplex.toml`](crates/app/themes/duplex.toml), default): dark obsidian tray with charcoal panels, graphite primary actions, and high-contrast ink.
- **Zen Inspired** ([`zen-inspired.toml`](crates/app/themes/zen-inspired.toml)): warm oatmeal paper stage (`#E9E4D8`), cream sheets (`#F4EFE4`), and ink-black primary actions (`#2E2E2E`).
- **Chalk** ([`chalk.toml`](crates/app/themes/chalk.toml)): cool blue-gray paper stage (`#F3F7FC`), bright paper sheets (`#F9FCFF`), and slate primary actions (`#101723`).
- **Custom themes**: drop `.toml` files into the `themes` folder in Duplex's app data directory (`%LOCALAPPDATA%\Duplex` on Windows, `~/Library/Application Support/Duplex` on macOS, `$XDG_DATA_HOME/Duplex` or `~/.local/share/Duplex` on Linux). Set `base = "duplex" | "zen-inspired" | "chalk"`, optional `mode = "dark" | "light"`, and override any keys under `[surface]`, `[border]`, `[text]`, `[accent]`, or `[semantic]`.

All three built-in themes follow the same stepped surface elevation, quiet ink-like primary actions (`accent::action_foreground()` on `accent::action()`), and WCAG AA (>= 4.5:1) / primary action (>= 7:1) contrast guarantees. Light themes soften shadows and darken project hues so they stay legible on paper surfaces; bots carry their own deeper colors for paper.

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
- A switch that is on is a neutral `accent::switch()`, `#808080` in Duplex and deeper on paper. The thumb and the page keep 3:1 with it, and it differs from one that is off by 2.5:1.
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
- Every person is their bot. An avatar is the bot's head on a rounded tile tinted with its body color, and that body color is the person's color for cursors and selections. Bots come from the account identity, never a device, so all of a person's devices look the same. Paint bots only with `bot_sprite`, which keeps every pixel on whole device pixels; never scale them as images.
- Members are avatars, active people first. People who are away are gray. Overflow folds into `+N`, and the tooltip lists everyone. Project cards, sidebar project rows and the project pane toolbar show only people currently inside the project.
- Project identity colors are independent of selection and of semantic colors.
- Toasts are 400 px wide, 20 px below the main toolbar and 20 px in from the pane edge, with Project titles and Body text.
- Use a short contact shadow under nodes and composers. Reserve wider shadows for floating menus, dialogs and the lightbox. Keep panes and gallery cards flat.
- Use the shared shade helper for subtle vertical lighting. Avoid glass, glow and large pills.

## Chat

- Chat histories (channel and Agent Chat) show a themed vertical scrollbar that overlays the right edge.
- Agent replies render as markdown under the same image and link rules as file previews. Prompts and errors stay plain text, and "Copy message" copies the source.
- Consecutive messages from one person group under a single author line unless more than 5 minutes pass between them; a longer silence starts a new group.
- The hovered message is highlighted across its row, and its reply/edit/delete actions are full-size (30 px) buttons in a floating pill, so the target row stays identifiable at wide widths.

## Workspace gallery

- Projects are arranged by dragging them in the sidebar, and nowhere else. The order is shared, and the board and other lists follow it. A line marks where the row will go. New projects come last.
- The sidebar profile pairs the display name with the current workspace below an inset divider. Settings has its own control.
- Use two columns at standard widths and three from 1080 px. Cards show a workspace identity, account and role, project or channel preview, and counts. Use a check and “Current” for the active workspace.
- Escape returns to the previous view. Switching preserves open editors, drafts and pane positions per workspace.

## Users

- Center the directory in an 800 px column that scrolls below a fixed toolbar, with the same scrollbar as the chat. Use flat 64 px rows with a 36 px avatar or device icon, and hairlines between rows.
- Use the same bot and identity color in the directory and sidebar. Group presence and device details below the name. Keep roles and actions on the right.
- Hover a member avatar or device icon to see its short ID.
- Show the current route beside online peers. Use Direct, Relayed, or Direct + relay for a member with both kinds of connections.

## Settings

- Center the page in a 640 px column on the same surface as Users, and scroll it. No card around it, and no title that repeats the selected tab.
- Group settings in the titled sections Users has, with what applies to a whole section, such as its state or a refresh button, at the end of the title. Hairlines go between rows.
- A setting has its name in a 176 px column and its control beside it. A switch goes to the end of a 44 px row.
- Switches are neutral. Color is for a state, such as the relay's, or the microphone being heard.
- A tab holds more than a setting or two; what is smaller is a section of another one.
- A theme card is the board in miniature, drawn only from that theme's palette, so custom themes have one too.
- The voice activation threshold is a handle on the live level. The level turns green once it passes the handle, when others would hear you.

## Voice

- Voice lives in workspace voice rooms, apart from chat channels and projects. The sidebar's Voice section lists them, the Lounge first, and adds new ones. Every room can be renamed and deleted from its context menu, the Lounge too. Deleting a room takes everyone out of it.
- A room is a full pixel-art scene painted on whole device pixels, like the bots, out to every corner of its pane. Scenery beyond the floor fills whatever the window leaves over.
- The scene is the room's background, not a room of its own. The picture button in the toolbar changes it for everyone, room by room, because furniture decides where people can be.
- The ear button beside it turns positional audio on or off, for everyone in the room too, and it is off until someone does. Voices then come from the side their bot stands on. They keep full volume within four tiles and lose 4.5 dB with each doubling of the distance beyond, so the far end of the room stays audible. While a bot walks, its voice walks with it, and so do your ears. The rules are in [`spatial.rs`](crates/voice/src/spatial.rs).
- Scenes live in `crates/rooms` with their own palette, the same in both themes; everything around them uses the usual tokens. Preview them with `cargo run -p duplex-rooms --example room -- preview <folder> out.png`.
- One floor tile holds one bot, and furniture lines up with the tiles. Couches, logs and cushions are seats. They face you or sideways, toward the fire or each other, and whoever sits there turns the same way and is drawn on top, in full view. Nobody can stand where furniture would hide them.
- Fire, stars, steam and fireflies loop as one-color SVGs with `with_timed_transformation` at 12 fps, so they never re-render the app and hold still under reduced motion.
- Nothing joins on its own. Before you join, the room sits behind a veil with everyone in it, and your bot waits on the doormat above the one primary Join button.
- Once in, click a free tile or seat to go there; a see-through copy of your bot shows where you would land. Bots walk around the furniture, two seconds at most, and people who join walk in from the doormat. Under reduced motion they are there at once.
- The Lounge has a TV room next door, in the same call: click the doorway and your bot walks through, and you see the room it is in. A picture above the door shows what is behind it, and small heads in it who is. The doorway glows while someone shares. With positional audio, voices from next door come through the doorway, never through the wall, and sound a little muted unless someone is near the door.
- Names sit under the bots, or behind the back where seats line up one behind the other. Speaking brightens the name and makes the bot talk, bob and hop, each out of step with the others; a turned-off mic or speaker shows its icon in the error color. From behind, a lamp on the head lights up instead of the mouth. Bots move only while they talk, and under reduced motion only open their mouths.
- Click someone else for a card with their volume and a mute for you alone. It applies to the person on all their devices, is remembered, and is never sent to anyone. Someone you silenced has a quiet speaker mark by their name, and their bot still talks.
- Background noise is removed from your microphone before anyone hears it. Settings › Voice has one switch for it, on by default, and the meter there shows the level after it.
- Mute, deafen, share and leave float under the doormat. Elsewhere, the sidebar's call bar carries them.
- The share button opens a small panel with resolution, frame rate and what can be shared; one click on a screen or window starts. Every combination is offered and the last one is remembered. While you share, the same panel changes the quality and stops. Where the system insists on its own picker, that opens instead.
- A shared screen turns on the television or projector of a room that has one, and whoever shares first walks up beside it, then back to their old place. Everyone else turns their back to you to watch it, or their side from beside it, and looks at you again when it ends. Seats without a back turn too; couches do not. Every presenter has a small screen mark above their bot.
- Nobody receives a screen until they open it: by clicking the television, a presenter's mark, or the screen button in the call bar. If several people share, it asks whose.
- An opened screen takes the room's place, in its own shape on whole device pixels, with the controls in the toolbar and never on the picture. Full screen shows only the picture; its controls appear when the pointer moves. Escape goes back one step. Going elsewhere or closing the window closes the screen, while your own share goes on.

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
- Each 228 × 112 node groups its icon, name and file metadata above a footer with sync state and members. Its chat button appears on hover. Only a project that is open looks selected.
- Nesting reads top down: the workspace, its own pins on both sides of the trunk, then the projects, each with its pins hanging off a branch below its icon. In the one-column spine, workspace pins sit on the spine above the projects.
- What belongs to a project is set in from its left edge and ends at its right edge. Selecting the project lights up its whole branch.
- Below 68% zoom a node shows its name and state only, at a size that can still be read. Zoom stops at 50%.
- The wheel zooms at the pointer in fixed 10% steps per notch: fractional deltas from high-resolution wheels accumulate until a whole notch has arrived, and excess from a flick is dropped rather than queued. Trackpads pan, pinch or Ctrl-scroll zooms continuously, and Shift or horizontal wheels pan sideways.

## Pins

- A pin is one thing the team keeps in view, for the workspace or for one project: a note, a picture, a file or a message. It shows what it is, an optional reason, and who pinned it. The reason is never required.
- On the graph, a pin is 40 px tall and quieter than the node it hangs on: a thumbnail or icon, one line for the title, one for the reason. A project shows up to three rows and the workspace six; the last row becomes “+N more” when there are others.
- The project pane lists all of them in full above the files. That section scrolls on its own and is absent when nothing is pinned.
- A click opens what is pinned: a picture in the lightbox, a project file in the editor, a message at its place in the chat (marked for two seconds), any other file as a download, and a note for editing.
- Pinned project files and messages are live, so they follow edits and renames. Pictures and files from outside are copies from when they were pinned, fetched like attachments.
- Order is shared and changed by dragging within a scope. There is no free placement.
- Unpinning applies to everyone and does not ask, except for notes, whose text would be lost.
- Dropped files go where they are dropped: the canvas pins them to the workspace, a project node pins them to that project, the file list adds them to the project, and a chat attaches them. Any number can be dropped at once; one that cannot be added is named and does not hold up the rest. Folders are not taken.

## Files

- Files are grouped by category: Code, Benchmarks & Data, Docs & Notes, Config & Build, Media & Assets, Other.
- The list is virtualized, and its rows are rebuilt only when the files or the filter change.
- Size, hash and state sit in fixed columns. A conflict replaces them with its choices.
- Narrow project panes move actions below the title. Narrow detail panes use icon tabs with tooltips.
- When L1 narrows below 480 px, the list drops size and hash columns to keep names and states readable.
- Deleting a file in Duplex deletes it for everyone. It goes to the recycle bin of whoever deletes it, who is asked again where there is none, and everyone else’s copy is deleted for good. A file that disappears in any other way stays listed for everyone, and can be fetched again where it is missing.
- Ctrl+Z on the board takes back renames and deletions made in this session, and Ctrl+Shift+Z or Ctrl+Y repeats them. While something is being written, they apply to the text.
- CSV and JSON files open as their preview. Markdown opens as code, with Preview in its menu and toolbar. Previews never load images, and only web and mail links open.
- Every created or synced project gets a watched local folder automatically. Avoid manual folder linking.

## Background

- Closing the window leaves Duplex running in the tray (the menu bar on macOS): sync, watched folders, notifications and the call you are in go on. Settings › General has one switch that makes closing quit instead.
- The icon is there only while the window is not. A click opens the window where it was, and its menu has Open and Quit.
- Notifications without a window always come from the system. A click opens the window at what they are about.
- Starting Duplex again shows the one that already runs.

## Motion

The same type of thing always moves the same way. Durations live in `motion` in [`tokens.rs`](crates/app/src/design/tokens.rs); views never pick their own.

| Type | Motion |
| --- | --- |
| Hover on anything clickable | 110 ms, eased, through `control` |
| Selection, switches, sliders | 140 ms, never bouncing |
| Dialogs, confirmations, menus, viewers, toasts | None: they open and close in place at once. Start dialogs with `dialog_frame` |
| Row highlights and actions revealed on hover | None |
| Dropdown fields in Settings | 150 ms, set by the component library |

Transitions go through `gpui_base`, which honors the system's reduced-motion setting. Nothing animates while idle, except the scene of the voice room on screen.
