pub mod protocol;
pub mod server;
pub mod stun;

pub use protocol::{Frame, MAX_FRAME, auth_message, read_frame, write_frame};
pub use server::RelayServer;

#[cfg(test)]
mod tests {
    use super::*;
    use async_net::TcpStream;
    use duplex_core::Uuid;
    use duplex_governance::Signer;

    async fn connect_and_register(
        addr: std::net::SocketAddr,
        signer: &Signer,
        ws: Option<Uuid>,
        can_accept: bool,
    ) -> anyhow::Result<TcpStream> {
        let mut stream = TcpStream::connect(addr).await?;
        let mut rbuf = Vec::new();
        let mut wbuf = Vec::new();
        let Frame::Challenge(challenge) = read_frame(&mut stream, &mut rbuf).await? else {
            anyhow::bail!("expected challenge");
        };
        let sig_vec = signer.sign(&auth_message(&challenge));
        let mut signature = [0u8; 64];
        signature.copy_from_slice(&sig_vec);
        write_frame(
            &mut stream,
            &Frame::Register {
                pubkey: signer.public_key(),
                signature,
                workspace: ws,
                can_accept,
            },
            &mut wbuf,
        )
        .await?;
        let resp = read_frame(&mut stream, &mut rbuf).await?;
        assert_eq!(resp, Frame::Registered);
        Ok(stream)
    }

    #[test]
    fn relay_forwards_datagrams_and_lists_approvers() -> anyhow::Result<()> {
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

            let (a, _) = Signer::generate()?;
            let (b, _) = Signer::generate()?;
            let ws = Uuid::new_v4();

            let mut sa = connect_and_register(addr, &a, Some(ws), true).await?;
            let mut sb = connect_and_register(addr, &b, None, false).await?;

            let mut wbuf = Vec::new();
            let mut rbuf = Vec::new();

            // B queries approvers for ws and discovers A.
            write_frame(&mut sb, &Frame::QueryApprovers { workspace: ws }, &mut wbuf).await?;
            let Frame::Approvers { pins } = read_frame(&mut sb, &mut rbuf).await? else {
                anyhow::bail!("expected approvers");
            };
            assert_eq!(pins, vec![a.pin()]);

            // B forwards an opaque datagram to A.
            write_frame(
                &mut sb,
                &Frame::SendDatagram {
                    dst: a.pin(),
                    payload: b"encrypted-quic-packet".to_vec(),
                },
                &mut wbuf,
            )
            .await?;
            let Frame::RecvDatagram { src, payload } = read_frame(&mut sa, &mut rbuf).await? else {
                anyhow::bail!("expected datagram");
            };
            assert_eq!(src, b.pin());
            assert_eq!(payload, b"encrypted-quic-packet");
            Ok(())
        })
    }
}
