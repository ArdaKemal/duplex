//! The looks: the theme and the fonts.

use super::*;
use std::fs;

#[derive(Clone)]
pub struct FontOption {
    title: SharedString,
    value: Option<String>,
}

impl SelectItem for FontOption {
    type Value = Option<String>;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

pub(super) fn font_options(
    default_name: Option<SharedString>,
    installed: &[String],
) -> Vec<FontOption> {
    let default_title = match default_name {
        Some(name) => format!("System default ({name})").into(),
        None => SharedString::new_static("System default"),
    };
    // CoreText reports virtual families (`.SystemUIFont`, …) on macOS; keep
    // them out of the picker, where the "System default" entry covers them.
    let mut names: Vec<String> = installed
        .iter()
        .filter(|n| !(cfg!(target_os = "macos") && n.starts_with('.')))
        .cloned()
        .collect();
    names.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    names.dedup();

    let mut items = Vec::with_capacity(names.len() + 1);
    items.push(FontOption {
        title: default_title,
        value: None,
    });
    for name in names {
        items.push(FontOption {
            title: SharedString::from(name.clone()),
            value: Some(name),
        });
    }
    items
}

pub(super) fn selected_font_index(items: &[FontOption], current: Option<&str>) -> IndexPath {
    let row = current
        .and_then(|target| {
            items
                .iter()
                .position(|item| item.value.as_deref() == Some(target))
        })
        .unwrap_or(0);
    IndexPath::default().row(row)
}

/// The board in miniature, in the colors of a theme.
fn theme_preview(p: Palette) -> Div {
    let bar = |width: f32, color: Rgba| div().h(px(3.)).w(px(width)).rounded(px(1.5)).bg(color);
    let row = |width: f32| div().px(px(3.)).child(bar(width, p.text_muted));

    let sidebar = div()
        .w(px(32.))
        .flex_none()
        .rounded(px(3.))
        .bg(p.sidebar)
        .px(px(3.))
        .py(px(5.))
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(div().px(px(3.)).child(bar(14., p.text_primary)))
        .child(
            div()
                .p(px(3.))
                .rounded(px(2.))
                .bg(p.pressed)
                .child(bar(12., p.text_primary)),
        )
        .child(row(15.))
        .child(row(10.))
        .child(row(13.));

    let toolbar = div()
        .h(px(12.))
        .flex_none()
        .px(px(4.))
        .flex()
        .items_center()
        .justify_between()
        .bg(p.pane_l0_bar_active)
        .border_b_1()
        .border_color(p.border_subtle)
        .child(bar(16., p.text_secondary))
        .child(
            div()
                .h(px(6.))
                .w(px(12.))
                .rounded(px(2.))
                .bg(p.accent_action),
        );

    div()
        .w_full()
        .h(px(104.))
        .rounded(radius::CONTROL)
        .overflow_hidden()
        .border_1()
        .border_color(p.border_default)
        .bg(p.app)
        .p(px(3.))
        .flex()
        .gap(px(3.))
        .child(sidebar)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .rounded(px(3.))
                .overflow_hidden()
                .bg(p.pane_l0_active)
                .flex()
                .flex_col()
                .child(toolbar)
                .child(preview_graph(p)),
        )
}

/// A workspace and two of its projects, on the dotted canvas.
fn preview_graph(p: Palette) -> Div {
    let line = || div().absolute().bg(p.border_connection);
    let node = || {
        div()
            .rounded(px(3.))
            .border_1()
            .border_color(p.border_default)
            .bg(p.node)
    };
    let bar = |color: Rgba| div().h(px(3.)).rounded(px(1.5)).bg(color);
    let project = |icon: Rgba, selected: bool| {
        // Half of the width, so that the branches at a quarter and three quarters meet it.
        div().flex_1().min_w_0().px(px(3.)).child(
            node()
                .when(selected, |d| d.border_color(p.border_selected))
                .h(px(28.))
                .p(px(4.))
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .child(div().size(px(7.)).flex_none().rounded(px(2.)).bg(icon))
                        .child(bar(p.text_primary).flex_1().max_w(px(18.))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .child(div().size(px(3.)).flex_none().rounded_full().bg(p.success))
                        .child(bar(p.text_muted).flex_1().max_w(px(12.))),
                ),
        )
    };
    let dots = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            const STEP: f32 = 8.;
            let columns = (f32::from(bounds.size.width) / STEP) as usize;
            let rows = (f32::from(bounds.size.height) / STEP) as usize;
            for (x, y) in (0..=columns).flat_map(|x| (0..=rows).map(move |y| (x, y))) {
                let at = bounds.origin + point(px(x as f32 * STEP), px(y as f32 * STEP));
                window.paint_quad(gpui::fill(
                    Bounds::new(at, size(px(1.), px(1.))),
                    p.border_grid,
                ));
            }
        },
    );

    div()
        .relative()
        .flex_1()
        .flex()
        .justify_center()
        .child(dots.absolute().size_full())
        .child(
            div()
                .relative()
                .w_full()
                .max_w(px(112.))
                .h_full()
                .child(
                    line()
                        .left(gpui::relative(0.5))
                        .top(px(20.))
                        .w(px(1.))
                        .h(px(9.)),
                )
                .child(
                    line()
                        .left(gpui::relative(0.25))
                        .right(gpui::relative(0.25))
                        .top(px(29.))
                        .h(px(1.)),
                )
                .child(
                    line()
                        .left(gpui::relative(0.25))
                        .top(px(29.))
                        .w(px(1.))
                        .h(px(9.)),
                )
                .child(
                    line()
                        .right(gpui::relative(0.25))
                        .top(px(29.))
                        .w(px(1.))
                        .h(px(9.)),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(7.))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            node()
                                .h(px(14.))
                                .px(px(5.))
                                .flex()
                                .items_center()
                                .child(bar(p.text_primary).w(px(22.))),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(38.))
                        .left_0()
                        .right_0()
                        .flex()
                        .child(project(p.info, true))
                        .child(project(p.warning, false)),
                ),
        )
}

fn font_setting(
    label: &'static str,
    select: &Entity<SelectState<SearchableVec<FontOption>>>,
    sample: Div,
) -> Div {
    let select = Select::new(select)
        .search_placeholder("Search fonts…")
        .menu_max_h(px(240.))
        .empty(|_, _| {
            div()
                .py_4()
                .flex()
                .justify_center()
                .type_style(Type::Meta)
                .text_color(text::muted())
                .child("No matching fonts")
        });
    setting(label, div().flex().flex_col().child(select).child(sample))
}

fn font_sample(sample: &'static str) -> Div {
    div()
        .mt_2()
        .flex_none()
        .truncate()
        .type_style(Type::Message)
        .text_color(text::secondary())
        .child(sample)
}

impl View {
    pub(super) fn appearance_settings_content(&self, ui: &SettingsUi, cx: &Context<Self>) -> Div {
        let active_theme_id = self
            .app_settings
            .theme
            .as_deref()
            .and_then(|id| {
                ui.themes
                    .iter()
                    .find(|t| t.id.eq_ignore_ascii_case(id))
                    .map(|t| t.id.as_str())
            })
            .unwrap_or(BuiltInTheme::Duplex.id());

        let theme_cards =
            div()
                .pt_3()
                .grid()
                .grid_cols(3)
                .gap_3()
                .children(ui.themes.iter().enumerate().map(|(ix, theme)| {
                    let selected = theme.id == active_theme_id;
                    let id = theme.id.clone();
                    let paint = if selected {
                        Paint::current_workspace()
                    } else {
                        Paint::workspace_card()
                    };
                    control(("theme-option", ix), paint)
                        .min_w_0()
                        .p_2()
                        .rounded(radius::POPOVER)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.set_theme(id.clone(), cx);
                        }))
                        .child(theme_preview(theme.palette))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_1()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .type_style(Type::Nav)
                                        .text_color(text::primary())
                                        .child(theme.name.clone()),
                                )
                                .when(selected, |d| {
                                    d.child(icon(ICON_CHECK).sized(13.).color(accent::base()))
                                })
                                .when(!selected && theme.is_custom, |d| {
                                    d.child(
                                        div()
                                            .type_style(Type::Status)
                                            .text_color(text::muted())
                                            .child("Custom"),
                                    )
                                }),
                        )
                }));

        let folder = icon_button_small(
            "open-themes-dir",
            ICON_FOLDER,
            "Open themes folder",
            Paint::quiet(),
        )
        .on_click(cx.listener(|v, _, _, cx| {
            v.open_themes_dir(cx);
        }));
        let reload = icon_button_small(
            "reload-themes",
            ICON_REFRESH,
            "Reload themes",
            Paint::quiet(),
        )
        .on_click(cx.listener(|v, _, _, cx| {
            v.reload_themes(cx);
        }));

        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(
                section(
                    "Theme",
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(folder)
                        .child(reload),
                )
                .child(theme_cards),
            )
            .child(section("Fonts", div()).children(rows([
                font_setting(
                    "UI font",
                    &ui.ui_font,
                    font_sample("The quick brown fox jumps over the lazy dog."),
                ),
                font_setting(
                    "Monospace font",
                    &ui.mono_font,
                    font_sample("let scale = 1.0 / 256.0;").mono(cx),
                ),
            ])))
    }

    fn set_theme(&mut self, theme_id: String, cx: &mut Context<Self>) {
        self.app_settings.theme = (theme_id != BuiltInTheme::Duplex.id()).then_some(theme_id);
        apply_theme(
            self.app_settings.theme.as_deref(),
            &self.data_dir,
            self.app_settings.ui_font.as_deref(),
            self.app_settings.mono_font.as_deref(),
            cx,
        );
        if let Err(e) = self.store_settings(cx) {
            if let Some(ui) = self.settings.as_mut() {
                ui.error = Some(format!("Failed to save settings: {e}"));
            }
        } else if let Some(ui) = self.settings.as_mut() {
            ui.error = None;
        }
        cx.refresh_windows();
        cx.notify();
    }

    fn reload_themes(&mut self, cx: &mut Context<Self>) {
        if let Some(ui) = self.settings.as_mut() {
            ui.themes = available_themes(&self.data_dir);
        }
        apply_theme(
            self.app_settings.theme.as_deref(),
            &self.data_dir,
            self.app_settings.ui_font.as_deref(),
            self.app_settings.mono_font.as_deref(),
            cx,
        );
        cx.refresh_windows();
        cx.notify();
    }

    fn open_themes_dir(&mut self, cx: &mut Context<Self>) {
        let dir = themes_dir(&self.data_dir);
        if let Err(e) = fs::create_dir_all(&dir) {
            if let Some(ui) = self.settings.as_mut() {
                ui.error = Some(format!("Failed to create themes folder: {e}"));
                cx.notify();
            }
            return;
        }
        let _ = paths::open_path(&dir);
    }

    pub(super) fn set_ui_font(&mut self, font: Option<String>, cx: &mut Context<Self>) {
        self.app_settings.ui_font = font;
        self.apply_and_save_fonts(cx);
    }

    pub(super) fn set_mono_font(&mut self, font: Option<String>, cx: &mut Context<Self>) {
        self.app_settings.mono_font = font;
        self.apply_and_save_fonts(cx);
    }

    fn apply_and_save_fonts(&mut self, cx: &mut Context<Self>) {
        apply_fonts(
            self.app_settings.ui_font.as_deref(),
            self.app_settings.mono_font.as_deref(),
            cx,
        );
        if let Err(e) = self.store_settings(cx) {
            if let Some(ui) = self.settings.as_mut() {
                ui.error = Some(format!("Failed to save settings: {e}"));
            }
        } else if let Some(ui) = self.settings.as_mut() {
            ui.error = None;
        }
        cx.refresh_windows();
        cx.notify();
    }
}
