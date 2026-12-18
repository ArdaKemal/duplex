use super::*;
use serde::{Deserialize, Serialize};
use std::{future::Future, pin::Pin, task::Poll};

/// Writes `data` as a 4-byte big-endian length prefix followed by the payload.
pub(crate) async fn write_frame(send: &mut SendStream, data: &[u8], max: usize) -> Result<()> {
    ensure!((1..=max).contains(&data.len()), "Frame size out of bounds");
    send.write_all(&(data.len() as u32).to_be_bytes()).await?;
    send.write_all(data).await?;
    Ok(())
}

/// Reads a length-prefixed frame into a reusable buffer.
pub(crate) async fn read_frame_into(
    recv: &mut RecvStream,
    buf: &mut Vec<u8>,
    max: usize,
) -> Result<()> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await?;
    let n = u32::from_be_bytes(len) as usize;
    ensure!((1..=max).contains(&n), "Invalid frame size");
    buf.resize(n, 0);
    recv.read_exact(buf).await?;
    Ok(())
}

pub(crate) async fn read_frame(recv: &mut RecvStream, max: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    read_frame_into(recv, &mut buf, max).await?;
    Ok(buf)
}

pub(crate) async fn write_json_frame<T: Serialize>(
    send: &mut SendStream,
    val: &T,
    max: usize,
) -> Result<()> {
    let data = serde_json::to_vec(val)?;
    write_frame(send, &data, max).await
}

pub(crate) async fn read_json_frame<T: for<'de> Deserialize<'de>>(
    recv: &mut RecvStream,
    max: usize,
) -> Result<T> {
    let buf = read_frame(recv, max).await?;
    Ok(serde_json::from_slice(&buf)?)
}

/// Polls every future concurrently, returning outputs in input order, so one
/// slow future cannot delay the others.
pub(crate) async fn join_all<F: Future>(futs: Vec<F>) -> Vec<F::Output> {
    let mut futs: Vec<Pin<Box<F>>> = futs.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = (0..futs.len()).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (fut, out) in futs.iter_mut().zip(outputs.iter_mut()) {
            if out.is_none() {
                match fut.as_mut().poll(cx) {
                    Poll::Ready(value) => *out = Some(value),
                    Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    outputs
        .into_iter()
        .map(|out| out.expect("join_all finished"))
        .collect()
}

/// Races `work` against a timer, failing with `msg` if the timer wins.
pub(crate) async fn with_timeout<T>(
    timeout: Duration,
    msg: &'static str,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    future::race(work, async {
        Timer::after(timeout).await;
        anyhow::bail!("{msg}")
    })
    .await
}
