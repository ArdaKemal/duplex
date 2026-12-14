use async_io::{Async, WritableOwned};
use quinn::{
    AsyncUdpSocket, UdpPoller,
    udp::{RecvMeta, Transmit, UdpSocketState},
};
use std::{
    io::{self, IoSliceMut},
    net::{SocketAddr, UdpSocket},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};

#[derive(Debug)]
struct Socket {
    socket: Arc<Async<UdpSocket>>,
    state: UdpSocketState,
}

pub fn wrap_socket(socket: UdpSocket) -> io::Result<Arc<dyn AsyncUdpSocket>> {
    let state = UdpSocketState::new((&socket).into())?;
    Ok(Arc::new(Socket {
        state,
        socket: Arc::new(Async::new(socket)?),
    }))
}

// A shared endpoint needs independent writable notifications per connection.
struct Writable {
    socket: Arc<Async<UdpSocket>>,
    wait: WritableOwned<UdpSocket>,
}
impl std::fmt::Debug for Writable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Writable")
    }
}
impl UdpPoller for Writable {
    fn poll_writable(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = ready!(Pin::new(&mut self.wait).poll(cx));
        self.wait = self.socket.clone().writable_owned();
        Poll::Ready(result)
    }
}

impl AsyncUdpSocket for Socket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(Writable {
            socket: self.socket.clone(),
            wait: self.socket.clone().writable_owned(),
        })
    }
    fn try_send(&self, packet: &Transmit) -> io::Result<()> {
        self.state.send(self.socket.get_ref().into(), packet)
    }
    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        loop {
            match self.state.recv(self.socket.get_ref().into(), bufs, meta) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    ready!(self.socket.poll_readable(cx))?
                }
                result => return Poll::Ready(result),
            }
        }
    }
    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.get_ref().local_addr()
    }
    fn max_transmit_segments(&self) -> usize {
        self.state.max_gso_segments()
    }
    fn max_receive_segments(&self) -> usize {
        self.state.gro_segments()
    }
    fn may_fragment(&self) -> bool {
        self.state.may_fragment()
    }
}
