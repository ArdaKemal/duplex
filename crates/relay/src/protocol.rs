use anyhow::{Result, bail, ensure};
use futures_lite::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const DATAGRAM: u8 = 0x23;
pub const MAX_FRAME: usize = 65_536;
pub type Route = [u8; 32];
pub const MAX_ROUTES: usize = (MAX_FRAME - 1) / 96;
const DOMAIN: &[u8] = b"duplex-relay-route-v2";

pub fn auth_message(challenge: &[u8; 32]) -> [u8; DOMAIN.len() + 32] {
    let mut msg = [0; DOMAIN.len() + 32];
    msg[..DOMAIN.len()].copy_from_slice(DOMAIN);
    msg[DOMAIN.len()..].copy_from_slice(challenge);
    msg
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    Challenge([u8; 32]),
    Register(Vec<(Route, [u8; 64])>),
    Registered,
    Datagram {
        src: Route,
        dst: Route,
        payload: Vec<u8>,
    },
    Ping,
    Pong,
}

// Disjoint tags prevent negotiation with a legacy directory relay.
pub fn encode_frame(frame: &Frame, out: &mut Vec<u8>) -> Result<()> {
    out.clear();
    out.extend_from_slice(&[0; 4]);
    match frame {
        Frame::Challenge(nonce) => {
            out.push(0x20);
            out.extend_from_slice(nonce);
        }
        Frame::Register(routes) => {
            ensure!(
                (1..=MAX_ROUTES).contains(&routes.len()),
                "Invalid route count"
            );
            out.push(0x21);
            for (key, signature) in routes {
                out.extend_from_slice(key);
                out.extend_from_slice(signature);
            }
        }
        Frame::Registered => out.push(0x22),
        Frame::Datagram { src, dst, payload } => {
            out.push(DATAGRAM);
            out.extend_from_slice(src);
            out.extend_from_slice(dst);
            out.extend_from_slice(payload);
        }
        Frame::Ping => out.push(0x24),
        Frame::Pong => out.push(0x25),
    }
    let len = out.len() - 4;
    ensure!(len <= MAX_FRAME, "Relay frame too large");
    out[..4].copy_from_slice(&(len as u32).to_be_bytes());
    Ok(())
}

pub fn decode_frame(body: &[u8]) -> Result<Frame> {
    ensure!((1..=MAX_FRAME).contains(&body.len()), "Invalid frame size");
    let rest = &body[1..];
    Ok(match body[0] {
        0x20 => Frame::Challenge(rest.try_into()?),
        0x21 if !rest.is_empty() && rest.len().is_multiple_of(96) => Frame::Register(
            rest.chunks_exact(96)
                .map(|r| (r[..32].try_into().unwrap(), r[32..].try_into().unwrap()))
                .collect(),
        ),
        0x22 if rest.is_empty() => Frame::Registered,
        DATAGRAM if rest.len() >= 64 => Frame::Datagram {
            src: rest[..32].try_into()?,
            dst: rest[32..64].try_into()?,
            payload: rest[64..].to_vec(),
        },
        0x24 if rest.is_empty() => Frame::Ping,
        0x25 if rest.is_empty() => Frame::Pong,
        _ => bail!("Invalid relay v2 frame"),
    })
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
    read_packet(reader, scratch).await?;
    decode_frame(&scratch[4..])
}

// Keep the size prefix so the server can forward without copying the payload.
pub(crate) async fn read_packet<R: AsyncRead + Unpin>(
    reader: &mut R,
    scratch: &mut Vec<u8>,
) -> Result<()> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    ensure!(
        (1..=MAX_FRAME).contains(&len),
        "Relay frame size out of bounds"
    );
    scratch.resize(4 + len, 0);
    scratch[..4].copy_from_slice(&len_buf);
    reader.read_exact(&mut scratch[4..]).await?;
    Ok(())
}

pub(crate) fn datagram_routes(body: &[u8]) -> Option<(Route, Route)> {
    if body.len() < 65 || body[0] != DATAGRAM {
        return None;
    }
    Some((body[1..33].try_into().ok()?, body[33..65].try_into().ok()?))
}
