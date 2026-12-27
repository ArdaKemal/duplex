use super::{icons::*, tokens::*, typography::*};
use gpui::{prelude::*, *};
use gpui_base::{Transition, TransitionState};
use gpui_component::{
    WindowExt,
    dialog::{Dialog, DialogEntrance},
    menu::{PopupMenu, PopupMenuItem},
    tooltip::Tooltip,
};
use std::rc::Rc;

/// Tinted icon well for section headings and empty states.
pub fn symbol_tile(glyph: Glyph, color: Rgba, size: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(size * 0.3))
        .bg(fade(color, 0.07))
        .border_1()
        .border_color(fade(color, 0.12))
        .child(icon(glyph).sized(size * 0.52).color(color))
}

pub fn line() -> Div {
    div().flex().items_center().gap_2()
}

/// What follows the pointer while something is dragged to another place.
pub fn drag_label(symbol: impl IntoElement, title: SharedString) -> Div {
    line()
        .max_w(px(228.))
        .h(px(metric::ROW))
        .px_3()
        .rounded(radius::NAV)
        .bg(surface::popover())
        .border_1()
        .border_color(border::strong())
        .shadow(floating_shadow())
        .type_style(Type::Label)
        .text_color(text::primary())
        .child(symbol)
        .child(div().min_w_0().truncate().child(title))
}

pub fn divider_vertical() -> Div {
    div().flex_none().w(px(1.)).h(px(16.)).bg(border::default())
}

/// Fill, text and border of a control in one state.
#[derive(Clone, Copy)]
pub struct Look {
    pub fill: Rgba,
    pub text: Rgba,
    pub border: Rgba,
}

impl Look {
    pub fn new(fill: Rgba, text: Rgba) -> Self {
        Self {
            fill,
            text,
            border: wash::none(),
        }
    }

    pub const fn bordered(self, border: Rgba) -> Self {
        Self { border, ..self }
    }

    fn toward(self, other: Self, t: f32) -> Self {
        Self {
            fill: mix(self.fill, other.fill, t),
            text: mix(self.text, other.text, t),
            border: mix(self.border, other.border, t),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Paint {
    pub rest: Look,
    pub hover: Look,
    pub pressed: Rgba,
}

impl Paint {
    /// The creation card that opens a new workspace.
    pub fn workspace_card() -> Self {
        Self {
            rest: Look::new(surface::pane_l2_active(), text::primary()).bordered(border::pane_active()),
            hover: Look::new(surface::elevated(), text::primary()).bordered(border::strong()),
            pressed: surface::pane_l0_bar(),
        }
    }
    /// The workspace you are currently in.
    pub fn current_workspace() -> Self {
        Self {
            rest: Look::new(surface::node(), text::primary()).bordered(border::selected()),
            hover: Look::new(surface::node_selected(), text::primary()).bordered(border::selected()),
            pressed: surface::pane_l0_bar(),
        }
    }
    /// The one strongly recommended action. The label carries the action foreground so it
    /// stays crisp on the dark ink fill of every theme, light and dark alike.
    pub fn primary() -> Self {
        Self {
            rest: Look::new(accent::action(), accent::action_foreground()).bordered(border::strong()),
            hover: Look::new(accent::action_hover(), accent::action_foreground()).bordered(border::selected()),
            pressed: accent::action_pressed(),
        }
    }
    /// Secondary creation actions inside panels.
    pub fn tonal() -> Self {
        Self {
            rest: Look::new(accent::subtle(), accent::base()).bordered(accent::selected_hover()),
            hover: Look::new(accent::selected_hover(), accent::hover()),
            pressed: accent::subtle(),
        }
    }
    pub fn secondary() -> Self {
        Self {
            rest: Look::new(wash::rest(), text::primary()).bordered(wash::pressed()),
            hover: Look::new(wash::pressed(), text::primary()).bordered(wash::strong()),
            pressed: wash::strong(),
        }
    }
    /// One of several equal answers, such as the sides of a conflict.
    pub fn choice() -> Self {
        Self {
            rest: Look::new(wash::rest(), text::secondary()),
            ..Self::secondary()
        }
    }
    pub fn ghost() -> Self {
        Self {
            rest: Look::new(wash::none(), text::secondary()),
            hover: Look::new(wash::hover(), text::primary()),
            pressed: wash::pressed(),
        }
    }
    /// A ghost that recedes until the pointer reaches it.
    pub fn quiet() -> Self {
        Self {
            rest: Look::new(wash::none(), text::muted()),
            ..Self::ghost()
        }
    }
    pub fn danger() -> Self {
        Self {
            hover: Look::new(semantic::error_subtle(), semantic::error()),
            ..Self::quiet()
        }
    }
    /// Destructive confirmation actions inside dialogs.
    pub fn tonal_danger() -> Self {
        Self {
            rest: Look::new(semantic::error_subtle(), semantic::error())
                .bordered(semantic::error_border()),
            hover: Look::new(fade(semantic::error(), 0.22), semantic::error())
                .bordered(semantic::error()),
            pressed: semantic::error_subtle(),
        }
    }
    /// Secondary destructive action that sits quietly alongside a primary button.
    pub fn ghost_danger() -> Self {
        Self {
            rest: Look::new(wash::none(), semantic::error()),
            hover: Look::new(semantic::error_subtle(), semantic::error()),
            pressed: semantic::error_subtle(),
        }
    }
    /// A list row, whose name is the primary text of the list.
    pub fn row() -> Self {
        Self {
            rest: Look::new(wash::none(), text::primary()),
            hover: Look::new(wash::hover(), text::primary()),
            pressed: wash::pressed(),
        }
    }
    /// A file inside a message.
    pub fn attachment() -> Self {
        Self {
            rest: Look::new(surface::elevated(), text::primary()).bordered(border::default()),
            hover: Look::new(surface::hover(), text::primary()).bordered(border::strong()),
            pressed: surface::elevated(),
        }
    }
    /// A toast that leads somewhere.
    pub fn toast() -> Self {
        Self {
            rest: Look::new(surface::popover(), text::primary()).bordered(border::default()),
            hover: Look::new(surface::hover(), text::primary()).bordered(border::strong()),
            pressed: surface::pressed(),
        }
    }
    /// The frame around a picture.
    pub fn photo() -> Self {
        Self {
            rest: Look::new(surface::elevated(), text::primary()).bordered(border::default()),
            hover: Look::new(surface::elevated(), text::primary()).bordered(border::strong()),
            pressed: surface::elevated(),
        }
    }
    /// Selected rows, filters and navigation items.
    pub fn selected() -> Self {
        Self {
            rest: Look::new(accent::selected(), text::primary()),
            hover: Look::new(accent::selected_hover(), text::primary()),
            pressed: accent::selected(),
        }
    }
}

#[derive(Default)]
struct Feedback {
    hovered: bool,
    /// Pressed since the pointer arrived, so the tooltip has nothing left to explain.
    used: bool,
    hover: TransitionState<f32>,
    select: TransitionState<f32>,
}

/// The interactive surface behind every button, row and node. It owns the shared feedback:
/// eased hover and selection, a pressed fill, a keyboard focus ring and Enter or Space
/// activation. Clicking never takes focus away from an input or the editor.
#[derive(IntoElement)]
pub struct Control {
    id: ElementId,
    base: Stateful<Div>,
    paint: Paint,
    selected: Option<(bool, Paint)>,
    disabled: bool,
    hidden: bool,
    label: Option<Rc<dyn Fn() -> SharedString>>,
}

pub fn control(id: impl Into<ElementId>, paint: Paint) -> Control {
    let id = id.into();
    Control {
        base: div().id(id.clone()).flex().items_center().border_1(),
        id,
        paint,
        selected: None,
        disabled: false,
        hidden: false,
        label: None,
    }
}

impl Control {
    pub fn selected(mut self, selected: bool, paint: Paint) -> Self {
        self.selected = Some((selected, paint));
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn tip(self, label: &'static str) -> Self {
        self.tip_with(move || SharedString::new_static(label))
    }

    /// Replaces [`Tip`] with a tooltip that stays closed once the control has been pressed.
    /// GPUI would otherwise open it on top of the dialog or menu that the press brought up.
    pub fn tip_with(mut self, label: impl Fn() -> SharedString + 'static) -> Self {
        self.label = Some(Rc::new(label));
        self
    }

    /// Stays out of sight until the pointer is over `group` or the keyboard reaches it.
    pub fn revealed_by(mut self, group: impl Into<SharedString>) -> Self {
        self.hidden = true;
        self.base = self.base.opacity(0.).group_hover(group, |s| s.opacity(1.));
        self
    }
}

impl Styled for Control {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for Control {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for Control {}

impl ParentElement for Control {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.base.extend(elements)
    }
}

impl RenderOnce for Control {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.disabled {
            return self
                .base
                .bg(wash::none())
                .border_color(wash::none())
                .text_color(text::disabled())
                .cursor_default()
                .when_some(self.label, |d, label| d.tip_with(move || label()));
        }
        let key = ElementId::NamedChild(self.id.into(), "feedback".into());
        let state = window.use_keyed_state(key, cx, |_, _| Feedback::default());
        let (hovered, hover, select) = {
            let state = state.read(cx);
            (state.hovered, state.hover.clone(), state.select.clone())
        };
        let on = |yes: bool| if yes { 1. } else { 0. };
        let hover = hover
            .sample(on(hovered), Transition::new(motion::HOVER), window, cx)
            .value;
        let (mut look, mut pressed) = (
            self.paint.rest.toward(self.paint.hover, hover),
            self.paint.pressed,
        );
        if let Some((selected, paint)) = self.selected {
            let amount = select
                .sample(on(selected), Transition::new(motion::SELECT), window, cx)
                .value;
            look = look.toward(paint.rest.toward(paint.hover, hover), amount);
            if selected {
                pressed = paint.pressed;
            }
        }
        let hidden = self.hidden;
        self.base
            .bg(look.fill)
            .text_color(look.text)
            .border_color(look.border)
            .cursor_pointer()
            .tab_index(0)
            .active(move |s| s.bg(pressed))
            .focus_visible(move |s| {
                let s = s.border_color(border::focus()).shadow(focus_ring());
                if hidden { s.opacity(1.) } else { s }
            })
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .when_some(self.label, |d, label| {
                let (pressed, state) = (state.clone(), state.clone());
                d.on_any_mouse_down(move |_, _, cx| pressed.update(cx, |s, _| s.used = true))
                    .tooltip(move |window, cx| {
                        if state.read(cx).used {
                            cx.new(|_| Empty).into()
                        } else {
                            tooltip(label(), window, cx)
                        }
                    })
            })
            .on_hover(move |&hovered, _, cx| {
                state.update(cx, |state, cx| {
                    state.hovered = hovered;
                    state.used &= !hovered;
                    cx.notify();
                })
            })
    }
}

/// Drawn inside the edge, so a scrolling or clipping parent never cuts it off.
fn focus_ring() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: border::focus().into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(1.),
        inset: true,
    }]
}

/// A titled part of a page, over a hairline, with something to do at the other end of the title.
pub fn section(title: impl Into<SharedString>, action: impl IntoElement) -> Div {
    div().flex().flex_col().flex_none().w_full().child(
        line()
            .justify_between()
            .pb_2()
            .border_b_1()
            .border_color(border::default())
            .child(
                div()
                    .type_style(Type::Section)
                    .text_color(text::primary())
                    .child(title.into()),
            )
            .child(action),
    )
}

/// A compact button. Add an icon with `.child(icon(..).small())` before the label.
pub fn button(id: impl Into<ElementId>, paint: Paint) -> Control {
    control(id, paint)
        .role(Role::Button)
        .flex_none()
        .justify_center()
        .h(px(metric::CONTROL))
        .px(px(10.))
        .gap(px(6.))
        .rounded(radius::BUTTON)
        .type_style(Type::Button)
        .whitespace_nowrap()
}

/// The same button inside a row.
pub fn small_button(id: impl Into<ElementId>, paint: Paint) -> Control {
    button(id, paint)
        .h(px(metric::CONTROL_SMALL))
        .px(px(7.))
        .rounded(radius::CONTROL)
        .type_style(Type::Label)
}

/// A square button that always explains itself in a tooltip.
pub fn icon_button(id: impl Into<ElementId>, glyph: Glyph, label: &'static str) -> Control {
    icon_button_with(id, glyph, label, Paint::ghost())
}

pub fn icon_button_with(
    id: impl Into<ElementId>,
    glyph: Glyph,
    label: &'static str,
    paint: Paint,
) -> Control {
    control(id, paint)
        .role(Role::Button)
        .flex_none()
        .justify_center()
        .size(px(metric::CONTROL))
        .rounded(radius::BUTTON)
        .aria_label(label)
        .tip(label)
        .child(icon(glyph))
}

/// The smaller square button used inside rows, nodes and section headers.
pub fn icon_button_small(
    id: impl Into<ElementId>,
    glyph: Glyph,
    label: &'static str,
    paint: Paint,
) -> Control {
    control(id, paint)
        .role(Role::Button)
        .flex_none()
        .justify_center()
        .size(px(metric::CONTROL_SMALL))
        .rounded(radius::CONTROL)
        .aria_label(label)
        .tip(label)
        .child(icon(glyph).small())
}

/// A navigation row with a 16 px leading icon.
pub fn nav_item(id: impl Into<ElementId>, selected: bool) -> Control {
    control(id, Paint::ghost())
        .selected(selected, Paint::selected())
        .flex_none()
        .h(px(metric::ROW))
        .pl(px(10.))
        .pr(px(8.))
        .gap(px(10.))
        .rounded(radius::NAV)
        .type_style(Type::Nav)
}

fn tooltip(label: SharedString, window: &mut Window, cx: &mut App) -> AnyView {
    Tooltip::new(label)
        .type_style(Type::Meta)
        .rounded(radius::CONTROL)
        .build(window, cx)
}

/// Tooltips for elements that only show something, such as avatars.
pub trait Tip: StatefulInteractiveElement + Sized {
    fn tip(self, label: &'static str) -> Self {
        self.tip_with(move || SharedString::new_static(label))
    }

    /// For labels worth building only once the tooltip opens.
    fn tip_with(self, label: impl Fn() -> SharedString + 'static) -> Self {
        self.tooltip(move |window, cx| tooltip(label(), window, cx))
    }
}

impl<T: StatefulInteractiveElement> Tip for T {}

/// A menu row with one of the Duplex icons.
pub fn menu_item<T: 'static>(
    glyph: Glyph,
    label: &'static str,
    view: &WeakEntity<T>,
    run: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> PopupMenuItem {
    menu_row(glyph, label, view, false, false, run)
}

/// A destructive menu row (delete actions), highlighted in the error color
/// so it stands apart from the rest of the menu.
pub fn destructive_menu_item<T: 'static>(
    glyph: Glyph,
    label: &'static str,
    view: &WeakEntity<T>,
    run: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> PopupMenuItem {
    menu_row(glyph, label, view, true, false, run)
}

/// A destructive menu row that can be disabled. Passing `disabled` here lets
/// the row fall back to muted styling instead of staying highlighted red.
pub fn destructive_menu_item_disabled<T: 'static>(
    glyph: Glyph,
    label: &'static str,
    disabled: bool,
    view: &WeakEntity<T>,
    run: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> PopupMenuItem {
    menu_row(glyph, label, view, true, disabled, run)
}

fn menu_row<T: 'static>(
    glyph: Glyph,
    label: &'static str,
    view: &WeakEntity<T>,
    destructive: bool,
    disabled: bool,
    run: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    let highlight = destructive && !disabled;
    PopupMenuItem::element(move |_, _| {
        let glyph = icon(glyph).small();
        let glyph = if highlight {
            glyph.color(semantic::error())
        } else {
            glyph
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .type_style(Type::Body)
            .when(highlight, |row| row.text_color(semantic::error()))
            .child(glyph)
            .child(label)
    })
    .accessibility_label(label)
    .disabled(disabled)
    .on_click(move |_, window, cx| {
        let _ = view.update(cx, |view, cx| run(view, window, cx));
    })
}

pub fn menu_frame(menu: PopupMenu) -> PopupMenu {
    menu.min_w(px(188.))
}

/// What all dialogs have in common. They open in place at once, like menus and everything
/// else that opens, instead of sliding in from the top of the window.
pub fn dialog_frame(dialog: Dialog) -> Dialog {
    dialog.entrance(DialogEntrance::None)
}

/// Opens a themed confirmation `AlertDialog` matching Duplex's dialog style.
pub fn confirm_alert<T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    confirm_label: &'static str,
    destructive: bool,
    on_confirm: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) {
    let view = cx.weak_entity();
    let title: SharedString = title.into();
    let run = Rc::new(on_confirm);
    let done = Rc::new(std::cell::Cell::new(false));
    let fire = move |w: &mut Window, cx: &mut App| {
        if done.replace(true) {
            return;
        }
        let _ = view.update(cx, |v, cx| run(v, w, cx));
    };
    let on_ok = fire.clone();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let on_btn = fire.clone();
        let on_enter = on_ok.clone();
        let header = alert_header(
            if destructive {
                semantic::error()
            } else {
                semantic::warning()
            },
            title.clone(),
            description.clone(),
        );
        alert
            .entrance(DialogEntrance::None)
            .width(px(416.))
            .centered()
            .min_h_0()
            .p_5()
            .gap_4()
            .title(header)
            .on_ok(move |_, w, cx| {
                on_enter(w, cx);
                true
            })
            .footer(
                line()
                    .justify_end()
                    .child(
                        button("alert-cancel", Paint::ghost())
                            .on_click(|_, w, cx| w.close_dialog(cx))
                            .child("Cancel"),
                    )
                    .child(
                        button(
                            "alert-confirm",
                            if destructive {
                                Paint::tonal_danger()
                            } else {
                                Paint::primary()
                            },
                        )
                        .on_click(move |_, w, cx| {
                            w.close_dialog(cx);
                            on_btn(w, cx);
                        })
                        .child(confirm_label),
                    ),
            )
    });
}

/// Shared alert header with vertically centered icon for single-line titles.
pub(crate) fn alert_header(
    color: Rgba,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
) -> Div {
    let title: SharedString = title.into();
    let has_description = description.is_some();
    div()
        .flex()
        .gap_3()
        .when(has_description, |d| d.items_start())
        .when(!has_description, |d| d.items_center())
        .child(symbol_tile(STATUS_CONFLICT, color, 32.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .type_style(Type::Section)
                        .text_color(text::primary())
                        .child(title),
                )
                .when_some(description, |col, desc| {
                    col.child(
                        div()
                            .type_style(Type::Meta)
                            .text_color(text::secondary())
                            .child(desc),
                    )
                }),
        )
}

/// The inline strip used for errors. `on_dismiss` is attached by the caller.
pub fn error_strip(message: impl Into<SharedString>, dismiss: Control) -> Div {
    line()
        .flex_none()
        .min_h(px(36.))
        .pl_3()
        .pr_1()
        .py_1()
        .rounded(radius::NAV)
        .bg(semantic::error_subtle())
        .type_style(Type::Meta)
        .text_color(text::primary())
        .child(icon(STATUS_CONFLICT).small().color(semantic::error()))
        .child(div().flex_1().min_w_0().child(message.into()))
        .child(dismiss)
}

/// Shown over a region while files are dragged across its `group`.
pub fn drop_overlay(group: &'static str, label: impl Into<SharedString>) -> Div {
    div()
        .absolute()
        .inset_2()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::NODE)
        .border_1()
        .border_dashed()
        .border_color(accent::base())
        .bg(fade(mix(surface::workspace(), accent::base(), 0.08), 0.94))
        .type_style(Type::Project)
        .text_color(accent::base())
        .invisible()
        .group_drag_over::<ExternalPaths>(group, |s| s.visible())
        .child(label.into())
}

/// Shared message and agent input surface.
pub fn composer_frame(focused: bool) -> Div {
    line()
        .gap_2()
        .p_2()
        .rounded(radius::NODE)
        .bg(surface::elevated())
        .border_1()
        .border_color(if focused {
            border::selected()
        } else {
            border::default()
        })
        .shadow(node_shadow())
}

/// A labelled field in a panel: the frame around an unstyled input.
pub fn field() -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(metric::CONTROL))
        .flex()
        .items_center()
        .px_1()
        .rounded(radius::BUTTON)
        .bg(surface::canvas())
        .border_1()
        .border_color(border::strong())
}

/// The bar at the top of a region.
pub fn toolbar(base: Rgba) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .h(px(metric::TOOLBAR))
        .bg(base)
        .px_5()
        .border_b_1()
        .border_color(border::subtle())
}

/// Where you are: a quiet parent, then the current place with its icon.
pub fn breadcrumb(
    parent: impl Into<SharedString>,
    glyph: Option<Icon>,
    current: impl Into<SharedString>,
) -> Div {
    div()
        .flex()
        .min_w_0()
        .items_center()
        .gap(px(6.))
        .type_style(Type::Nav)
        .text_color(text::muted())
        .child(div().min_w_0().truncate().child(parent.into()))
        .child(icon(ICON_CHEVRON).sized(12.).color(text::disabled()))
        .children(glyph.map(Icon::small))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(text::primary())
                .child(current.into()),
        )
}
