//! One Duplex per data folder. Starting it again shows the one that already runs, which may
//! have no window to be found by.

use duplex_core::Uuid;
use std::{
    fs::{self, File, TryLockError},
    io,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const LOCK: &str = "running.lock";
/// Where the running Duplex listens, and the word it listens for.
const DOOR: &str = "running.door";
/// How long to wait for the other one. After an update it is just about to quit.
const PATIENCE: Duration = Duration::from_secs(10);
const ANSWER: Duration = Duration::from_millis(300);

pub struct Instance {
    /// Held for as long as this process lives.
    _lock: File,
    answering: Arc<AtomicBool>,
    /// Someone started Duplex again.
    pub knocks: async_channel::Receiver<()>,
}

/// Makes this the running Duplex, or shows the one that is and returns `None`.
pub fn claim(dir: &Path) -> io::Result<Option<Instance>> {
    claim_within(dir, PATIENCE)
}

fn claim_within(dir: &Path, patience: Duration) -> io::Result<Option<Instance>> {
    fs::create_dir_all(dir)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK))?;
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return listen(dir, lock).map(Some),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => return Err(e),
        }
        if knock(dir).unwrap_or(false) {
            return Ok(None);
        }
        if start.elapsed() >= patience {
            duplex_core::log_warn!("app", "Duplex already runs but does not answer");
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn listen(dir: &Path, lock: File) -> io::Result<Instance> {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    // Other programs can reach the port as well, but do not know the word.
    let word = Uuid::new_v4();
    fs::write(
        dir.join(DOOR),
        format!("{} {word}", socket.local_addr()?.port()),
    )?;
    let answering = Arc::new(AtomicBool::new(true));
    let (tx, knocks) = async_channel::bounded(1);
    let answers = answering.clone();
    // Waits in the system without using anything, until the process ends.
    std::thread::Builder::new()
        .name("instance".into())
        .spawn(move || {
            let mut heard = [0; 17];
            while !tx.is_closed() {
                match socket.recv_from(&mut heard) {
                    Ok((16, from))
                        if heard[..16] == *word.as_bytes() && answers.load(Ordering::Acquire) =>
                    {
                        // Full means that it is about to open anyway.
                        let _ = tx.try_send(());
                        let _ = socket.send_to(word.as_bytes(), from);
                    }
                    Ok(_) => {}
                    // Windows reports here that an earlier answer did not arrive.
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        })?;
    Ok(Instance {
        _lock: lock,
        answering,
        knocks,
    })
}

/// Asks the running Duplex to show itself, and says if it will.
fn knock(dir: &Path) -> io::Result<bool> {
    let door = fs::read_to_string(dir.join(DOOR))?;
    let Some((port, word)) = door.split_once(' ') else {
        return Ok(false);
    };
    let (Ok(port), Ok(word)) = (port.parse::<u16>(), Uuid::parse_str(word.trim())) else {
        return Ok(false);
    };
    let door = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.connect(door)?;
    socket.set_read_timeout(Some(ANSWER))?;
    socket.send(word.as_bytes())?;
    let mut answer = [0; 17];
    let len = socket.recv(&mut answer)?;
    Ok(answer[..len] == *word.as_bytes())
}

impl Instance {
    /// Whether to show up for someone who starts Duplex again. Not while an update replaces
    /// this process: the new one has to stay.
    pub fn answer(&self, answering: bool) {
        self.answering.store(answering, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_start_shows_the_first_and_an_update_takes_over() {
        let dir = tempfile::tempdir().unwrap();
        let short = Duration::from_millis(1);
        let first = claim_within(dir.path(), short).unwrap().unwrap();
        assert!(first.knocks.try_recv().is_err());
        assert!(claim(dir.path()).unwrap().is_none());
        assert!(first.knocks.try_recv().is_ok());

        // One that is being replaced lets the new one wait.
        first.answer(false);
        let path = dir.path().to_owned();
        let next = std::thread::spawn(move || claim(&path).unwrap());
        std::thread::sleep(Duration::from_millis(400));
        assert!(!next.is_finished());
        assert!(first.knocks.try_recv().is_err());
        drop(first);
        assert!(next.join().unwrap().is_some());
    }
}
