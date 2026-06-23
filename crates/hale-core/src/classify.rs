//! The decisions. Pure functions from evidence to a conclusion, with no I/O, so every rule
//! can be read and tested on its own. When evidence does not settle a question the answer is
//! `Undetermined`; nothing here guesses which of two versions is right.
use crate::hash::Hash;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub hash: Hash,
    pub size: i64,
    pub mtime_ns: i64,
}

/// Reading an original again, compared with its recorded version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginalChange {
    /// No earlier record. This becomes the baseline, which says nothing about its past.
    FirstSeen,
    Same,
    /// Contents changed and the modification time moved forward, as a normal save does.
    Edited,
    /// Contents changed but the modification time did not. Normal saving does not do this.
    Unexplained,
    /// Contents changed and the modification time went backwards: replaced by an older file?
    Older,
    /// A file with contents is now empty.
    Emptied,
}

pub fn original(recorded: Option<Seen>, now: Seen) -> OriginalChange {
    use OriginalChange::*;
    let Some(r) = recorded else { return FirstSeen };
    if r.hash == now.hash {
        Same
    } else if now.mtime_ns == r.mtime_ns {
        Unexplained
    } else if now.size == 0 && r.size > 0 {
        Emptied
    } else if now.mtime_ns < r.mtime_ns {
        Older
    } else {
        Edited
    }
}

impl OriginalChange {
    /// Stored in `copies.drift` for an original whose contents are not accepted.
    pub fn drift(self) -> Option<&'static str> {
        match self {
            Self::Unexplained => Some("silent"),
            Self::Older => Some("older"),
            Self::Emptied => Some("emptied"),
            _ => None,
        }
    }
}

/// How a copy's contents moved since they were last known to match a recorded version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drift {
    /// Contents changed while size and time stayed the same.
    Silent,
    /// Contents and modification time both changed: something wrote to this copy.
    Written,
}

/// `before` is the copy's previous reading and whether it matched a recorded version then.
pub fn drift(before: Option<(Seen, bool)>, now: Seen, prior: Option<Drift>) -> Option<Drift> {
    match before {
        Some((b, _)) if b.hash == now.hash => prior,
        Some((b, true)) => Some(if b.mtime_ns == now.mtime_ns { Drift::Silent } else { Drift::Written }),
        // It never matched, so a further change adds no evidence about which side is right.
        _ => prior,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Contents were read and equal the current recorded version.
    Match,
    /// Listed in a backup but its contents were never read back.
    Unverified,
    /// Equals an earlier recorded version.
    Outdated,
    /// Used to match; contents changed with no change in time or size. Likely damage.
    Damaged,
    /// Used to match; was then written to separately.
    Diverged,
    /// Differs, and no earlier evidence says which side is right.
    Undetermined,
    /// The user reviewed the difference and chose the original.
    SetAside,
    Missing,
    Unreadable,
    Changing,
}
impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Unverified => "unverified",
            Self::Outdated => "outdated",
            Self::Damaged => "damaged",
            Self::Diverged => "diverged",
            Self::Undetermined => "undetermined",
            Self::SetAside => "set_aside",
            Self::Missing => "missing",
            Self::Unreadable => "unreadable",
            Self::Changing => "changing",
        }
    }
}

pub struct CopyEvidence<'a> {
    pub state: &'a str,
    pub hash: Option<Hash>,
    /// Contents were read at some point (not only listed).
    pub read: bool,
    pub drift: Option<Drift>,
    pub current: Hash,
    /// `current` was chosen by the user after reviewing a difference.
    pub user_chose_current: bool,
}

/// `is_older` is asked only when needed: does this hash equal an earlier recorded version?
pub fn copy(e: &CopyEvidence, is_older: impl FnOnce(&Hash) -> bool) -> Verdict {
    match e.state {
        "missing" => return Verdict::Missing,
        "unreadable" | "cloud_only" => return Verdict::Unreadable,
        "changing" => return Verdict::Changing,
        _ => {}
    }
    // Damage found by reading a managed copy: the listed hash no longer describes it.
    if !e.read && e.drift.is_none() {
        return match e.hash {
            Some(h) if h != e.current && is_older(&h) => Verdict::Outdated,
            _ => Verdict::Unverified,
        };
    }
    let Some(h) = e.hash else { return Verdict::Unverified };
    if h == e.current {
        return Verdict::Match;
    }
    if is_older(&h) {
        return Verdict::Outdated;
    }
    match e.drift {
        Some(Drift::Silent) => Verdict::Damaged,
        Some(Drift::Written) => Verdict::Diverged,
        None if e.user_chose_current => Verdict::SetAside,
        None => Verdict::Undetermined,
    }
}

/// How well one file is protected. Ordered from worst to best.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Bucket {
    /// No copy anywhere holds a recorded version.
    None,
    /// Only an earlier version is held elsewhere.
    Outdated,
    /// Listed in a backup; contents never read back.
    Unverified,
    /// Verified, but on the same physical drive as the original (or one we cannot identify).
    SameDrive,
    /// Verified on one other physical drive.
    One,
    /// Verified on two or more other physical drives.
    Many,
}
impl Bucket {
    pub const ALL: [Bucket; 6] = [Self::None, Self::Outdated, Self::Unverified, Self::SameDrive, Self::One, Self::Many];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Outdated => "outdated",
            Self::Unverified => "unverified",
            Self::SameDrive => "same_drive",
            Self::One => "one",
            Self::Many => "many",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CopyOnDrive {
    pub verdict: Verdict,
    /// `None` when the physical drive cannot be identified.
    pub drive: Option<i64>,
}

pub fn protection(original_drive: Option<i64>, copies: &[CopyOnDrive]) -> Bucket {
    let good: Vec<_> = copies.iter().filter(|c| c.verdict == Verdict::Match).collect();
    let mut separate: Vec<i64> = match original_drive {
        Some(o) => good.iter().filter_map(|c| c.drive).filter(|d| *d != o).collect(),
        None => vec![],
    };
    separate.sort_unstable();
    separate.dedup();
    match separate.len() {
        0 if !good.is_empty() => Bucket::SameDrive,
        0 if copies.iter().any(|c| c.verdict == Verdict::Unverified) => Bucket::Unverified,
        0 if copies.iter().any(|c| c.verdict == Verdict::Outdated) => Bucket::Outdated,
        0 => Bucket::None,
        1 => Bucket::One,
        _ => Bucket::Many,
    }
}

/// The most important thing wrong with a file, if anything.
pub fn issue(original_state: &str, original_drift: Option<&str>, copies: &[CopyOnDrive]) -> Option<&'static str> {
    match (original_state, original_drift) {
        ("missing", _) => return Some("original_missing"),
        ("unreadable", _) => return Some("original_unreadable"),
        ("cloud_only", _) => return Some("original_cloud_only"),
        ("changing", _) => return Some("original_changing"),
        (_, Some("silent")) => return Some("original_unexplained"),
        (_, Some("older")) => return Some("original_older"),
        (_, Some("emptied")) => return Some("original_emptied"),
        _ => {}
    }
    let has = |v: Verdict| copies.iter().any(|c| c.verdict == v);
    if has(Verdict::Damaged) {
        Some("copy_damaged")
    } else if has(Verdict::Unreadable) {
        Some("copy_unreadable")
    } else if has(Verdict::Undetermined) {
        Some("undetermined")
    } else if has(Verdict::Diverged) {
        Some("copy_diverged")
    } else if has(Verdict::Missing) {
        Some("copy_missing")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: Hash = [1; 32];
    const B: Hash = [2; 32];
    const C: Hash = [3; 32];
    fn seen(hash: Hash, size: i64, mtime_ns: i64) -> Seen {
        Seen { hash, size, mtime_ns }
    }

    #[test]
    fn original_changes() {
        use OriginalChange::*;
        let r = Some(seen(A, 10, 100));
        assert_eq!(original(None, seen(A, 10, 100)), FirstSeen);
        assert_eq!(original(r, seen(A, 10, 999)), Same, "a new timestamp alone is not a change");
        assert_eq!(original(r, seen(B, 12, 200)), Edited);
        assert_eq!(original(r, seen(B, 10, 100)), Unexplained);
        assert_eq!(original(r, seen(B, 11, 100)), Unexplained);
        assert_eq!(original(r, seen(B, 10, 50)), Older);
        assert_eq!(original(r, seen(B, 0, 200)), Emptied);
    }

    fn ev(hash: Hash, d: Option<Drift>) -> CopyEvidence<'static> {
        CopyEvidence { state: "present", hash: Some(hash), read: true, drift: d, current: A, user_chose_current: false }
    }
    #[test]
    fn copy_verdicts() {
        assert_eq!(copy(&ev(A, None), |_| false), Verdict::Match);
        assert_eq!(copy(&ev(B, None), |h| *h == B), Verdict::Outdated);
        assert_eq!(copy(&ev(C, Some(Drift::Silent)), |_| false), Verdict::Damaged);
        assert_eq!(copy(&ev(C, Some(Drift::Written)), |_| false), Verdict::Diverged);
        assert_eq!(copy(&ev(C, None), |_| false), Verdict::Undetermined, "no baseline, no guess");
        assert_eq!(copy(&CopyEvidence { read: false, ..ev(A, None) }, |_| false), Verdict::Unverified, "listed is not verified");
        assert_eq!(copy(&CopyEvidence { user_chose_current: true, ..ev(C, None) }, |_| false), Verdict::SetAside);
        assert_eq!(copy(&CopyEvidence { state: "unreadable", ..ev(A, None) }, |_| false), Verdict::Unreadable);
    }

    #[test]
    fn drift_needs_an_earlier_match() {
        let b = seen(A, 10, 100);
        assert_eq!(drift(Some((b, true)), seen(B, 10, 100), None), Some(Drift::Silent));
        assert_eq!(drift(Some((b, true)), seen(B, 10, 200), None), Some(Drift::Written));
        assert_eq!(drift(Some((b, false)), seen(B, 10, 100), None), None);
        assert_eq!(drift(None, seen(B, 10, 100), None), None);
        assert_eq!(drift(Some((seen(B, 10, 100), false)), seen(B, 10, 100), Some(Drift::Silent)), Some(Drift::Silent), "re-reading the same damage keeps the finding");
    }

    fn on(verdict: Verdict, drive: Option<i64>) -> CopyOnDrive {
        CopyOnDrive { verdict, drive }
    }
    #[test]
    fn protection_counts_physical_drives() {
        use Verdict::*;
        assert_eq!(protection(Some(1), &[]), Bucket::None);
        assert_eq!(protection(Some(1), &[on(Match, Some(1))]), Bucket::SameDrive);
        assert_eq!(protection(Some(1), &[on(Match, Some(2)), on(Match, Some(2))]), Bucket::One, "two partitions of drive 2");
        assert_eq!(protection(Some(1), &[on(Match, Some(2)), on(Match, Some(3))]), Bucket::Many);
        assert_eq!(protection(Some(1), &[on(Match, None)]), Bucket::SameDrive, "unknown hardware never counts as separate");
        assert_eq!(protection(None, &[on(Match, Some(2))]), Bucket::SameDrive);
        assert_eq!(protection(Some(1), &[on(Damaged, Some(2)), on(Undetermined, Some(3))]), Bucket::None);
        assert_eq!(protection(Some(1), &[on(Unverified, Some(2)), on(Outdated, Some(3))]), Bucket::Unverified);
    }
}
