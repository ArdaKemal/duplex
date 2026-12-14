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
    time::{Duration, Instant},
};

struct GpuiRuntime(BackgroundExecutor);
impl std::fmt::Debug for GpuiRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GpuiRuntime")
    }
}
impl Runtime for GpuiRuntime {
    fn spawn(&self, task: Pin<Box<dyn Future<Output = ()> + Send>>) {
        self.0.spawn(task).detach();
    }

    fn new_timer(&self, t: Instant) -> Pin<Box<dyn AsyncTimer>> {
        Box::pin(duplex_sync::Timer::at(t))
    }
    fn wrap_udp_socket(&self, socket: UdpSocket) -> io::Result<Arc<dyn AsyncUdpSocket>> {
        duplex_sync::wrap_socket(socket)
    }
}

pub fn start(
    dir: &Path,
    executor: BackgroundExecutor,
    notify: async_channel::Sender<duplex_sync::Update>,
) -> Result<Changes> {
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
    let mut trusted = std::collections::HashSet::new();
    let mut targets = Vec::new();
    let mut bind: SocketAddr = "0.0.0.0:47838".parse()?;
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
            let pin = duplex_sync::Pin::from_hex(first)?;
            ensure!(trusted.insert(pin), "Duplicate peer");

            if let Some(addr) = fields.next() {
                targets.push((addr.parse()?, pin));
            }
        }
        ensure!(fields.next().is_none(), "Unexpected field in peers.txt");
    }
    let trusted_vec: Vec<_> = trusted.into_iter().collect();
    let runtime = Arc::new(GpuiRuntime(executor.clone()));
    let db_path = dir.join(super::DATABASE);
    let node = match Node::bind_with_options(
        bind,
        identity.clone(),
        trusted_vec.clone(),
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
            eprintln!("Default UDP port {bind} unavailable ({e:#}); falling back to ephemeral port");
            Node::bind_with_options(
                "0.0.0.0:0".parse()?,
                identity,
                trusted_vec,
                relay,
                None,
                db_path,
                runtime,
                move |update| {
                    let _ = notify.try_send(update);
                },
            )?
        }
        Err(e) => return Err(e),
    };
    executor.spawn(node.clone().listen()).detach();
    for (addr, pin) in targets {
        let node = node.clone();
        let clock = executor.clone();
        executor
            .spawn(async move {
                loop {
                    if let Err(e) = node.connect(addr, pin).await {
                        eprintln!("Peer {addr}: {e:#}");
                    }
                    clock.timer(Duration::from_secs(3)).await;
                }
            })
            .detach();
    }
    Ok(node.changes())
}

#[cfg(test)]
mod tests;
