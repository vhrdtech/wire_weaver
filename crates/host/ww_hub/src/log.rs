//! The log of a hub that a client started: [HUB_LOG] in the runtime dir, held to [LOG_SIZE_MAX].

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use ww_local_socket::files::HUB_LOG;

/// What the hub's log holds, in the syntax of `RUST_LOG` (`ww_hub=debug,warn`), instead of the default: the hub's own
/// steps and everybody's warnings.
pub const LOG_ENV: &str = "WW_HUB_LOG";

/// Size of the log in bytes at which its older half goes. The runtime dir is in RAM on Linux.
const LOG_SIZE_MAX: u64 = 1024 * 1024;

/// Sends the log lines of this process to `hub.log` in the runtime dir, for a program that serves as the hub.
///
/// [main_if_hub](crate::main_if_hub) calls it. A program that set up logging of its own keeps that.
pub fn log_to_file() -> io::Result<()> {
    let path = ww_local_socket::runtime_dir()?.join(HUB_LOG);
    let log = LogFile::open(path, LOG_SIZE_MAX)?;
    let default = Targets::new()
        .with_default(LevelFilter::WARN)
        .with_target("ww_hub", LevelFilter::INFO);
    let asked = std::env::var(LOG_ENV).ok().filter(|v| !v.is_empty());
    let (filter, refused) = match asked.map(|v| v.parse::<Targets>()) {
        Some(Ok(filter)) => (filter, None),
        Some(Err(e)) => (default, Some(e)),
        None => (default, None),
    };
    let set = tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(Mutex::new(log))
                .with_ansi(false),
        )
        .with(filter)
        .try_init();
    if let (Ok(()), Some(e)) = (set, refused) {
        tracing::warn!("{LOG_ENV} is ignored: {e}");
    }
    Ok(())
}

/// A log file that several processes append to (a hub and the one that takes over from it), held to `size_max` bytes.
struct LogFile {
    file: File,
    path: PathBuf,
    size_max: u64,
}

impl LogFile {
    fn open(path: PathBuf, size_max: u64) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let log = LogFile {
            file,
            path,
            size_max,
        };
        log.limit()?;
        Ok(log)
    }

    /// Drops the older half once the file is over its limit.
    fn limit(&self) -> io::Result<()> {
        // asked from the file: a panic's message and another hub write into it as well
        if self.file.metadata()?.len() <= self.size_max {
            return Ok(());
        }
        keep_newest(&self.path, self.size_max / 2)
    }
}

impl Write for LogFile {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let written = self.file.write(line)?;
        self.limit()?;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Cuts the file at `path` in place to the whole lines among its last `size` bytes: whoever has it open for appending
/// goes on writing behind them.
fn keep_newest(path: &Path, size: u64) -> io::Result<()> {
    // a handle of its own: Windows doesn't cut a file through one that only appends
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(size)))?;
    let mut newest = vec![];
    (&mut file).take(size).read_to_end(&mut newest)?;
    let whole = newest.iter().position(|b| *b == b'\n').map_or(0, |n| n + 1);
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&newest[whole..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_log_keeps_its_newest_lines() {
        let path = std::env::temp_dir().join(format!("ww-hub-log-{}", std::process::id()));
        std::fs::write(&path, "left by the hub before\n").unwrap();
        let mut log = LogFile::open(path.clone(), 200).unwrap();
        // the one that takes over writes into the same file
        let mut next = LogFile::open(path.clone(), 200).unwrap();
        for n in 0..50 {
            let log = if n % 2 == 0 { &mut log } else { &mut next };
            writeln!(log, "line {n:03}").unwrap();
            assert!(std::fs::metadata(&path).unwrap().len() <= 200, "line {n}");
        }
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let numbers: Vec<u32> = (text.lines())
            .map(|l| l.strip_prefix("line ").unwrap().parse().unwrap())
            .collect();
        assert!(numbers.len() >= 10, "{text}");
        let first = numbers[0];
        assert_eq!(numbers, (first..50).collect::<Vec<_>>(), "{text}");
    }
}
