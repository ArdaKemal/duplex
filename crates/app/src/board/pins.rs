//! Pins on the graph, and with more room at the top of the project pane.

use super::{graph::*, *};
use crate::pins::Face;
use duplex_chat::{Pin, PinItem};
use gpui_component::menu::{ContextMenuExt, PopupMenu};

/// The most the pinned things may take from the files below them.
const SECTION_HEIGHT: f32 = 228.;

/// A pin on its way to another place in its scope.
#[derive(Clone)]
struct PinDrag {
    id: PinId,
    scope: Option<ProjectId>,
    title: SharedString,
}

impl Render for PinDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        line()
            .max_w(px(228.))
            .h(px(32.))
            .px_3()
            .rounded(radius::NAV)
            .bg(surface::popover())
            .border_1()
            .border_color(border::strong())
            .shadow(floating_shadow())
            .type_style(Type::Label)
            .text_color(text::primary())
            .child(icon(ICON_PIN).small().color(text::muted()))
            .child(div().min_w_0().truncate().child(self.title.clone()))
    }
}

impl Paint {
    /// Quieter than the node it hangs on.
    pub fn pin() -> Self {
        Self {
            rest: Look::new(surface::pane_l0_bar(), text::primary()).bordered(border::subtle()),
            hover: Look::new(surface::hover(), text::primary()).bordered(border::strong()),
            pressed: surface::elevated(),
        }
    }
}

fn key(id: PinId) -> u64 {
    id.0.as_u128() as u64
}

fn pin_menu(
    menu: PopupMenu,
    id: PinId,
    item: &PinItem,
    usable: bool,
    view: &WeakEntity<View>,
) -> PopupMenu {
    let (glyph, label) = match item {
        PinItem::Note(_) => (ICON_EDIT, "Edit"),
        PinItem::File { .. } => (ICON_DOWNLOAD, "Download"),
        PinItem::Message(_) => (ICON_CHAT, "Go to message"),
        PinItem::Image { .. } | PinItem::ProjectFile(_) => (ICON_FIT, "Open"),
    };
    let menu = menu_frame(menu).item(
        menu_item(glyph, label, view, move |v, w, cx| v.open_pin(id, w, cx)).disabled(!usable),
    );
    if let PinItem::Note(text) = item {
        let text = text.clone();
        return menu
            .item(menu_item(ICON_COPY, "Copy text", view, move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            }))
            .separator()
            .item(destructive_menu_item(
                ICON_DELETE,
                "Delete note",
                view,
                move |v, w, cx| v.unpin(id, w, cx),
            ));
    }
    menu.item(menu_item(ICON_EDIT, "Edit reason", view, move |v, w, cx| {
        v.edit_pin(id, w, cx);
    }))
    .separator()
    .item(menu_item(ICON_PIN_OFF, "Unpin", view, move |v, w, cx| {
        v.unpin(id, w, cx);
    }))
}

impl View {
    /// How many pins hang where.
    pub(super) fn pin_tree(&self) -> Tree {
        let rows = |scope| {
            let (shown, hidden) = self.folded_pins(scope);
            shown + usize::from(hidden > 0)
        };
        Tree {
            pins: rows(None) + usize::from(self.pins_unfolded()),
            projects: self.sync.projects.iter().map(|p| rows(Some(p.id))).collect(),
        }
    }

    /// All pins on the graph that are in view.
    pub(super) fn pin_nodes(
        &self,
        layout: &Layout,
        camera: Camera,
        on_screen: impl Fn(f32, f32, f32, f32) -> bool,
        cx: &Context<Self>,
    ) -> Vec<Div> {
        let mut nodes = Vec::new();
        let mut add = |slot: Slot, node: &dyn Fn() -> AnyElement| {
            if on_screen(slot.x, slot.y, slot.width, PIN_HEIGHT) {
                nodes.push(slot_frame(slot, camera).child(node()));
            }
        };
        let z = camera.zoom;
        let (shown, hidden) = self.folded_pins(None);
        for (i, pin) in self.sync.pins(None)[..shown].iter().enumerate() {
            add(layout.root_pin(i), &|| self.pin_node(pin, z, cx));
        }
        if hidden > 0 || self.pins_unfolded() {
            let label = match hidden {
                0 => "Show less".to_owned(),
                n => format!("+{n} more"),
            };
            add(layout.root_pin(shown), &|| {
                more_node("more-pins", label.clone(), z)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.pins.expanded = !v.pins.expanded;
                        cx.notify();
                    }))
                    .into_any_element()
            });
        }
        for (index, project) in self.sync.projects.iter().enumerate() {
            let id = project.id;
            let (shown, hidden) = self.folded_pins(Some(id));
            for (i, pin) in self.sync.pins(Some(id))[..shown].iter().enumerate() {
                add(layout.project_pin(index, i), &|| self.pin_node(pin, z, cx));
            }
            if hidden > 0 {
                add(layout.project_pin(index, shown), &|| {
                    more_node(("more-pins", index), format!("+{hidden} more"), z)
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.select_board_project(id, w, cx);
                        }))
                        .into_any_element()
                });
            }
        }
        nodes
    }

    fn pin_node(&self, pin: &Pin, z: f32, cx: &Context<Self>) -> AnyElement {
        let s = |v: f32| px(v * z);
        let face = self.pin_face(pin);
        let offline = self.pin_offline(pin);
        let node = self
            .pin_control(("pin", key(pin.id)), pin, &face, cx)
            .debug_selector(|| format!("pin {}", face.title))
            .size_full()
            .rounded(radius::NAV * z)
            // As with projects, a press on a pin never pans the canvas.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, _, cx| {
                    v.release_graph();
                    cx.stop_propagation();
                }),
            );
        let title = div().min_w_0().truncate().child(face.title.clone());
        let node = if z < DETAIL_ZOOM {
            // Below this zoom, text stops shrinking so that it can still be read.
            node.px(px(6.))
                .gap(px(5.))
                .type_style(Type::Status)
                .child(icon(face.glyph).sized(12.).color(face.color))
                .child(title)
        } else {
            node.pl(s(6.))
                .pr(s(9.))
                .gap(s(8.))
                .child(self.pin_symbol(pin, &face, 28. * z))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(title.type_scaled(Type::Label, z))
                        .when(!face.detail.is_empty(), |d| {
                            d.child(
                                div()
                                    .truncate()
                                    .type_scaled(Type::Status, z)
                                    .text_color(text::muted())
                                    .child(first_line(&face.detail)),
                            )
                        }),
                )
                .child(if offline {
                    icon(STATUS_OFFLINE)
                        .sized(14. * z)
                        .color(text::muted())
                        .into_any_element()
                } else {
                    avatar(&self.member(pin.author, true), 18. * z).into_any_element()
                })
        };
        self.with_pin_menu(node, pin, &face, cx)
    }

    /// The behavior that pins share wherever they are shown.
    fn pin_control(
        &self,
        element: impl Into<ElementId>,
        pin: &Pin,
        face: &Face,
        cx: &Context<Self>,
    ) -> Control {
        let (id, scope) = (pin.id, pin.project);
        let drag = PinDrag {
            id,
            scope,
            title: face.title.clone(),
        };
        let by = self.member_display_name(pin.author);
        let tip: SharedString = match pin.why.as_str() {
            "" => format!("Pinned by {by}"),
            why => format!("{why}\nPinned by {by}"),
        }
        .into();
        control(element, Paint::pin())
            .role(Role::Button)
            .aria_label(face.title.clone())
            .tip_with(move || tip.clone())
            .when(face.gone, |d| d.text_color(text::muted()))
            .on_click(cx.listener(move |v, _, w, cx| v.open_pin(id, w, cx)))
            .on_drag(drag, |drag, _, _, cx| {
                let drag = drag.clone();
                cx.new(|_| drag)
            })
            .can_drop(move |dragged, _, _| {
                let drag = dragged.downcast_ref::<PinDrag>();
                drag.is_some_and(|drag| drag.scope == scope && drag.id != id)
            })
            .drag_over::<PinDrag>(|s, _, _, _| s.border_color(accent::base()))
            .on_drop(cx.listener(move |v, drag: &PinDrag, w, cx| v.move_pin(drag.id, id, w, cx)))
    }

    fn with_pin_menu(
        &self,
        node: Control,
        pin: &Pin,
        face: &Face,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (id, item, view) = (pin.id, pin.item.clone(), cx.weak_entity());
        let usable = !face.gone && !self.pin_offline(pin);
        node.context_menu(move |menu, _, _| pin_menu(menu, id, &item, usable, &view))
            .into_any_element()
    }

    /// Its picture, or an icon for what it is.
    fn pin_symbol(&self, pin: &Pin, face: &Face, size: f32) -> AnyElement {
        match self.pin_picture(pin) {
            Some(path) => {
                let (glyph, color) = (face.glyph, face.color);
                img(path)
                    .flex_none()
                    .size(px(size))
                    .rounded(px(size * 0.2))
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(move || symbol_tile(glyph, color, size).into_any_element())
                    .into_any_element()
            }
            None => symbol_tile(face.glyph, face.color, size).into_any_element(),
        }
    }

    pub(super) fn pinned_section(&self, project: ProjectId, cx: &Context<Self>) -> Option<Div> {
        let pins = self.sync.pins(Some(project));
        if pins.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_none()
                .flex_col()
                .px_3()
                .pb_3()
                .border_b_1()
                .border_color(border::subtle())
                .child(
                    line()
                        .h(px(metric::ROW + 4.))
                        .pl_2()
                        .type_style(Type::Label)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(text::secondary())
                        .child(icon(ICON_PIN).small())
                        .child("Pinned")
                        .child(div().flex_1())
                        .child(
                            icon_button_small("pinned-note", ICON_PLUS, "New note", Paint::quiet())
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.new_note(Some(project), w, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .id("pinned")
                        .max_h(px(SECTION_HEIGHT))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .children(pins.iter().map(|pin| self.pin_card(pin, cx))),
                ),
        )
    }

    fn pin_card(&self, pin: &Pin, cx: &Context<Self>) -> AnyElement {
        let face = self.pin_face(pin);
        let transfer = match &pin.item {
            PinItem::File { hash, .. } => {
                self.files.transfer(duplex_files::Hash::from_bytes(*hash)).map(str::to_owned)
            }
            _ => None,
        };
        let card = self
            .pin_control(("pin-card", key(pin.id)), pin, &face, cx)
            .flex_none()
            .w_full()
            .p(px(7.))
            .gap(px(10.))
            .rounded(radius::NAV)
            .child(self.pin_symbol(pin, &face, 34.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().type_style(Type::Body).child(face.title.clone()))
                    .when(!face.detail.is_empty(), |d| {
                        d.child(
                            div()
                                .line_clamp(3)
                                .type_style(Type::Meta)
                                .text_color(text::secondary())
                                .child(face.detail.clone()),
                        )
                    }),
            )
            .children(match transfer {
                Some(progress) => Some(status(Status::Transferring, progress, 1.)),
                None if self.pin_offline(pin) => Some(status(Status::Offline, "Offline", 1.)),
                None => None,
            })
            .child(avatar(&self.member(pin.author, true), metric::AVATAR_SMALL));
        self.with_pin_menu(card, pin, &face, cx)
    }
}

/// One line only: a row on the graph has no room for a second one.
fn first_line(text: &SharedString) -> SharedString {
    match text.split_once('\n') {
        Some((first, _)) => first.to_owned().into(),
        None => text.clone(),
    }
}

fn slot_frame(slot: Slot, camera: Camera) -> Div {
    let z = camera.zoom;
    div()
        .absolute()
        .left(px((camera.x + slot.x * z).round()))
        .top(px((camera.y + slot.y * z).round()))
        .w(px((slot.width * z).round()))
        .h(px((PIN_HEIGHT * z).round()))
}

/// The last row, which stands for the pins that are not shown.
fn more_node(id: impl Into<ElementId>, label: String, z: f32) -> Control {
    control(id, Paint::quiet())
        .role(Role::Button)
        .debug_selector(|| label.clone())
        .size_full()
        .px(px(12. * z))
        .rounded(radius::NAV * z)
        .map(|d| {
            if z < DETAIL_ZOOM {
                d.type_style(Type::Status)
            } else {
                d.type_scaled(Type::Label, z)
            }
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(label)
}
