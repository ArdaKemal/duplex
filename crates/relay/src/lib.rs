pub mod protocol;
pub mod server;
pub mod stun;

pub use protocol::{Frame, MAX_FRAME, Route, auth_message, read_frame, write_frame};
pub use server::RelayServer;

#[cfg(test)]
mod tests {
    use super::*;
    use async_net::TcpStream;
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};

    async fn connect_and_register(
        addr: std::net::SocketAddr,
        seed: u8,
    ) -> anyhow::Result<(TcpStream, Route)> {
        let mut stream = TcpStream::connect(addr).await?;
        let mut buf = Vec::new();
        let Frame::Challenge(challenge) = read_frame(&mut stream, &mut buf).await? else {
            anyhow::bail!("expected challenge");
        };
        let pair = Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
        let key = pair.public_key().as_ref().try_into()?;
        let sig = pair.sign(&auth_message(&challenge)).as_ref().try_into()?;
        write_frame(&mut stream, &Frame::Register(vec![(key, sig)]), &mut buf).await?;
        assert_eq!(read_frame(&mut stream, &mut buf).await?, Frame::Registered);
        Ok((stream, key))
    }

    #[test]
    fn rejects_legacy_directory_and_registration() {
        for kind in [0x03, 0x04, 0x05, 0x10, 0x11] {
            let mut body = [0; 17];
            body[0] = kind;
            assert!(protocol::decode_frame(&body).is_err());
        }
    }

    #[test]
    fn relay_forwards_datagrams_only_from_registered_routes() -> anyhow::Result<()> {
        futures_lite::future::block_on(async {
            let server = RelayServer::bind("127.0.0.1:0".parse()?).await?;
            let addr = server.local_addr();
            std::thread::spawn(move || {
                let _ = futures_lite::future::block_on(server.serve(|fut| {
                    std::thread::spawn(move || {
                        futures_lite::future::block_on(fut);
                    });
                }));
            });

            let key = Ed25519KeyPair::from_seed_unchecked(&[1; 32]).unwrap();
            let offline = key.public_key().as_ref().try_into()?;
            let (mut sb, b) = connect_and_register(addr, 2).await?;
            let mut wbuf = Vec::new();
            let mut rbuf = Vec::new();
            write_frame(
                &mut sb,
                &Frame::Datagram {
                    src: b,
                    dst: offline,
                    payload: vec![99],
                },
                &mut wbuf,
            )
            .await?;
            // The pong confirms that the server processed the offline packet.
            write_frame(&mut sb, &Frame::Ping, &mut wbuf).await?;
            assert_eq!(read_frame(&mut sb, &mut rbuf).await?, Frame::Pong);
            let (mut sa, a) = connect_and_register(addr, 1).await?;
            assert_eq!(offline, a);
            write_frame(
                &mut sb,
                &Frame::Datagram {
                    src: [8; 32],
                    dst: a,
                    payload: vec![0],
                },
                &mut wbuf,
            )
            .await?;
            // B forwards an opaque datagram to A.
            write_frame(
                &mut sb,
                &Frame::Datagram {
                    src: b,
                    dst: a,
                    payload: b"encrypted-quic-packet".to_vec(),
                },
                &mut wbuf,
            )
            .await?;
            let Frame::Datagram { src, payload, .. } = read_frame(&mut sa, &mut rbuf).await? else {
                anyhow::bail!("expected datagram");
            };
            assert_eq!(src, b);
            assert_eq!(payload, b"encrypted-quic-packet");
            Ok(())
        })
    }
}
