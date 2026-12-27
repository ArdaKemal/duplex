//! The window: sidebar, the current screen and whatever floats above them.

use super::*;
use crate::design::*;
use gpui_component::ActiveTheme;

impl View {
    pub(super) fn current(&self) -> &Channel {
        self.channels
            .iter()
            .find(|c| c.id == self.active)
            .unwrap_or(&self.channels[0])
    }

    pub(super) fn error_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let dismiss = icon_button_small("dismiss-error", ICON_CLOSE, "Dismiss", Paint::quiet())
            .on_click(cx.listener(|v, _, _, cx| {
                v.error = None;
                cx.notify();
            }));
        Some(error_strip(self.error.clone()?, dismiss))
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = e.keystroke.modifiers;
        if self.conflicts.review.is_some() {
            if e.keystroke.key == "escape" {
                self.conflicts.review = None;
                cx.notify();
            }
            return;
        }
        if e.keystroke.key == "s" && (modifiers.control || modifiers.platform) {
            if self.editor.is_some() {
                self.save_editor(window, cx);
            }
        } else if e.keystroke.key == "v"
            && modifiers.secondary(cx)
            && self.screen == Screen::Board
            && self.panes.active == panes::Pane::L0
        {
            self.pin_clipboard(None, window, cx);
        } else if matches!(e.keystroke.key.as_str(), "z" | "y")
            && modifiers.secondary(cx)
            && self.screen == Screen::Board
            && !window.has_focused_input(cx)
        {
            let redo = e.keystroke.key == "y" || modifiers.shift;
            self.undo_file_action(redo, window, cx);
        } else if e.keystroke.key == "escape" {
            if self.screen == Screen::Settings {
                self.run(Command::ShowBoard, window, cx);
            } else if self.voice_room.close_float()
                || self.screen == Screen::Voice && self.voice_room.close_panels()
            {
                cx.notify();
            } else if self.close_screen(window, cx) {
            } else if self.images.lightbox.is_some() {
                self.images.lightbox = None;
                cx.notify();
            } else if self.inspector.is_some() {
                self.inspector = None;
                cx.notify();
            } else if self.users_ui.editing_name.is_some() {
                self.users_ui.editing_name = None;
                cx.notify();
            } else if self.board_ui.editing_root.is_some()
                || self.board_ui.editing_name.is_some()
                || self.board_ui.editing_exclusions.is_some()
                || self.board_ui.creating_file.is_some()
                || self.board_ui.editing_file.is_some()
            {
                self.board_ui.editing_root = None;
                self.board_ui.editing_name = None;
                self.board_ui.editing_exclusions = None;
                self.board_ui.creating_file = None;
                self.board_ui.editing_file = None;
                self.take_board_keys(window, cx);
                cx.notify();
            } else if self.panes.detail.is_some() {
                self.close_detail(cx);
            } else if self.sync.selected.is_some() {
                self.close_project_pane(cx);
            }
        }
    }
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.screen == Screen::Board {
            self.prepare_pins(cx);
            self.prepare_board(window, cx);
        }
        self.broadcast_activity(cx);
        self.sync_screen(window, cx);
        div()
            .relative()
            .size_full()
            .flex()
            .bg(surface::app())
            .text_color(text::primary())
            .font_family(cx.theme().font_family.clone())
            .type_style(Type::Body)
            .on_key_down(cx.listener(Self::on_key))
            .child(self.sidebar(cx))
            .child(
                div()
                    .id("main")
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .p(px(panes::TRAY_INSET))
                    .flex()
                    .bg(surface::app())
                    .map(|main| match self.screen {
                        Screen::Board => main.child(self.board_view(window, cx)),
                        Screen::Users => main.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .flex()
                                .overflow_hidden()
                                .rounded(radius::PANE)
                                .bg(surface::workspace())
                                .border_1()
                                .border_color(border::pane_active())
                                .child(self.users_view(window, cx)),
                        ),
                        Screen::Chat => main.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .flex()
                                .overflow_hidden()
                                .rounded(radius::PANE)
                                .bg(surface::workspace())
                                .border_1()
                                .border_color(border::pane_active())
                                .child(self.chat_view(true, false, window, cx))
                                .children(self.inspector_panel(cx)),
                        ),
                        Screen::Voice => main.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .flex()
                                .overflow_hidden()
                                .rounded(radius::PANE)
                                .bg(surface::workspace())
                                .border_1()
                                .border_color(border::pane_active())
                                .child(self.voice_room_view(cx)),
                        ),
                        Screen::Settings => main.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .flex()
                                .overflow_hidden()
                                .rounded(radius::PANE)
                                .bg(surface::pane_l0_active())
                                .border_1()
                                .border_color(border::pane_active())
                                .child(self.settings_view(cx)),
                        ),
                    }),
            )
            .children(self.key_target())
            .children(self.full_screen(cx))
            .children(self.screen_float(window, cx))
            .children(self.image_lightbox(cx))
            .children(self.conflict_dialog(cx))
    }
}
