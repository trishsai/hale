//! Path identity, matching across file systems, and guards against leaving a chosen folder.
use crate::error::{Error, Result};
use std::path::{Component, Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// Identity of a file inside a folder: forward slashes, Unicode NFC.
/// macOS and Windows can store the same visible name with different code points.
pub fn key(rel: &str) -> String {
    rel.nfc().collect()
}

/// Case-folded identity, used only where a file system ignores case.
pub fn fold(rel: &str) -> String {
    rel.nfc().collect::<String>().to_lowercase()
}

/// Path relative to `root`, with forward slashes. `None` when the name is not valid Unicode.
pub fn rel_string(root: &Path, full: &Path) -> Option<String> {
    let rel = full.strip_prefix(root).ok()?;
    let mut out = String::new();
    for c in rel.components() {
        if let Component::Normal(s) = c {
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(s.to_str()?);
        }
    }
    Some(out)
}

/// Joins a stored relative path to a root and refuses anything that could escape it.
pub fn safe_join(root: &Path, rel: &str) -> Result<PathBuf> {
    let mut out = root.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        let mut comps = Path::new(part).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => out.push(part),
            _ => return Err(Error::failed(format!("Refused an unsafe path: {rel}"))),
        }
    }
    Ok(out)
}

/// True when any folder between `root` and `full` has become a link since it was listed.
pub fn passes_through_link(root: &Path, full: &Path) -> bool {
    let mut cur = full.to_path_buf();
    while cur.as_path() != root {
        if let Ok(m) = std::fs::symlink_metadata(&cur)
            && m.file_type().is_symlink()
        {
            return true;
        }
        if !cur.pop() {
            return true;
        }
    }
    false
}

/// System bookkeeping that is not user content.
pub const EXCLUDED_NAMES: &[&str] = &[
    ".DS_Store",
    ".localized",
    "Thumbs.db",
    "desktop.ini",
    "$RECYCLE.BIN",
    "System Volume Information",
    ".Trashes",
    ".Trash",
    ".Spotlight-V100",
    ".fseventsd",
    ".TemporaryItems",
    ".DocumentRevisions-V100",
    ".apdisk",
    "Icon\r",
];
pub const STAGING_PREFIX: &str = ".backproof-restore-";

pub fn is_excluded(name: &str) -> bool {
    name.starts_with("._") || name.starts_with(STAGING_PREFIX) || EXCLUDED_NAMES.iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// Escapes a literal path for Restic's pattern matching (Go `filepath.Match`).
/// Windows has no escape character there, but `[` is also the only special character
/// a Windows file name can contain, and it can be written as a class.
pub fn restic_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '[' if cfg!(windows) => out.push_str("[[]"),
            '[' | ']' | '*' | '?' | '\\' if !cfg!(windows) => {
                out.push('\\');
                out.push(c);
            }
            // Restic expands environment variables in pattern files.
            '$' => out.push_str("$$"),
            _ => out.push(c),
        }
    }
    out
}

/// A name that cannot be written as one line of a pattern file.
pub fn needs_raw_pattern(s: &str) -> bool {
    s.contains('\n') || s.contains('\r') || s != s.trim()
}

/// Whether one folder contains the other (or they are the same).
pub fn overlaps(a: &Path, b: &Path) -> bool {
    let (a, b) = (canon(a), canon(b));
    a.starts_with(&b) || b.starts_with(&a)
}
/// The real location of a path. The end of it may not exist yet: what does exist is still
/// resolved, so the result can be compared with other resolved paths.
pub fn canon(p: &Path) -> PathBuf {
    for up in p.ancestors().filter(|a| !a.as_os_str().is_empty()) {
        if let Ok(real) = std::fs::canonicalize(up) {
            let rest = p.strip_prefix(up).unwrap_or(Path::new(""));
            return if rest.as_os_str().is_empty() { real } else { real.join(rest) };
        }
    }
    p.to_path_buf()
}

#[cfg(target_os = "macos")]
pub fn case_sensitive(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else { return true };
    // SAFETY: `c` is a valid NUL-terminated string for the duration of the call.
    unsafe { libc::pathconf(c.as_ptr(), libc::_PC_CASE_SENSITIVE) != 0 }
}
#[cfg(windows)]
pub fn case_sensitive(_: &Path) -> bool {
    false
}
#[cfg(not(any(target_os = "macos", windows)))]
pub fn case_sensitive(_: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_forms_share_a_key() {
        assert_eq!(key("Cafe\u{301}/a.txt"), key("Caf\u{e9}/a.txt"));
        assert_ne!(key("A.txt"), key("a.txt"));
        assert_eq!(fold("ÜBER.TXT"), fold("über.txt"));
    }
    #[test]
    fn join_cannot_escape() {
        let r = Path::new("root");
        assert!(safe_join(r, "a b/ünï.txt").is_ok());
        for bad in ["../x", "a/../../x", ".", "a/./b"] {
            assert!(safe_join(r, bad).is_err(), "{bad}");
        }
        // An absolute-looking path stays inside the root.
        assert_eq!(safe_join(r, "/etc/hosts").unwrap(), r.join("etc").join("hosts"));
    }
    #[test]
    fn folders_that_do_not_exist_yet_still_overlap() {
        let d = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(d.path()).unwrap();
        assert_eq!(canon(&d.path().join("new/er")), real.join("new").join("er"));
        assert!(overlaps(d.path(), &d.path().join("new")) && overlaps(&real.join("new"), d.path()));
        assert!(!overlaps(&d.path().join("a"), &d.path().join("ab")));
    }
    #[test]
    fn excludes_only_system_files() {
        assert!(is_excluded("._photo.jpg") && is_excluded("thumbs.db"));
        assert!(!is_excluded(".env") && !is_excluded("_notes.txt"));
    }
}
