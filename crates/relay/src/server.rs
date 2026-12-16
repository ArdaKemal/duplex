use crate::protocol::Route;
use crate::protocol::{Frame, auth_message, read_frame, write_frame};
use anyhow::{Result, bail};
use async_io::Async;
use async_net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use futures_lite::future;
use std::{
    collections::HashMap,
    io::{ErrorKind, Write},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE_TIMEOUT: Duration = Duration::from_secs(75);

// The forwarding table only owns handles to live nonblocking sockets.
// Never queue a frame or wait for a slow recipient.
struct Destination {
    stream: Arc<Async<std::net::TcpStream>>,
    writing: Mutex<()>,
}

impl Destination {
    fn send(&self, bytes: &[u8]) {
        let Ok(_guard) = self.writing.try_lock() else {
            return;
        };
        let mut socket = self.stream.get_ref();
        match socket.write(bytes) {
            Ok(n) if n == bytes.len() => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            _ => {
                // A partial frame cannot be skipped on a byte stream.
                let _ = socket.shutdown(std::net::Shutdown::Both);
            }
        }
    }
}

type Table = HashMap<Route, Arc<Destination>>;

#[derive(Default)]
struct State {
    routes: RwLock<Table>,
}

struct Registration {
    state: Arc<State>,
    dst: Arc<Destination>,
    routes: Vec<Route>,
}

fn verify(proofs: Vec<(Route, [u8; 64])>, challenge: &[u8; 32]) -> Result<Vec<Route>> {
    let msg = auth_message(challenge);
    proofs
        .into_iter()
        .map(|(route, signature)| {
            UnparsedPublicKey::new(&ED25519, route)
                .verify(&msg, &signature)
                .map_err(|_| anyhow::anyhow!("Invalid route proof"))?;
            Ok(route)
        })
        .collect()
}

impl Registration {
    fn replace(&mut self, routes: Vec<Route>) {
        let mut table = self.state.routes.write().unwrap();
        self.remove(&mut table);
        self.routes = routes;
        for route in &self.routes {
            table.insert(*route, self.dst.clone());
        }
    }

    fn remove(&self, table: &mut Table) {
        for route in &self.routes {
            if table
                .get(route)
                .is_some_and(|dst| Arc::ptr_eq(dst, &self.dst))
            {
                table.remove(route);
            }
        }
    }

    fn forward(&self, src: Route, dst: Route, bytes: &[u8]) {
        let table = self.state.routes.read().unwrap();
        if table
            .get(&src)
            .is_some_and(|owner| Arc::ptr_eq(owner, &self.dst))
            && let Some(target) = table.get(&dst)
            && !Arc::ptr_eq(target, &self.dst)
        {
            target.send(bytes);
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.remove(&mut self.state.routes.write().unwrap());
    }
}

pub struct RelayServer {
    listener: TcpListener,
    discovery: Option<UdpSocket>,
    addr: SocketAddr,
    state: Arc<State>,
}

impl RelayServer {
    pub async fn bind(addr: SocketAddr) -> Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        let discovery = match UdpSocket::bind(addr).await {
            Ok(socket) => Some(socket),
            Err(e) => {
                eprintln!("UDP discovery unavailable on {addr}: {e}; TCP relay remains available");
                None
            }
        };
        Ok(Self {
            listener,
            discovery,
            addr,
            state: Arc::new(State::default()),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Runs the accept loop, delegating each client task to `spawn`.
    pub async fn serve<F>(self, spawn: F) -> Result<()>
    where
        F: Fn(std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>)
            + Send
            + Sync
            + 'static,
    {
        let tcp = async {
            loop {
                let (stream, _) = self.listener.accept().await?;
                let _ = stream.set_nodelay(true);
                let state = self.state.clone();
                spawn(Box::pin(async move {
                    let _ = handle_client(stream, state).await;
                }));
            }
        };
        if let Some(socket) = self.discovery {
            future::race(tcp, async {
                crate::stun::serve(socket).await;
                Ok(())
            })
            .await
        } else {
            tcp.await
        }
    }
}

async fn handle_client(stream: TcpStream, state: Arc<State>) -> Result<()> {
    let mut reader = stream.clone();
    let mut writer = stream;
    let mut rbuf = Vec::with_capacity(2048);
    let mut wbuf = Vec::with_capacity(2048);

    let mut challenge = [0u8; 32];
    aws_lc_rs::rand::fill(&mut challenge).map_err(|_| anyhow::anyhow!("RNG failed"))?;
    let auth = async {
        write_frame(&mut writer, &Frame::Challenge(challenge), &mut wbuf).await?;
        let Frame::Register(routes) = read_frame(&mut reader, &mut rbuf).await? else {
            bail!("Expected route proofs");
        };
        let routes = verify(routes, &challenge)?;
        write_frame(&mut writer, &Frame::Registered, &mut wbuf).await?;
        Ok(routes)
    };
    let routes = future::race(auth, async {
        async_io::Timer::after(AUTH_TIMEOUT).await;
        bail!("Relay authentication timed out")
    })
    .await?;
    let mut registration = Registration {
        state,
        dst: Arc::new(Destination {
            stream: writer.into(),
            writing: Mutex::new(()),
        }),
        routes: Vec::new(),
    };
    registration.replace(routes);
    crate::protocol::encode_frame(&Frame::Pong, &mut wbuf)?;
    loop {
        future::race(
            crate::protocol::read_packet(&mut reader, &mut rbuf),
            async {
                async_io::Timer::after(IDLE_TIMEOUT).await;
                bail!("Relay client idle")
            },
        )
        .await?;
        let body = &rbuf[4..];
        if let Some((src, dst)) = crate::protocol::datagram_routes(body) {
            registration.forward(src, dst, &rbuf);
        } else {
            match crate::protocol::decode_frame(body)? {
                Frame::Register(routes) => registration.replace(verify(routes, &challenge)?),
                Frame::Ping => registration.dst.send(&wbuf),
                _ => bail!("Unexpected frame after registration"),
            }
        }
        rbuf.fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn route_proofs_are_bound_to_the_challenge_and_key() -> Result<()> {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[9; 32]).unwrap();
        let route = pair.public_key().as_ref().try_into()?;
        let sig = pair.sign(&auth_message(&[1; 32])).as_ref().try_into()?;
        assert_eq!(verify(vec![(route, sig)], &[1; 32])?, vec![route]);
        assert!(verify(vec![(route, sig)], &[2; 32]).is_err());
        assert!(verify(vec![([1; 32], sig)], &[1; 32]).is_err());
        Ok(())
    }
}
