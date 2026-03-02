//! Reads a source or mirror folder. Two phases, both resumable:
//!   list – walk the folder, decide which files need reading, and write them to `queue`;
//!   read – hash queued files, recording results in small transactions.
//! Files whose size and modification time are unchanged are not re-read unless `full`.
use crate::classify::{self, OriginalChange, Seen};
use crate::db::{self, Event};
use crate::engine::Run;
use crate::error::{Error, Result, explain_io};
use crate::hash::{self, ReadOutcome, Stat};
use crate::paths;
use crate::place::Place;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ScanReport {
    pub listed: i64,
    pub read: i64,
    pub unchanged: i64,
    pub first_seen: i64,
    pub edited: i64,
    pub suspicious: i64,
    pub missing: i64,
    pub moved: i64,
    pub unreadable: i64,
    pub changing: i64,
    pub copy_only: i64,
    pub links_skipped: i64,
    pub names_skipped: i64,
    pub folders_unreadable: Vec<String>,
}

struct Found {
    path: String,
    stat: Stat,
    cloud: bool,
}
enum Outcome {
    Read([u8; 32], Stat),
    Unreadable(String),
    Changing,
    Vanished,
}

/// `step` separates scans that share one job (a backup scans its source first).
pub fn scan(run: &mut Run, place: &Place, step: &str) -> Result<ScanReport> {
    let root = place.locate(&*run.eng.probe)?;
    let state_key = format!("scan:{}:{}", run.job, step);
    let mut rep: ScanReport = db::get_setting(&run.db, &state_key)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let listed = db::get_setting(&run.db, &format!("{state_key}:listed"))?.is_some();
    if !listed {
        rep = ScanReport::default();
        run.db.execute("DELETE FROM queue WHERE job_id=?", [run.job])?;
        run.phase("listing")?;
        list(run, place, &root, &mut rep)?;
        run.must_be_present(place, &root)?;
        let tx = run.db.transaction()?;
        db::set_setting(&tx, &state_key, &serde_json::to_string(&rep)?)?;
        db::set_setting(&tx, &format!("{state_key}:listed"), "1")?;
        tx.commit()?;
    }
    let (n, b): (i64, i64) = run.db.query_row("SELECT COUNT(*),COALESCE(SUM(size),0) FROM queue WHERE job_id=?", [run.job], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let (dn, dbytes): (i64, i64) = run.db.query_row("SELECT COUNT(*),COALESCE(SUM(size),0) FROM queue WHERE job_id=? AND done=1", [run.job], |r| Ok((r.get(0)?, r.get(1)?)))?;
    run.phase("reading")?;
    run.totals(n, b, dn, dbytes)?;
    read(run, place, &root, &mut rep, &state_key)?;
    run.phase("comparing")?;
    finalise(run, place, &root, &mut rep)?;
    let tx = run.db.transaction()?;
    tx.execute("DELETE FROM queue WHERE job_id=?", [run.job])?;
    tx.execute("DELETE FROM settings WHERE key IN(?,?)", params![state_key, format!("{state_key}:listed")])?;
    let now = crate::util::now_ms();
    tx.execute("UPDATE places SET last_check_at=? WHERE id=?", params![now, place.id])?;
    if run.full {
        tx.execute("UPDATE places SET last_full_at=? WHERE id=?", params![now, place.id])?;
    }
    tx.commit()?;
    crate::status::evaluate(&mut run.db, place.source_id, Some(run.job))?;
    Ok(rep)
}

fn list(run: &mut Run, place: &Place, root: &Path, rep: &mut ScanReport) -> Result<()> {
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    let mut batch: Vec<Found> = vec![];
    let mut seq = 0i64;
    while let Some(dir) = stack.pop() {
        run.ctl.check()?;
        let entries = match std::fs::read_dir(&dir).and_then(|d| d.collect::<std::io::Result<Vec<_>>>()) {
            Ok(e) => e,
            Err(e) => {
                run.must_be_present(place, root)?;
                // Files below an unreadable folder keep their last known state.
                let rel = paths::rel_string(root, &dir).unwrap_or_default();
                db::log(
                    &run.db,
                    Event {
                        level: "problem",
                        kind: "folder_unreadable",
                        source: Some(place.source_id),
                        place: Some(place.id),
                        job: Some(run.job),
                        msg: format!("The folder “{}” in {} could not be opened. {}", if rel.is_empty() { "/" } else { &rel }, place.name, explain_io(&e)),
                        ..Default::default()
                    },
                )?;
                rep.folders_unreadable.push(rel);
                continue;
            }
        };
        let mut subdirs = vec![];
        for e in entries {
            let name = e.file_name();
            if paths::is_excluded(&name.to_string_lossy()) {
                continue;
            }
            // `DirEntry::metadata` does not follow links.
            let Ok(m) = e.metadata() else { continue };
            let p = e.path();
            if m.file_type().is_symlink() {
                rep.links_skipped += 1;
            } else if m.is_dir() {
                subdirs.push(p);
            } else if m.is_file() {
                match paths::rel_string(root, &p) {
                    Some(path) => batch.push(Found { path, stat: hash::stat_of(&m), cloud: hash::is_cloud_only(&m) }),
                    None => rep.names_skipped += 1,
                }
            }
        }
        // Reverse so folders are visited, and later read, in name order.
        subdirs.sort_by(|a, b| b.cmp(a));
        stack.append(&mut subdirs);
        if batch.len() >= 1000 {
            record_listing(run, place, &mut batch, &mut seq, rep)?;
        }
    }
    record_listing(run, place, &mut batch, &mut seq, rep)?;
    if rep.names_skipped > 0 {
        db::log(
            &run.db,
            Event {
                level: "caution",
                kind: "names_skipped",
                source: Some(place.source_id),
                place: Some(place.id),
                job: Some(run.job),
                msg: format!("{} in {} could not be tracked because their names are not valid text.", crate::util::files(rep.names_skipped), place.name),
                ..Default::default()
            },
        )?;
    }
    Ok(())
}

fn record_listing(run: &mut Run, place: &Place, batch: &mut Vec<Found>, seq: &mut i64, rep: &mut ScanReport) -> Result<()> {
    batch.sort_by(|a, b| a.path.cmp(&b.path));
    let (job, full, now) = (run.job, run.full, crate::util::now_ms());
    let is_source = place.role == "source";
    let ignore_case = !place.case_sensitive || !run.source_case_sensitive;
    let tx = run.db.transaction()?;
    for f in batch.drain(..) {
        rep.listed += 1;
        let Some(file) = find_or_add_file(&tx, place, &f, job, ignore_case, now)? else {
            rep.copy_only += 1;
            continue;
        };
        let prior: Option<(String, Option<Vec<u8>>, i64, i64)> = tx
            .prepare_cached("SELECT state,hash,size,mtime_ns FROM copies WHERE file_id=? AND place_id=?")?
            .query_row([file, place.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .optional()?;
        if f.cloud {
            upsert_seen(&tx, file, place.id, &f, job, now)?;
            tx.prepare_cached("UPDATE copies SET state='cloud_only',note='Stored in a cloud service, not on this drive.' WHERE file_id=? AND place_id=?")?
                .execute([file, place.id])?;
            continue;
        }
        let unchanged = matches!(&prior, Some((s, Some(_), size, mt)) if s == "present" && *size == f.stat.size && *mt == f.stat.mtime_ns);
        upsert_seen(&tx, file, place.id, &f, job, now)?;
        if unchanged && !full {
            rep.unchanged += 1;
        } else {
            *seq += 1;
            tx.prepare_cached("INSERT INTO queue(job_id,seq,file_id,path,size) VALUES(?,?,?,?,?)")?.execute(params![job, *seq, file, f.path, f.stat.size])?;
        }
    }
    tx.commit()?;
    let _ = is_source;
    run.listed(rep.listed)?;
    Ok(())
}

fn upsert_seen(tx: &Transaction, file: i64, place: i64, f: &Found, job: i64, now: i64) -> Result<()> {
    // Size and time are updated only when contents are read, so an interrupted scan
    // can never make a changed file look unchanged.
    tx.prepare_cached(
        "INSERT INTO copies(file_id,place_id,path,state,size,mtime_ns,seen_job,seen_at) VALUES(?,?,?,'present',?,0,?,?)
         ON CONFLICT(file_id,place_id) DO UPDATE SET path=excluded.path,seen_job=excluded.seen_job,seen_at=excluded.seen_at",
    )?
    .execute(params![file, place, f.path, f.stat.size, job, now])?;
    Ok(())
}

/// Matches a listed path to a known file. `None` means the file exists only in this copy.
fn find_or_add_file(tx: &Transaction, place: &Place, f: &Found, job: i64, ignore_case: bool, now: i64) -> Result<Option<i64>> {
    let (key, fold) = (paths::key(&f.path), paths::fold(&f.path));
    let src = place.source_id;
    let exact: Option<(i64, String, Option<i64>)> = tx
        .prepare_cached("SELECT id,origin,retired_at FROM files WHERE source_id=? AND key=?")?
        .query_row(params![src, key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    if place.role == "source" {
        if let Some((id, origin, retired)) = exact {
            if origin != "source" || retired.is_some() {
                tx.execute("UPDATE files SET origin='source',retired_at=NULL,path=? WHERE id=?", params![f.path, id])?;
            }
            return Ok(Some(id));
        }
        if ignore_case {
            // Renamed only by letter case, on a file system that ignores case.
            let ids = by_fold(tx, src, &fold)?;
            if let [id] = ids[..] {
                tx.execute("UPDATE files SET key=?,path=?,origin='source',retired_at=NULL WHERE id=?", params![key, f.path, id])?;
                return Ok(Some(id));
            }
        }
        tx.prepare_cached("INSERT INTO files(source_id,key,fold,path,first_seen) VALUES(?,?,?,?,?)")?.execute(params![src, key, fold, f.path, now])?;
        return Ok(Some(tx.last_insert_rowid()));
    }
    if let Some((id, origin, _)) = &exact {
        if origin == "source" {
            return Ok(Some(*id));
        }
    } else {
        let taken = |id: i64| -> Result<bool> {
            Ok(tx.prepare_cached("SELECT 1 FROM copies WHERE file_id=? AND place_id=? AND seen_job=? AND path<>?")?.exists(params![id, place.id, job, f.path])?)
        };
        // The original was moved or renamed, but this copy still has the old path.
        let by_path: Option<i64> = tx
            .prepare_cached("SELECT c.file_id FROM copies c JOIN files f ON f.id=c.file_id WHERE c.place_id=? AND c.path=? AND f.origin='source'")?
            .query_row(params![place.id, f.path], |r| r.get(0))
            .optional()?;
        if let Some(id) = by_path
            && !taken(id)?
        {
            return Ok(Some(id));
        }
        if ignore_case
            && let [id] = by_fold(tx, src, &fold)?[..]
            && !taken(id)?
        {
            return Ok(Some(id));
        }
    }
    let id = match exact {
        Some((id, ..)) => id,
        None => {
            tx.prepare_cached("INSERT INTO files(source_id,key,fold,path,origin,first_seen) VALUES(?,?,?,?,'copy_only',?)")?.execute(params![src, key, fold, f.path, now])?;
            tx.last_insert_rowid()
        }
    };
    upsert_seen(tx, id, place.id, f, job, now)?;
    Ok(None)
}
fn by_fold(tx: &Transaction, src: i64, fold: &str) -> Result<Vec<i64>> {
    let mut st = tx.prepare_cached("SELECT id FROM files WHERE source_id=? AND fold=? AND origin='source' LIMIT 2")?;
    Ok(st.query_map(params![src, fold], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
}

fn read(run: &mut Run, place: &Place, root: &Path, rep: &mut ScanReport, state_key: &str) -> Result<()> {
    loop {
        let batch: Vec<(i64, i64, String, i64)> = {
            let mut st = run.db.prepare_cached("SELECT seq,file_id,path,size FROM queue WHERE job_id=? AND done=0 ORDER BY seq LIMIT 256")?;
            st.query_map([run.job], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?
        };
        if batch.is_empty() {
            return Ok(());
        }
        let mut pending: Vec<(i64, i64, String, i64, Outcome)> = vec![];
        let mut last = Instant::now();
        let mut stop: Option<Error> = None;
        for (seq, file, path, size) in batch {
            run.current(&path);
            let out = read_one(run, place, root, &path);
            match out {
                Ok(o) => pending.push((seq, file, path, size, o)),
                Err(e) => {
                    stop = Some(e);
                    break;
                }
            }
            if last.elapsed() > Duration::from_secs(1) || pending.len() >= 128 {
                record_reads(run, place, &mut pending, rep, state_key)?;
                last = Instant::now();
            }
        }
        record_reads(run, place, &mut pending, rep, state_key)?;
        if let Some(e) = stop {
            return Err(e);
        }
    }
}

fn read_one(run: &Run, place: &Place, root: &Path, rel: &str) -> Result<Outcome> {
    run.ctl.check()?;
    let full = paths::safe_join(root, rel)?;
    if paths::passes_through_link(root, &full) {
        return Ok(Outcome::Vanished);
    }
    Ok(match hash::hash_file(&full, &run.ctl) {
        ReadOutcome::Hashed(h, s) => Outcome::Read(h, s),
        ReadOutcome::Changing => Outcome::Changing,
        ReadOutcome::CloudOnly => Outcome::Unreadable("Stored in a cloud service, not on this drive.".into()),
        ReadOutcome::Stopped(e) => return Err(e),
        ReadOutcome::Io(e) => {
            // An error proves nothing about the file if the whole drive has gone.
            run.must_be_present(place, root)?;
            if e.kind() == std::io::ErrorKind::NotFound { Outcome::Vanished } else { Outcome::Unreadable(explain_io(&e)) }
        }
    })
}

fn record_reads(run: &mut Run, place: &Place, pending: &mut Vec<(i64, i64, String, i64, Outcome)>, rep: &mut ScanReport, state_key: &str) -> Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    let now = crate::util::now_ms();
    let job = run.job;
    let (mut n, mut bytes) = (0, 0);
    let tx = run.db.transaction()?;
    for (seq, file, path, size, out) in pending.drain(..) {
        n += 1;
        bytes += size;
        match out {
            Outcome::Read(h, s) => {
                rep.read += 1;
                if place.role == "source" {
                    source_read(&tx, place, file, &path, h, s, job, now, rep)?;
                } else {
                    copy_read(&tx, place, file, h, s, now)?;
                }
            }
            Outcome::Unreadable(why) => {
                rep.unreadable += 1;
                let was: String = tx.query_row("SELECT state FROM copies WHERE file_id=? AND place_id=?", [file, place.id], |r| r.get(0))?;
                tx.execute("UPDATE copies SET state='unreadable',note=? WHERE file_id=? AND place_id=?", params![why, file, place.id])?;
                if was != "unreadable" && place.role == "source" {
                    db::log(
                        &tx,
                        Event {
                            level: "problem",
                            kind: "original_unreadable",
                            source: Some(place.source_id),
                            place: Some(place.id),
                            file: Some(file),
                            job: Some(job),
                            msg: format!("“{path}” could not be read. {why}"),
                            ..Default::default()
                        },
                    )?;
                }
            }
            Outcome::Changing => {
                rep.changing += 1;
                tx.execute("UPDATE copies SET state='changing',note='It was being changed while Backproof read it.' WHERE file_id=? AND place_id=?", [file, place.id])?;
            }
            // Left unseen, so the final step records it as missing.
            Outcome::Vanished => {
                tx.execute("UPDATE copies SET seen_job=NULL WHERE file_id=? AND place_id=?", [file, place.id])?;
            }
        }
        tx.prepare_cached("UPDATE queue SET done=1 WHERE job_id=? AND seq=?")?.execute([job, seq])?;
    }
    db::set_setting(&tx, state_key, &serde_json::to_string(rep)?)?;
    tx.commit()?;
    run.advance(n, bytes)
}

#[allow(clippy::too_many_arguments)]
fn source_read(tx: &Transaction, place: &Place, file: i64, path: &str, h: [u8; 32], s: Stat, job: i64, now: i64, rep: &mut ScanReport) -> Result<()> {
    let recorded: Option<(i64, Seen)> = tx
        .prepare_cached("SELECT v.id,v.hash,v.size,v.mtime_ns FROM files f JOIN versions v ON v.id=f.version_id WHERE f.id=?")?
        .query_row([file], |r| Ok((r.get(0)?, Seen { hash: db::hash_col(r, 1)?.unwrap_or_default(), size: r.get(2)?, mtime_ns: r.get(3)? })))
        .optional()?;
    let had: (Option<String>, String) = tx.query_row("SELECT drift,state FROM copies WHERE file_id=? AND place_id=?", [file, place.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let seen = Seen { hash: h, size: s.size, mtime_ns: s.mtime_ns };
    let change = classify::original(recorded.map(|r| r.1), seen);
    match change {
        OriginalChange::FirstSeen | OriginalChange::Edited => {
            let reason = if change == OriginalChange::Edited { "edited" } else { "first_seen" };
            add_version(tx, file, seen, reason, now)?;
            if change == OriginalChange::Edited { rep.edited += 1 } else { rep.first_seen += 1 }
        }
        OriginalChange::Same => {
            tx.prepare_cached("UPDATE versions SET confirmed_at=?,mtime_ns=? WHERE id=?")?.execute(params![now, s.mtime_ns, recorded.unwrap().0])?;
        }
        _ => {
            rep.suspicious += 1;
            if had.0 != change.drift().map(String::from) {
                let r = recorded.unwrap().1;
                db::log(
                    tx,
                    Event {
                        level: if change == OriginalChange::Unexplained { "problem" } else { "caution" },
                        kind: "original_suspicious",
                        source: Some(place.source_id),
                        place: Some(place.id),
                        file: Some(file),
                        job: Some(job),
                        msg: match change {
                            OriginalChange::Unexplained => format!(
                                "“{path}” has different contents, but its modification date did not change. Normal saving does not do this, so the change was not accepted."
                            ),
                            OriginalChange::Older => format!("“{path}” was replaced by something with an older date. The change was not accepted until you review it."),
                            _ => format!("“{path}” is now empty. The change was not accepted until you review it."),
                        },
                        detail: Some(serde_json::json!({
                            "recorded_blake3": crate::util::hex(&r.hash), "recorded_size": r.size, "recorded_mtime_ns": r.mtime_ns,
                            "found_blake3": crate::util::hex(&h), "found_size": s.size, "found_mtime_ns": s.mtime_ns,
                        })),
                    },
                )?;
            }
        }
    }
    if had.0.is_some() && change.drift().is_none() || had.1 == "missing" {
        db::log(
            tx,
            Event {
                level: "info",
                kind: "original_restored",
                source: Some(place.source_id),
                place: Some(place.id),
                file: Some(file),
                job: Some(job),
                msg: format!("“{path}” is present and accepted again."),
                ..Default::default()
            },
        )?;
    }
    tx.prepare_cached("UPDATE copies SET state='present',hash=?,size=?,mtime_ns=?,drift=?,checked_at=?,note=NULL WHERE file_id=? AND place_id=?")?.execute(params![
        &h[..],
        s.size,
        s.mtime_ns,
        change.drift(),
        now,
        file,
        place.id
    ])?;
    Ok(())
}

pub fn add_version(tx: &Transaction, file: i64, s: Seen, reason: &str, now: i64) -> Result<i64> {
    tx.prepare_cached("INSERT INTO versions(file_id,hash,size,mtime_ns,recorded_at,confirmed_at,reason) VALUES(?,?,?,?,?,?,?)")?.execute(params![
        file,
        &s.hash[..],
        s.size,
        s.mtime_ns,
        now,
        now,
        reason
    ])?;
    let id = tx.last_insert_rowid();
    tx.prepare_cached("UPDATE files SET version_id=? WHERE id=?")?.execute([id, file])?;
    Ok(id)
}

fn copy_read(tx: &Transaction, place: &Place, file: i64, h: [u8; 32], s: Stat, now: i64) -> Result<()> {
    type Row = (Option<[u8; 32]>, i64, i64, Option<String>, Option<String>);
    let (ph, psize, pm, pdrift, verdict): Row = tx
        .prepare_cached("SELECT hash,size,mtime_ns,drift,verdict FROM copies WHERE file_id=? AND place_id=?")?
        .query_row([file, place.id], |r| Ok((db::hash_col(r, 0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
    let seen = Seen { hash: h, size: s.size, mtime_ns: s.mtime_ns };
    let before = ph.map(|hash| (Seen { hash, size: psize, mtime_ns: pm }, matches!(verdict.as_deref(), Some("match" | "outdated"))));
    let prior = match pdrift.as_deref() {
        Some("silent") => Some(classify::Drift::Silent),
        Some("written") => Some(classify::Drift::Written),
        _ => None,
    };
    let drift = classify::drift(before, seen, prior).map(|d| if d == classify::Drift::Silent { "silent" } else { "written" });
    tx.prepare_cached(
        "UPDATE copies SET state='present',tested_at=CASE WHEN hash=?1 THEN tested_at END,hash=?1,size=?2,mtime_ns=?3,drift=?4,checked_at=?5,note=NULL WHERE file_id=?6 AND place_id=?7",
    )?
    .execute(params![&h[..], s.size, s.mtime_ns, drift, now, file, place.id])?;
    Ok(())
}

fn finalise(run: &mut Run, place: &Place, root: &Path, rep: &mut ScanReport) -> Result<()> {
    run.must_be_present(place, root)?;
    let gone: Vec<(i64, String, String, Option<[u8; 32]>, i64)> = {
        let mut st = run.db.prepare(
            "SELECT c.file_id,c.path,f.origin,v.hash,COALESCE(v.size,0) FROM copies c JOIN files f ON f.id=c.file_id LEFT JOIN versions v ON v.id=f.version_id
             WHERE c.place_id=? AND c.state NOT IN('missing','moved') AND (c.seen_job IS NULL OR c.seen_job<>?) AND f.retired_at IS NULL",
        )?;
        st.query_map([place.id, run.job], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, db::hash_col(r, 3)?, r.get(4)?)))?.collect::<rusqlite::Result<_>>()?
    };
    let hidden = |p: &str| rep.folders_unreadable.iter().any(|d| d.is_empty() || p.strip_prefix(d.as_str()).is_some_and(|r| r.starts_with('/')));
    let started = run.started;
    let job = run.job;
    let is_source = place.role == "source";
    let mut missing = vec![];
    for g in gone {
        if hidden(&g.1) || std::fs::symlink_metadata(paths::safe_join(root, &g.1)?).is_ok_and(|m| m.is_file()) && !case_only(run, place, &g.1)? {
            continue;
        }
        missing.push(g);
    }
    // Check again now: if the drive vanished during the loop, none of this is evidence.
    run.must_be_present(place, root)?;
    let tx = run.db.transaction()?;
    for (file, path, origin, hash, size) in missing {
        if origin == "copy_only" && !is_source {
            tx.execute("DELETE FROM copies WHERE file_id=? AND place_id=?", [file, place.id])?;
            tx.execute("DELETE FROM files WHERE id=? AND NOT EXISTS(SELECT 1 FROM copies WHERE file_id=?)", [file, file])?;
            continue;
        }
        if is_source
            && size > 0
            && let Some(h) = hash
        {
            // A new file with identical contents that appeared in this same scan: a move.
            let new: Option<(i64, String, String, String)> = tx
                .query_row(
                    "SELECT f.id,f.path,f.key,f.fold FROM versions v JOIN files f ON f.version_id=v.id
                         WHERE v.hash=? AND f.source_id=? AND v.reason='first_seen' AND v.recorded_at>=? AND f.id<>?
                           AND NOT EXISTS(SELECT 1 FROM copies c WHERE c.file_id=f.id AND c.place_id<>f.source_id) LIMIT 1",
                    params![&h[..], place.source_id, started, file],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            if let Some((new_id, new_path, key, fold)) = new {
                // Keep the old identity, with its history and copies, under the new path.
                let (size, mt): (i64, i64) = tx.query_row("SELECT size,mtime_ns FROM copies WHERE file_id=? AND place_id=?", [new_id, place.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                tx.execute("DELETE FROM files WHERE id=?", [new_id])?;
                tx.execute("UPDATE files SET path=?,key=?,fold=? WHERE id=?", params![new_path, key, fold, file])?;
                tx.execute(
                    "UPDATE copies SET path=?,state='present',hash=?,size=?,mtime_ns=?,drift=NULL,checked_at=?,seen_job=? WHERE file_id=? AND place_id=?",
                    params![new_path, &h[..], size, mt, crate::util::now_ms(), job, file, place.id],
                )?;
                tx.execute("UPDATE versions SET mtime_ns=? WHERE id=(SELECT version_id FROM files WHERE id=?)", params![mt, file])?;
                rep.moved += 1;
                rep.first_seen -= 1;
                db::log(
                    &tx,
                    Event {
                        level: "info",
                        kind: "moved",
                        source: Some(place.source_id),
                        place: Some(place.id),
                        file: Some(file),
                        job: Some(job),
                        msg: format!("“{path}” was moved to “{new_path}”. The contents are identical."),
                        ..Default::default()
                    },
                )?;
                continue;
            }
        }
        rep.missing += 1;
        tx.execute("UPDATE copies SET state='missing',note=NULL WHERE file_id=? AND place_id=?", [file, place.id])?;
        if is_source && rep.missing <= 2000 {
            db::log(
                &tx,
                Event {
                    level: "caution",
                    kind: "original_missing",
                    source: Some(place.source_id),
                    place: Some(place.id),
                    file: Some(file),
                    job: Some(job),
                    msg: format!("“{path}” is no longer in {}.", place.name),
                    ..Default::default()
                },
            )?;
        }
    }
    if is_source {
        let known = rep.listed + rep.missing;
        let touched = rep.edited + rep.missing + rep.suspicious;
        let unusual = touched >= 50 && touched * 4 >= known;
        tx.execute("UPDATE places SET problem=? WHERE id=?", params![unusual.then(|| format!("mass_change:{touched}")), place.id])?;
        if unusual {
            db::log(
                &tx,
                Event {
                    level: "problem",
                    kind: "mass_change",
                    source: Some(place.source_id),
                    place: Some(place.id),
                    job: Some(job),
                    msg: format!(
                        "{} in {} changed or disappeared since the last check. If you did not expect this, stop and look before syncing anything.",
                        crate::util::files(touched),
                        place.name
                    ),
                    ..Default::default()
                },
            )?;
        }
    } else {
        tx.execute("UPDATE places SET problem=NULL WHERE id=?", [place.id])?;
    }
    tx.commit()?;
    Ok(())
}

/// On file systems that ignore case, `a.txt` "exists" when only `A.TXT` does. If another
/// tracked file claims that directory entry, this one really is gone.
fn case_only(run: &Run, place: &Place, path: &str) -> Result<bool> {
    if place.case_sensitive {
        return Ok(false);
    }
    let mut st = run.db.prepare_cached("SELECT c.path FROM copies c JOIN files f ON f.id=c.file_id WHERE f.source_id=? AND f.fold=? AND c.place_id=? AND c.seen_job=?")?;
    let others: Vec<String> = st.query_map(params![place.source_id, paths::fold(path), place.id, run.job], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(others.iter().any(|o| o != path))
}
