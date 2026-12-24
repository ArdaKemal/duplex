use super::*;
use async_io::Timer;
use duplex_relay::stun::Binding;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Advertise only the interface used to reach the relay and its observed mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Candidates {
    pub host: SocketAddr,
    pub mapped: Option<SocketAddr>,
}

pub(super) struct Pending {
    server: SocketAddr,
    binding: Binding,
}

impl Paths {
    pub async fn discover(&self, interface: IpAddr, server: SocketAddr) {
        let Ok(mut host) = self.socket.get_ref().local_addr() else {
            return;
        };
        if host.is_ipv4() != server.is_ipv4() {
            return;
        }
        if host.ip().is_unspecified() {
            host.set_ip(interface);
        }
        *self.local.write().unwrap_or_else(|e| e.into_inner()) =
            Some(Candidates { host, mapped: None });
        loop {
            let query = Binding::request();
            *self.binding.lock().unwrap_or_else(|e| e.into_inner()) = Some(Pending {
                server,
                binding: query,
            });
            for delay in [150, 300, 500, 800, 1200] {
                {
                    let pending = self.binding.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(pending) = pending.as_ref() else {
                        break;
                    };
                    let _ = self
                        .socket
                        .get_ref()
                        .send_to(&pending.binding.bytes, server);
                }
                Timer::after(Duration::from_millis(delay)).await;
            }
            let failed = self
                .binding
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .is_some();
            if failed {
                duplex_core::log_warn!("stun", "STUN discovery failed via {server} (host={host})");
                *self.local.write().unwrap_or_else(|e| e.into_inner()) =
                    Some(Candidates { host, mapped: None });
            }
            let wait = if failed { 5 } else { 20 };
            Timer::after(Duration::from_secs(wait)).await;
        }
    }

    pub(super) fn binding_response(&self, source: SocketAddr, packet: &[u8]) {
        let mut slot = self.binding.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pending) = slot.as_ref() else { return };
        if pending.server != source {
            return;
        }
        if let Some(mapped) = pending.binding.mapped(packet)
            && let Some(local) = self
                .local
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
        {
            let next = usable(local.host, mapped).then_some(mapped);
            if local.mapped != next {
                duplex_core::log_info!(
                    "stun",
                    "Mapped address changed: host={} mapped={next:?}",
                    local.host
                );
                local.mapped = next;
            }
            *slot = None;
        }
    }
}
