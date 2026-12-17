use super::wrap_socket;
use anyhow::Result;
use duplex_relay::RelayServer;
use quinn::{AsyncTimer, AsyncUdpSocket, Runtime};
use std::{
    future::Future,
    io,
    net::UdpSocket,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Debug)]
pub struct ThreadRuntime;

impl Runtime for ThreadRuntime {
    fn spawn(&self, task: Pin<Box<dyn Future<Output = ()> + Send>>) {
        std::thread::spawn(move || futures_lite::future::block_on(task));
    }

    fn new_timer(&self, t: Instant) -> Pin<Box<dyn AsyncTimer>> {
        Box::pin(async_io::Timer::at(t))
    }

    fn wrap_udp_socket(&self, socket: UdpSocket) -> io::Result<Arc<dyn AsyncUdpSocket>> {
        wrap_socket(socket)
    }
}

#[allow(dead_code)]
pub fn start_relay(rt: Arc<dyn Runtime>) -> Result<String> {
    let server = futures_lite::future::block_on(RelayServer::bind("127.0.0.1:0".parse()?))?;
    let addr = server.local_addr();
    rt.clone().spawn(Box::pin(async move {
        let _ = server.serve(move |task| rt.spawn(task)).await;
    }));
    Ok(addr.to_string())
}

pub fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    pred()
}
