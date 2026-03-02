//! Restore tests. A few files are really restored into a private temporary folder, read back,
//! compared with their recorded hash, and deleted. The result lists exactly which files were
//! tested; it never speaks for the others.
use crate::db::{self, Event};
use crate::engine::{Run, Settings};
use crate::error::{Error, Kind, Result, explain_io};
use crate::hash::{self, ReadOutcome, StreamError};
use crate::managed::{self, ReadBack, Want};
use crate::paths;
use crate::place::Place;
use crate::util::{files, hex, human_bytes, now_ms};
use crate::{restore, status};
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct Candidate {
    pub file: i64,
    pub stored: Option<i64>,
    pub path: String,
    pub size: i64,
    pub hash: Option<[u8; 32]>,
    pub tested_at: Option<i64>,
    /// When this version first appeared.
    pub since: i64,
    pub current: bool,
    pub snapshot: String,
}

/// Picks a mix of recently changed files, older versions, and files that have waited longest.
/// Returns indexes with the reason each was chosen, plus how many were too large to include.
pub fn choose(c: &[Candidate], count: usize, max_bytes: i64, seed: u64) -> (Vec<(usize, &'static str)>, usize) {
    let mix = |i: usize| {
        let mut h = blake3::Hasher::new();
        h.update(&seed.to_le_bytes()).update(&c[i].file.to_le_bytes()).update(&c[i].stored.unwrap_or(0).to_le_bytes());
        u64::from_le_bytes(h.finalize().as_bytes()[..8].try_into().unwrap())
    };
    let too_large = c.iter().filter(|x| x.size > max_bytes).count();
    let mut idx: Vec<usize> = (0..c.len()).filter(|i| c[*i].size <= max_bytes).collect();
    idx.sort_by_key(|i| mix(*i));
    let order = |key: &dyn Fn(usize) -> i64, keep: &dyn Fn(usize) -> bool| {
        let mut v: Vec<usize> = idx.iter().copied().filter(|i| keep(*i)).collect();
        v.sort_by_key(|i| key(*i)); // stable, so ties stay shuffled
        v
    };
    let recent = order(&|i| -c[i].since, &|i| c[i].current && c[i].tested_at.is_none_or(|t| t < c[i].since));
    let old = order(&|i| c[i].tested_at.unwrap_or(0), &|i| !c[i].current);
    let waiting = order(&|i| c[i].tested_at.unwrap_or(0), &|_| true);
    let mut out: Vec<(usize, &'static str)> = vec![];
    let mut bytes = 0;
    let mut take = |from: &[usize], n: usize, why: &'static str, out: &mut Vec<(usize, &'static str)>| {
        let mut got = 0;
        for i in from {
            if got == n || out.len() == count {
                break;
            }
            if bytes + c[*i].size > max_bytes || out.iter().any(|o| o.0 == *i) {
                continue;
            }
            bytes += c[*i].size;
            out.push((*i, why));
            got += 1;
        }
    };
    take(&recent, count.div_ceil(3), "recently changed", &mut out);
    take(&old, count / 5, "older version", &mut out);
    take(&waiting, count, "waited longest", &mut out);
    (out, too_large)
}

fn candidates(run: &Run, p: &Place) -> Result<Vec<Candidate>> {
    let sql = if p.role == "managed" {
        "SELECT s.file_id,s.id,s.path,s.size,s.hash,s.tested_at,s.first_time,c.stored_id=s.id,s.last_snapshot
         FROM stored s JOIN files f ON f.id=s.file_id JOIN copies c ON c.file_id=s.file_id AND c.place_id=s.place_id WHERE s.place_id=? AND f.retired_at IS NULL"
    } else {
        "SELECT c.file_id,NULL,c.path,c.size,c.hash,c.tested_at,COALESCE((SELECT v.recorded_at FROM versions v WHERE v.file_id=c.file_id AND v.hash=c.hash ORDER BY v.id DESC LIMIT 1),f.first_seen),c.verdict='match',''
         FROM copies c JOIN files f ON f.id=c.file_id WHERE c.place_id=? AND f.origin='source' AND f.retired_at IS NULL AND c.verdict IN('match','outdated')"
    };
    let mut st = run.db.prepare(sql)?;
    Ok(st
        .query_map([p.id], |r| {
            Ok(Candidate {
                file: r.get(0)?,
                stored: r.get(1)?,
                path: r.get(2)?,
                size: r.get(3)?,
                hash: db::hash_col(r, 4)?,
                tested_at: r.get(5)?,
                since: r.get(6)?,
                current: r.get(7)?,
                snapshot: r.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

struct Tested {
    result: &'static str,
    actual: Option<[u8; 32]>,
    note: Option<String>,
}

pub fn run(run: &mut Run, p: &Place) -> Result<(String, String, Value)> {
    let root = p.locate(&*run.eng.probe)?;
    let set = Settings::load(&run.db)?;
    let all = candidates(run, p)?;
    if all.is_empty() {
        return Err(Error::failed(format!("There is nothing in {} to test yet. {}", p.name, if p.role == "managed" { "Back up first." } else { "Check the folder first." })));
    }
    let seed = u64::from_le_bytes(crate::util::random_bytes());
    let (picked, too_large) = choose(&all, set.drill_files as usize, set.drill_mb * 1_000_000, seed);
    if picked.is_empty() {
        return Err(Error::failed(format!(
            "Every file in {} is larger than the restore test limit of {}. Raise the limit in Settings.",
            p.name,
            human_bytes(set.drill_mb * 1_000_000)
        )));
    }
    let bytes: i64 = picked.iter().map(|x| all[x.0].size).sum();
    if let Some(free) = run.eng.probe.free_space(&run.eng.data)
        && bytes + 200_000_000 > free
    {
        return Err(Error::new(
            Kind::NoSpace,
            format!("A restore test needs {} of temporary space on this computer, and only {} is free. Nothing was tested.", human_bytes(bytes + 200_000_000), human_bytes(free)),
        ));
    }
    run.db.execute(
        "INSERT INTO drills(place_id,job_id,started_at,state,eligible,too_large) VALUES(?,?,?,'running',?,?)",
        params![p.id, run.job, now_ms(), all.len() as i64, too_large as i64],
    )?;
    let drill = run.db.last_insert_rowid();
    run.phase("restoring")?;
    run.totals(picked.len() as i64, bytes, 0, 0)?;
    let sandbox = restore::temp_dir(run, &run.eng.data.join("sandbox"))?;
    let tested = if p.role == "managed" { from_backup(run, p, &root, &all, &picked, &sandbox, drill) } else { from_mirror(run, p, &root, &all, &picked, &sandbox, drill) };
    let cleaned = restore::remove_temp(&run.db, &sandbox);
    let count = |r: &str| -> Result<i64> { Ok(run.db.query_row("SELECT COUNT(*) FROM drill_files WHERE drill_id=? AND result=?", params![drill, r], |r| r.get(0))?) };
    let (pass, fail, unsure) = (count("passed")?, count("failed")?, count("inconclusive")?);
    let state = if tested.is_ok() { "done" } else { "interrupted" };
    run.db.execute(
        "UPDATE drills SET finished_at=?,state=?,passed=?,failed=?,inconclusive=?,bytes=?,cleaned=? WHERE id=?",
        params![now_ms(), state, pass, fail, unsure, bytes, cleaned, drill],
    )?;
    if !cleaned {
        db::log(
            &run.db,
            Event {
                level: "caution",
                kind: "cleanup",
                place: Some(p.id),
                job: Some(run.job),
                msg: "The temporary copies from a restore test could not be removed yet. Backproof will try again when it next starts.".into(),
                ..Default::default()
            },
        )?;
    }
    tested?;
    status::evaluate(&mut run.db, p.source_id, Some(run.job))?;
    let n = pass + fail + unsure;
    let level = if fail > 0 {
        "problem"
    } else if unsure > 0 {
        "caution"
    } else {
        "good"
    };
    let mut msg = format!("Restore test of {}: {pass} of {} restored and matched exactly.", p.name, files(n));
    if fail > 0 {
        msg += &format!(" {fail} failed.");
    }
    if unsure > 0 {
        msg += &format!(" {unsure} could not be judged.");
    }
    if (n as usize) < all.len() {
        msg += &format!(" This tested {n} of {} stored versions; it says nothing about the rest.", all.len());
    }
    Ok((level.into(), msg, json!({"drill": drill, "passed": pass, "failed": fail, "inconclusive": unsure, "eligible": all.len(), "too_large": too_large, "bytes": bytes})))
}

fn save(run: &mut Run, drill: i64, seq: usize, c: &Candidate, why: &str, t: Tested) -> Result<()> {
    run.db.execute(
        "INSERT INTO drill_files(drill_id,seq,file_id,stored_id,path,size,why,expected,actual,result,note,at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
        params![drill, seq as i64, c.file, c.stored, c.path, c.size, why, c.hash.map(|h| h.to_vec()), t.actual.map(|h| h.to_vec()), t.result, t.note, now_ms()],
    )?;
    if t.result == "failed" {
        db::log(
            &run.db,
            Event {
                level: "problem",
                kind: "drill_file_failed",
                file: Some(c.file),
                job: Some(run.job),
                msg: format!("“{}” failed its restore test. {}", c.path, t.note.unwrap_or_default()),
                detail: Some(json!({"recorded_blake3": c.hash.map(|h| hex(&h)), "restored_blake3": t.actual.map(|h| hex(&h))})),
                ..Default::default()
            },
        )?;
    }
    run.advance(1, c.size)
}

fn from_backup(run: &mut Run, p: &Place, root: &Path, all: &[Candidate], picked: &[(usize, &'static str)], sandbox: &Path, drill: i64) -> Result<()> {
    let restic = managed::engine_for(run, root)?;
    let mut by_snap: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (n, (i, _)) in picked.iter().enumerate() {
        by_snap.entry(&all[*i].snapshot).or_default().push(n);
    }
    for (snap, ns) in by_snap {
        run.ctl.check()?;
        let wants: Vec<Want> = ns.iter().map(|n| &all[picked[*n].0]).map(|c| Want { stored: c.stored.unwrap(), path: c.path.clone(), size: c.size }).collect();
        run.current(&wants[0].path);
        let results = managed::restore_and_hash(run, &restic, p, snap, &wants, sandbox, &mut |_, _, _| Ok(()))?;
        for (n, (w, r)) in ns.iter().zip(results) {
            let (i, why) = picked[*n];
            let actual = r.as_ref().ok().copied();
            let t = match managed::record_read_back(&run.db, w.stored, r, true, now_ms())? {
                ReadBack::Same => Tested {
                    result: "passed",
                    actual,
                    note: all[i].hash.is_none().then(|| "Restored cleanly. Its hash was not known before, so it is recorded from this test.".into()),
                },
                ReadBack::Different(_) => Tested { result: "failed", actual, note: Some("The restored contents differ from what was recorded.".into()) },
                ReadBack::Unreadable(m) => Tested { result: "failed", actual: None, note: Some(m) },
            };
            save(run, drill, *n, &all[i], why, t)?;
        }
    }
    Ok(())
}

fn from_mirror(run: &mut Run, p: &Place, root: &Path, all: &[Candidate], picked: &[(usize, &'static str)], sandbox: &Path, drill: i64) -> Result<()> {
    for (n, (i, why)) in picked.iter().enumerate() {
        let c = &all[*i];
        run.current(&c.path);
        let t = copy_and_compare(run, p, root, c, &sandbox.join(format!("{n}")))?;
        save(run, drill, n, c, why, t)?;
    }
    Ok(())
}

fn copy_and_compare(run: &mut Run, p: &Place, root: &Path, c: &Candidate, to: &Path) -> Result<Tested> {
    let now = now_ms();
    let from = paths::safe_join(root, &c.path)?;
    let gone = |run: &mut Run, e: std::io::Error| -> Result<Tested> {
        run.must_be_present(p, root)?;
        let why = explain_io(&e);
        if e.kind() == std::io::ErrorKind::NotFound {
            return Ok(Tested { result: "inconclusive", actual: None, note: Some("The copy is no longer at this path. Check the folder again to update its record.".into()) });
        }
        run.db.execute("UPDATE copies SET state='unreadable',tested_at=NULL,note=? WHERE file_id=? AND place_id=?", params![why, c.file, p.id])?;
        Ok(Tested { result: "failed", actual: None, note: Some(why) })
    };
    let mut src = match hash::open_read(&from) {
        Ok(f) => f,
        Err(e) => return gone(run, e),
    };
    let stat = hash::stat_of(&src.metadata()?);
    let recorded: (i64, i64) = run.db.query_row("SELECT size,mtime_ns FROM copies WHERE file_id=? AND place_id=?", [c.file, p.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if (stat.size, stat.mtime_ns) != recorded {
        return Ok(Tested { result: "inconclusive", actual: None, note: Some("This copy was modified after its last check, so there is nothing to compare it with yet.".into()) });
    }
    let mut out = std::fs::File::create_new(to)?;
    match hash::hash_stream(&mut src, Some(&mut out), &run.ctl) {
        Ok(_) => {}
        Err(StreamError::Stopped(e)) => return Err(e),
        Err(StreamError::Write(e)) => return Err(e.into()),
        Err(StreamError::Read(e)) => return gone(run, e),
    }
    out.sync_all()?;
    drop(out);
    // Judge the restored file itself, as you would find it after a real recovery.
    let actual = match hash::hash_file(to, &run.ctl) {
        ReadOutcome::Hashed(h, _) => h,
        ReadOutcome::Stopped(e) => return Err(e),
        _ => return Err(Error::failed("The temporary copy could not be read back. This concerns this computer’s disk, not your backup.")),
    };
    let _ = std::fs::remove_file(to);
    if Some(actual) == c.hash {
        run.db.execute("UPDATE copies SET tested_at=?1,checked_at=?1 WHERE file_id=?2 AND place_id=?3", params![now, c.file, p.id])?;
        Ok(Tested { result: "passed", actual: Some(actual), note: None })
    } else {
        run.db.execute("UPDATE copies SET hash=?,drift='silent',checked_at=?,tested_at=NULL WHERE file_id=? AND place_id=?", params![&actual[..], now, c.file, p.id])?;
        Ok(Tested { result: "failed", actual: Some(actual), note: Some("The copy no longer has the contents that were recorded.".into()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn c(file: i64, since: i64, tested: Option<i64>, current: bool, size: i64) -> Candidate {
        Candidate { file, stored: None, path: file.to_string(), size, hash: None, tested_at: tested, since, current, snapshot: String::new() }
    }
    #[test]
    fn mixes_recent_old_and_waiting() {
        let mut v: Vec<_> = (0..100).map(|i| c(i, i, Some(50 + i), true, 10)).collect();
        v.push(c(500, 9999, None, true, 10)); // just changed
        v.push(c(501, 1, None, false, 10)); // a superseded version
        v.push(c(502, 1, None, true, 1_000_000)); // too large
        let (p, large) = choose(&v, 10, 1000, 7);
        assert_eq!((p.len(), large), (10, 1));
        assert!(p.iter().any(|x| v[x.0].file == 500 && x.1 == "recently changed"));
        assert!(p.iter().any(|x| v[x.0].file == 501 && x.1 == "older version"));
        assert!(p.iter().all(|x| v[x.0].file != 502));
        let mut u: Vec<_> = p.iter().map(|x| x.0).collect();
        u.sort();
        u.dedup();
        assert_eq!(u.len(), p.len(), "no file twice");
    }
    #[test]
    fn repeated_drills_reach_every_file() {
        let mut v: Vec<_> = (0..50).map(|i| c(i, 1, None, true, 10)).collect();
        for round in 1..=9 {
            for (i, _) in choose(&v, 6, 1000, round).0 {
                v[i].tested_at = Some(100 + round as i64);
            }
        }
        assert!(v.iter().all(|x| x.tested_at.is_some()));
    }
    #[test]
    fn respects_the_byte_limit() {
        let v: Vec<_> = (0..20).map(|i| c(i, 1, None, true, 400)).collect();
        assert_eq!(choose(&v, 10, 1000, 1).0.len(), 2);
    }
}
