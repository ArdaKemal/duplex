//! The project graph: a recessed, zoomable canvas with the workspace at the root and its
//! projects below.

use super::{graph::*, *};
use crate::project_sync::ProjectStats;
use gpui_component::menu::ContextMenuExt;
use std::{cell::Cell, rc::Rc};

const MIN_HEIGHT: f32 = 136.;
/// Dragging the divider above this height puts the graph away.
const COLLAPSE_BELOW: f32 = 88.;
/// Room always left for the files below the graph.
const FILES_MIN_HEIGHT: f32 = 200.;
const GRID: f32 = 24.;

/// What the last render put on the canvas. Pointer handlers work from this.
#[derive(Clone, Copy)]
struct Frame {
    width: f32,
    height: f32,
    layout: Layout,
    camera: Camera,
}

pub struct GraphUi {
    /// `None` keeps the whole graph framed as the window and project list change.
    camera: Option<Camera>,
    /// `None` sizes the canvas to its content.
    height: Option<f32>,
    /// The height before the divider was grabbed, kept for when the drag folds the graph away.
    height_before: Option<f32>,
    pub collapsed: bool,
    /// Share of the canvas that is open, eased while it collapses.
    open: f32,
    frame: Frame,
    /// Window position of the canvas, recorded when it paints.
    origin: Rc<Cell<Point<Pixels>>>,
    grab: Option<(Point<Pixels>, Camera)>,
    /// A press that turned into a pan must not also select the node under it.
    panned: bool,
}

impl Default for GraphUi {
    fn default() -> Self {
        let layout = Layout::choose(0, 0., 0.);
        Self {
            camera: None,
            height: None,
            height_before: None,
            collapsed: false,
            open: 1.,
            frame: Frame {
                width: 0.,
                height: 0.,
                layout,
                camera: Camera::fitted(&layout, 0., 0.),
            },
            origin: Rc::default(),
            grab: None,
            panned: false,
        }
    }
}

impl GraphUi {
    /// Resolves size, arrangement and camera for this frame.
    pub fn prepare(&mut self, projects: usize, window: &mut Window, cx: &mut App) {
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - metric::SIDEBAR).max(1.);
        let available = (f32::from(viewport.height) - metric::TOOLBAR).max(1.);
        let limit = (available - FILES_MIN_HEIGHT).max(MIN_HEIGHT);
        let (layout, height) = if projects == 0 {
            (Layout::choose(0, width, available), available)
        } else if let Some(height) = self.height {
            let height = height.clamp(MIN_HEIGHT, limit);
            (Layout::choose(projects, width, height), height)
        } else {
            let cap = (available * 0.46).clamp(MIN_HEIGHT, limit);
            let layout = Layout::choose(projects, width, cap);
            (
                layout,
                layout.natural_height(width).clamp(MIN_HEIGHT, cap).round(),
            )
        };
        let camera = match self.camera {
            Some(camera) => {
                let camera = camera.clamped(&layout, width, height);
                self.camera = Some(camera);
                camera
            }
            None => Camera::fitted(&layout, width, height),
        };
        self.frame = Frame {
            width,
            height,
            layout,
            camera,
        };
        self.open = gpui_base::transition(
            "graph-open",
            if self.collapsed && projects > 0 {
                0.
            } else {
                1.
            },
            gpui_base::Transition::new(motion::PANEL),
            window,
            cx,
        );
    }

    pub fn width(&self) -> f32 {
        self.frame.width
    }

    fn local(&self, position: Point<Pixels>) -> (f32, f32) {
        let at = position - self.origin.get();
        (at.x.into(), at.y.into())
    }

    fn zoom_at(&mut self, at: (f32, f32), factor: f32) {
        self.camera = Some(self.frame.camera.zoomed(at.0, at.1, factor));
    }

    fn zoom_center(&mut self, factor: f32) {
        self.zoom_at((self.frame.width / 2., self.frame.height / 2.), factor);
    }

    fn scroll(&mut self, event: &ScrollEvent) {
        let at = self.local(event.position);
        let zooming = event.modifiers.control || event.modifiers.platform;
        match event.delta {
            // Trackpads pan. Wheels and modified scrolls zoom around the pointer.
            ScrollDelta::Pixels(delta) if !zooming => {
                let camera = self.frame.camera.panned(delta.x.into(), delta.y.into());
                self.camera = Some(camera);
            }
            ScrollDelta::Pixels(delta) => {
                self.zoom_at(at, (f32::from(delta.y) * 0.008).exp());
            }
            ScrollDelta::Lines(delta) if event.modifiers.shift => {
                let along = if delta.x == 0. { delta.y } else { delta.x };
                self.camera = Some(self.frame.camera.panned(along * 32., 0.));
            }
            ScrollDelta::Lines(delta) => self.zoom_at(at, 1.1f32.powf(delta.y.clamp(-3., 3.))),
        }
    }

    fn pan_to(&mut self, position: Point<Pixels>) {
        if let Some((from, camera)) = self.grab {
            let by = position - from;
            self.camera = Some(camera.panned(by.x.into(), by.y.into()));
            self.panned = true;
        }
    }

    /// Follows the divider, folding the graph away when it is dragged nearly shut.
    pub fn resize_to(&mut self, position: Point<Pixels>) {
        let height = f32::from(position.y - self.origin.get().y);
        self.collapsed = height < COLLAPSE_BELOW;
        self.height = if self.collapsed {
            self.height_before
        } else {
            Some(height)
        };
    }

    pub fn reset_height(&mut self) {
        self.height = None;
        self.collapsed = false;
    }
}

struct Pan;
struct Resize;

impl Paint {
    const NODE: Self = Self {
        rest: Look::new(surface::NODE, text::PRIMARY).bordered(border::DEFAULT),
        hover: Look::new(surface::HOVER, text::PRIMARY).bordered(border::STRONG),
        pressed: surface::ELEVATED,
    };
    const NODE_CONFLICT: Self = Self {
        rest: Look::new(surface::NODE, text::PRIMARY).bordered(semantic::ERROR_BORDER),
        hover: Look::new(surface::HOVER, text::PRIMARY).bordered(semantic::ERROR),
        pressed: surface::ELEVATED,
    };
    const NODE_SELECTED: Self = Self {
        rest: Look::new(surface::NODE_SELECTED, text::PRIMARY).bordered(accent::BASE),
        hover: Look::new(surface::NODE_SELECTED_HOVER, text::PRIMARY).bordered(accent::HOVER),
        pressed: surface::NODE,
    };
    /// The empty slot that becomes the first project.
    const NODE_GHOST: Self = Self {
        rest: Look::new(surface::CANVAS, text::SECONDARY).bordered(border::STRONG),
        hover: Look::new(surface::SIDEBAR, text::PRIMARY).bordered(accent::PRESSED),
        pressed: surface::CANVAS,
    };
}

/// Where a connection meets a node.
fn port(size: f32, color: Rgba) -> Div {
    div()
        .absolute()
        .size(px(size))
        .left(relative(0.5))
        .ml(px(-size / 2.))
        .rounded_full()
        .bg(surface::CANVAS)
        .border_1()
        .border_color(color)
}

impl View {
    pub(super) fn graph_canvas(&self, cx: &Context<Self>) -> AnyElement {
        let ui = &self.board_ui.graph;
        if ui.open == 0. {
            // Keeps the origin current, so the divider can pull the graph back open.
            let origin = ui.origin.clone();
            return canvas(
                move |bounds, _, _| origin.set(bounds.origin),
                |_, _, _, _| {},
            )
            .flex_none()
            .h(px(0.))
            .w_full()
            .into_any_element();
        }
        let Frame {
            width,
            height,
            layout,
            camera,
        } = ui.frame;
        let projects = &self.sync.projects;
        let selected = self.sync.selected_project().map(|p| p.id);
        let selected_index = projects.iter().position(|p| Some(p.id) == selected);
        let on_screen = |spot: Spot| {
            let z = camera.zoom;
            let (x, y) = (camera.x + spot.x * z, camera.y + spot.y * z);
            x < width && y < height && x + NODE_WIDTH * z > 0. && y + NODE_HEIGHT * z > 0.
        };
        let origin = ui.origin.clone();
        let count = projects.len();

        div()
            .id("graph")
            .relative()
            .w_full()
            .overflow_hidden()
            .bg(surface::CANVAS)
            .map(|d| {
                if count == 0 {
                    d.flex_1().min_h_0()
                } else {
                    d.flex_none().h(px(height * ui.open))
                }
            })
            .on_scroll(cx.listener(|v, e: &ScrollEvent, _, cx| {
                v.board_ui.graph.scroll(e);
                cx.stop_propagation();
                cx.notify();
            }))
            .on_pinch(cx.listener(|v, e: &PinchEvent, _, cx| {
                let graph = &mut v.board_ui.graph;
                graph.zoom_at(graph.local(e.position), 1. + e.delta);
                cx.notify();
            }))
            .on_any_mouse_down(cx.listener(|v, e: &MouseDownEvent, _, _| {
                let graph = &mut v.board_ui.graph;
                graph.panned = false;
                graph.grab = matches!(e.button, MouseButton::Left | MouseButton::Middle)
                    .then_some((e.position, graph.frame.camera));
            }))
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Middle) {
                    v.board_ui.graph.pan_to(e.position);
                    cx.notify();
                }
            }))
            .on_drag(Pan, |_, _, _, cx| cx.new(|_| Empty))
            .on_drag_move(cx.listener(|v, e: &DragMoveEvent<Pan>, _, cx| {
                v.board_ui.graph.pan_to(e.event.position);
                cx.notify();
            }))
            .child(
                canvas(
                    move |bounds, _, _| origin.set(bounds.origin),
                    move |bounds, _, window, _| {
                        paint_grid(bounds, camera, window);
                        paint_connections(bounds, camera, &layout, count, selected_index, window);
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(self.root_node(camera, cx))
            .when(count == 0, |d| {
                d.child(self.first_project_node(camera, &layout, cx))
            })
            .children(
                projects
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (layout.spot(i), p))
                    .filter(|(spot, _)| on_screen(*spot))
                    .map(|(spot, p)| {
                        self.project_node(p, spot, camera, selected == Some(p.id), cx)
                    }),
            )
            .when(count > 0, |d| d.child(self.canvas_controls(cx)))
            .into_any_element()
    }

    /// A hairline with a wider grip. Double-click returns the graph to its natural height.
    pub(super) fn graph_divider(&self, cx: &Context<Self>) -> Div {
        div()
            .group("graph-divider")
            .relative()
            .flex_none()
            .w_full()
            .h(px(1.))
            .bg(border::DEFAULT)
            .group_hover("graph-divider", |s| s.bg(border::STRONG))
            .child(
                div()
                    .id("graph-resize")
                    .absolute()
                    .top(px(-4.))
                    .h(px(9.))
                    .w_full()
                    .occlude()
                    .cursor_row_resize()
                    .on_any_mouse_down(cx.listener(|v, _, _, _| {
                        let graph = &mut v.board_ui.graph;
                        graph.height_before = graph.height;
                    }))
                    .on_drag(Resize, |_, _, _, cx| cx.new(|_| Empty))
                    .on_drag_move(cx.listener(|v, e: &DragMoveEvent<Resize>, _, cx| {
                        v.board_ui.graph.resize_to(e.event.position);
                        cx.notify();
                    }))
                    .on_click(cx.listener(|v, e: &ClickEvent, _, cx| {
                        if e.click_count() == 2 {
                            v.board_ui.graph.reset_height();
                            cx.notify();
                        }
                    })),
            )
    }

    fn root_node(&self, camera: Camera, cx: &Context<Self>) -> Div {
        let z = camera.zoom;
        let s = |v: f32| px(v * z);
        let count = self.sync.projects.len();
        let name = match &self.board_ui.editing_root {
            Some((input, _)) => div()
                .w(s(200.))
                .h(s(24.))
                .flex()
                .items_center()
                .mx(s(-5.))
                .rounded(radius::CONTROL)
                .bg(surface::CANVAS)
                .child(
                    Input::new(input)
                        .appearance(false)
                        .type_scaled(Type::Workspace, z),
                )
                .into_any_element(),
            None => line()
                .id("edit-root-name")
                .group("root-name")
                .cursor_pointer()
                .gap(s(6.))
                .tip("Rename workspace")
                .on_click(cx.listener(|v, _, w, cx| v.begin_edit_root(w, cx)))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .map(|d| {
                            if z < DETAIL_ZOOM {
                                d.type_style(Type::Label)
                            } else {
                                d.type_scaled(Type::Workspace, z)
                            }
                        })
                        .text_color(text::PRIMARY)
                        .child(self.sync.workspace_name.clone()),
                )
                .child(
                    div()
                        .invisible()
                        .group_hover("root-name", |s| s.visible())
                        .child(icon(ICON_EDIT).sized(12. * z).color(text::MUTED)),
                )
                .into_any_element(),
        };
        div()
            .absolute()
            .left(px(camera.x - ROOT_MAX_WIDTH / 2. * z))
            .top(px(camera.y))
            .w(s(ROOT_MAX_WIDTH))
            .h(s(ROOT_HEIGHT))
            .flex()
            .justify_center()
            .child(
                div()
                    .relative()
                    .max_w_full()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(s(12.))
                    .pl(s(14.))
                    .pr(s(18.))
                    .rounded(radius::NODE * z)
                    .bg(surface::HOVER)
                    .border_1()
                    .border_color(border::STRONG)
                    .shadow(node_shadow())
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(s(34.))
                            .rounded(s(7.))
                            .bg(surface::CANVAS)
                            .child(icon(ICON_WORKSPACE).sized(18. * z).color(accent::BASE)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(s(2.))
                            .child(name)
                            .child(
                                div()
                                    .flex()
                                    .when(z < DETAIL_ZOOM, |d| d.hidden())
                                    .items_center()
                                    .gap(s(8.))
                                    .h(s(18.))
                                    .type_scaled(Type::Meta, z)
                                    .text_color(text::SECONDARY)
                                    .child(match count {
                                        1 => "1 project".to_owned(),
                                        n => format!("{n} projects"),
                                    })
                                    .child(avatar_stack(
                                        "root-members",
                                        self.workspace_members(),
                                        self.peer,
                                        4,
                                        16. * z,
                                        surface::HOVER,
                                    )),
                            ),
                    )
                    .child(port(7. * z, border::CONNECTION).bottom(px(-4. * z))),
            )
    }

    fn first_project_node(&self, camera: Camera, layout: &Layout, cx: &Context<Self>) -> Div {
        let spot = layout.spot(0);
        node_frame(spot, camera, border::CONNECTION).child(
            control("first-project", Paint::NODE_GHOST)
                .role(Role::Button)
                .size_full()
                .flex_col()
                .justify_center()
                .gap_2()
                .rounded(radius::NODE)
                .border_dashed()
                .type_style(Type::Project)
                .on_click(cx.listener(|v, _, w, cx| {
                    v.run(Command::Open(Kind::Project), w, cx);
                }))
                .child(icon(ICON_PLUS).color(accent::BASE))
                .child("New project"),
        )
    }

    fn project_node(
        &self,
        project: &Project,
        spot: Spot,
        camera: Camera,
        selected: bool,
        cx: &Context<Self>,
    ) -> Div {
        let z = camera.zoom;
        let s = |v: f32| px(v * z);
        let pid = project.id;
        let key = pid.0.as_u128() as u64;
        let stats = self.sync.stats(pid);
        let transferring = self.sync.transfers.keys().any(|(p, _)| *p == pid);
        let identity = project_identity(&project.name);
        let ring = if selected {
            surface::NODE_SELECTED
        } else {
            surface::NODE
        };
        let anchor = if selected {
            accent::BASE
        } else {
            border::CONNECTION
        };
        let paint = if stats.conflicts > 0 {
            Paint::NODE_CONFLICT
        } else {
            Paint::NODE
        };
        let meta = if selected {
            text::SECONDARY
        } else {
            text::MUTED
        };
        let name = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .child(project.name.clone());

        let node = control(("node", key), paint)
            .selected(selected, Paint::NODE_SELECTED)
            .role(Role::Button)
            .aria_label(project.name.clone())
            .size_full()
            .rounded(radius::NODE * z)
            .shadow(node_shadow())
            .on_click(cx.listener(move |v, _, _, cx| {
                if !v.board_ui.graph.panned {
                    v.select_board_project(pid, cx);
                }
            }));

        let view = cx.weak_entity();
        let node = if z < DETAIL_ZOOM {
            node.px(s(16.).min(px(10.)))
                .tip_with({
                    let name: SharedString = project.name.clone().into();
                    move || name.clone()
                })
                .items_start()
                .justify_center()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .w_full()
                        .items_center()
                        .gap(px(6.))
                        .type_style(Type::Status)
                        .child(icon(identity.icon).small().color(identity.color))
                        .child(name),
                )
                // Below this zoom, text stops shrinking so that it can still be read.
                .child(match stats.summary(transferring) {
                    Some((state, label)) => status(state, label, 11. / 12.),
                    None => div()
                        .type_style(Type::Status)
                        .text_color(meta)
                        .child("Empty"),
                })
        } else {
            let chat = control(("node-chat", key), Paint::QUIET)
                .role(Role::Button)
                .aria_label("Open chat")
                .tip("Open chat")
                .flex_none()
                .justify_center()
                .size(s(metric::CONTROL_SMALL))
                .mr(s(-4.))
                .rounded(radius::CONTROL * z)
                .child(icon(ICON_CHAT).sized(metric::ICON_SMALL * z))
                .on_click(cx.listener(move |v, _, w, cx| {
                    cx.stop_propagation();
                    if !v.board_ui.graph.panned {
                        v.jump_project_chat(pid, w, cx);
                    }
                }));
            let members = self.project_members(project);
            let bottom = match stats.summary(transferring) {
                Some((state, label)) => status(state, label, z),
                None => div()
                    .type_scaled(Type::Meta, z)
                    .text_color(meta)
                    .child("Empty"),
            };
            node.flex_col()
                .items_stretch()
                .px(s(14.))
                .py(s(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(s(10.))
                        .type_scaled(Type::Project, z)
                        .child(project_badge(identity, 24. * z))
                        .child(name)
                        .child(chat),
                )
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .justify_between()
                        .type_scaled(Type::Meta, z)
                        .text_color(meta)
                        .child(if members.is_empty() {
                            div()
                                .flex()
                                .items_center()
                                .gap(s(6.))
                                .child(icon(ICON_MEMBERS).sized(14. * z))
                                .child("0")
                                .into_any_element()
                        } else {
                            avatar_stack(
                                ("node-members", key),
                                members,
                                self.peer,
                                4,
                                20. * z,
                                ring,
                            )
                            .into_any_element()
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(s(6.))
                                .child(icon(ICON_FILE).sized(13. * z))
                                .child(stats.files.to_string()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .type_scaled(Type::Meta, z)
                        .text_color(meta)
                        .child(bottom)
                        .when(stats.files > 0, |d| d.child(format_bytes(stats.bytes))),
                )
        };

        node_frame(spot, camera, anchor)
            .child(node.context_menu(move |menu, _, _| project_menu(menu, pid, &view)))
    }

    fn canvas_controls(&self, cx: &Context<Self>) -> Div {
        let zoom = self.board_ui.graph.frame.camera.zoom;
        let fitted = self.board_ui.graph.camera.is_none();
        let small = |id, glyph, label| icon_button_small(id, glyph, label, Paint::GHOST);
        div()
            .absolute()
            // Beside the root, where no node can end up underneath when the graph is framed.
            .right_3()
            .top_3()
            .flex()
            .items_center()
            .p(px(1.))
            .rounded(radius::NAV)
            .bg(surface::ELEVATED)
            .border_1()
            .border_color(border::DEFAULT)
            .shadow(node_shadow())
            .occlude()
            .child(
                small("zoom-out", ICON_MINUS, "Zoom out")
                    .disabled(zoom <= MIN_ZOOM)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.board_ui.graph.zoom_center(1. / 1.2);
                        cx.notify();
                    })),
            )
            .child(
                control("zoom-reset", Paint::GHOST)
                    .role(Role::Button)
                    .justify_center()
                    .w(px(44.))
                    .h(px(metric::CONTROL_SMALL))
                    .rounded(radius::CONTROL)
                    .type_style(Type::Status)
                    .tip("Reset to 100%")
                    .on_click(cx.listener(|v, _, _, cx| {
                        let graph = &mut v.board_ui.graph;
                        let Frame {
                            width,
                            height,
                            layout,
                            ..
                        } = graph.frame;
                        graph.camera = Some(Camera::at(&layout, width, height, 1.));
                        cx.notify();
                    }))
                    .child(format!("{:.0}%", zoom * 100.)),
            )
            .child(
                small("zoom-in", ICON_PLUS, "Zoom in")
                    .disabled(zoom >= MAX_ZOOM)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.board_ui.graph.zoom_center(1.2);
                        cx.notify();
                    })),
            )
            .child(div().w(px(1.)).h(px(12.)).mx_1().bg(border::DEFAULT))
            .child(
                small("zoom-fit", ICON_FIT, "Fit to view")
                    .disabled(fitted)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.board_ui.graph.camera = None;
                        cx.notify();
                    })),
            )
    }
}

fn node_frame(spot: Spot, camera: Camera, anchor: Rgba) -> Div {
    let z = camera.zoom;
    // Whole pixels keep node edges and the text inside them crisp.
    div()
        .absolute()
        .left(px((camera.x + spot.x * z).round()))
        .top(px((camera.y + spot.y * z).round()))
        .w(px((NODE_WIDTH * z).round()))
        .h(px((NODE_HEIGHT * z).round()))
        .child(port(7. * z, anchor).top(px(-4. * z)))
}

fn project_menu(
    menu: gpui_component::menu::PopupMenu,
    project: ProjectId,
    view: &WeakEntity<View>,
) -> gpui_component::menu::PopupMenu {
    menu_frame(menu)
        .item(menu_item(ICON_CHAT, "Open chat", view, move |v, w, cx| {
            v.jump_project_chat(project, w, cx)
        }))
        .item(menu_item(ICON_PLUS, "New file", view, move |v, w, cx| {
            v.select_board_project(project, cx);
            v.toggle_create_file(project, w, cx);
        }))
        .separator()
        .item(menu_item(
            ICON_FOLDER,
            "Open folder",
            view,
            move |v, _, cx| v.open_project_folder(project, cx),
        ))
        .item(menu_item(
            ICON_REFRESH,
            "Rescan files",
            view,
            move |v, _, _| v.sync.request_scan(project, true),
        ))
}

impl ProjectStats {
    /// The one state worth showing for a project, most urgent first.
    fn summary(&self, transferring: bool) -> Option<(Status, String)> {
        if self.conflicts > 0 {
            let plural = if self.conflicts == 1 { "" } else { "s" };
            Some((
                Status::Conflict,
                format!("{} conflict{plural}", self.conflicts),
            ))
        } else if transferring {
            Some((Status::Transferring, "Syncing".to_owned()))
        } else if self.remote > 0 {
            Some((Status::Available, format!("{} remote", self.remote)))
        } else if self.files > 0 {
            Some((Status::Synced, "Synced".to_owned()))
        } else {
            None
        }
    }
}

/// One device-pixel-aligned dot per grid step. The grid belongs to the graph, so it pans and
/// zooms with it, and thins out rather than closing up when zoomed far out.
fn paint_grid(bounds: Bounds<Pixels>, camera: Camera, window: &mut Window) {
    let scale = window.scale_factor();
    let mut step = GRID * camera.zoom;
    if step < 16. {
        step *= 2.;
    }
    let snap = |v: f32| (v * scale).round() / scale;
    let dot = px(scale.round().max(1.) / scale);
    let left = f32::from(bounds.origin.x);
    let top = f32::from(bounds.origin.y);
    let columns = (f32::from(bounds.size.width) / step).ceil() as i32;
    let rows = (f32::from(bounds.size.height) / step).ceil() as i32;
    let (x0, y0) = (camera.x.rem_euclid(step), camera.y.rem_euclid(step));
    for row in 0..=rows {
        let y = snap(top + y0 + row as f32 * step);
        for column in 0..=columns {
            let x = snap(left + x0 + column as f32 * step);
            let at = point(px(x), px(y));
            window.paint_quad(fill(Bounds::new(at, size(dot, dot)), border::GRID));
        }
    }
}

fn paint_connections(
    bounds: Bounds<Pixels>,
    camera: Camera,
    layout: &Layout,
    count: usize,
    selected: Option<usize>,
    window: &mut Window,
) {
    let scale = window.scale_factor();
    // A whole number of device pixels, centered so both edges land on the pixel grid.
    let device = (1.25 * scale).round().max(1.);
    let half = if device as i32 % 2 == 1 { 0.5 } else { 0. };
    let snap = |v: f32| ((v * scale).floor() + half) / scale;
    let z = camera.zoom;
    let x = |v: f32| snap(f32::from(bounds.origin.x) + camera.x + v * z);
    let y = |v: f32| snap(f32::from(bounds.origin.y) + camera.y + v * z);
    let trace = |path: &mut PathBuilder, spot: Spot| {
        let from = (x(0.), y(ROOT_HEIGHT));
        path.move_to(point(px(from.0), px(from.1)));
        let to = (x(spot.center()), y(spot.y));
        for segment in route(from, y(spot.bus()), to, CORNER * z) {
            match segment {
                Segment::Line(x, y) => path.line_to(point(px(x), px(y))),
                Segment::Curve(to, corner) => {
                    path.curve_to(point(px(to.0), px(to.1)), point(px(corner.0), px(corner.1)))
                }
            }
        }
    };
    let mut paint = |spots: &mut dyn Iterator<Item = usize>, color: Rgba| {
        let mut path = PathBuilder::stroke(px(device / scale));
        for index in spots {
            trace(&mut path, layout.spot(index));
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    };
    // One path for the quiet branches, then the selected one over them.
    paint(
        &mut (0..count.max(1)).filter(|i| Some(*i) != selected),
        border::CONNECTION,
    );
    if selected.is_some() {
        paint(&mut selected.into_iter(), border::CONNECTION_ACTIVE);
    }
}
