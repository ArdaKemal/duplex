//! The version that runs and the ones to come.

use super::*;
use crate::update::{AppUpdater, UpdateStatus};
use gpui_component::progress::Progress;

impl View {
    pub(super) fn updates_section(&self, cx: &Context<Self>) -> Div {
        let (status, capability, last_checked) = if cx.has_global::<AppUpdater>() {
            let u = cx.global::<AppUpdater>().0.read(cx);
            (u.status.clone(), u.capability.clone(), u.last_checked)
        } else {
            (UpdateStatus::Idle, duplex_update::detect_capability(), None)
        };

        let (dot_color, status_text, status_color) = match &status {
            UpdateStatus::Idle => (text::disabled(), "Ready".to_owned(), text::muted()),
            UpdateStatus::Checking => (semantic::info(), "Checking…".to_owned(), text::secondary()),
            UpdateStatus::UpToDate => (semantic::success(), "Up to date".to_owned(), text::muted()),
            UpdateStatus::Available(r) => (
                semantic::info(),
                format!("v{} available", r.version),
                semantic::info(),
            ),
            UpdateStatus::Installing {
                release,
                downloaded,
                total,
            } => {
                let label = match total {
                    Some(t) if *t > 0 => {
                        let pct = ((*downloaded as f64 / *t as f64) * 100.0).min(100.0) as u8;
                        format!("Downloading v{} ({pct}%)…", release.version)
                    }
                    _ if *downloaded > 0 => format!(
                        "Downloading v{} ({:.1} MB)…",
                        release.version,
                        *downloaded as f64 / (1024.0 * 1024.0)
                    ),
                    _ => format!("Installing v{}…", release.version),
                };
                (semantic::info(), label, semantic::info())
            }
            UpdateStatus::Error(_) => (
                semantic::error(),
                "Check failed".to_owned(),
                semantic::error(),
            ),
        };

        let busy = matches!(
            status,
            UpdateStatus::Checking | UpdateStatus::Installing { .. }
        );

        let last_checked_text = last_checked
            .and_then(|ts| jiff::Timestamp::from_second(ts).ok())
            .map(|dt| {
                let local = dt.to_zoned_datetime(jiff::tz::TimeZone::system());
                format!(
                    "{} · Last checked {}",
                    duplex_update::current_target(),
                    local.strftime("%b %d, %H:%M")
                )
            })
            .unwrap_or_else(|| duplex_update::current_target().to_owned());

        let mut actions = div().flex().items_center().gap_2();
        match &status {
            UpdateStatus::Available(release) => {
                let can_self = capability.can_self_update();
                let primary_label = if can_self {
                    format!("Install v{} & restart", release.version)
                } else {
                    format!("Download v{}", release.version)
                };
                let release_url = release.release_url.clone();
                actions = actions
                    .child(
                        button("install-update", Paint::primary())
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.install_available_update(cx);
                            }))
                            .child(icon(ICON_DOWNLOAD).small())
                            .child(primary_label),
                    )
                    .child(
                        button("open-release-notes", Paint::secondary())
                            .on_click(move |_, _, _| {
                                crate::update::open_url(&release_url);
                            })
                            .child("Release notes"),
                    );
            }
            _ => {
                let mut check_btn = button("check-updates", Paint::secondary())
                    .child(icon(ICON_REFRESH).small())
                    .child(if matches!(status, UpdateStatus::Checking) {
                        "Checking…"
                    } else {
                        "Check for updates"
                    });
                if !busy {
                    check_btn = check_btn.on_click(cx.listener(|v, _, _, cx| {
                        v.check_for_updates(cx);
                    }));
                }
                actions = actions.child(check_btn);
            }
        }

        let auto_row = switch_row(
            "Check for updates automatically",
            false,
            switch("toggle-auto-update", self.app_settings.auto_update).on_click(cx.listener(
                |v, _: &bool, _, cx| {
                    v.toggle_auto_update(cx);
                },
            )),
        );

        let install_progress = match &status {
            UpdateStatus::Installing {
                downloaded, total, ..
            } => {
                let bar = Progress::new("update-download-progress")
                    .xsmall()
                    .color(semantic::info());
                Some(match total {
                    Some(t) if *t > 0 => {
                        bar.value(((*downloaded as f64 / *t as f64) * 100.0) as f32)
                    }
                    _ => bar.loading(true),
                })
            }
            _ => None,
        };

        let version = div()
            .flex()
            .flex_col()
            .gap_4()
            .py_4()
            .child(
                div()
                    .type_style(Type::Meta)
                    .text_color(text::muted())
                    .child(last_checked_text),
            )
            .when_some(install_progress, |d, bar| d.child(bar))
            .child(actions)
            .when_some(capability.reason(), |d, reason| {
                d.child(
                    div()
                        .type_style(Type::Meta)
                        .text_color(text::muted())
                        .child(reason),
                )
            })
            .when_some(
                match &status {
                    UpdateStatus::Error(e) => Some(e.clone()),
                    _ => None,
                },
                |d, err| {
                    d.child(
                        div()
                            .type_style(Type::Meta)
                            .text_color(semantic::error())
                            .child(err),
                    )
                },
            );

        section(
            format!("Duplex v{}", env!("CARGO_PKG_VERSION")),
            state(dot_color, status_text, status_color),
        )
        .children(rows([version, auto_row]))
    }

    fn toggle_auto_update(&mut self, cx: &mut Context<Self>) {
        self.app_settings.auto_update = !self.app_settings.auto_update;
        let enabled = self.app_settings.auto_update;
        if cx.has_global::<AppUpdater>() {
            let updater = cx.global::<AppUpdater>().0.clone();
            updater.update(cx, |u, cx| u.set_auto_check(enabled, cx));
        }
        if let Err(e) = self.store_settings(cx) {
            if let Some(ui) = self.settings.as_mut() {
                ui.error = Some(format!("Failed to save settings: {e}"));
            }
        } else if let Some(ui) = self.settings.as_mut() {
            ui.error = None;
        }
        cx.notify();
    }

    fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if cx.has_global::<AppUpdater>() {
            let updater = cx.global::<AppUpdater>().0.clone();
            updater.update(cx, |u, cx| u.check_now(cx));
        }
    }

    fn install_available_update(&mut self, cx: &mut Context<Self>) {
        if cx.has_global::<AppUpdater>() {
            let updater = cx.global::<AppUpdater>().0.clone();
            updater.update(cx, |u, cx| u.install_update(cx));
        }
    }
}
