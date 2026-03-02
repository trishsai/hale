//! One error type. `kind` drives behaviour (retry, wait, fail); `msg` is shown to people.
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The user cancelled the job.
    Cancelled,
    /// The user paused the job; the journal lets it continue later.
    Paused,
    /// The computer is on battery and the job is not allowed to run on it.
    OnBattery,
    /// A drive went away. Nothing may be concluded about its files.
    Disconnected,
    NoSpace,
    Failed,
}

#[derive(Debug, Clone)]
pub struct Error {
    pub kind: Kind,
    pub msg: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(kind: Kind, msg: impl Into<String>) -> Self {
        Self { kind, msg: msg.into() }
    }
    pub fn failed(msg: impl Into<String>) -> Self {
        Self::new(Kind::Failed, msg)
    }
    pub fn disconnected(what: &str) -> Self {
        Self::new(Kind::Disconnected, format!("“{what}” is not connected. Nothing was concluded about the files on it."))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}
impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::failed(format!("Backproof could not use its local database: {e}"))
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::new(if is_no_space(&e) { Kind::NoSpace } else { Kind::Failed }, explain_io(&e))
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::failed(format!("Unexpected data: {e}"))
    }
}

pub fn is_no_space(e: &std::io::Error) -> bool {
    matches!(e.kind(), std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded)
}

/// Plain-language version of an I/O error.
pub fn explain_io(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => "The file or folder is no longer there.".into(),
        PermissionDenied => {
            if cfg!(target_os = "macos") {
                "The system refused permission to read this. Check the file’s permissions, or allow Backproof under System Settings › Privacy & Security › Files and Folders."
                    .into()
            } else {
                "The system refused permission to read this. Check the file’s permissions, or whether another program has it locked.".into()
            }
        }
        StorageFull | QuotaExceeded => "There is not enough free space.".into(),
        ReadOnlyFilesystem => "The drive is read-only.".into(),
        TimedOut => "The drive took too long to respond.".into(),
        _ => match e.raw_os_error() {
            #[cfg(unix)]
            Some(libc::EIO) => "The drive reported a read error. This can be an early sign of a failing drive.".into(),
            #[cfg(windows)]
            Some(23 | 1117) => "The drive reported a read error. This can be an early sign of a failing drive.".into(),
            #[cfg(windows)]
            Some(32 | 33) => "Another program has this file locked.".into(),
            _ => format!("It could not be read ({e})."),
        },
    }
}
