use anyhow::{Result, bail, ensure};
use duplex_core::Uuid;
use duplex_governance::PublicKey;
use futures_lite::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_FRAME: usize = 65_536;
pub const AUTH_DOMAIN: &[u8] = b"duplex-relay-auth-v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    Challenge([u8; 32]),
    Register {
        pubkey: PublicKey,
        signature: [u8; 64],
        workspace: Option<Uuid>,
        can_accept: bool,
    },
    Registered,
    SendDatagram {
        dst: blake3::Hash,
        payload: Vec<u8>,
    },
    RecvDatagram {
        src: blake3::Hash,
        payload: Vec<u8>,
    },
    UpdateWorkspace {
        workspace: Option<Uuid>,
        can_accept: bool,
    },
    QueryApprovers {
        workspace: Uuid,
    },
    Approvers {
        pins: Vec<blake3::Hash>,
    },
    Ping,
    Pong,
}

const KIND_SEND_DATAGRAM: u8 = 0x01;
const KIND_RECV_DATAGRAM: u8 = 0x02;
const KIND_UPDATE_WORKSPACE: u8 = 0x03;
const KIND_QUERY_APPROVERS: u8 = 0x04;
const KIND_APPROVERS: u8 = 0x05;
const KIND_PING: u8 = 0x06;
const KIND_PONG: u8 = 0x07;
const KIND_CHALLENGE: u8 = 0x10;
const KIND_REGISTER: u8 = 0x11;
const KIND_REGISTERED: u8 = 0x12;

pub fn auth_message(challenge: &[u8; 32]) -> [u8; AUTH_DOMAIN.len() + 32] {
    let mut msg = [0u8; AUTH_DOMAIN.len() + 32];
    msg[..AUTH_DOMAIN.len()].copy_from_slice(AUTH_DOMAIN);
    msg[AUTH_DOMAIN.len()..].copy_from_slice(challenge);
    msg
}

pub fn encode_frame(frame: &Frame, out: &mut Vec<u8>) -> Result<()> {
    out.clear();
    out.extend_from_slice(&[0u8; 4]); // placeholder for length
    match frame {
        Frame::Challenge(nonce) => {
            out.push(KIND_CHALLENGE);
            out.extend_from_slice(nonce);
        }
        Frame::Register {
            pubkey,
            signature,
            workspace,
            can_accept,
        } => {
            out.push(KIND_REGISTER);
            out.extend_from_slice(&pubkey.0);
            out.extend_from_slice(signature);
            encode_ws(out, *workspace, *can_accept);
        }
        Frame::Registered => {
            out.push(KIND_REGISTERED);
        }
        Frame::SendDatagram { dst, payload } => {
            out.push(KIND_SEND_DATAGRAM);
            out.extend_from_slice(dst.as_bytes());
            out.extend_from_slice(payload);
        }
        Frame::RecvDatagram { src, payload } => {
            out.push(KIND_RECV_DATAGRAM);
            out.extend_from_slice(src.as_bytes());
            out.extend_from_slice(payload);
        }
        Frame::UpdateWorkspace {
            workspace,
            can_accept,
        } => {
            out.push(KIND_UPDATE_WORKSPACE);
            encode_ws(out, *workspace, *can_accept);
        }
        Frame::QueryApprovers { workspace } => {
            out.push(KIND_QUERY_APPROVERS);
            out.extend_from_slice(workspace.as_bytes());
        }
        Frame::Approvers { pins } => {
            ensure!(pins.len() <= 256, "Too many approvers");
            out.push(KIND_APPROVERS);
            out.extend_from_slice(&(pins.len() as u16).to_be_bytes());
            for pin in pins {
                out.extend_from_slice(pin.as_bytes());
            }
        }
        Frame::Ping => out.push(KIND_PING),
        Frame::Pong => out.push(KIND_PONG),
    }
    let body_len = out.len() - 4;
    ensure!(body_len <= MAX_FRAME, "Relay frame exceeds maximum size");
    out[..4].copy_from_slice(&(body_len as u32).to_be_bytes());
    Ok(())
}

pub fn decode_frame(body: &[u8]) -> Result<Frame> {
    ensure!(!body.is_empty() && body.len() <= MAX_FRAME, "Invalid frame");
    let kind = body[0];
    let rest = &body[1..];
    match kind {
        KIND_CHALLENGE => {
            ensure!(rest.len() == 32, "Invalid challenge");
            let mut nonce = [0u8; 32];
            nonce.copy_from_slice(rest);
            Ok(Frame::Challenge(nonce))
        }
        KIND_REGISTER => {
            ensure!(rest.len() >= 32 + 64 + 2, "Invalid register frame");
            let mut pk = [0u8; 32];
            pk.copy_from_slice(&rest[..32]);
            let mut sig = [0u8; 64];
            sig.copy_from_slice(&rest[32..96]);
            let (workspace, can_accept) = decode_ws(&rest[96..])?;
            Ok(Frame::Register {
                pubkey: PublicKey(pk),
                signature: sig,
                workspace,
                can_accept,
            })
        }
        KIND_REGISTERED => {
            ensure!(rest.is_empty(), "Invalid registered frame");
            Ok(Frame::Registered)
        }
        KIND_SEND_DATAGRAM => {
            ensure!(rest.len() >= 32, "Invalid send datagram");
            let mut dst = [0u8; 32];
            dst.copy_from_slice(&rest[..32]);
            Ok(Frame::SendDatagram {
                dst: blake3::Hash::from_bytes(dst),
                payload: rest[32..].to_vec(),
            })
        }
        KIND_RECV_DATAGRAM => {
            ensure!(rest.len() >= 32, "Invalid recv datagram");
            let mut src = [0u8; 32];
            src.copy_from_slice(&rest[..32]);
            Ok(Frame::RecvDatagram {
                src: blake3::Hash::from_bytes(src),
                payload: rest[32..].to_vec(),
            })
        }
        KIND_UPDATE_WORKSPACE => {
            let (workspace, can_accept) = decode_ws(rest)?;
            Ok(Frame::UpdateWorkspace {
                workspace,
                can_accept,
            })
        }
        KIND_QUERY_APPROVERS => {
            ensure!(rest.len() == 16, "Invalid query approvers");
            let mut ws = [0u8; 16];
            ws.copy_from_slice(rest);
            Ok(Frame::QueryApprovers {
                workspace: Uuid::from_bytes(ws),
            })
        }
        KIND_APPROVERS => {
            ensure!(rest.len() >= 2, "Invalid approvers frame");
            let count = u16::from_be_bytes([rest[0], rest[1]]) as usize;
            ensure!(count <= 256 && rest.len() == 2 + count * 32, "Invalid approvers count");
            let mut pins = Vec::with_capacity(count);
            for i in 0..count {
                let mut p = [0u8; 32];
                p.copy_from_slice(&rest[2 + i * 32..2 + (i + 1) * 32]);
                pins.push(blake3::Hash::from_bytes(p));
            }
            Ok(Frame::Approvers { pins })
        }
        KIND_PING => {
            ensure!(rest.is_empty(), "Invalid ping");
            Ok(Frame::Ping)
        }
        KIND_PONG => {
            ensure!(rest.is_empty(), "Invalid pong");
            Ok(Frame::Pong)
        }
        _ => bail!("Unknown relay frame kind {kind}"),
    }
}

fn encode_ws(out: &mut Vec<u8>, workspace: Option<Uuid>, can_accept: bool) {
    match workspace {
        Some(ws) => {
            out.push(1);
            out.extend_from_slice(ws.as_bytes());
        }
        None => out.push(0),
    }
    out.push(u8::from(can_accept));
}

fn decode_ws(rest: &[u8]) -> Result<(Option<Uuid>, bool)> {
    ensure!(!rest.is_empty(), "Missing workspace flag");
    match rest[0] {
        0 => {
            ensure!(rest.len() == 2, "Invalid empty workspace payload");
            Ok((None, rest[1] != 0))
        }
        1 => {
            ensure!(rest.len() == 18, "Invalid workspace payload");
            let mut ws = [0u8; 16];
            ws.copy_from_slice(&rest[1..17]);
            Ok((Some(Uuid::from_bytes(ws)), rest[17] != 0))
        }
        _ => bail!("Invalid workspace flag"),
    }
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &Frame,
    scratch: &mut Vec<u8>,
) -> Result<()> {
    encode_frame(frame, scratch)?;
    writer.write_all(scratch).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    scratch: &mut Vec<u8>,
) -> Result<Frame> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    ensure!((1..=MAX_FRAME).contains(&len), "Relay frame size out of bounds");
    scratch.resize(len, 0);
    reader.read_exact(scratch).await?;
    decode_frame(scratch)
}
