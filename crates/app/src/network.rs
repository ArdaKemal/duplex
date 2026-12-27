use anyhow::{Context, Result, ensure};
use duplex_sync::{AsyncTimer, AsyncUdpSocket, Changes, Identity, Node, Runtime};
use gpui::BackgroundExecutor;
use std::{
    fs,
    future::Future,
    io,
    net::{SocketAddr, UdpSocket},
    path::Path,
    pin::Pin,
    sync::Arc,
    time::Instant,
};

struct GpuiRuntime(BackgroundExecutor, async_channel::Receiver<()>);
impl std::fmt::Debug for GpuiRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GpuiRuntime")
    }
}
impl Runtime for GpuiRuntime {
    fn spawn(&self, task: Pin<Box<dyn Future<Output = ()> + Send>>) {
        let stop = self.1.clone();
        self.0
            .spawn(async move {
                futures_lite::future::race(task, async move {
                    let _ = stop.recv().await;
                })
                .await;
            })
            .detach();
    }

    fn new_timer(&self, t: Instant) -> Pin<Box<dyn AsyncTimer>> {
        Box::pin(duplex_sync::Timer::at(t))
    }
    fn wrap_udp_socket(&self, socket: UdpSocket) -> io::Result<Arc<dyn AsyncUdpSocket>> {
        duplex_sync::wrap_udp_socket(socket)
    }
}

/// Dropping the last sender stops the listener, relay and dialers together.
pub struct Connection {
    pub changes: Changes,
    node: Arc<Node>,
    _lifetime: async_channel::Sender<()>,
}

impl Connection {
    /// Tells everyone that this device leaves, before the connection is dropped.
    pub async fn close(self) {
        self.node.clone().shutdown().await;
    }

    /// Stops everything that goes on in the background, but keeps what is known.
    #[cfg(test)]
    pub fn stop(&self) {
        self._lifetime.close();
    }
}

pub fn start(
    dir: &Path,
    primary: bool,
    executor: BackgroundExecutor,
    notify: async_channel::Sender<duplex_sync::Update>,
) -> Result<Connection> {
    let identity = Identity::load(&dir.join("identity.pk8"))?;
    fs::write(
        dir.join("fingerprint.txt"),
        identity.fingerprint().to_string(),
    )?;
    let config = match fs::read_to_string(dir.join("peers.txt")) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let mut bind = SocketAddr::from(([0, 0, 0, 0], if primary { 47838 } else { 0 }));
    let mut explicit_bind = false;
    let mut relay: Option<String> = None;
    for line in config.lines() {
        let mut fields = line
            .split('#')
            .next()
            .unwrap_or_default()
            .split_whitespace();
        let Some(first) = fields.next() else { continue };
        if first == "listen" {
            bind = fields.next().context("Missing listen address")?.parse()?;
            explicit_bind = true;
        } else if first == "relay" {
            relay = Some(fields.next().context("Missing relay address")?.to_owned());
        } else {
            ensure!(false, "Unknown directive in peers.txt: {first}");
        }
        ensure!(fields.next().is_none(), "Unexpected field in peers.txt");
    }
    let (lifetime, stop) = async_channel::bounded(1);
    let runtime = Arc::new(GpuiRuntime(executor.clone(), stop));
    let db_path = dir.join(super::DATABASE);
    let node = match Node::bind_with_options(
        bind,
        identity.clone(),
        relay.clone(),
        None,
        db_path.clone(),
        runtime.clone(),
        {
            let notify = notify.clone();
            move |update| {
                let _ = notify.try_send(update);
            }
        },
    ) {
        Ok(node) => node,
        Err(e) if !explicit_bind => {
            duplex_core::log_warn!(
                "network",
                "Default UDP port {bind} unavailable ({e:#}); falling back to ephemeral port"
            );
            Node::bind_with_options(
                "0.0.0.0:0".parse()?,
                identity,
                relay,
                None,
                db_path,
                runtime.clone(),
                move |update| {
                    let _ = notify.try_send(update);
                },
            )?
        }
        Err(e) => return Err(e),
    };
    runtime.spawn(Box::pin(node.clone().listen()));
    Ok(Connection {
        changes: node.changes(),
        node,
        _lifetime: lifetime,
    })
}

#[cfg(test)]
mod tests;
