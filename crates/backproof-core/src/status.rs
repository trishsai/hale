//! Turns recorded evidence into each file's protection, and per-drive "what if" answers.
use crate::classify::{self, Bucket, CopyEvidence, CopyOnDrive, Drift, Verdict};
use crate::db::{self, Event};
use crate::error::Result;
use crate::place::{self, Place};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Files grouped by which places hold what. A handful of rows describe millions of files,
/// so any "if this drive failed" question can be answered without touching them again.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Mix {
    pub places: Vec<i64>,
    pub rows: Vec<MixRow>,
    /// place id -> verdict -> count
    pub verdicts: BTreeMap<i64, BTreeMap<String, i64>>,
    pub issues: BTreeMap<String, i64>,
    pub unread: i64,
    pub tested: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MixRow {
    pub good: u64,
    pub unverified: u64,
    pub older: u64,
    pub original_ok: bool,
    pub files: i64,
    pub bytes: i64,
}

#[derive(Debug, Default, Clone, Serialize, PartialEq)]
pub struct WhatIf {
    /// Files whose original is on this drive (or already gone), so they need a copy.
    pub affected: i64,
    pub recoverable: i64,
    /// A verified copy exists, but on hardware that cannot be told apart from this drive.
    pub uncertain: i64,
    pub unverified: i64,
    pub older: i64,
    pub lost: i64,
    /// Originals on other drives, untouched by this failure.
    pub untouched: i64,
    pub recoverable_bytes: i64,
    pub at_risk_bytes: i64,
}

pub fn load_mix(db: &Connection, source: i64) -> Result<Mix> {
    Ok(db::get_setting(db, &format!("mix:{source}"))?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
}

pub fn what_if(places: &[Place], mixes: &HashMap<i64, Mix>, drive: i64) -> WhatIf {
    let mut w = WhatIf::default();
    let by_id: HashMap<i64, &Place> = places.iter().map(|p| (p.id, p)).collect();
    for (source, mix) in mixes {
        let Some(src) = by_id.get(source) else { continue };
        for r in &mix.rows {
            if r.original_ok && src.certain_drive() != Some(drive) && src.drive_id != drive {
                w.untouched += r.files;
                continue;
            }
            w.affected += r.files;
            let any = |mask: u64, f: &dyn Fn(&Place) -> bool| mix.places.iter().enumerate().any(|(i, p)| mask & (1 << i) != 0 && by_id.get(p).is_some_and(|p| f(p)));
            let elsewhere = |p: &Place| p.certain_drive().is_some_and(|d| d != drive);
            let maybe = |p: &Place| p.certain_drive().is_none() && p.drive_id != drive;
            if any(r.good, &elsewhere) {
                w.recoverable += r.files;
                w.recoverable_bytes += r.bytes;
                continue;
            }
            w.at_risk_bytes += r.bytes;
            if any(r.good, &maybe) {
                w.uncertain += r.files;
            } else if any(r.unverified, &|p| elsewhere(p) || maybe(p)) {
                w.unverified += r.files;
            } else if any(r.older, &|p| elsewhere(p) || maybe(p)) {
                w.older += r.files;
            } else {
                w.lost += r.files;
            }
        }
    }
    w
}

struct CopyRow {
    place: i64,
    state: String,
    hash: Option<[u8; 32]>,
    drift: Option<String>,
    checked: Option<i64>,
    tested: Option<i64>,
    verdict: Option<String>,
    path: String,
}
struct FileRow {
    id: i64,
    path: String,
    current: Option<[u8; 32]>,
    chosen: bool,
    size: i64,
    old: (String, Option<String>, Option<i64>, Option<i64>),
    copies: Vec<CopyRow>,
}

/// Re-derives verdicts and protection for every file of one source. Writes only what changed
/// and records an event whenever a copy newly becomes a problem.
pub fn evaluate(db: &mut Connection, source: i64, job: Option<i64>) -> Result<Mix> {
    let places = place::of_source(db, source)?;
    let tx = db.transaction()?;
    let mut mix = Mix { places: places.iter().filter(|p| p.id != source).map(|p| p.id).collect(), ..Default::default() };
    // One bit per copy location; far beyond any realistic number.
    mix.places.truncate(64);
    let by_id: HashMap<i64, &Place> = places.iter().map(|p| (p.id, p)).collect();
    let src_drive = by_id.get(&source).and_then(|p| p.certain_drive());
    let mut rows: HashMap<(u64, u64, u64, bool), (i64, i64)> = HashMap::new();
    let mut logged = 0;
    {
        let mut st = tx.prepare(
            "SELECT f.id,f.path,v.hash,v.reason,COALESCE(v.size,o.size,0),f.bucket,f.issue,f.checked_at,f.tested_at,
                    c.place_id,c.state,c.hash,c.drift,c.checked_at,c.tested_at,c.verdict,c.path
             FROM files f LEFT JOIN versions v ON v.id=f.version_id
             LEFT JOIN copies o ON o.file_id=f.id AND o.place_id=f.source_id
             LEFT JOIN copies c ON c.file_id=f.id
             WHERE f.source_id=? AND f.origin='source' AND f.retired_at IS NULL ORDER BY f.id",
        )?;
        let mut older_q = tx.prepare("SELECT 1 FROM versions WHERE file_id=? AND hash=? LIMIT 1")?;
        let mut set_verdict = tx.prepare("UPDATE copies SET verdict=?,drift=? WHERE file_id=? AND place_id=?")?;
        let mut set_file = tx.prepare("UPDATE files SET bucket=?,issue=?,checked_at=?,tested_at=? WHERE id=?")?;

        let mut finish = |f: FileRow| -> Result<()> {
            let mut original = ("present".to_string(), None::<String>, false);
            let mut on: Vec<CopyOnDrive> = vec![];
            let (mut good, mut unv, mut old) = (0u64, 0u64, 0u64);
            let (mut checked, mut checked_sep, mut tested) = (None::<i64>, None::<i64>, None::<i64>);
            for c in &f.copies {
                if c.place == source {
                    original = (c.state.clone(), c.drift.clone(), c.hash.is_some());
                    continue;
                }
                let Some(p) = by_id.get(&c.place) else { continue };
                let verdict = match f.current {
                    // The original was never readable, so there is nothing to compare with.
                    None => match c.state.as_str() {
                        "present" if c.hash.is_some() => Verdict::Undetermined,
                        "present" => Verdict::Unverified,
                        "missing" => Verdict::Missing,
                        _ => Verdict::Unreadable,
                    },
                    Some(current) => {
                        let e = CopyEvidence {
                            state: &c.state,
                            hash: c.hash,
                            read: c.checked.is_some(),
                            drift: match c.drift.as_deref() {
                                Some("silent") => Some(Drift::Silent),
                                Some("written") => Some(Drift::Written),
                                _ => None,
                            },
                            current,
                            user_chose_current: f.chosen,
                        };
                        let mut err = None;
                        let v = classify::copy(&e, |h| {
                            older_q.exists(params![f.id, &h[..]]).unwrap_or_else(|x| {
                                err = Some(x);
                                false
                            })
                        });
                        if let Some(e) = err {
                            return Err(e.into());
                        }
                        v
                    }
                };
                let drive = p.certain_drive();
                on.push(CopyOnDrive { verdict, drive });
                if let Some(i) = mix.places.iter().position(|x| *x == c.place) {
                    match verdict {
                        Verdict::Match => good |= 1 << i,
                        Verdict::Unverified => unv |= 1 << i,
                        Verdict::Outdated => old |= 1 << i,
                        _ => {}
                    }
                }
                *mix.verdicts.entry(c.place).or_default().entry(verdict.as_str().into()).or_default() += 1;
                if verdict == Verdict::Match {
                    checked = checked.max(c.checked);
                    if drive.is_some() && src_drive.is_some() && drive != src_drive {
                        checked_sep = checked_sep.max(c.checked);
                    }
                    tested = tested.max(c.tested);
                }
                if c.verdict.as_deref() != Some(verdict.as_str()) {
                    let settled = matches!(verdict, Verdict::Match | Verdict::Outdated);
                    set_verdict.execute(params![verdict.as_str(), if settled { None } else { c.drift.clone() }, f.id, c.place])?;
                    if let Some((level, text)) = describe(verdict, &p.name) {
                        logged += 1;
                        if logged <= 2000 {
                            db::log(
                                &tx,
                                Event {
                                    level,
                                    kind: "copy_status",
                                    source: Some(source),
                                    place: Some(c.place),
                                    file: Some(f.id),
                                    job,
                                    msg: format!("“{}”: {text}", f.path),
                                    detail: Some(serde_json::json!({
                                        "copy_path": c.path, "was": c.verdict, "now": verdict.as_str(),
                                        "copy_blake3": c.hash.map(|h| crate::util::hex(&h)),
                                        "recorded_blake3": f.current.map(|h| crate::util::hex(&h)),
                                    })),
                                },
                            )?;
                        }
                    }
                }
            }
            let bucket = classify::protection(src_drive, &on);
            let unread = f.current.is_none() && original.0 == "present" && !original.2;
            let issue = if unread { None } else { classify::issue(&original.0, original.1.as_deref(), &on) };
            let checked = checked_sep.or(checked);
            if unread {
                mix.unread += 1;
            }
            if tested.is_some() {
                mix.tested += 1;
            }
            if let Some(i) = issue {
                *mix.issues.entry(i.into()).or_default() += 1;
            }
            let ok = original.0 == "present" && original.1.is_none() || original.0 == "changing";
            let e = rows.entry((good, unv, old, ok)).or_default();
            e.0 += 1;
            e.1 += f.size;
            let new = (bucket.as_str().to_string(), issue.map(String::from), checked, tested);
            if new != f.old {
                set_file.execute(params![new.0, new.1, new.2, new.3, f.id])?;
            }
            Ok(())
        };

        let mut cur: Option<FileRow> = None;
        let mut q = st.query([source])?;
        while let Some(r) = q.next()? {
            let id: i64 = r.get(0)?;
            if cur.as_ref().map(|c| c.id) != Some(id) {
                if let Some(f) = cur.take() {
                    finish(f)?;
                }
                cur = Some(FileRow {
                    id,
                    path: r.get(1)?,
                    current: db::hash_col(r, 2)?,
                    chosen: r.get::<_, Option<String>>(3)?.as_deref() == Some("accepted"),
                    size: r.get(4)?,
                    old: (r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?),
                    copies: vec![],
                });
            }
            if let Some(place) = r.get::<_, Option<i64>>(9)? {
                cur.as_mut().unwrap().copies.push(CopyRow {
                    place,
                    state: r.get(10)?,
                    hash: db::hash_col(r, 11)?,
                    drift: r.get(12)?,
                    checked: r.get(13)?,
                    tested: r.get(14)?,
                    verdict: r.get(15)?,
                    path: r.get(16)?,
                });
            }
        }
        if let Some(f) = cur.take() {
            finish(f)?;
        }
    }
    mix.rows = rows.into_iter().map(|((good, unverified, older, original_ok), (files, bytes))| MixRow { good, unverified, older, original_ok, files, bytes }).collect();
    db::set_setting(&tx, &format!("mix:{source}"), &serde_json::to_string(&mix)?)?;
    tx.commit()?;
    Ok(mix)
}

fn describe(v: Verdict, place: &str) -> Option<(&'static str, String)> {
    Some(match v {
        Verdict::Damaged => ("problem", format!("the copy in {place} no longer matches what was recorded, although its size and date did not change. It is probably damaged.")),
        Verdict::Diverged => ("caution", format!("the copy in {place} was changed separately from the original.")),
        Verdict::Undetermined => ("caution", format!("the copy in {place} differs from the original, and there is no earlier record that shows which one is right.")),
        Verdict::Unreadable => ("problem", format!("the copy in {place} could not be read.")),
        Verdict::Missing => ("caution", format!("the copy that used to be in {place} is gone.")),
        _ => return None,
    })
}

pub fn bucket_counts(db: &Connection, source: i64) -> Result<BTreeMap<String, i64>> {
    let mut m: BTreeMap<String, i64> = Bucket::ALL.iter().map(|b| (b.as_str().to_string(), 0)).collect();
    let mut st = db.prepare_cached("SELECT bucket,COUNT(*) FROM files WHERE source_id=? AND origin='source' AND retired_at IS NULL GROUP BY bucket")?;
    for r in st.query_map([source], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
        let (k, n) = r?;
        m.insert(k, n);
    }
    Ok(m)
}
