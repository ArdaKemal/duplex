//! Background updater controller for Duplex, backed by `duplex-update` and
//! running all network/disk work on GPUI's background executor.

use crate::desktop;
use duplex_update::{CheckOutcome, Config, InstallCapability, Release};
use gpui::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

const INITIAL_CHECK_DELAY: Duration = Duration::from_secs(10);
const BACKGROUND_CHECK_INTERVAL_SECS: i64 = 12 * 60 * 60;
const LAST_CHECK_FILE: &str = "last-update-check";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Installing {
        release: Release,
        downloaded: u64,
        total: Option<u64>,
    },
    Error(String),
}

pub struct Updater {
    pub status: UpdateStatus,
    pub capability: InstallCapability,
    pub auto_check: bool,
    pub last_checked: Option<i64>,
    data_dir: PathBuf,
    task: Option<Task<()>>,
    _background_loop: Option<Task<()>>,
}

/// Global handle so every workspace view shares one background updater instance.
pub struct AppUpdater(pub Entity<Updater>);

impl Global for AppUpdater {}

pub fn init(data_dir: PathBuf, auto_check: bool, cx: &mut App) -> Entity<Updater> {
    let last_checked = std::fs::read_to_string(data_dir.join(LAST_CHECK_FILE))
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok());
    let entity = cx.new(|cx| {
        let capability = duplex_update::detect_capability();
        let mut updater = Updater {
            status: UpdateStatus::Idle,
            capability,
            auto_check,
            last_checked,
            data_dir,
            task: None,
            _background_loop: None,
        };
        updater.start_background_loop(cx);
        updater
    });
    cx.set_global(AppUpdater(entity.clone()));
    entity
}

impl Updater {
    fn start_background_loop(&mut self, cx: &mut Context<Self>) {
        if matches!(self.capability, InstallCapability::DevBuild) {
            return;
        }
        let executor = cx.background_executor().clone();
        self._background_loop = Some(cx.spawn(async move |weak, cx| {
            executor.timer(INITIAL_CHECK_DELAY).await;
            loop {
                let wait_secs = match weak.update(cx, |this, cx| {
                    let now = jiff::Timestamp::now().as_second();
                    let elapsed = this
                        .last_checked
                        .map(|ts| now.saturating_sub(ts))
                        .unwrap_or(BACKGROUND_CHECK_INTERVAL_SECS);
                    if elapsed >= BACKGROUND_CHECK_INTERVAL_SECS {
                        if this.auto_check
                            && !matches!(
                                this.status,
                                UpdateStatus::Checking | UpdateStatus::Installing { .. }
                            )
                        {
                            this.check_internal(false, cx);
                        }
                        BACKGROUND_CHECK_INTERVAL_SECS
                    } else {
                        (BACKGROUND_CHECK_INTERVAL_SECS - elapsed).max(60)
                    }
                }) {
                    Ok(secs) => secs as u64,
                    Err(_) => break,
                };
                executor.timer(Duration::from_secs(wait_secs)).await;
            }
        }));
    }

    pub fn set_auto_check(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.auto_check != enabled {
            self.auto_check = enabled;
            cx.notify();
        }
    }

    pub fn available_release(&self) -> Option<&Release> {
        match &self.status {
            UpdateStatus::Available(release) | UpdateStatus::Installing { release, .. } => {
                Some(release)
            }
            _ => None,
        }
    }

    /// Manually triggered from Settings. Always runs and surfaces errors.
    pub fn check_now(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.status,
            UpdateStatus::Checking | UpdateStatus::Installing { .. }
        ) {
            return;
        }
        self.check_internal(true, cx);
    }

    fn check_internal(&mut self, interactive: bool, cx: &mut Context<Self>) {
        let config = match Config::for_duplex(env!("CARGO_PKG_VERSION")) {
            Ok(cfg) => cfg,
            Err(err) => {
                duplex_core::log_warn!("update", "Invalid updater configuration: {err:#}");
                self.status = UpdateStatus::Error(format!("{err:#}"));
                cx.notify();
                return;
            }
        };

        self.status = UpdateStatus::Checking;
        cx.notify();

        let data_dir = self.data_dir.clone();
        let executor = cx.background_executor().clone();
        self.task = Some(cx.spawn(async move |weak, cx| {
            let result = executor
                .spawn(async move { duplex_update::check(&config) })
                .await;
            let now = jiff::Timestamp::now().as_second();
            if result.is_ok() {
                let _ = std::fs::create_dir_all(&data_dir);
                let _ = std::fs::write(data_dir.join(LAST_CHECK_FILE), now.to_string());
            }
            let _ = weak.update(cx, |this, cx| {
                match result {
                    Ok(CheckOutcome::UpToDate) => {
                        this.last_checked = Some(now);
                        duplex_core::log_info!("update", "Duplex is up to date");
                        this.status = UpdateStatus::UpToDate;
                    }
                    Ok(CheckOutcome::Available(release)) => {
                        this.last_checked = Some(now);
                        duplex_core::log_info!("update", "Update available: v{}", release.version);
                        this.status = UpdateStatus::Available(release);
                    }
                    Err(err) => {
                        duplex_core::log_warn!("update", "Update check failed: {err:#}");
                        if interactive {
                            this.status = UpdateStatus::Error(format!("{err:#}"));
                        } else {
                            this.status = UpdateStatus::Idle;
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Downloads, verifies, swaps the executable/bundle, and quits so the new
    /// process takes over.
    pub fn install_update(&mut self, cx: &mut Context<Self>) {
        let UpdateStatus::Available(release) = self.status.clone() else {
            return;
        };
        if !self.capability.can_self_update() {
            open_url(&release.release_url);
            return;
        }
        self.status = UpdateStatus::Installing {
            release: release.clone(),
            downloaded: 0,
            total: None,
        };
        cx.notify();

        // The new Duplex starts while this one still runs, and has to stay.
        desktop::answer_others(false, cx);
        let cache_dir = self.data_dir.join("updates");
        let executor = cx.background_executor().clone();
        let (prog_tx, prog_rx) = async_channel::bounded::<(u64, Option<u64>)>(4);
        let (done_tx, done_rx) = async_channel::bounded::<anyhow::Result<()>>(1);

        executor
            .spawn(async move {
                let mut last_step = None;
                let res = duplex_update::install_and_relaunch(
                    &release,
                    &cache_dir,
                    |downloaded, total| {
                        let step = match total {
                            Some(t) if t > 0 => downloaded.saturating_mul(100) / t,
                            _ => downloaded / (64 * 1024),
                        };
                        if last_step != Some(step) {
                            last_step = Some(step);
                            let _ = prog_tx.try_send((downloaded, total));
                        }
                    },
                );
                drop(prog_tx);
                let _ = done_tx.send(res).await;
            })
            .detach();

        self.task = Some(cx.spawn(async move |weak, cx| {
            while let Ok((downloaded, total)) = prog_rx.recv().await {
                if weak
                    .update(cx, |this, cx| {
                        if let UpdateStatus::Installing {
                            downloaded: d,
                            total: t,
                            ..
                        } = &mut this.status
                        {
                            *d = downloaded;
                            *t = total;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
            let Ok(result) = done_rx.recv().await else {
                return;
            };
            let _ = weak.update(cx, |this, cx| match result {
                Ok(()) => {
                    duplex_core::log_info!("update", "Update applied, quitting to relaunch");
                    desktop::quit(cx);
                }
                Err(err) => {
                    duplex_core::log_warn!("update", "Update install failed: {err:#}");
                    desktop::answer_others(true, cx);
                    this.status = UpdateStatus::Error(format!("{err:#}"));
                    cx.notify();
                }
            });
        }));
    }
}

/// Opens a validated HTTPS URL in the platform's default web browser.
pub fn open_url(url: &str) {
    if !url.starts_with("https://") || url.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return;
    }
    let _ = crate::settings::open_path(Path::new(url));
}
