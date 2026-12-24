//! Negotiate a direct path before starting workspace streams. Quinn always sees the original
//! virtual peer address, so a path change cannot interrupt an open QUIC stream.
mod agent;
mod discovery;
#[cfg(test)]
mod tests;

use crate::{Pin, relay_socket::is_virtual_addr};
use async_channel::Sender;
use async_io::Async;
use quinn::udp::{RecvMeta, Transmit};
use std::{
    collections::HashMap,
    io::{self, IoSliceMut},
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex, RwLock},
};

type Tag = [u8; 12];
type Check = (SocketAddr, Vec<u8>);

// Demultiplex a shared socket in constant time, including when a manual QUIC
// connection uses the same real address. The tag is public, never a credential.
const CHECK: &[u8; 4] = b"\x00DI1";
const DATA: &[u8; 4] = b"\x00DQ1";
const HEADER: usize = 16;
const MAX_PACKET: usize = 1472;
const MAX_CHECK: usize = 512;

#[derive(Clone, Copy)]
struct Route {
    tag: Tag,
    destination: SocketAddr,
}

struct Session {
    virtual_addr: SocketAddr,
    checks: Sender<Check>,
    remote: Option<SocketAddr>,
}

#[derive(Default)]
struct Table {
    sessions: HashMap<Tag, Session>,
    routes: HashMap<Pin, Route>,
}

pub(crate) struct Paths {
    pub socket: Arc<Async<UdpSocket>>,
    table: RwLock<Table>,
    local: RwLock<Option<discovery::Candidates>>,
    binding: Mutex<Option<discovery::Pending>>,
}

impl Paths {
    pub fn new(socket: Arc<Async<UdpSocket>>) -> Self {
        Self {
            socket,
            table: Default::default(),
            local: Default::default(),
            binding: Default::default(),
        }
    }

    fn register(
        &self,
        pin: Pin,
        virtual_addr: SocketAddr,
        tag: Tag,
    ) -> (Registration<'_>, async_channel::Receiver<Check>) {
        let (checks, incoming) = async_channel::bounded(32);
        self.table
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .insert(
                tag,
                Session {
                    virtual_addr,
                    checks,
                    remote: None,
                },
            );
        (
            Registration {
                paths: self,
                pin,
                tag,
            },
            incoming,
        )
    }

    pub fn direct(&self, pin: Pin) -> Option<SocketAddr> {
        self.table
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .routes
            .get(&pin)
            .map(|route| route.destination)
    }

    // While a path is selected, keep all packets on it. Quinn handles
    // transient drops and the ICE agent switches routes on loss of liveness.
    pub fn try_direct(&self, pin: Pin, packet: &Transmit) -> bool {
        let Some(route) = self
            .table
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .routes
            .get(&pin)
            .copied()
        else {
            return false;
        };
        let size = packet.segment_size.unwrap_or(packet.contents.len()).max(1);
        for part in packet.contents.chunks(size) {
            let _ = self.send(DATA, route.tag, route.destination, part);
        }
        true
    }

    fn send(&self, kind: &[u8; 4], tag: Tag, addr: SocketAddr, payload: &[u8]) -> io::Result<()> {
        let mut packet = [0u8; MAX_PACKET];
        let len = HEADER + payload.len();
        if len > packet.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        packet[..4].copy_from_slice(kind);
        packet[4..HEADER].copy_from_slice(&tag);
        packet[HEADER..len].copy_from_slice(payload);
        self.socket.get_ref().send_to(&packet[..len], addr)?;
        Ok(())
    }

    /// Remove discovery and check packets from a receive batch without dropping
    /// unrelated QUIC packets that arrived in the same system call.
    pub fn filter(&self, bufs: &mut [IoSliceMut<'_>], meta: &mut [RecvMeta], n: usize) -> usize {
        let n = n.min(bufs.len()).min(meta.len());
        let mut kept = 0;
        for i in 0..n {
            let source = meta[i];
            if source.stride == 0 {
                continue;
            }
            // UDP receive offload can combine multiple datagrams. Strip the
            // per-packet header and preserve the shorter final segment.
            let mut written = 0;
            for offset in (0..source.len).step_by(source.stride) {
                let end = offset.saturating_add(source.stride).min(source.len);
                let mut segment = RecvMeta {
                    len: end - offset,
                    stride: end - offset,
                    ..source
                };
                let Some(skip) = self.receive(&bufs[i][offset..end], &mut segment) else {
                    continue;
                };
                if written == 0 {
                    meta[i] = segment;
                } else if segment.addr != meta[i].addr || segment.stride > meta[i].stride {
                    // A single RecvMeta cannot represent two different peers.
                    continue;
                }
                if offset + skip != written {
                    bufs[i].copy_within(offset + skip..end, written);
                }
                written += segment.len;
            }
            if written == 0 {
                continue;
            }
            meta[i].len = written;
            if kept != i {
                let (left, right) = bufs.split_at_mut(i);
                if left[kept].len() < meta[i].len {
                    continue;
                }
                left[kept][..meta[i].len].copy_from_slice(&right[0][..meta[i].len]);
                meta[kept] = meta[i];
            }
            kept += 1;
        }
        kept
    }

    // Return the length of the envelope to remove, or consume control traffic.
    fn receive(&self, packet: &[u8], meta: &mut RecvMeta) -> Option<usize> {
        if packet.starts_with(b"\x01\x01") && packet.get(4..8) == Some(&[0x21, 0x12, 0xa4, 0x42]) {
            self.binding_response(meta.addr, packet);
            return None;
        }
        let check = packet.starts_with(CHECK);
        if !check && !packet.starts_with(DATA) {
            return Some(0);
        }
        if packet.len() <= HEADER {
            return None;
        }
        let tag: Tag = packet.get(4..HEADER)?.try_into().ok()?;
        let table = self.table.read().unwrap_or_else(|e| e.into_inner());
        let session = table.sessions.get(&tag)?;
        if check {
            if packet.len() <= HEADER + MAX_CHECK && !session.checks.is_full() {
                let _ = session
                    .checks
                    .try_send((meta.addr, packet[HEADER..].to_vec()));
            }
            return None;
        }
        if session.remote != Some(meta.addr) {
            return None;
        }
        meta.addr = session.virtual_addr;
        meta.len = meta.len.checked_sub(HEADER)?;
        meta.stride = meta.len;
        meta.dst_ip = None;
        meta.ecn = None;
        Some(HEADER)
    }
}

/// Scope both the check receiver and the selected path to the QUIC session.
/// A late close from an older connection must not remove a newer path.
struct Registration<'a> {
    paths: &'a Paths,
    pin: Pin,
    tag: Tag,
}

impl Registration<'_> {
    fn select(&self, remote: Option<SocketAddr>) {
        let mut table = self.paths.table.write().unwrap_or_else(|e| e.into_inner());
        if let Some(session) = table.sessions.get_mut(&self.tag) {
            session.remote = remote;
        }
        if let Some(destination) = remote {
            table.routes.insert(
                self.pin,
                Route {
                    tag: self.tag,
                    destination,
                },
            );
        } else if table
            .routes
            .get(&self.pin)
            .is_some_and(|r| r.tag == self.tag)
        {
            table.routes.remove(&self.pin);
        }
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.select(None);
        self.paths
            .table
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .remove(&self.tag);
    }
}

fn usable(local: SocketAddr, remote: SocketAddr) -> bool {
    if remote.port() < 1024
        || remote == local
        || local.is_ipv4() != remote.is_ipv4()
        || remote.ip().is_unspecified()
        || remote.ip().is_multicast()
        || remote.ip().is_loopback() != local.ip().is_loopback()
        || is_virtual_addr(remote)
    {
        return false;
    }
    match remote.ip() {
        IpAddr::V4(ip) => {
            !ip.is_link_local()
                && ip.octets()[0] != 0
                && ip.octets()[0] < 224
                && ip.octets()[3] != 255
        }
        IpAddr::V6(ip) => !ip.is_unicast_link_local() && ip.to_ipv4_mapped().is_none(),
    }
}
