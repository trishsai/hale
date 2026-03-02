//! Backups Backproof creates itself, stored in a standard Restic repository.
//! Snapshots are only ever added: Backproof never forgets, prunes, or repairs, so a failed
//! run leaves every earlier backup exactly as it was.
use crate::db::{self, Event};
use crate::engine::Run;
use crate::error::{Error, Kind, Result, explain_io};
use crate::hash::{self, ReadOutcome};
use crate::paths;
use crate::place::{self, Place};
use crate::restic::Restic;
use crate::util::{files, human_bytes, now_ms};
use crate::{restore, scan, status};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const REPO_DIR: &str = "repository";
const SPARE: i64 = 100_000_000;
type Done = Result<(String, String, Value)>;

pub fn engine_for(run: &Run, root: &Path) -> Result<Restic> {
    Ok(Restic::new(&run.eng.restic, &root.join(REPO_DIR), &run.key()?, &run.ctl))
}

/// Opens the repository and confirms it is the one recorded, not a stranger's or a new one.
pub fn open_known(run: &Run, p: &Place, root: &Path) -> Result<Restic> {
    let r = engine_for(run, root)?;
    match (r.repo_id()?, &p.repo_id) {
        (Some(id), Some(known)) if id == *known => Ok(r),
        (Some(_), _) => Err(Error::failed(format!("The backup in “{}” is not the one Backproof made there. It was left untouched.", root.display()))),
        (None, _) => Err(Error::failed(format!("The backup in “{}” has been removed or damaged: no Restic repository was found there.", root.display()))),
    }
}

/// If either drive has gone, say so instead of blaming the backup.
pub fn blame(run: &Run, places: &[&Place], e: Error) -> Error {
    if matches!(e.kind, Kind::Failed | Kind::NoSpace) {
        for p in places {
            if !p.still_there(&*run.eng.probe) {
                return Error::disconnected(&p.volume_label);
            }
        }
    }
    e
}

pub fn backup(run: &mut Run, p: &Place) -> Done {
    let src = place::get(&run.db, p.source_id)?;
    p.locate(&*run.eng.probe)?;
    let r = scan::scan(run, &src, "source")?;
    let out = store(run, &src, p, &r);
    out.map_err(|e| blame(run, &[&src, p], e))
}

fn store(run: &mut Run, src: &Place, p: &Place, scanned: &scan::ScanReport) -> Done {
    let (from, root) = (src.locate(&*run.eng.probe)?, p.locate(&*run.eng.probe)?);
    run.phase("preparing")?;
    let first = p.repo_id.is_none();
    let restic = if first {
        let r = engine_for(run, &root)?;
        // A repository here without our record of it means an earlier first run was cut short.
        let id = match r.repo_id()? {
            Some(id) => id,
            None => r.init()?,
        };
        run.db.execute("UPDATE places SET repo_id=? WHERE id=?", params![id, p.id])?;
        write_readme(&root, &src.name)?;
        r
    } else {
        open_known(run, p, &root)?
    };
    restic.clear_stale_locks();

    let needed: i64 = run.db.query_row(
        "SELECT COALESCE(SUM(size),0) FROM (SELECT DISTINCT v.hash,v.size FROM files f JOIN versions v ON v.id=f.version_id JOIN copies c ON c.file_id=f.id AND c.place_id=f.source_id
          WHERE f.source_id=? AND f.retired_at IS NULL AND c.state='present' AND c.drift IS NULL
            AND NOT EXISTS(SELECT 1 FROM stored s WHERE s.file_id=f.id AND s.place_id=? AND s.hash=v.hash))",
        [src.id, p.id], |r| r.get(0))?;
    if let Some(free) = run.eng.probe.free_space(&root)
        && needed + needed / 50 + SPARE > free
    {
        return Err(Error::new(
            Kind::NoSpace,
            format!(
                "There may not be enough space on “{}”: up to {} is needed and {} is free. No backup was made; earlier backups are unchanged.",
                p.volume_label,
                human_bytes(needed + needed / 50 + SPARE),
                human_bytes(free)
            ),
        ));
    }

    // Suspicious contents are held back so they do not become the latest backup.
    let held: Vec<(String, String)> = {
        let mut st = run.db.prepare(
            "SELECT c.path,c.state FROM copies c JOIN files f ON f.id=c.file_id WHERE c.place_id=? AND f.retired_at IS NULL AND (c.drift IS NOT NULL OR c.state='cloud_only')",
        )?;
        st.query_map([src.id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
    };
    let suspicious = held.iter().filter(|h| h.1 != "cloud_only").count() as i64;
    let work = restore::temp_dir(run, &run.eng.data.join("work"))?;
    let (list, extra) = exclusions(&from, held.iter().map(|h| h.0.as_str()));
    let list_file = work.join("exclude.txt");
    std::fs::write(&list_file, list)?;

    let (n, bytes): (i64, i64) = run.db.query_row(
        "SELECT COUNT(*),COALESCE(SUM(c.size),0) FROM copies c JOIN files f ON f.id=c.file_id WHERE c.place_id=? AND c.state='present' AND c.drift IS NULL AND f.retired_at IS NULL",
        [src.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let parent: Option<String> = run.db.query_row("SELECT id FROM snapshots WHERE place_id=? ORDER BY time DESC LIMIT 1", [p.id], |r| r.get(0)).optional()?;
    run.phase("storing")?;
    run.totals(n, bytes, 0, 0)?;
    let result = restic.backup(&from, &list_file, &extra, parent.as_deref(), &mut |f, b| run.set_done(f.min(n), b.min(bytes)));
    restore::remove_temp(&run.db, &work);
    let (snapshot, fin) = result?;
    if fin.code != 0 && fin.code != 3 {
        let e = fin.into_error();
        return Err(Error::new(e.kind, format!("{} Earlier backups are unchanged.", e.msg)));
    }
    run.phase("recording")?;
    index_snapshots(run, &restic, src, p)?;
    let now = now_ms();
    run.db.execute("UPDATE places SET last_backup_at=?,last_check_at=?,problem=NULL WHERE id=?", params![now, now, p.id])?;
    if snapshot.is_some() {
        // Stored inside the encrypted repository, because file names can be private.
        restic.save_manifest(crate::report::manifest(&run.db, src.id)?.as_bytes())?;
    }
    status::evaluate(&mut run.db, src.id, Some(run.job))?;

    let unread = fin.errors.len() as i64;
    let mut msg = match (&snapshot, first) {
        (None, _) => format!("{} was already backed up to {}. Nothing new to store.", src.name, p.name),
        (_, true) => format!("Made the first backup of {} to {}: {}.", src.name, p.name, files(n)),
        _ => format!("Backed up {} to {}: {} changed or new.", src.name, p.name, files(scanned.first_seen + scanned.edited)),
    };
    if suspicious > 0 {
        msg += &format!(" {} held back because of unexplained changes; the earlier versions are still in the backup.", files(suspicious));
    }
    if unread > 0 {
        msg += &format!(" {} could not be read and may be missing from this backup.", files(unread));
    }
    let level = if unread > 0 {
        "problem"
    } else if suspicious > 0 {
        "caution"
    } else {
        "good"
    };
    Ok((
        level.into(),
        msg,
        json!({"snapshot": snapshot, "files": n, "bytes": bytes, "held_back": held.iter().map(|h| &h.0).take(200).collect::<Vec<_>>(), "errors": fin.errors.iter().take(200).collect::<Vec<_>>(), "source": scanned}),
    ))
}

fn exclusions<'a>(root: &Path, held: impl Iterator<Item = &'a str>) -> (String, Vec<String>) {
    let mut body = String::from("._*\n");
    body.push_str(paths::STAGING_PREFIX);
    body.push_str("*\n");
    for n in paths::EXCLUDED_NAMES.iter().filter(|n| !paths::needs_raw_pattern(n)) {
        body.push_str(&paths::restic_escape(n));
        body.push('\n');
    }
    let mut extra = vec![];
    for h in held {
        let mut full = PathBuf::from(root);
        full.extend(h.split('/'));
        let full = full.to_string_lossy().into_owned();
        let pat = paths::restic_escape(&full);
        if paths::needs_raw_pattern(&full) {
            extra.push(pat.replace("$$", "$"));
        } else {
            body.push_str(&pat);
            body.push('\n');
        }
    }
    (body, extra)
}

/// Records what each new snapshot holds. Also picks up snapshots whose recording was cut short.
fn index_snapshots(run: &mut Run, restic: &Restic, src: &Place, p: &Place) -> Result<()> {
    for s in restic.snapshots(crate::restic::FILES_TAG)? {
        if run.db.prepare_cached("SELECT 1 FROM snapshots WHERE id=?")?.exists([&s.id])? {
            continue;
        }
        let mut nodes = vec![];
        let tx = run.db.transaction()?;
        let (mut n, mut bytes) = (0i64, 0i64);
        restic.list_files(&s.id, |node| {
            if !node.path.split('/').any(paths::is_excluded) {
                n += 1;
                bytes += node.size;
                nodes.push(node);
            }
            if nodes.len() >= 2000 {
                for x in nodes.drain(..) {
                    record_node(&tx, src, p, &s, &x)?;
                }
            }
            Ok(())
        })?;
        for x in nodes.drain(..) {
            record_node(&tx, src, p, &s, &x)?;
        }
        tx.execute("INSERT INTO snapshots(id,place_id,time,files,bytes) VALUES(?,?,?,?,?)", params![s.id, p.id, s.time_ms, n, bytes])?;
        tx.commit()?;
    }
    // A file that changed between the scan and the backup gets its hash once a later scan has read it.
    run.db.execute(
        "UPDATE stored SET hash=(SELECT v.hash FROM versions v WHERE v.file_id=stored.file_id AND v.size=stored.size AND v.mtime_ns=stored.mtime_ns ORDER BY v.id DESC LIMIT 1)
         WHERE place_id=? AND hash IS NULL",
        [p.id],
    )?;
    run.db.execute("UPDATE copies SET hash=(SELECT hash FROM stored s WHERE s.id=copies.stored_id) WHERE place_id=? AND hash IS NULL AND stored_id IS NOT NULL", [p.id])?;
    Ok(())
}

fn record_node(tx: &Transaction, src: &Place, p: &Place, s: &crate::restic::Snapshot, n: &crate::restic::Node) -> Result<()> {
    let key = paths::key(&n.path);
    let file: Option<i64> = tx.prepare_cached("SELECT id FROM files WHERE source_id=? AND key=?")?.query_row(params![src.id, key], |r| r.get(0)).optional()?;
    let file = match file {
        Some(f) => f,
        None => {
            tx.execute("INSERT INTO files(source_id,key,fold,path,first_seen) VALUES(?,?,?,?,?)", params![src.id, key, paths::fold(&n.path), n.path, now_ms()])?;
            tx.last_insert_rowid()
        }
    };
    // Same size and time as a version we hashed: expected to be that version. This is a
    // listing, not proof; it stays "unverified" until the contents are read back.
    let hash: Option<Vec<u8>> = tx
        .prepare_cached("SELECT hash FROM versions WHERE file_id=? AND size=? AND mtime_ns=? ORDER BY id DESC LIMIT 1")?
        .query_row(params![file, n.size, n.mtime_ns], |r| r.get(0))
        .optional()?;
    let last: Option<(i64, Option<Vec<u8>>, i64, i64)> = tx
        .prepare_cached("SELECT id,hash,size,mtime_ns FROM stored WHERE file_id=? AND place_id=? ORDER BY last_time DESC,id DESC LIMIT 1")?
        .query_row([file, p.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()?;
    if let Some((id, h, size, mt)) = &last
        && ((h.is_some() && *h == hash) || (*size == n.size && *mt == n.mtime_ns))
    {
        tx.prepare_cached("UPDATE stored SET last_snapshot=?,last_time=?,path=? WHERE id=?")?.execute(params![s.id, s.time_ms, n.path, id])?;
        return Ok(());
    }
    tx.prepare_cached("INSERT INTO stored(place_id,file_id,path,hash,size,mtime_ns,first_snapshot,last_snapshot,first_time,last_time) VALUES(?1,?2,?3,?4,?5,?6,?7,?7,?8,?8)")?
        .execute(params![p.id, file, n.path, hash, n.size, n.mtime_ns, s.id, s.time_ms])?;
    let id = tx.last_insert_rowid();
    tx.prepare_cached(
        "INSERT INTO copies(file_id,place_id,path,state,hash,size,mtime_ns,seen_at,stored_id) VALUES(?1,?2,?3,'present',?4,?5,?6,?7,?8)
         ON CONFLICT(file_id,place_id) DO UPDATE SET path=?3,state='present',hash=?4,size=?5,mtime_ns=?6,seen_at=?7,stored_id=?8,drift=NULL,checked_at=NULL,tested_at=NULL,note=NULL",
    )?
    .execute(params![file, p.id, n.path, hash, n.size, n.mtime_ns, now_ms(), id])?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReadBack {
    Same,
    Different([u8; 32]),
    Unreadable(String),
}

/// Records the outcome of actually reading a stored version back.
pub fn record_read_back(tx: &Connection, stored: i64, found: Result<[u8; 32]>, restored: bool, now: i64) -> Result<ReadBack> {
    let expected = tx.query_row("SELECT hash FROM stored WHERE id=?", [stored], |r| db::hash_col(r, 0))?;
    let out = match found {
        Ok(h) if expected.is_none_or(|e| e == h) => {
            tx.execute(
                "UPDATE stored SET hash=?1,verified_at=?2,tested_at=CASE WHEN ?3 THEN ?2 ELSE tested_at END,result='ok' WHERE id=?4",
                params![&h[..], now, restored, stored],
            )?;
            tx.execute(
                "UPDATE copies SET state='present',hash=?1,drift=NULL,checked_at=?2,tested_at=CASE WHEN ?3 THEN ?2 ELSE tested_at END,note=NULL WHERE stored_id=?4",
                params![&h[..], now, restored, stored],
            )?;
            ReadBack::Same
        }
        Ok(h) => {
            tx.execute("UPDATE stored SET verified_at=NULL,tested_at=NULL,result='mismatch' WHERE id=?", [stored])?;
            tx.execute("UPDATE copies SET hash=?,drift='silent',checked_at=?,tested_at=NULL WHERE stored_id=?", params![&h[..], now, stored])?;
            ReadBack::Different(h)
        }
        Err(e) if e.kind == Kind::Failed => {
            tx.execute("UPDATE stored SET verified_at=NULL,tested_at=NULL,result='unreadable' WHERE id=?", [stored])?;
            tx.execute("UPDATE copies SET state='unreadable',tested_at=NULL,note=? WHERE stored_id=?", params![e.msg, stored])?;
            ReadBack::Unreadable(e.msg)
        }
        Err(e) => return Err(e),
    };
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct Want {
    pub stored: i64,
    pub path: String,
    pub size: i64,
}

/// Restores files into `sandbox` and hashes them there. Damage to one file does not stop the rest.
/// `each` sees every restored file before the sandbox copy is deleted.
#[allow(clippy::too_many_arguments)]
pub fn restore_and_hash(
    run: &Run,
    restic: &Restic,
    p: &Place,
    snapshot: &str,
    wants: &[Want],
    sandbox: &Path,
    each: &mut dyn FnMut(&Want, &Result<[u8; 32]>, &Path) -> Result<()>,
) -> Result<Vec<(Want, Result<[u8; 32]>)>> {
    let out_dir = sandbox.join("files");
    std::fs::create_dir_all(&out_dir)?;
    let fin = restic.restore(snapshot, &wants.iter().map(|w| w.path.clone()).collect::<Vec<_>>(), &out_dir, sandbox)?;
    let mut out = vec![];
    for w in wants {
        let f = paths::safe_join(&out_dir, &w.path)?;
        let r = match hash::hash_file(&f, &run.ctl) {
            ReadOutcome::Hashed(h, s) if s.size == w.size => Ok(h),
            ReadOutcome::Stopped(e) => return Err(e),
            _ => Err(()),
        };
        let r = match r {
            Ok(h) => Ok(h),
            Err(()) => {
                if !p.still_there(&*run.eng.probe) {
                    return Err(Error::disconnected(&p.volume_label));
                }
                let mine = fin.errors.iter().find(|e| e.0.trim_start_matches('/') == w.path);
                // Errors that concern the whole run say nothing about this one file.
                if mine.is_none() && fin.errors.is_empty() && fin.code != 0 {
                    return Err(blame(run, &[p], Error::new(Kind::Failed, fin.explain())));
                }
                if let Some(free) = run.eng.probe.free_space(sandbox)
                    && free < 20_000_000
                {
                    return Err(Error::new(Kind::NoSpace, "This computer ran out of space for the temporary copy. The test did not finish."));
                }
                Err(Error::failed(match mine {
                    Some(e) => format!("Restic could not rebuild it: {}", e.1),
                    None => "Restic could not rebuild it from the backup.".into(),
                }))
            }
        };
        each(w, &r, &f)?;
        out.push((w.clone(), r));
    }
    restore::make_deletable(&out_dir);
    std::fs::remove_dir_all(&out_dir)?;
    Ok(out)
}

/// Quick: the repository opens and its structure is intact. Full: every file's current stored
/// version is read back and compared with its recorded hash.
pub fn verify(run: &mut Run, p: &Place) -> Done {
    let r = verify_inner(run, p);
    r.map_err(|e| blame(run, &[p], e))
}
fn verify_inner(run: &mut Run, p: &Place) -> Done {
    let root = p.locate(&*run.eng.probe)?;
    if p.repo_id.is_none() {
        return Err(Error::failed(format!("Nothing has been backed up to {} yet.", p.name)));
    }
    run.phase("listing")?;
    let restic = open_known(run, p, &root)?;
    restic.clear_stale_locks();
    let src = place::get(&run.db, p.source_id)?;
    index_snapshots(run, &restic, &src, p)?;
    if !run.full {
        let f = restic.check_structure()?;
        let now = now_ms();
        let ok = f.code == 0;
        if !ok && !p.still_there(&*run.eng.probe) {
            return Err(Error::disconnected(&p.volume_label));
        }
        run.db.execute("UPDATE places SET last_check_at=?,problem=? WHERE id=?", params![now, (!ok).then(|| "repository".to_string()), p.id])?;
        status::evaluate(&mut run.db, p.source_id, Some(run.job))?;
        let msg = if ok {
            format!("The backup in {} opens and its index is complete. File contents were not read in this quick check.", p.name)
        } else {
            format!("The backup in {} has structural damage. Run a full verification to see which files are affected. {}", p.name, f.explain())
        };
        return Ok((if ok { "good" } else { "problem" }.into(), msg, json!({"structure_ok": ok, "errors": f.errors.iter().take(50).collect::<Vec<_>>()})));
    }

    // Versions already confirmed by this same job, before an interruption, are not read again.
    let todo: Vec<(String, Want)> = {
        let mut st = run.db.prepare(
            "SELECT s.last_snapshot,s.id,s.path,s.size FROM copies c JOIN stored s ON s.id=c.stored_id JOIN files f ON f.id=c.file_id
             WHERE c.place_id=? AND f.retired_at IS NULL AND (s.verified_at IS NULL OR s.verified_at<?) AND NOT(s.result IS NOT NULL AND s.result<>'ok' AND COALESCE(c.checked_at,0)>=?)
             ORDER BY s.last_time DESC,s.path")?;
        st.query_map(params![p.id, run.started, run.started], |r| Ok((r.get(0)?, Want { stored: r.get(1)?, path: r.get(2)?, size: r.get(3)? })))?
            .collect::<rusqlite::Result<_>>()?
    };
    let total: i64 =
        run.db.query_row("SELECT COUNT(*) FROM copies c JOIN files f ON f.id=c.file_id WHERE c.place_id=? AND c.stored_id IS NOT NULL AND f.retired_at IS NULL", [p.id], |r| {
            r.get(0)
        })?;
    let bytes: i64 = todo.iter().map(|t| t.1.size).sum();
    run.phase("reading")?;
    run.totals(total, bytes, total - todo.len() as i64, 0)?;
    let mut groups: Vec<(String, Vec<Want>)> = vec![];
    for (s, w) in todo {
        match groups.last_mut() {
            Some(g) if g.0 == s => g.1.push(w),
            _ => groups.push((s, vec![w])),
        }
    }
    let (mut ok, mut bad) = (0i64, vec![]);
    for (snap, wants) in groups {
        let in_snap: i64 = run.db.query_row("SELECT files FROM snapshots WHERE id=?", [&snap], |r| r.get(0)).optional()?.unwrap_or(i64::MAX);
        // Streaming reads the whole snapshot, so use it only when most of it is wanted.
        let left = if wants.len() as i64 * 2 >= in_snap { stream(run, &restic, &snap, wants, &mut ok, &mut bad)? } else { wants };
        if left.is_empty() {
            continue;
        }
        let sandbox = restore::temp_dir(run, &run.eng.data.join("sandbox"))?;
        let r = in_batches(run, &restic, p, &snap, left, &sandbox, &mut ok, &mut bad);
        restore::remove_temp(&run.db, &sandbox);
        r?;
    }
    let now = now_ms();
    run.db.execute("UPDATE places SET last_check_at=?,last_full_at=?,problem=NULL WHERE id=?", params![now, now, p.id])?;
    status::evaluate(&mut run.db, p.source_id, Some(run.job))?;
    let msg = if bad.is_empty() {
        format!("Read back {} from {}. Every one matched its recorded contents.", files(total), p.name)
    } else {
        format!("Read back {} from {}. {} failed; the others matched.", files(total), p.name, files(bad.len() as i64))
    };
    Ok((if bad.is_empty() { "good" } else { "problem" }.into(), msg, json!({"files": total, "failed": bad.iter().take(500).collect::<Vec<_>>()})))
}

/// Reads a snapshot as one stream. Returns whatever could not be judged this way.
fn stream(run: &mut Run, restic: &Restic, snap: &str, wants: Vec<Want>, ok: &mut i64, bad: &mut Vec<String>) -> Result<Vec<Want>> {
    let mut left: HashMap<String, Want> = wants.into_iter().map(|w| (paths::key(&w.path), w)).collect();
    let mut dump = restic.dump_tar(snap)?;
    {
        let mut tar = tar::Archive::new(dump.reader());
        for entry in tar.entries()? {
            let Ok(mut e) = entry else { break };
            if !e.header().entry_type().is_file() {
                continue;
            }
            let path = String::from_utf8_lossy(&e.path_bytes()).trim_start_matches('/').to_string();
            let Some(w) = left.get(&paths::key(&path)).cloned() else { continue };
            run.current(&path);
            match hash::hash_stream(&mut e, None, &run.ctl) {
                Ok((h, n)) if n == w.size => {
                    // A mismatch here is judged again by a separate restore before it is reported.
                    let expected = run.db.query_row("SELECT hash FROM stored WHERE id=?", [w.stored], |r| db::hash_col(r, 0))?;
                    if expected.is_some_and(|x| x != h) {
                        continue;
                    }
                    record_read_back(&run.db, w.stored, Ok(h), false, now_ms())?;
                    left.remove(&paths::key(&path));
                    *ok += 1;
                    run.advance(1, w.size)?;
                }
                Err(hash::StreamError::Stopped(e)) => return Err(e),
                // Damaged data ends the stream early; the rest is restored file by file.
                _ => break,
            }
        }
    }
    let _ = bad;
    drop(dump);
    let mut rest: Vec<Want> = left.into_values().collect();
    rest.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(rest)
}

#[allow(clippy::too_many_arguments)]
fn in_batches(run: &mut Run, restic: &Restic, p: &Place, snap: &str, wants: Vec<Want>, sandbox: &Path, ok: &mut i64, bad: &mut Vec<String>) -> Result<()> {
    let mut it = wants.into_iter().peekable();
    while it.peek().is_some() {
        run.ctl.check()?;
        let free = run.eng.probe.free_space(sandbox).unwrap_or(i64::MAX);
        let (mut batch, mut bytes) = (vec![], 0i64);
        while let Some(w) = it.next_if(|w| batch.len() < 300 && (batch.is_empty() || bytes + w.size <= 1_000_000_000)) {
            bytes += w.size;
            batch.push(w);
        }
        if bytes + SPARE > free {
            return Err(Error::new(
                Kind::NoSpace,
                format!("Checking this backup needs {} of temporary space on this computer, and only {} is free.", human_bytes(bytes + SPARE), human_bytes(free)),
            ));
        }
        for (w, r) in restore_and_hash(run, restic, p, snap, &batch, sandbox, &mut |_, _, _| Ok(()))? {
            match record_read_back(&run.db, w.stored, r, false, now_ms())? {
                ReadBack::Same => *ok += 1,
                _ => bad.push(w.path.clone()),
            }
            run.advance(1, w.size)?;
        }
    }
    Ok(())
}

fn write_readme(root: &Path, source: &str) -> Result<()> {
    let text = format!(
        "BACKPROOF BACKUP OF “{source}”\r\n\r\n\
The folder “{REPO_DIR}” next to this file is a standard Restic repository.\r\n\
You do not need Backproof to get your files back.\r\n\r\n\
To recover with Backproof:\r\n\
  Install Backproof, choose “Recover from a Backproof backup”, select this folder,\r\n\
  and enter your recovery key.\r\n\r\n\
To recover without Backproof:\r\n\
  1. Install Restic (free): https://restic.net\r\n\
  2. Open a terminal in this folder.\r\n\
  3. List backups:       restic -r {REPO_DIR} snapshots --tag {}\r\n\
  4. Restore the latest: restic -r {REPO_DIR} restore latest --tag {} --target <an empty folder>\r\n\r\n\
Restic will ask for a password. That is your recovery key, with its dashes.\r\n\
The key is not stored here. Without it, nobody can open this backup.\r\n\r\n\
Please do not rename, move, or edit files inside “{REPO_DIR}”.\r\n",
        crate::restic::FILES_TAG,
        crate::restic::FILES_TAG
    );
    std::fs::write(root.join("HOW TO RECOVER.txt"), text)?;
    Ok(())
}

// ---- recovering on another computer ----

/// Finds the repository when the user picks either the backup folder or the folder inside it.
pub fn find_repo(path: &Path) -> Option<PathBuf> {
    [path.join(REPO_DIR), path.to_path_buf()].into_iter().find(|r| r.join("config").is_file() && r.join("data").is_dir())
}

/// Restores a whole snapshot from a repository this install may know nothing about.
pub fn recover(run: &mut Run, a: &Value) -> Done {
    let get = |k: &str| a[k].as_str().map(String::from).ok_or_else(|| Error::failed("The recovery request is incomplete."));
    let (repo, dest, snap) = (PathBuf::from(get("repo")?), PathBuf::from(get("dest")?), get("snapshot")?);
    let key = run.eng.typed_keys.lock().unwrap().get(&a["token"].as_i64().unwrap_or(-1)).cloned().ok_or_else(|| Error::failed("Enter the recovery key again."))?;
    let restic = Restic::new(&run.eng.restic, &repo, &key, &run.ctl);
    run.phase("restoring")?;
    let stamp = crate::util::local_stamp(now_ms(), "%Y-%m-%d %H.%M.%S");
    let work = dest.join(format!("Recovered {stamp} (incomplete)"));
    std::fs::create_dir(&work).map_err(|e| Error::failed(format!("A folder could not be created in “{}”. {}", dest.display(), explain_io(&e))))?;
    let fin = restic.restore_all(&snap, &work, &mut |f, n, b, t| {
        let _ = run.db.execute("UPDATE jobs SET files_total=?,bytes_total=? WHERE id=?", params![n, t, run.job]);
        run.set_progress(f, n, b, t);
    })?;
    if fin.code != 0 && fin.errors.is_empty() {
        return Err(fin.into_error());
    }
    // Compare against the manifest saved with the backup, when there is one.
    run.phase("checking")?;
    let recorded: HashMap<String, String> = restic.load_manifest()?.map(|m| crate::report::parse_manifest(&m)).unwrap_or_default();
    let (mut total, mut same, mut differ, mut unknown) = (0i64, 0i64, vec![], 0i64);
    let mut stack = vec![work.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)?.flatten() {
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                stack.push(e.path());
            } else if t.is_file() {
                total += 1;
                let rel = paths::rel_string(&work, &e.path()).unwrap_or_default();
                match (hash::hash_file(&e.path(), &run.ctl), recorded.get(&paths::key(&rel))) {
                    (ReadOutcome::Stopped(e), _) => return Err(e),
                    (ReadOutcome::Hashed(h, _), Some(x)) if crate::util::hex(&h) == *x => same += 1,
                    (ReadOutcome::Hashed(..), None) => unknown += 1,
                    _ => differ.push(rel),
                }
                run.set_progress(total, total, 0, 0);
            }
        }
    }
    let done = dest.join(format!("Recovered {stamp}"));
    let shown = if fin.errors.is_empty() { std::fs::rename(&work, &done).map(|_| done).unwrap_or(work) } else { work };
    let mut msg = format!("Recovered {} to “{}”. {} matched the recorded contents.", files(total), shown.display(), files(same));
    if !differ.is_empty() {
        msg += &format!(" {} differed from the latest record: either changed after this backup was made, or damaged.", files(differ.len() as i64));
    }
    if unknown > 0 {
        msg += &format!(" {} had no record to compare with.", files(unknown));
    }
    if !fin.errors.is_empty() {
        msg += &format!(" {} could not be restored.", files(fin.errors.len() as i64));
    }
    db::log(&run.db, Event { level: "info", kind: "recovered", job: Some(run.job), msg: format!("Restored a backup from “{}”.", repo.display()), ..Default::default() })?;
    let level = if !fin.errors.is_empty() {
        "problem"
    } else if !differ.is_empty() {
        "caution"
    } else {
        "good"
    };
    Ok((level.into(), msg, json!({"folder": shown, "matched": same, "differed": differ, "unknown": unknown, "errors": fin.errors})))
}
