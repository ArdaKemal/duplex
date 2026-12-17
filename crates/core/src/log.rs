use std::{
    fmt::Arguments,
    fs::{self, File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_BYTES: u64 = 2 * 1024 * 1024;

struct Sink {
    path: PathBuf,
    file: File,
    bytes: u64,
    mirror_stderr: bool,
}

impl Sink {
    fn open(path: PathBuf, mirror_stderr: bool) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            path,
            file,
            bytes,
            mirror_stderr,
        })
    }

    fn rotate(&mut self) {
        let mut backup = self.path.as_os_str().to_os_string();
        backup.push(".1");
        let backup = PathBuf::from(backup);
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(&self.path, &backup);
        if let Ok(file) = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)
        {
            self.file = file;
            self.bytes = 0;
        }
    }

    fn write_line(&mut self, line: &str) {
        if self.bytes >= MAX_BYTES {
            self.rotate();
        }
        if self.file.write_all(line.as_bytes()).is_ok() {
            let _ = self.file.flush();
            self.bytes += line.len() as u64;
        }
        if self.mirror_stderr {
            let _ = std::io::stderr().write_all(line.as_bytes());
        }
    }
}

static LOGGER: OnceLock<Mutex<Sink>> = OnceLock::new();

pub fn init(path: PathBuf) {
    let mirror = cfg!(debug_assertions)
        || std::env::var_os("DUPLEX_LOG_STDERR").is_some_and(|v| v != "0");
    if let Ok(sink) = Sink::open(path, mirror) {
        let _ = LOGGER.set(Mutex::new(sink));
    }
}

pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("<non-string panic>");
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_owned());
        let bt = std::backtrace::Backtrace::capture();
        write("PANIC", "panic", format_args!("{payload} at {loc}\n{bt}"));
        prev(info);
    }));
}

pub fn write(level: &str, target: &str, args: Arguments<'_>) {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let line = format!(
        "[{}.{:03}] [{}] [{}] {}\n",
        now.as_secs(),
        now.subsec_millis(),
        level,
        target,
        args
    );
    if let Ok(mut sink) = logger.lock() {
        sink.write_line(&line);
    }
}

#[macro_export]
macro_rules! log_info {
    ($target:expr, $($arg:tt)+) => {
        $crate::log::write("INFO", $target, format_args!($($arg)+))
    };
}

#[macro_export]
macro_rules! log_warn {
    ($target:expr, $($arg:tt)+) => {
        $crate::log::write("WARN", $target, format_args!($($arg)+))
    };
}

#[macro_export]
macro_rules! log_error {
    ($target:expr, $($arg:tt)+) => {
        $crate::log::write("ERROR", $target, format_args!($($arg)+))
    };
}
