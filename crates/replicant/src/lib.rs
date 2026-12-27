pub mod config;
pub mod mirror;

pub use config::{CliAction, MirrorPolicy, ReplicantConfig, parse_byte_size};
pub use mirror::{MirrorStats, mirror_once};

use anyhow::{Context, Result, bail};
use async_channel::Receiver;
use duplex_governance::UserId;
use duplex_sync::{
    AsyncTimer, AsyncUdpSocket, Changes, Identity, InviteCode, JoinStatus, Node, Runtime, Timer,
    Update,
};
use futures_lite::future;
use std::{
    fs,
    future::Future,
    io,
    net::UdpSocket,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Lightweight multi-threaded executor for the headless replicant binary (no GPUI).
#[derive(Debug)]
pub struct ReplicantRuntime(Arc<async_executor::Executor<'static>>);

impl ReplicantRuntime {
    pub fn global() -> Arc<Self> {
        static EXEC: OnceLock<Arc<ReplicantRuntime>> = OnceLock::new();
        EXEC.get_or_init(|| {
            let ex = Arc::new(async_executor::Executor::new());
            let threads = std::thread::available_parallelism()
                .map_or(2, |n| n.get().clamp(2, 4));
            for i in 0..threads {
                let ex = ex.clone();
                let _ = std::thread::Builder::new()
                    .name(format!("replicant-{i}"))
                    .spawn(move || {
                        futures_lite::future::block_on(ex.run(std::future::pending::<()>()));
                    });
            }
            Arc::new(Self(ex))
        })
        .clone()
    }
}

impl Runtime for ReplicantRuntime {
    fn spawn(&self, task: Pin<Box<dyn Future<Output = ()> + Send>>) {
        self.0.spawn(task).detach();
    }

    fn new_timer(&self, t: Instant) -> Pin<Box<dyn AsyncTimer>> {
        Box::pin(Timer::at(t))
    }

    fn wrap_udp_socket(&self, socket: UdpSocket) -> io::Result<Arc<dyn AsyncUdpSocket>> {
        duplex_sync::wrap_udp_socket(socket)
    }
}

/// A running headless sync replicant node for a single Duplex workspace.
pub struct Replicant {
    node: Arc<Node>,
    config: ReplicantConfig,
    db_path: PathBuf,
    updates: Receiver<Update>,
    stopping: Arc<AtomicBool>,
    joining: bool,
}

impl Replicant {
    /// Initializes storage and identity under `config.data_dir`, binds the QUIC
    /// sync node, and begins joining if this replicant is not yet admitted to a workspace.
    pub fn start(config: ReplicantConfig) -> Result<Self> {
        fs::create_dir_all(&config.data_dir).with_context(|| {
            format!(
                "Failed to create data directory {}",
                config.data_dir.display()
            )
        })?;
        let key_path = config.data_dir.join("identity.key");
        let db_path = config.data_dir.join("workspace.db");
        let identity = Identity::load(&key_path)?;
        let my_uid = UserId(identity.public_key());
        let my_pin = identity.fingerprint();

        let (tx, rx) = async_channel::bounded(128);
        let runtime: Arc<dyn Runtime> = ReplicantRuntime::global();
        let node = Node::bind_with_options(
            config.bind,
            identity,
            config.relay.clone(),
            Some(config.name.clone()),
            db_path.clone(),
            runtime.clone(),
            move |update| {
                let _ = tx.try_send(update);
            },
        )?;
        runtime.spawn(Box::pin(node.clone().listen()));

        let changes = node.changes();
        let state = changes
            .workspace_state()
            .context("Workspace governance state unavailable")?;
        let already_joined = state.owner != my_uid;

        let mut joining = false;
        if already_joined {
            if !state.is_active_pin(&my_pin) {
                node.close();
                bail!(
                    "This replicant ({}) was removed from workspace '{}'",
                    my_uid.short_id(),
                    state.workspace_name
                );
            }
        } else {
            let invite_str = config.invite.as_deref().context(
                "No workspace joined yet. Provide --invite <code-or-link> (or DUPLEX_INVITE) on first run.",
            )?;
            let invite = InviteCode::parse(invite_str).context("Invalid invite code or link")?;
            changes.request_join_replicant(invite, config.name.clone())?;
            joining = true;
        }

        Ok(Self {
            node,
            config,
            db_path,
            updates: rx,
            stopping: Arc::new(AtomicBool::new(false)),
            joining,
        })
    }

    pub fn node(&self) -> &Arc<Node> {
        &self.node
    }

    pub fn changes(&self) -> Changes {
        self.node.changes()
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn is_joined(&self) -> bool {
        let changes = self.changes();
        let Some(pk) = changes.local_public_key() else {
            return false;
        };
        changes
            .workspace_state()
            .is_some_and(|s| s.owner != UserId(pk) && s.is_active_pin(&pk.pin()))
    }

    /// Runs one proactive blob mirroring + cache pruning pass immediately.
    pub async fn mirror_now(&self) -> Result<MirrorStats> {
        mirror_once(&self.db_path, &self.changes(), &self.config.policy).await
    }

    /// Signals `run()` to exit cleanly and closes the underlying QUIC endpoint.
    pub fn close(&self) {
        self.stopping.store(true, Ordering::Release);
        self.node.close();
    }

    /// Runs the replicant lifecycle: waits for approval if joining, then continuously
    /// replicates metadata and mirrors referenced blobs until stopped or removed.
    pub async fn run(mut self) -> Result<()> {
        let changes = self.changes();
        let local_pk = changes
            .local_public_key()
            .context("Local public key unavailable")?;

        if self.joining {
            eprintln!(
                "Duplex replicant '{}' ({}) requesting to join workspace...",
                self.config.name,
                local_pk.short_id()
            );
            self.wait_for_admission().await?;
            self.joining = false;
        }

        if let Some(ws) = changes.workspace_state() {
            eprintln!(
                "Duplex replicant '{}' ({}) active in workspace '{}' via relay {}",
                self.config.name,
                local_pk.short_id(),
                ws.workspace_name,
                changes.relay_url()
            );
        }

        let mut last_online = usize::MAX;
        loop {
            if self.stopping.load(Ordering::Acquire) {
                break;
            }
            if let Some(ws) = changes.workspace_state()
                && !ws.is_active_pin(&local_pk.pin())
            {
                eprintln!("Replicant was removed from workspace; shutting down.");
                self.close();
                break;
            }

            let online = changes.online_peers().len();
            if online != last_online {
                last_online = online;
                eprintln!("Connected peers: {online}");
            }

            match self.mirror_now().await {
                Ok(stats) if stats.fetched > 0 || stats.pruned_files > 0 => {
                    eprintln!(
                        "Mirror pass: fetched={}, cached={}, failed={}, pruned={} ({} bytes)",
                        stats.fetched,
                        stats.already_cached + stats.fetched,
                        stats.failed,
                        stats.pruned_files,
                        stats.pruned_bytes
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    eprintln!("Mirror pass warning: {e:#}");
                }
            }

            // Wait for either an update from the sync engine or the next periodic sweep.
            let got_update = future::race(
                async { self.updates.recv().await.is_ok() },
                async {
                    Timer::after(self.config.sweep_interval).await;
                    false
                },
            )
            .await;

            // Drain any burst of queued updates so we run one mirror pass per batch.
            if got_update {
                while self.updates.try_recv().is_ok() {}
            }
        }

        Ok(())
    }

    async fn wait_for_admission(&self) -> Result<()> {
        let changes = self.changes();
        let mut last_status = JoinStatus::Idle;
        loop {
            if self.stopping.load(Ordering::Acquire) {
                bail!("Shutdown requested while waiting for approval");
            }
            let status = changes.join_status();
            if status != last_status {
                match &status {
                    JoinStatus::Requesting { relay, .. } => {
                        eprintln!("Connecting to approver via {relay}...");
                    }
                    JoinStatus::PendingApproval { .. } => {
                        eprintln!("Join request sent — waiting for workspace owner/approver to accept...");
                    }
                    JoinStatus::Accepted { workspace_name } => {
                        eprintln!("Admitted to workspace '{workspace_name}' as replicant.");
                        return Ok(());
                    }
                    JoinStatus::Declined => {
                        self.close();
                        bail!("Join request was declined by the workspace approver");
                    }
                    JoinStatus::Failed(reason) => {
                        self.close();
                        bail!("Join failed: {reason}");
                    }
                    JoinStatus::Idle => {}
                }
                last_status = status;
            }
            let _ = future::race(
                async {
                    let _ = self.updates.recv().await;
                },
                async {
                    Timer::after(Duration::from_millis(250)).await;
                },
            )
            .await;
        }
    }
}
