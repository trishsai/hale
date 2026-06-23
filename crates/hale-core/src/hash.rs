//! Reading files: BLAKE3 with stability checks, so a file that changes while it is
//! being read is reported as "changing" rather than given a misleading hash.
use crate::control::Control;
use crate::error::Error;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

pub type Hash = [u8; 32];
const BUF: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub size: i64,
    pub mtime_ns: i64,
}

#[derive(Debug)]
pub enum ReadOutcome {
    Hashed(Hash, Stat),
    /// Size or modification time moved during two consecutive reads.
    Changing,
    /// A placeholder whose contents live in a cloud service. Reading it would download it.
    CloudOnly,
    Io(io::Error),
    Stopped(Error),
}

pub fn stat_of(m: &Metadata) -> Stat {
    Stat { size: m.len() as i64, mtime_ns: mtime_ns(m) }
}

#[cfg(unix)]
fn mtime_ns(m: &Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    m.mtime().saturating_mul(1_000_000_000).saturating_add(m.mtime_nsec())
}
#[cfg(windows)]
fn mtime_ns(m: &Metadata) -> i64 {
    use std::os::windows::fs::MetadataExt;
    // 100 ns ticks since 1601 to nanoseconds since 1970.
    (m.last_write_time() as i64 - 116_444_736_000_000_000).saturating_mul(100)
}

#[cfg(target_os = "macos")]
pub fn is_cloud_only(m: &Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    m.st_flags() & 0x4000_0000 != 0 // SF_DATALESS
}
#[cfg(windows)]
pub fn is_cloud_only(m: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS
    m.file_attributes() & (0x1000 | 0x4_0000 | 0x40_0000) != 0
}
#[cfg(not(any(target_os = "macos", windows)))]
pub fn is_cloud_only(_: &Metadata) -> bool {
    false
}

/// Opens for reading without following a final symlink and, where possible, bypassing
/// the system file cache so the drive itself is read.
pub fn open_read(p: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // SEQUENTIAL_SCAN | OPEN_REPARSE_POINT
        o.custom_flags(0x0800_0000 | 0x0020_0000);
    }
    let f = o.open(p)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is open; F_NOCACHE only changes caching behaviour.
        unsafe { libc::fcntl(f.as_raw_fd(), libc::F_NOCACHE, 1) };
    }
    Ok(f)
}

/// Streams `r` through BLAKE3, optionally copying to `w`.
pub fn hash_stream(r: &mut dyn Read, mut w: Option<&mut dyn Write>, ctl: &Control) -> Result<(Hash, i64), StreamError> {
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; BUF];
    let mut n = 0i64;
    loop {
        let k = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(k) => k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(StreamError::Read(e)),
        };
        h.update(&buf[..k]);
        if let Some(w) = w.as_deref_mut() {
            w.write_all(&buf[..k]).map_err(StreamError::Write)?;
        }
        n += k as i64;
        ctl.consume(k as u64).map_err(StreamError::Stopped)?;
    }
    Ok((*h.finalize().as_bytes(), n))
}

#[derive(Debug)]
pub enum StreamError {
    Read(io::Error),
    Write(io::Error),
    Stopped(Error),
}

pub fn hash_file(p: &Path, ctl: &Control) -> ReadOutcome {
    for _ in 0..2 {
        let mut f = match open_read(p) {
            Ok(f) => f,
            Err(e) => return ReadOutcome::Io(e),
        };
        let before = match f.metadata() {
            Ok(m) if is_cloud_only(&m) => return ReadOutcome::CloudOnly,
            Ok(m) => stat_of(&m),
            Err(e) => return ReadOutcome::Io(e),
        };
        let (hash, n) = match hash_stream(&mut f, None, ctl) {
            Ok(x) => x,
            Err(StreamError::Read(e) | StreamError::Write(e)) => return ReadOutcome::Io(e),
            Err(StreamError::Stopped(e)) => return ReadOutcome::Stopped(e),
        };
        // Check the path again too: programs often save by replacing the file.
        let after = match std::fs::symlink_metadata(p) {
            Ok(m) => stat_of(&m),
            Err(e) => return ReadOutcome::Io(e),
        };
        if before == after && n == before.size {
            return ReadOutcome::Hashed(hash, after);
        }
    }
    ReadOutcome::Changing
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_vector_and_missing() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("e");
        std::fs::write(&p, b"").unwrap();
        match hash_file(&p, &Control::free()) {
            ReadOutcome::Hashed(h, s) => {
                assert_eq!(crate::util::hex(&h), "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262");
                assert_eq!(s.size, 0);
            }
            o => panic!("{o:?}"),
        }
        assert!(matches!(hash_file(&d.path().join("no"), &Control::free()), ReadOutcome::Io(_)));
    }
    #[cfg(unix)]
    #[test]
    fn does_not_follow_links() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("t"), b"secret").unwrap();
        std::os::unix::fs::symlink(d.path().join("t"), d.path().join("l")).unwrap();
        assert!(matches!(hash_file(&d.path().join("l"), &Control::free()), ReadOutcome::Io(_)));
    }
}
