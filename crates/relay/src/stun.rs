//! Address discovery only. The relay never receives ICE credentials or candidate lists.
use async_net::UdpSocket;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

const HEADER_LEN: usize = 20;
const MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];
const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;
const ATTR_SOFTWARE: u16 = 0x8022;
const FAMILY_IPV4: u8 = 0x01;
const FAMILY_IPV6: u8 = 0x02;
const SOFTWARE: &[u8] = b"Duplex UDP discovery";

pub struct Binding {
    transaction: [u8; 12],
    pub bytes: Vec<u8>,
}

impl Binding {
    pub fn request() -> Self {
        let mut transaction = [0u8; 12];
        aws_lc_rs::rand::fill(&mut transaction).expect("CSPRNG failure");
        let pad = (4 - (SOFTWARE.len() % 4)) % 4;
        let attr_total = 4 + SOFTWARE.len() + pad;
        let mut bytes = Vec::with_capacity(HEADER_LEN + attr_total);
        bytes.extend_from_slice(&BINDING_REQUEST.to_be_bytes());
        bytes.extend_from_slice(&(attr_total as u16).to_be_bytes());
        bytes.extend_from_slice(&MAGIC_COOKIE);
        bytes.extend_from_slice(&transaction);
        // Pad the request with SOFTWARE to cover even an IPv6 XOR-MAPPED-ADDRESS reply.
        bytes.extend_from_slice(&ATTR_SOFTWARE.to_be_bytes());
        bytes.extend_from_slice(&(SOFTWARE.len() as u16).to_be_bytes());
        bytes.extend_from_slice(SOFTWARE);
        bytes.resize(bytes.len() + pad, 0);
        Self { transaction, bytes }
    }

    pub fn mapped(&self, packet: &[u8]) -> Option<SocketAddr> {
        let (msg_type, tx_id, attrs) = parse_header(packet)?;
        if msg_type != BINDING_SUCCESS || tx_id != self.transaction {
            return None;
        }
        let mut cursor = attrs;
        while cursor.len() >= 4 {
            let attr_type = u16::from_be_bytes([cursor[0], cursor[1]]);
            let attr_len = u16::from_be_bytes([cursor[2], cursor[3]]) as usize;
            let body = cursor.get(4..4 + attr_len)?;
            if attr_type == ATTR_XOR_MAPPED_ADDRESS {
                return decode_xor_mapped(body, &self.transaction);
            }
            let padded = (attr_len + 3) & !3;
            cursor = cursor.get(4 + padded..)?;
        }
        None
    }
}

fn parse_header(packet: &[u8]) -> Option<(u16, [u8; 12], &[u8])> {
    if packet.len() < HEADER_LEN || packet[4..8] != MAGIC_COOKIE {
        return None;
    }
    let msg_type = u16::from_be_bytes([packet[0], packet[1]]);
    // RFC 5389: top two bits of STUN message type must be zero.
    if msg_type & 0xC000 != 0 {
        return None;
    }
    let msg_len = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    if msg_len % 4 != 0 || HEADER_LEN + msg_len != packet.len() {
        return None;
    }
    let tx_id: [u8; 12] = packet[8..20].try_into().ok()?;
    Some((msg_type, tx_id, &packet[HEADER_LEN..]))
}

fn decode_xor_mapped(body: &[u8], tx_id: &[u8; 12]) -> Option<SocketAddr> {
    if body.len() < 4 {
        return None;
    }
    let port = u16::from_be_bytes([body[2], body[3]]) ^ u16::from_be_bytes([MAGIC_COOKIE[0], MAGIC_COOKIE[1]]);
    match body[1] {
        FAMILY_IPV4 if body.len() == 8 => {
            let mut ip = [0u8; 4];
            for i in 0..4 {
                ip[i] = body[4 + i] ^ MAGIC_COOKIE[i];
            }
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), port))
        }
        FAMILY_IPV6 if body.len() == 20 => {
            let mut mask = [0u8; 16];
            mask[..4].copy_from_slice(&MAGIC_COOKIE);
            mask[4..16].copy_from_slice(tx_id);
            let mut ip = [0u8; 16];
            for i in 0..16 {
                ip[i] = body[4 + i] ^ mask[i];
            }
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip)), port))
        }
        _ => None,
    }
}

fn encode_xor_mapped(source: SocketAddr, tx_id: &[u8; 12], out: &mut Vec<u8>) {
    let xport = source.port() ^ u16::from_be_bytes([MAGIC_COOKIE[0], MAGIC_COOKIE[1]]);
    match source.ip() {
        IpAddr::V4(v4) => {
            out.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
            out.extend_from_slice(&8u16.to_be_bytes());
            out.push(0);
            out.push(FAMILY_IPV4);
            out.extend_from_slice(&xport.to_be_bytes());
            let octets = v4.octets();
            for i in 0..4 {
                out.push(octets[i] ^ MAGIC_COOKIE[i]);
            }
        }
        IpAddr::V6(v6) => {
            out.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
            out.extend_from_slice(&20u16.to_be_bytes());
            out.push(0);
            out.push(FAMILY_IPV6);
            out.extend_from_slice(&xport.to_be_bytes());
            let mut mask = [0u8; 16];
            mask[..4].copy_from_slice(&MAGIC_COOKIE);
            mask[4..16].copy_from_slice(tx_id);
            let octets = v6.octets();
            for i in 0..16 {
                out.push(octets[i] ^ mask[i]);
            }
        }
    }
}

fn reply(packet: &[u8], source: SocketAddr) -> Option<Vec<u8>> {
    if !(32..=128).contains(&packet.len()) || source.port() == 0 {
        return None;
    }
    let (msg_type, tx_id, _) = parse_header(packet)?;
    if msg_type != BINDING_REQUEST {
        return None;
    }
    let attr_len: u16 = match source {
        SocketAddr::V4(_) => 4 + 8,
        SocketAddr::V6(_) => 4 + 20,
    };
    let mut bytes = Vec::with_capacity(HEADER_LEN + attr_len as usize);
    bytes.extend_from_slice(&BINDING_SUCCESS.to_be_bytes());
    bytes.extend_from_slice(&attr_len.to_be_bytes());
    bytes.extend_from_slice(&MAGIC_COOKIE);
    bytes.extend_from_slice(&tx_id);
    encode_xor_mapped(source, &tx_id, &mut bytes);
    (bytes.len() <= packet.len()).then_some(bytes)
}

pub(super) async fn serve(socket: UdpSocket) {
    let mut buf = [0; 129];
    loop {
        match socket.recv_from(&mut buf).await {
            Ok((n, source)) => {
                if let Some(bytes) = reply(&buf[..n], source) {
                    let _ = socket.send_to(&bytes, source).await;
                }
            }
            Err(_) => {
                async_io::Timer::after(std::time::Duration::from_millis(50)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_checks_transaction_and_never_amplifies() {
        for address in ["192.0.2.1:60000", "[2001:db8::1]:4444"] {
            let source = address.parse().unwrap();
            let query = Binding::request();
            let bytes = reply(&query.bytes, source).unwrap();
            assert!(bytes.len() <= query.bytes.len());
            assert_eq!(query.mapped(&bytes), Some(source));
            assert_eq!(Binding::request().mapped(&bytes), None);
            assert!(reply(&bytes, source).is_none());
            assert!(reply(&query.bytes[..20], source).is_none());
            assert!(reply(&[0; 256], source).is_none());
        }
    }
}
