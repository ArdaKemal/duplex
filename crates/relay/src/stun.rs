//! Address discovery only. The relay never receives ICE credentials or candidate lists.
use async_net::UdpSocket;
use std::net::SocketAddr;
use stun_types::{
    attribute::{Software, XorMappedAddress},
    message::{BINDING, Message, MessageClass, MessageWriteVec, TransactionId},
    prelude::*,
};

pub struct Binding {
    transaction: TransactionId,
    pub bytes: Vec<u8>,
}

impl Binding {
    pub fn request() -> Self {
        let mut msg = Message::builder_request(BINDING, MessageWriteVec::new());
        // Pad the request to cover even an IPv6 XOR-MAPPED-ADDRESS reply.
        msg.add_attribute(&Software::new("Duplex UDP discovery").unwrap())
            .unwrap();
        Self {
            transaction: msg.transaction_id(),
            bytes: msg.finish(),
        }
    }

    pub fn mapped(&self, packet: &[u8]) -> Option<SocketAddr> {
        let msg = Message::from_bytes(packet).ok()?;
        if msg.class() != MessageClass::Success
            || msg.method() != BINDING
            || msg.transaction_id() != self.transaction
        {
            return None;
        }
        Some(
            msg.attribute::<XorMappedAddress>()
                .ok()?
                .addr(self.transaction),
        )
    }
}

fn reply(packet: &[u8], source: SocketAddr) -> Option<Vec<u8>> {
    if !(32..=128).contains(&packet.len()) || source.port() == 0 {
        return None;
    }
    let msg = Message::from_bytes(packet).ok()?;
    if msg.class() != MessageClass::Request || msg.method() != BINDING {
        return None;
    }
    let mut response = Message::builder_success(&msg, MessageWriteVec::new());
    response
        .add_attribute(&XorMappedAddress::new(source, msg.transaction_id()))
        .ok()?;
    let bytes = response.finish();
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
