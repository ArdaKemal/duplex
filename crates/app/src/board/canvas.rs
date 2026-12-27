//! The project graph: a recessed, zoomable canvas with the workspace at the root and its
//! projects below.

use super::{graph::*, *};
use crate::project_sync::ProjectStats;
use gpui_component::menu::ContextMenuExt;
use std::{cell::Cell, rc::Rc};

const GRID: f32 = 24.;

/// Lines GPUI reports for one wheel detent: Windows multiplies the wheel
/// rotation by the OS lines-per-notch setting (3 by default) and Linux by
/// the same constant, so a detent is a 3-line event there — or many small
/// fractional events summing to 3 on a high-resolution wheel.
const WHEEL_LINES_PER_STEP: f32 = 3.;
/// Zoom per accumulated detent. Buttons step by 1.2; the wheel's finer
/// 1.1 keeps a flick from slamming into the zoom limits.
const WHEEL_ZOOM_STEP: f32 = 1.1;
/// At most this many steps are spent on one event; anything beyond (a
/// "one screen at a time" wheel setting, a hard flick) is dropped instead
/// of being queued and spent as unexplained zooms after the flick ends.
const WHEEL_MAX_STEPS: f32 = 3.;
/// Horizontal-wheel (and Shift-wheel) pan per line.
const WHEEL_PAN_PER_LINE: f32 = 32.;

/// What the last render put on the canvas. Pointer handlers work from this.
#[derive(Clone)]
struct Frame {
    width: f32,
    height: f32,
    tree: Rc<Tree>,
    layout: Rc<Layout>,
    camera: Camera,
}

pub struct GraphUi {
    /// `None` keeps the whole graph framed as the window and project list change.
    camera: Option<Camera>,
    frame: Frame,
    /// Window position of the canvas, recorded when it paints.
    origin: Rc<Cell<Point<Pixels>>>,
    grab: Option<(Point<Pixels>, Camera)>,
    /// A press that turned into a pan must not also select the node under it.
    panned: bool,
    /// Fractional wheel lines not yet spent on a whole zoom step.
    wheel_lines: f32,
}

impl Default for GraphUi {
    fn default() -> Self {
        let tree = Tree::default();
        let layout = Layout::choose(&tree, 0., 0.);
        Self {
            camera: None,
            frame: Frame {
                width: 0.,
                height: 0.,
                camera: Camera::fitted(&layout, 0., 0.),
                tree: Rc::new(tree),
                layout: Rc::new(layout),
            },
            origin: Rc::default(),
            grab: None,
            panned: false,
            wheel_lines: 0.,
        }
    }
}

impl GraphUi {
    /// Resolves arrangement and camera for the L0 pane's current dimensions.
    pub fn prepare(&mut self, tree: Tree, width: f32, height: f32) {
        let width = width.max(1.);
        let height = height.max(1.);
        let last = &self.frame;
        let (tree, layout) = if *last.tree == tree && (last.width, last.height) == (width, height) {
            (last.tree.clone(), last.layout.clone())
        } else {
            let layout = Layout::choose(&tree, width, height);
            (Rc::new(tree), Rc::new(layout))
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
            tree,
            layout,
            camera,
        };
    }

    fn local(&self, position: Point<Pixels>) -> (f32, f32) {
        let at = position - self.origin.get();
        (at.x.into(), at.y.into())
    }

    /// The camera as of the latest event, not the latest render. Wheel and
    /// trackpad events can arrive several times between frames; composing
    /// on the rendered frame instead would let each event overwrite the
    /// previous one's step or pan delta, so how far a gesture travelled
    /// depended on where the frame boundaries fell.
    fn current_camera(&self) -> Camera {
        self.camera.unwrap_or(self.frame.camera)
    }

    fn zoom_at(&mut self, at: (f32, f32), factor: f32) {
        let camera = self.current_camera().zoomed(at.0, at.1, factor);
        self.camera = Some(camera);
    }

    fn zoom_center(&mut self, factor: f32) {
        self.zoom_at((self.frame.width / 2., self.frame.height / 2.), factor);
    }

    /// Spends accumulated wheel lines on whole zoom steps. Raw lines are not
    /// steps: one detent arrives as a single 3-line event on a typical
    /// mouse but as a spray of fractional events on a high-resolution one,
    /// and zooming per event (rounded to whole percents each time) made the
    /// same notch land differently depending on that split. Buffering until
    /// a full detent has accumulated makes every notch the same 10% step.
    fn wheel_zoom(&mut self, at: (f32, f32), lines: f32) {
        let cap = WHEEL_LINES_PER_STEP * WHEEL_MAX_STEPS;
        self.wheel_lines = (self.wheel_lines + lines).clamp(-cap, cap);
        let steps = (self.wheel_lines / WHEEL_LINES_PER_STEP).trunc();
        if steps != 0. {
            self.wheel_lines -= steps * WHEEL_LINES_PER_STEP;
            self.zoom_at(at, WHEEL_ZOOM_STEP.powf(steps));
        }
    }

    fn scroll(&mut self, event: &ScrollEvent) {
        let at = self.local(event.position);
        let zooming = event.modifiers.control || event.modifiers.platform;
        match event.delta {
            // Trackpads pan, pixel for pixel.
            ScrollDelta::Pixels(delta) if !zooming => {
                let camera = self.current_camera().panned(delta.x.into(), delta.y.into());
                self.camera = Some(camera);
            }
            // Ctrl-scroll and pinch-scrolls are continuous, so they zoom
            // continuously instead of in detents.
            ScrollDelta::Pixels(delta) => {
                self.zoom_at(at, (f32::from(delta.y) * 0.008).exp());
            }
            // Shift turns the wheel sideways, and a horizontal wheel is
            // sideways already; both pan instead of zooming.
            ScrollDelta::Lines(delta)
                if event.modifiers.shift || (delta.x != 0. && delta.y == 0.) =>
            {
                let along = if delta.x != 0. { delta.x } else { delta.y };
                let camera = self.current_camera().panned(along * WHEEL_PAN_PER_LINE, 0.);
                self.camera = Some(camera);
            }
            ScrollDelta::Lines(delta) => self.wheel_zoom(at, delta.y),
        }
    }

    fn pan_to(&mut self, position: Point<Pixels>) {
        if let Some((from, camera)) = self.grab {
            let by = position - from;
            self.camera = Some(camera.panned(by.x.into(), by.y.into()));
            self.panned = true;
        }
    }
}

struct Pan;

impl Paint {
    pub fn node() -> Self {
        Self {
            rest: Look::new(surface::node(), text::primary()).bordered(border::default()),
            hover: Look::new(surface::hover(), text::primary()).bordered(border::strong()),
            pressed: surface::elevated(),
        }
    }
    pub fn node_conflict() -> Self {
        Self {
            rest: Look::new(surface::node(), text::primary()).bordered(semantic::error_border()),
            hover: Look::new(surface::hover(), text::primary()).bordered(semantic::error()),
            pressed: surface::elevated(),
        }
    }
    pub fn node_selected() -> Self {
        Self {
            rest: Look::new(surface::node_selected(), text::primary()).bordered(border::selected()),
            hover: Look::new(surface::node_selected_hover(), text::primary()).bordered(border::connection_active()),
            pressed: surface::node(),
        }
    }
    /// The empty slot that becomes the first project.
    pub fn node_ghost() -> Self {
        Self {
            rest: Look::new(surface::canvas(), text::secondary()).bordered(border::strong()),
            hover: Look::new(surface::sidebar(), text::primary()).bordered(border::selected()),
            pressed: surface::canvas(),
        }
    }
}

/// Where a connection meets a node.
fn port(size: f32, color: Rgba) -> Div {
    div()
        .absolute()
        .size(px(size))
        .rounded_full()
        .bg(color)
        .border_1()
        .border_color(surface::canvas())
}

fn port_top(size: f32, color: Rgba) -> Div {
    port(size, color)
        .left(relative(0.5))
        .ml(px(-size / 2.))
        .top(px(-size / 2. - 0.5))
}

fn port_bottom(size: f32, color: Rgba) -> Div {
    port(size, color)
        .left(relative(0.5))
        .ml(px(-size / 2.))
        .bottom(px(-size / 2. - 0.5))
}

fn port_left(size: f32, color: Rgba) -> Div {
    port(size, color)
        .top(relative(0.5))
        .mt(px(-size / 2.))
        .left(px(-size / 2. - 0.5))
}

impl View {
    pub(super) fn graph_canvas(&self, active: bool, cx: &Context<Self>) -> AnyElement {
        let ui = &self.board_ui.graph;
        let Frame {
            width,
            height,
            tree,
            layout,
            camera,
        } = ui.frame.clone();
        let projects = &self.sync.projects;
        // Only a project that is open, not the one that would be next.
        let selected = self.sync.selected;
        let selected_index = projects.iter().position(|p| Some(p.id) == selected);
        let on_screen = |x: f32, y: f32, w: f32, h: f32| {
            let z = camera.zoom;
            let (x, y) = (camera.x + x * z, camera.y + y * z);
            x < width && y < height && x + w * z > 0. && y + h * z > 0.
        };
        let origin = ui.origin.clone();
        let count = projects.len();
        let bg = if active {
            surface::pane_l0_active()
        } else {
            surface::pane_l0_inactive()
        };

        let has_nodes = self.graph_has_nodes();
        let fitted = ui.camera.is_none();
        let canvas_view = cx.weak_entity();
        div()
            .id("graph")
            .debug_selector(|| "graph".into())
            .group("graph-drop")
            .on_drop(cx.listener(|v, dropped: &ExternalPaths, w, cx| {
                v.pin_files(None, dropped.paths(), w, cx);
            }))
            .relative()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .rounded_bl(radius::PANE_INNER)
            .rounded_br(radius::PANE_INNER)
            .bg(shade(mix(bg, accent::base(), 0.012), bg))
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
            .context_menu(move |menu, _, _| {
                let mut menu = menu_frame(menu).item(menu_item(
                    ICON_PLUS,
                    "New project",
                    &canvas_view,
                    |v, w, cx| v.run(Command::Open(Kind::Project), w, cx),
                ))
                .item(menu_item(ICON_NOTE, "New note", &canvas_view, |v, w, cx| {
                    v.new_note(None, w, cx);
                }))
                .item(menu_item(ICON_PIN, "Pin from clipboard", &canvas_view, |v, w, cx| {
                    v.pin_clipboard(None, w, cx);
                }));
                if has_nodes {
                    menu = menu
                        .separator()
                        .item(
                            menu_item(ICON_FIT, "Fit to view", &canvas_view, |v, _, cx| {
                                v.board_ui.graph.camera = None;
                                cx.notify();
                            })
                            .disabled(fitted),
                        )
                        .item(menu_item(
                            ICON_REFRESH,
                            "Reset zoom",
                            &canvas_view,
                            |v, _, cx| {
                                let graph = &mut v.board_ui.graph;
                                let Frame {
                                    width,
                                    height,
                                    layout,
                                    ..
                                } = graph.frame.clone();
                                graph.camera = Some(Camera::at(&layout, width, height, 1.));
                                cx.notify();
                            },
                        ));
                }
                menu
            })
            .child(
                canvas(move |bounds, _, _| origin.set(bounds.origin), {
                    let layout = layout.clone();
                    move |bounds, _, window, _| {
                        paint_grid(bounds, camera, window);
                        paint_connections(bounds, camera, &layout, &tree, selected_index, window);
                    }
                })
                .absolute()
                .inset_0(),
            )
            .child(self.root_node(camera, &layout, cx))
            .when(count == 0, |d| {
                d.child(self.first_project_node(camera, &layout, cx))
            })
            .children(
                projects
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (layout.spot(i), p))
                    .filter(|(spot, _)| on_screen(spot.x, spot.y, NODE_WIDTH, NODE_HEIGHT))
                    .map(|(spot, p)| {
                        self.project_node(
                            p,
                            spot,
                            camera,
                            layout.is_vertical(),
                            selected == Some(p.id),
                            cx,
                        )
                    }),
            )
            .children(self.pin_nodes(&layout, camera, on_screen, cx))
            .child(
                div()
                    .absolute()
                    .inset_2()
                    .flex()
                    .items_end()
                    .justify_center()
                    .pb_3()
                    .rounded(radius::NODE)
                    .border_1()
                    .border_dashed()
                    .border_color(accent::base())
                    .invisible()
                    .group_drag_over::<ExternalPaths>("graph-drop", |s| s.visible())
                    .child(
                        line()
                            .px_3()
                            .h(px(32.))
                            .rounded(radius::NAV)
                            .bg(surface::popover())
                            .shadow(floating_shadow())
                            .type_style(Type::Button)
                            .text_color(text::primary())
                            .child(icon(ICON_PIN).small())
                            .child("Pin to board"),
                    ),
            )
            .into_any_element()
    }

    /// Whether there is anything to look around in.
    pub(super) fn graph_has_nodes(&self) -> bool {
        !self.sync.projects.is_empty() || !self.sync.pins(None).is_empty()
    }

    /// A press starting on a node is a new gesture, not the end of a pan.
    pub(super) fn release_graph(&mut self) {
        self.board_ui.graph.panned = false;
    }

    fn root_node(&self, camera: Camera, layout: &Layout, cx: &Context<Self>) -> Div {
        let z = camera.zoom;
        let s = |v: f32| px(v * z);
        let root_w = layout.root_max_width();
        let count = self.sync.projects.len();
        let pinned = self.sync.pins(None).len();
        // The rename field sits beside the icon inside the card's padding, so
        // cap it at what the card actually has room for, however narrow it is.
        let edit_width = (root_w - 86.).min(200.).max(40.);
        let name = match &self.board_ui.editing_root {
            Some((input, _)) => div()
                .w(s(edit_width))
                .max_w_full()
                .h(s(24.))
                .flex()
                .items_center()
                .mx(s(-5.))
                .rounded(radius::CONTROL)
                .bg(surface::canvas())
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
                        .text_color(text::primary())
                        .child(self.sync.workspace_name.clone()),
                )
                .child(
                    div()
                        .invisible()
                        .group_hover("root-name", |s| s.visible())
                        .child(icon(ICON_EDIT).sized(12. * z).color(text::muted())),
                )
                .into_any_element(),
        };
        let view = cx.weak_entity();
        div()
            .absolute()
            .left(px(camera.x - root_w / 2. * z))
            .top(px(camera.y))
            .w(s(root_w))
            .h(s(ROOT_HEIGHT))
            .flex()
            .justify_center()
            .child(
                div()
                    .id("root-workspace-node")
                    .relative()
                    .max_w_full()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(s(12.))
                    .pl(s(14.))
                    .pr(s(18.))
                    .rounded(radius::NODE * z)
                    .bg(shade(
                        mix(surface::node(), accent::base(), 0.014),
                        surface::node(),
                    ))
                    .border_1()
                    .border_color(border::strong())
                    .shadow(node_shadow())
                    .when(self.board_ui.editing_root.is_some(), |d| {
                        d.on_mouse_down_out(cx.listener(|v, _: &MouseDownEvent, _, cx| {
                            if v.board_ui.editing_root.take().is_some() {
                                cx.notify();
                            }
                        }))
                    })
                    .context_menu(move |menu, _, _| {
                        menu_frame(menu)
                            .item(menu_item(ICON_PLUS, "New project", &view, |v, w, cx| {
                                v.run(Command::Open(Kind::Project), w, cx);
                            }))
                            .item(menu_item(ICON_NOTE, "New note", &view, |v, w, cx| {
                                v.new_note(None, w, cx);
                            }))
                            .item(menu_item(ICON_EDIT, "Rename", &view, |v, w, cx| {
                                v.begin_edit_root(w, cx);
                            }))
                            .separator()
                            .item(menu_item(
                                ICON_SWITCH,
                                "Switch workspace",
                                &view,
                                |v, _, cx| {
                                    v.stop_typing(cx);
                                    cx.emit(workspaces::Request::Browse);
                                },
                            ))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(s(42.))
                            .rounded(s(12.))
                            .bg(wash::rest())
                            .child(
                                icon(ICON_WORKSPACE)
                                    .sized(22. * z)
                                    .color(text::secondary()),
                            ),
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
                                    .items_center()
                                    .gap(s(8.))
                                    .h(s(18.))
                                    .when(z < DETAIL_ZOOM, |d| d.hidden().h_0())
                                    .type_scaled(Type::Meta, z)
                                    .text_color(text::secondary())
                                    .child(match count {
                                        1 => "1 project".to_owned(),
                                        n => format!("{n} projects"),
                                    })
                                    .when(pinned > 0, |d| {
                                        d.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(s(4.))
                                                .child(icon(ICON_PIN).sized(12. * z))
                                                .child(pinned.to_string()),
                                        )
                                    }),
                            ),
                    )
                    .child(port_bottom(9. * z, border::connection())),
            )
    }

    fn first_project_node(&self, camera: Camera, layout: &Layout, cx: &Context<Self>) -> Div {
        let spot = layout.spot(0);
        node_frame(spot, camera, layout.is_vertical(), border::connection()).child(
            control("first-project", Paint::node_ghost())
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
                .when(camera.zoom >= DETAIL_ZOOM, |d| {
                    d.child(symbol_tile(ICON_PLUS, accent::base(), 36. * camera.zoom))
                        .child("Create first project")
                })
                .when(camera.zoom < DETAIL_ZOOM, |d| {
                    d.type_style(Type::Label).child("New project")
                }),
        )
    }

    fn project_node(
        &self,
        project: &Project,
        spot: Spot,
        camera: Camera,
        vertical: bool,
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
            surface::node_selected()
        } else {
            surface::node()
        };
        let anchor = if selected {
            border::selected()
        } else {
            border::connection()
        };
        let paint = if stats.conflicts > 0 {
            Paint::node_conflict()
        } else {
            Paint::node()
        };
        let meta = if selected {
            text::secondary()
        } else {
            text::muted()
        };
        let name = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .child(project.name.clone());

        let node = control(("node", key), paint)
            .selected(selected, Paint::node_selected())
            .role(Role::Button)
            .aria_label(project.name.clone())
            .debug_selector(|| format!("node {}", project.name))
            .group("project-node")
            .size_full()
            .rounded(radius::NODE * z)
            .shadow(node_shadow())
            .drag_over::<ExternalPaths>(|s, _, _, _| s.border_color(accent::base()))
            .on_drop(cx.listener(move |v, dropped: &ExternalPaths, w, cx| {
                v.pin_files(Some(pid), dropped.paths(), w, cx);
            }))
            // Clear the flag the canvas handler would have cleared; stopping
            // propagation would otherwise keep it set forever after one pan.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, _, cx| {
                    v.release_graph();
                    cx.stop_propagation();
                }),
            )
            .on_click(cx.listener(move |v, _, w, cx| {
                if !std::mem::take(&mut v.board_ui.graph.panned) {
                    v.select_board_project(pid, w, cx);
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
                .child(if self.worker.read(cx).watching.folder_missing(pid) {
                    status(Status::Pending, "Folder missing", 11. / 12.)
                } else {
                    match stats.summary(transferring) {
                        Some((state, label)) => status(state, label, 11. / 12.),
                        None => div()
                            .type_style(Type::Status)
                            .text_color(meta)
                            .child("Empty"),
                    }
                })
        } else {
            let chat = control(("node-chat", key), Paint::quiet())
                .role(Role::Button)
                .aria_label("Open chat")
                .tip("Open chat")
                .revealed_by("project-node")
                .flex_none()
                .justify_center()
                .size(s(metric::CONTROL_SMALL))
                .mr(s(-4.))
                .rounded(radius::CONTROL * z)
                .child(icon(ICON_CHAT).sized(metric::ICON_SMALL * z))
                .on_click(cx.listener(move |v, _, w, cx| {
                    cx.stop_propagation();
                    if !std::mem::take(&mut v.board_ui.graph.panned) {
                        v.jump_project_chat(pid, w, cx);
                    }
                }));
            // Only people currently inside the project, as in the sidebar.
            let members: Vec<Member> = self
                .project_members(project)
                .into_iter()
                .filter(|m| m.active)
                .collect();
            let bottom = if self.worker.read(cx).watching.folder_missing(pid) {
                status(Status::Pending, "Folder missing", z)
            } else {
                match stats.summary(transferring) {
                    Some((state, label)) => status(state, label, z),
                    None => div()
                        .flex()
                        .items_center()
                        .gap(s(6.))
                        .type_scaled(Type::Meta, z)
                        .text_color(meta)
                        .child(icon(ICON_FOLDER).sized(14. * z))
                        .child("No files"),
                }
            };
            let files = match stats.files {
                0 => String::new(),
                1 => format!("1 file · {}", format_bytes(stats.bytes)),
                n => format!("{n} files · {}", format_bytes(stats.bytes)),
            };
            node.flex_col()
                .items_stretch()
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .gap(s(10.))
                        .px(s(14.))
                        .bg(shade(fade(text::primary(), 0.010), wash::none()))
                        .child(project_badge(identity, 36. * z))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .flex_1()
                                .gap(s(2.))
                                .type_scaled(Type::Project, z)
                                .child(name.flex_none())
                                .when(!files.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .truncate()
                                            .type_scaled(Type::Meta, z)
                                            .text_color(text::secondary())
                                            .child(files),
                                    )
                                }),
                        )
                        .child(chat),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .h(s(40.))
                        .px(s(14.))
                        .border_t_1()
                        .border_color(wash::pressed())
                        .child(bottom)
                        .when(!members.is_empty(), |d| {
                            d.child(avatar_stack(
                                ("node-members", key),
                                members,
                                self.peer,
                                3,
                                20. * z,
                                ring,
                            ))
                        }),
                )
        };

        node_frame(spot, camera, vertical, anchor)
            .child(node.context_menu(move |menu, _, _| project_menu(menu, pid, &view)))
    }

    pub(super) fn canvas_controls(&self, cx: &Context<Self>) -> Div {
        let zoom = self.board_ui.graph.frame.camera.zoom;
        let fitted = self.board_ui.graph.camera.is_none();
        let small = |id, glyph, label| icon_button_small(id, glyph, label, Paint::ghost());
        div()
            .flex_none()
            .flex()
            .items_center()
            .p(px(3.))
            .rounded(radius::NAV)
            .bg(wash::none())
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
                control("zoom-reset", Paint::ghost())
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
                        } = graph.frame.clone();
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
            .child(div().w(px(1.)).h(px(12.)).mx_1().bg(border::default()))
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

fn node_frame(spot: Spot, camera: Camera, vertical: bool, anchor: Rgba) -> Div {
    let z = camera.zoom;
    // Whole pixels keep node edges and the text inside them crisp.
    div()
        .absolute()
        .left(px((camera.x + spot.x * z).round()))
        .top(px((camera.y + spot.y * z).round()))
        .w(px((NODE_WIDTH * z).round()))
        .h(px((NODE_HEIGHT * z).round()))
        .child(if vertical {
            port_left(9. * z, anchor)
        } else {
            port_top(9. * z, anchor)
        })
}

pub(crate) fn project_menu(
    menu: gpui_component::menu::PopupMenu,
    project: ProjectId,
    view: &WeakEntity<View>,
) -> gpui_component::menu::PopupMenu {
    menu_frame(menu)
        .item(menu_item(ICON_CHAT, "Open chat", view, move |v, w, cx| {
            v.jump_project_chat(project, w, cx)
        }))
        .item(menu_item(ICON_PLUS, "New file", view, move |v, w, cx| {
            v.select_board_project(project, w, cx);
            v.toggle_create_file(project, w, cx);
        }))
        .item(menu_item(ICON_NOTE, "New note", view, move |v, w, cx| {
            v.new_note(Some(project), w, cx);
        }))
        .item(menu_item(ICON_EDIT, "Rename", view, move |v, w, cx| {
            v.begin_edit_project(project, w, cx);
        }))
        .separator()
        .item(menu_item(
            ICON_FOLDER,
            "Open folder",
            view,
            move |v, w, cx| v.open_project_folder(project, w, cx),
        ))
        .item(menu_item(
            ICON_REFRESH,
            "Rescan files",
            view,
            move |v, _, cx| v.rescan_project(project, cx),
        ))
        .item(menu_item(
            ICON_IGNORE,
            "Ignored files",
            view,
            move |v, w, cx| {
                if let Some(exclusions) = v.sync.project(project).map(|p| p.exclusions.clone()) {
                    v.select_board_project(project, w, cx);
                    v.toggle_edit_exclusions(project, exclusions, w, cx);
                }
            },
        ))
        .separator()
        .item(destructive_menu_item(
            ICON_DELETE,
            "Delete project",
            view,
            move |v, w, cx| v.delete_project(project, w, cx),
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
    // Keep the larger registration marks attached to the same grid points while panning.
    let major =
        |origin: f32, index: i32| (index - (origin / step).floor() as i32).rem_euclid(4) == 0;
    for row in 0..=rows {
        let y = snap(top + y0 + row as f32 * step);
        for column in 0..=columns {
            let x = snap(left + x0 + column as f32 * step);
            let at = point(px(x), px(y));
            if major(camera.y, row) && major(camera.x, column) {
                let span = dot * 5.;
                window.paint_quad(fill(
                    Bounds::new(point(at.x - dot * 2., at.y), size(span, dot)),
                    border::grid_major(),
                ));
                window.paint_quad(fill(
                    Bounds::new(point(at.x, at.y - dot * 2.), size(dot, span)),
                    border::grid_major(),
                ));
            } else {
                window.paint_quad(fill(Bounds::new(at, size(dot, dot)), border::grid()));
            }
        }
    }
}

fn paint_connections(
    bounds: Bounds<Pixels>,
    camera: Camera,
    layout: &Layout,
    tree: &Tree,
    selected: Option<usize>,
    window: &mut Window,
) {
    let scale = window.scale_factor();
    // A whole number of device pixels, centered so both edges land on the pixel grid.
    let device = (1.65 * scale).round().max(1.);
    let half = if device as i32 % 2 == 1 { 0.5 } else { 0. };
    let snap = |v: f32| ((v * scale).floor() + half) / scale;
    let z = camera.zoom;
    let x = |v: f32| snap(f32::from(bounds.origin.x) + camera.x + v * z);
    let y = |v: f32| snap(f32::from(bounds.origin.y) + camera.y + v * z);
    let vertical = layout.is_vertical();
    let spine = x(layout.spine_x());
    let apply = |path: &mut PathBuilder, segment: Segment| match segment {
        Segment::Line(x, y) => path.line_to(point(px(x), px(y))),
        Segment::Curve(to, corner) => {
            path.curve_to(point(px(to.0), px(to.1)), point(px(corner.0), px(corner.1)))
        }
    };
    // Off the line at `branch`, which starts at `top`.
    let trace_pin = |path: &mut PathBuilder, branch: f32, top: f32, slot: Slot| {
        let to = slot.anchor(branch);
        path.move_to(point(px(x(branch)), px(y(top))));
        for segment in route_pin(x(branch), (x(to.0), y(to.1)), CORNER * z) {
            apply(path, segment);
        }
    };
    let trace = |path: &mut PathBuilder, index: usize| {
        let spot = layout.spot(index);
        let (branch, top) = spot.branch();
        for pin in 0..tree.projects.get(index).copied().unwrap_or(0) {
            trace_pin(path, branch, top, layout.project_pin(index, pin));
        }
        let from = (x(0.), y(ROOT_HEIGHT));
        path.move_to(point(px(from.0), px(from.1)));
        if vertical {
            let bus = y(ROOT_HEIGHT + DROP / 2.);
            let to = (x(spot.x), y(spot.y + NODE_HEIGHT / 2.));
            for segment in route_vertical(from, bus, spine, to, CORNER * z) {
                apply(path, segment);
            }
        } else {
            let to = (x(spot.center()), y(spot.y));
            for segment in route(from, y(spot.bus()), to, CORNER * z) {
                apply(path, segment);
            }
        }
    };
    if tree.pins > 0 {
        let branch = if vertical { layout.spine_x() } else { 0. };
        let mut path = PathBuilder::stroke(px(device / scale));
        for pin in 0..tree.pins {
            let slot = layout.root_pin(pin);
            trace_pin(&mut path, branch, slot.y, slot);
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, border::connection());
        }
    }
    let mut paint = |spots: &mut dyn Iterator<Item = usize>, color: Rgba| {
        let mut path = PathBuilder::stroke(px(device / scale));
        for index in spots {
            trace(&mut path, index);
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    };
    // One path for the quiet branches, then the selected one over them.
    paint(
        &mut (0..layout.spots().len()).filter(|i| Some(*i) != selected),
        border::connection(),
    );
    if selected.is_some() {
        paint(&mut selected.into_iter(), border::connection_active());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph_at(zoom: f32) -> GraphUi {
        let mut ui = GraphUi::default();
        ui.frame.width = 800.;
        ui.frame.height = 600.;
        ui.frame.camera = Camera {
            x: 400.,
            y: 300.,
            zoom,
        };
        ui
    }

    fn zoom(ui: &GraphUi) -> f32 {
        ui.camera.map_or(ui.frame.camera.zoom, |c| c.zoom)
    }

    #[::core::prelude::v1::test]
    fn wheel_steps_are_one_detent_each_however_they_arrive() {
        // A typical mouse sends a detent as one 3-line event: one 10% step,
        // not the 33% the raw lines used to produce.
        let mut ui = graph_at(1.);
        ui.wheel_zoom((400., 300.), 3.);
        assert_eq!(zoom(&ui), 1.1);

        // A high-resolution wheel splits the same detent into fractions;
        // nothing zooms until they add up to one, then the step matches.
        let mut ui = graph_at(1.);
        for _ in 0..2 {
            ui.wheel_zoom((400., 300.), 1.);
            assert_eq!(zoom(&ui), 1.);
        }
        ui.wheel_zoom((400., 300.), 1.);
        assert_eq!(zoom(&ui), 1.1);

        // Scrolling back spends the steps in reverse.
        ui.wheel_zoom((400., 300.), -3.);
        assert_eq!(zoom(&ui), 1.);
        ui.wheel_zoom((400., 300.), -1.);
        assert_eq!(zoom(&ui), 1.);
    }

    #[::core::prelude::v1::test]
    fn wheel_excess_is_dropped_not_queued() {
        let mut ui = graph_at(1.);
        ui.wheel_zoom((400., 300.), 300.);
        // Capped at three steps for the one event...
        assert_eq!(zoom(&ui), 1.33);
        // ...and nothing is left waiting to zoom after the flick ends.
        ui.wheel_zoom((400., 300.), -1.);
        assert_eq!(zoom(&ui), 1.33);
        ui.wheel_zoom((400., 300.), -2.);
        assert_eq!(zoom(&ui), 1.21);
    }
}
