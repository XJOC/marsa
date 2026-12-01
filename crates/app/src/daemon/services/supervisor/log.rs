//! The service's log: the file that both pipe readers share, kept within
//! its limit, and the readers themselves.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use marsa_core::types::{LogStream, ServiceId};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::task::JoinHandle;
use tracing::warn;

use super::{LOG_FILE_LIMIT, Shared};

/// A longer line is split, so a line without `\n` cannot grow without limit.
const MAX_LINE_BYTES: u64 = 8 * 1024;

/// The log file of one service, and whether its last write failed. Only
/// [`super::Shared`] writes to it.
pub(super) struct ServiceLog {
    pub(super) file: LogFile,
    /// The last write failed: warn once, not for every line.
    pub(super) failing: bool,
}

/// Reads one pipe until it closes: never stop early, because a process whose
/// pipe is full blocks (ADR 0009).
pub(super) fn read_lines(
    pipe: impl AsyncRead + Unpin + Send + 'static,
    stream: LogStream,
    shared: &Shared,
) -> JoinHandle<()> {
    let shared = shared.clone();
    tokio::spawn(async move {
        let mut reader = BufReader::new(pipe);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let mut limited = (&mut reader).take(MAX_LINE_BYTES);
            match limited.read_until(b'\n', &mut buf).await {
                Ok(0) => break,
                Ok(_) => {
                    let line = shared.record(stream, &String::from_utf8_lossy(&buf));
                    shared.write_log(&line.text);
                }
                Err(err) => {
                    warn!(service = %shared.id, %err, "cannot read the output");
                    break;
                }
            }
        }
    })
}

/// Opens `logs_dir/<id>.log`, or warns and gives `None`.
pub(super) fn open_log(id: ServiceId, logs_dir: &Path) -> Option<ServiceLog> {
    let path = logs_dir.join(format!("{id}.log"));
    let file = fs::create_dir_all(logs_dir)
        .and_then(|()| LogFile::open(&path, LOG_FILE_LIMIT))
        .inspect_err(|err| warn!(service = %id, %err, "cannot open the log file"))
        .ok()?;
    Some(ServiceLog {
        file,
        failing: false,
    })
}

/// An append-only log file that keeps one older part. When a write would take
/// it past `limit`, the file moves to `<name>.1` (over the older part) and a
/// new file starts. So a noisy service, or a web page that sends rejected
/// requests to `marsad` without end, fills at most about twice the limit.
///
/// A write that fails leaves the size as it was, so the next write tries
/// again and the file still never grows past the limit.
#[derive(Debug)]
pub struct LogFile {
    path: PathBuf,
    /// `<name>.1`.
    older: PathBuf,
    limit: u64,
    /// `None` after a move, until the next write opens the new file.
    file: Option<File>,
    size: u64,
}

impl LogFile {
    /// Opens `path` to append, and creates it if needed. The parent folder
    /// must exist.
    ///
    /// # Errors
    ///
    /// The file cannot be opened.
    pub fn open(path: &Path, limit: u64) -> io::Result<Self> {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".1");
        let mut log = Self {
            path: path.to_path_buf(),
            older: path.with_file_name(name),
            limit,
            file: None,
            size: 0,
        };
        log.file()?;
        Ok(log)
    }

    /// The open file. Opens it first if a move closed it.
    fn file(&mut self) -> io::Result<&mut File> {
        match &mut self.file {
            Some(file) => Ok(file),
            slot @ None => {
                let file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)?;
                self.size = file.metadata()?.len();
                Ok(slot.insert(file))
            }
        }
    }

    /// Moves the file to `<name>.1`, over the older part.
    fn rotate(&mut self) -> io::Result<()> {
        // Closed first: Windows cannot always rename an open file.
        self.file = None;
        fs::rename(&self.path, &self.older)?;
        self.size = 0;
        Ok(())
    }
}

impl Write for LogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let len = u64::try_from(buf.len()).unwrap_or(u64::MAX);
        // `size > 0`: a write larger than the limit still goes into an empty
        // file, instead of moving files without end.
        if self.size > 0 && self.size.saturating_add(len) > self.limit {
            self.rotate()?;
        }
        let written = self.file()?.write(buf)?;
        self.size += u64::try_from(written).unwrap_or(u64::MAX);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().map_or(Ok(()), Write::flush)
    }
}
