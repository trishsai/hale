//! Getting files back. Nothing is ever overwritten: files are restored into a staging folder
//! beside the destination, checked, and only then moved to a name that is not taken.
use crate::db;
use crate::drives::DriveProbe;
use crate::engine::Run;
use crate::error::{Error, Kind, Result, explain_io};
use crate::hash::{self, ReadOutcome, StreamError};
use crate::managed::{self, Want};
use crate::paths;
use crate::place::{self, Place};
use crate::util::{files, hex, human_bytes, local_stamp, now_ms};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const MARKER: &str = ".backproof-temporary";

// ---- temporary folders ----

pub fn temp_dir(run: &Run, parent: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(parent)?;
    let d = parent.join(format!("{}{}", paths::STAGING_PREFIX, crate::util::random_id()));
    // Recorded first, so a crash right after creation still leaves a trace to clean up.
    run.db.execute("INSERT INTO temp_dirs VALUES(?,?,?)", params![d.to_string_lossy(), run.job, now_ms()])?;
    std::fs::create_dir(&d)?;
    std::fs::write(d.join(MARKER), b"Temporary files made by Backproof. Safe to delete when Backproof is closed.\n")?;
    Ok(d)
}
/// Deletes a folder only if Backproof made it: right name, marker present, on record.
pub fn remove_temp(c: &Connection, d: &Path) -> bool {
    let named = d.file_name().is_some_and(|n| n.to_string_lossy().starts_with(paths::STAGING_PREFIX));
    let on_record = c.prepare("SELECT 1 FROM temp_dirs WHERE path=?").and_then(|mut s| s.exists([d.to_string_lossy()])).unwrap_or(false);
    if !named || !on_record {
        return false;
    }
    let is_dir = std::fs::symlink_metadata(d).is_ok_and(|m| m.is_dir());
    if is_dir {
        let empty = std::fs::read_dir(d).is_ok_and(|mut r| r.next().is_none());
        if !empty && !d.join(MARKER).is_file() {
            return false;
        }
        make_deletable(d);
        if std::fs::remove_dir_all(d).is_err() {
            return false;
        }
    } else if !d.parent().is_some_and(|p| p.is_dir()) {
        return false; // Its drive is not connected; try again another time.
    }
    let _ = c.execute("DELETE FROM temp_dirs WHERE path=?", [d.to_string_lossy()]);
    true
}
pub fn clean_temp_dirs(c: &Connection, job: Option<i64>) -> Result<()> {
    let dirs: Vec<String> = {
        let mut st = c.prepare("SELECT path FROM temp_dirs WHERE ?1 IS NULL OR job_id=?1")?;
        st.query_map([job], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    for d in dirs {
        remove_temp(c, Path::new(&d));
    }
    Ok(())
}
/// Restored files keep their permissions, which can forbid deleting them.
pub fn make_deletable(d: &Path) {
    let Ok(m) = std::fs::symlink_metadata(d) else { return };
    if m.file_type().is_symlink() {
        return;
    }
    #[cfg(unix)]
    if m.is_dir() {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(windows)]
    {
        let mut p = m.permissions();
        if p.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            let _ = std::fs::set_permissions(d, p);
        }
    }
    if m.is_dir() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            if cfg!(windows) || e.file_type().is_ok_and(|t| t.is_dir()) {
                make_deletable(&e.path());
            }
        }
    }
}

// ---- choices ----

#[derive(Debug, Clone, Serialize)]
pub struct Choice {
    /// `copy:<place>` or `stored:<id>`
    pub id: String,
    pub place_id: i64,
    pub place: String,
    pub role: String,
    pub drive_id: i64,
    pub connected: bool,
    pub path: String,
    #[serde(serialize_with = "as_hex")]
    pub hash: Option<[u8; 32]>,
    pub size: i64,
    pub modified_ms: i64,
    pub stored_first: Option<i64>,
    pub stored_last: Option<i64>,
    pub read_at: Option<i64>,
    pub tested_at: Option<i64>,
    /// current | older | unknown | damaged
    pub relation: String,
    pub evidence: String,
    pub recommended: bool,
    #[serde(skip)]
    snapshot: String,
}
fn as_hex<S: serde::Serializer>(h: &Option<[u8; 32]>, s: S) -> std::result::Result<S::Ok, S::Error> {
    h.map(|h| hex(&h)).serialize(s)
}

pub fn choices(db: &Connection, places: &HashMap<i64, (Place, bool)>, file: i64) -> Result<Vec<Choice>> {
    let current: Option<[u8; 32]> =
        db.prepare_cached("SELECT v.hash FROM files f LEFT JOIN versions v ON v.id=f.version_id WHERE f.id=?")?.query_row([file], |r| db::hash_col(r, 0))?;
    let mut versions: Vec<[u8; 32]> = vec![];
    {
        let mut st = db.prepare_cached("SELECT hash FROM versions WHERE file_id=?")?;
        for h in st.query_map([file], |r| db::hash_col(r, 0))? {
            versions.extend(h?);
        }
    }
    let relation = |h: Option<[u8; 32]>, damaged: bool| match h {
        _ if damaged => "damaged",
        Some(h) if Some(h) == current => "current",
        Some(h) if versions.contains(&h) => "older",
        _ => "unknown",
    };
    let mut out = vec![];
    let mut st = db.prepare_cached("SELECT place_id,path,state,hash,size,mtime_ns,checked_at,tested_at,verdict FROM copies WHERE file_id=? AND stored_id IS NULL")?;
    let mut q = st.query([file])?;
    while let Some(r) = q.next()? {
        let Some((p, connected)) = places.get(&r.get::<_, i64>(0)?) else { continue };
        let (state, verdict): (String, Option<String>) = (r.get(2)?, r.get(8)?);
        if p.role != "mirror" || state == "missing" {
            continue;
        }
        let hash = db::hash_col(r, 3)?;
        let unreadable = state == "unreadable";
        let rel = relation(hash, unreadable || verdict.as_deref() == Some("damaged"));
        let tested: Option<i64> = r.get(7)?;
        let evidence = match rel {
            "current" if tested.is_some() => "Copied out, read back, and compared in a restore test. Identical to the recorded version.",
            "current" => "Its contents were read and are identical to the recorded version.",
            "older" => "Its contents were read and match an earlier recorded version of this file.",
            "damaged" if unreadable => "The last attempt to read this copy failed.",
            "damaged" => "This copy once matched, then its contents changed while its date and size did not. Treat it as damaged.",
            _ if verdict.as_deref() == Some("diverged") => "This copy once matched and was then changed separately. It may hold newer work, or a mistake.",
            _ => "Its contents have never matched any recorded version, so nothing here shows whether it is right.",
        };
        out.push(Choice {
            id: format!("copy:{}", p.id),
            place_id: p.id,
            place: p.name.clone(),
            role: p.role.clone(),
            drive_id: p.drive_id,
            connected: *connected,
            path: r.get(1)?,
            hash,
            size: r.get(4)?,
            modified_ms: r.get::<_, i64>(5)? / 1_000_000,
            stored_first: None,
            stored_last: None,
            read_at: r.get(6)?,
            tested_at: tested,
            relation: rel.into(),
            evidence: evidence.into(),
            recommended: false,
            snapshot: String::new(),
        });
    }
    let mut st = db.prepare_cached(
        "SELECT id,place_id,path,hash,size,mtime_ns,first_time,last_time,verified_at,tested_at,result,last_snapshot FROM stored WHERE file_id=? ORDER BY last_time DESC,id DESC",
    )?;
    let mut q = st.query([file])?;
    while let Some(r) = q.next()? {
        let Some((p, connected)) = places.get(&r.get::<_, i64>(1)?) else { continue };
        let hash = db::hash_col(r, 3)?;
        let result: Option<String> = r.get(10)?;
        let (read, tested): (Option<i64>, Option<i64>) = (r.get(8)?, r.get(9)?);
        let rel = relation(hash, matches!(result.as_deref(), Some("mismatch" | "unreadable")));
        let evidence = match (rel, tested, read) {
            ("damaged", ..) => "This stored version could not be rebuilt correctly when it was last tried.",
            ("current", Some(_), _) => "Restored and compared in a restore test. Identical to the recorded version.",
            ("current", _, Some(_)) => "Read back from the backup and identical to the recorded version.",
            ("current", ..) => "Listed in the backup with the same size and date as the recorded version. Its contents have not been read back yet.",
            ("older", Some(_), _) => "An earlier version of this file. Restored and compared in a restore test.",
            ("older", _, Some(_)) => "An earlier version of this file, read back and matching its record.",
            ("older", ..) => "An earlier version of this file. Its contents have not been read back yet.",
            _ => "This version was stored while the file was changing, so its contents were never recorded for comparison.",
        };
        out.push(Choice {
            id: format!("stored:{}", r.get::<_, i64>(0)?),
            place_id: p.id,
            place: p.name.clone(),
            role: p.role.clone(),
            drive_id: p.drive_id,
            connected: *connected,
            path: r.get(2)?,
            hash,
            size: r.get(4)?,
            modified_ms: r.get::<_, i64>(5)? / 1_000_000,
            stored_first: r.get(6)?,
            stored_last: r.get(7)?,
            read_at: read,
            tested_at: tested,
            relation: rel.into(),
            evidence: evidence.into(),
            recommended: false,
            snapshot: r.get(11)?,
        });
    }
    // Recommend only on evidence: read back and equal to the recorded version.
    if let Some(i) = best(&out, false)
        && out[i].relation == "current"
        && out[i].read_at.is_some()
    {
        out[i].recommended = true;
    }
    Ok(out)
}

/// Best available choice. Never returns a damaged or unexplained copy.
fn best(c: &[Choice], older: bool) -> Option<usize> {
    let rank = |x: &Choice| match (x.relation.as_str(), x.read_at.is_some(), x.tested_at.is_some()) {
        ("current", true, true) => 5,
        ("current", true, _) => 4,
        ("current", ..) => 3,
        ("older", true, _) if older => 2,
        ("older", ..) if older => 1,
        _ => 0,
    };
    (0..c.len()).filter(|i| c[*i].connected && rank(&c[*i]) > 0).max_by_key(|i| (rank(&c[*i]), c[*i].stored_last.unwrap_or(0), std::cmp::Reverse(*i)))
}

pub fn place_map(db: &Connection, probe: &dyn DriveProbe) -> Result<HashMap<i64, (Place, bool)>> {
    Ok(place::all(db)?
        .into_iter()
        .map(|p| {
            let ok = p.connected && p.locate(probe).is_ok();
            (p.id, (p, ok))
        })
        .collect())
}

// ---- preview ----

/// Restoring into a backup would alter the evidence, so it is refused.
pub fn check_destination(places: &HashMap<i64, (Place, bool)>, dest: &Path) -> Result<PathBuf> {
    let dest = place::clean(dest).map_err(|_| Error::failed("That destination folder does not exist."))?;
    if !dest.is_dir() {
        return Err(Error::failed("Choose a folder as the destination."));
    }
    for (p, _) in places.values().filter(|(p, _)| p.role != "source" && p.connected) {
        if dest.starts_with(paths::canon(&p.root())) || dest.starts_with(p.root()) {
            return Err(Error::failed(format!(
                "That folder is inside {}, which is one of your backups. Restoring there would change the backup, so choose another folder.",
                p.name
            )));
        }
    }
    Ok(dest)
}

pub fn free_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if std::fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    let day = local_stamp(now_ms(), "%Y-%m-%d");
    (1..)
        .map(|n| dir.join(if n == 1 { format!("{stem} (restored {day}){ext}") } else { format!("{stem} (restored {day} {n}){ext}") }))
        .find(|p| std::fs::symlink_metadata(p).is_err())
        .unwrap()
}

pub fn preview(db: &Connection, probe: &dyn DriveProbe, file: i64, choice: &str, dest: &Path) -> Result<Value> {
    let places = place_map(db, probe)?;
    let dest = check_destination(&places, dest)?;
    let c = choices(db, &places, file)?.into_iter().find(|c| c.id == choice).ok_or_else(|| Error::failed("That version is no longer listed."))?;
    let name = c.path.rsplit('/').next().unwrap_or(&c.path).to_string();
    let target = free_name(&dest, &name);
    let free = probe.free_space(&dest);
    let mut warnings = vec![];
    if !c.connected {
        warnings.push(format!("Connect the drive that holds {} first.", c.place));
    }
    if free.is_some_and(|f| f < c.size + 20_000_000) {
        warnings.push("There is not enough free space in that folder.".into());
    }
    let blocked = !warnings.is_empty();
    match c.relation.as_str() {
        "older" => warnings.push("This is an earlier version, not the most recent one on record.".into()),
        "unknown" => warnings.push("Nothing on record shows that this version is correct. Open it and check before relying on it.".into()),
        "damaged" => warnings.push("This version failed its last check. It may be damaged or incomplete.".into()),
        _ => {}
    }
    Ok(json!({
        "choice": c, "target": target, "folder": dest, "renamed": target.file_name().map(|n| n.to_string_lossy() != name), "free": free, "warnings": warnings, "blocked": blocked,
    }))
}

struct Item {
    file: i64,
    choice: Choice,
}

fn plan_all(db: &Connection, places: &HashMap<i64, (Place, bool)>, source: i64, older: bool) -> Result<(Vec<Item>, i64)> {
    let ids: Vec<i64> = {
        let mut st = db.prepare("SELECT id FROM files WHERE source_id=? AND origin='source' AND retired_at IS NULL ORDER BY path")?;
        st.query_map([source], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    let (mut out, mut without) = (vec![], 0);
    for file in ids {
        let mut c = choices(db, places, file)?;
        match best(&c, older) {
            Some(i) => out.push(Item { file, choice: c.swap_remove(i) }),
            None => without += 1,
        }
    }
    Ok((out, without))
}

pub fn preview_all(db: &Connection, probe: &dyn DriveProbe, source: i64, older: bool, dest: Option<&Path>) -> Result<Value> {
    let places = place_map(db, probe)?;
    let dest = dest.map(|d| check_destination(&places, d)).transpose()?;
    let (items, without) = plan_all(db, &places, source, older)?;
    let n = |f: &dyn Fn(&Choice) -> bool| items.iter().filter(|i| f(&i.choice)).count();
    let bytes: i64 = items.iter().map(|i| i.choice.size).sum();
    let free = dest.as_deref().and_then(|d| probe.free_space(d));
    Ok(json!({
        "verified": n(&|c| c.relation == "current" && c.read_at.is_some()), "unverified": n(&|c| c.relation == "current" && c.read_at.is_none()), "older": n(&|c| c.relation == "older"),
        "without": without, "bytes": bytes, "free": free, "fits": free.is_none_or(|f| f > bytes + 100_000_000),
        "offline": places.values().filter(|(p, ok)| p.source_id == source && p.role != "source" && !ok).map(|(p, _)| &p.name).collect::<Vec<_>>(),
    }))
}

// ---- restoring ----

/// Moves a checked file to its final name without ever replacing anything.
fn deliver(staged: &Path, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    loop {
        let to = free_name(dir, name);
        match rename_new(staged, &to) {
            Ok(()) => return Ok(to),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}
#[cfg(target_os = "macos")]
fn rename_new(a: &Path, b: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|_| std::io::ErrorKind::InvalidInput);
    let (ca, cb) = (c(a)?, c(b)?);
    // SAFETY: both strings are valid for the call.
    if unsafe { libc::renamex_np(ca.as_ptr(), cb.as_ptr(), libc::RENAME_EXCL) } == 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    // Some file systems, such as exFAT, do not support an exclusive rename.
    if matches!(e.raw_os_error(), Some(libc::ENOTSUP | libc::EINVAL)) && std::fs::symlink_metadata(b).is_err() {
        return std::fs::rename(a, b);
    }
    Err(e)
}
#[cfg(windows)]
fn rename_new(a: &Path, b: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let w = |p: &Path| {
        std::path::absolute(p).map(|p| {
            let s = p.as_os_str().to_string_lossy().into_owned();
            // The long-path form is needed beyond 260 characters.
            let s = if s.starts_with(r"\\") { s } else { format!(r"\\?\{s}") };
            std::ffi::OsStr::new(&s).encode_wide().chain([0]).collect::<Vec<u16>>()
        })
    };
    // SAFETY: NUL-terminated strings. Without MOVEFILE_REPLACE_EXISTING this fails if `b` exists.
    if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileExW(w(a)?.as_ptr(), w(b)?.as_ptr(), 0) } != 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}
#[cfg(not(any(target_os = "macos", windows)))]
fn rename_new(a: &Path, b: &Path) -> std::io::Result<()> {
    std::fs::hard_link(a, b)?;
    std::fs::remove_file(a)
}

/// `args`: `{dest, items:[{file,choice}]}` for chosen files, or `{dest, all:true, older}` for a whole folder.
pub fn run(run: &mut Run, src: &Place, args: &Value) -> Result<(String, String, Value)> {
    let places = place_map(&run.db, &*run.eng.probe)?;
    let dest = check_destination(&places, Path::new(args["dest"].as_str().unwrap_or_default()))?;
    let all = args["all"].as_bool() == Some(true);
    run.phase("preparing")?;
    let key = format!("scan:{}:restore", run.job);
    let into = match db::get_setting(&run.db, &key)? {
        Some(d) => PathBuf::from(d),
        None => {
            let into = if all { free_name(&dest, &format!("{} recovered {}", src.name, local_stamp(now_ms(), "%Y-%m-%d %H.%M"))) } else { dest.clone() };
            let mut items = vec![];
            if all {
                items = plan_all(&run.db, &places, src.id, args["older"].as_bool() == Some(true))?.0;
            } else {
                for i in args["items"].as_array().into_iter().flatten() {
                    let file = i["file"].as_i64().unwrap_or_default();
                    let c = choices(&run.db, &places, file)?.into_iter().find(|c| Some(c.id.as_str()) == i["choice"].as_str());
                    items.push(Item { file, choice: c.ok_or_else(|| Error::failed("One of the chosen versions is no longer listed. Nothing was restored."))? });
                }
            }
            if items.is_empty() {
                return Err(Error::failed("No connected copy holds a version of these files that can be restored."));
            }
            let bytes: i64 = items.iter().map(|i| i.choice.size).sum();
            if let Some(free) = run.eng.probe.free_space(&dest)
                && bytes + 20_000_000 > free
            {
                return Err(Error::new(
                    Kind::NoSpace,
                    format!("Restoring needs {} and the destination has {} free. Nothing was restored.", human_bytes(bytes + 20_000_000), human_bytes(free)),
                ));
            }
            let tx = run.db.transaction()?;
            // Grouped by place and snapshot so each is opened once.
            items.sort_by(|a, b| (a.choice.place_id, &a.choice.snapshot, &a.choice.path).cmp(&(b.choice.place_id, &b.choice.snapshot, &b.choice.path)));
            for (n, i) in items.iter().enumerate() {
                tx.prepare_cached("INSERT INTO queue(job_id,seq,file_id,path,size,extra) VALUES(?,?,?,?,?,?)")?.execute(params![
                    run.job,
                    n as i64 + 1,
                    i.file,
                    i.choice.path,
                    i.choice.size,
                    json!({"choice": i.choice.id}).to_string()
                ])?;
            }
            db::set_setting(&tx, &key, &into.to_string_lossy())?;
            tx.commit()?;
            into
        }
    };
    let sum = |c: &Connection, d: &str| {
        c.query_row(&format!("SELECT COUNT(*),COALESCE(SUM(size),0) FROM queue WHERE job_id=? {d}"), [run.job], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
    };
    let (n, b) = sum(&run.db, "")?;
    let (dn, dbytes) = sum(&run.db, "AND done=1")?;
    run.phase("restoring")?;
    run.totals(n, b, dn, dbytes)?;
    let staging = temp_dir(run, &dest)?;
    let r = work(run, &places, &into, all, &staging);
    remove_temp(&run.db, &staging);
    r?;

    let (mut good, mut failed, mut paths_out) = (0i64, vec![], vec![]);
    {
        let mut st = run.db.prepare("SELECT path,extra FROM queue WHERE job_id=? ORDER BY seq")?;
        for x in st.query_map([run.job], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (path, extra) = x?;
            let v: Value = serde_json::from_str(&extra)?;
            match v["error"].as_str() {
                Some(e) => failed.push(json!({"path": path, "why": e})),
                None => {
                    good += 1;
                    if paths_out.len() < 200 {
                        paths_out.push(v["to"].clone());
                    }
                }
            }
        }
    }
    let shown = if !all && n == 1 && good == 1 { paths_out[0].as_str().unwrap_or_default().to_string() } else { into.to_string_lossy().into_owned() };
    let msg = if failed.is_empty() {
        format!("Restored {} to “{shown}” and checked {} against the record.", files(good), if good == 1 { "it" } else { "each one" })
    } else {
        format!("Restored {} to “{shown}”. {} could not be restored.", files(good), files(failed.len() as i64))
    };
    Ok((
        if failed.is_empty() { "good" } else { "problem" }.into(),
        msg,
        json!({"folder": into, "restored": good, "failed": failed.into_iter().take(500).collect::<Vec<_>>(), "files": paths_out}),
    ))
}

type Row = (i64, i64, String, i64, String);

fn work(run: &mut Run, places: &HashMap<i64, (Place, bool)>, into: &Path, all: bool, staging: &Path) -> Result<()> {
    loop {
        let rows: Vec<Row> = {
            let mut st = run.db.prepare_cached("SELECT seq,file_id,path,size,extra FROM queue WHERE job_id=? AND done=0 ORDER BY seq LIMIT 200")?;
            st.query_map([run.job], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<rusqlite::Result<_>>()?
        };
        if rows.is_empty() {
            return Ok(());
        }
        let mut stored: BTreeMap<(i64, String), Vec<(Row, Choice)>> = BTreeMap::new();
        for row in rows {
            let id = serde_json::from_str::<Value>(&row.4)?["choice"].as_str().unwrap_or_default().to_string();
            let Some(c) = choices(&run.db, places, row.1)?.into_iter().find(|c| c.id == id) else {
                settle(run, &row, &id, Err("That version is no longer listed.".into()))?;
                continue;
            };
            if c.role == "managed" {
                stored.entry((c.place_id, c.snapshot.clone())).or_default().push((row, c));
            } else {
                run.current(&c.path);
                let p = &places[&c.place_id].0;
                let r = from_mirror(run, p, &c, &staging.join("one"), into, all)?;
                settle(run, &row, &id, r)?;
            }
        }
        for ((place, snap), items) in stored {
            let p = &places[&place].0;
            let root = p.locate(&*run.eng.probe)?;
            let restic = managed::open_known(run, p, &root)?;
            let wants: Vec<Want> = items.iter().map(|(_, c)| Want { stored: c.id[7..].parse().unwrap_or(0), path: c.path.clone(), size: c.size }).collect();
            run.current(&wants[0].path);
            let mut delivered: HashMap<i64, std::result::Result<PathBuf, String>> = HashMap::new();
            managed::restore_and_hash(run, &restic, p, &snap, &wants, staging, &mut |w, r, at| {
                let c = &items.iter().find(|(_, c)| c.id[7..].parse() == Ok(w.stored)).unwrap().1;
                let out = match r {
                    Ok(h) if c.hash.is_none_or(|x| x == *h) => place_file(at, into, &w.path, all),
                    Ok(_) => Err("The restored contents did not match the record, so the file was not kept.".to_string()),
                    Err(e) => Err(e.msg.clone()),
                };
                delivered.insert(w.stored, out);
                Ok(())
            })?;
            for (row, c) in &items {
                let r = delivered.remove(&c.id[7..].parse().unwrap_or(0)).unwrap_or_else(|| Err("It was not returned by the backup engine.".into()));
                settle(run, row, &c.id, r)?;
            }
        }
    }
}

fn place_file(staged: &Path, into: &Path, rel: &str, keep_folders: bool) -> std::result::Result<PathBuf, String> {
    let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    let dir = if keep_folders { paths::safe_join(into, dir).map_err(|e| e.msg)? } else { into.to_path_buf() };
    deliver(staged, &dir, name).map_err(|e| explain_io(&e))
}

fn settle(run: &mut Run, row: &Row, choice: &str, r: std::result::Result<PathBuf, String>) -> Result<()> {
    let extra = match &r {
        Ok(p) => json!({"choice": choice, "to": p}),
        Err(e) => json!({"choice": choice, "error": e}),
    };
    run.db.execute("UPDATE queue SET done=1,extra=? WHERE job_id=? AND seq=?", params![extra.to_string(), run.job, row.0])?;
    db::log(
        &run.db,
        db::Event {
            level: if r.is_ok() { "good" } else { "problem" },
            kind: "file_restored",
            file: Some(row.1),
            job: Some(run.job),
            msg: match &r {
                Ok(p) => format!("Restored “{}” to “{}”.", row.2, p.display()),
                Err(e) => format!("“{}” could not be restored. {e}", row.2),
            },
            ..Default::default()
        },
    )?;
    run.advance(1, row.3)
}

fn from_mirror(run: &Run, p: &Place, c: &Choice, tmp: &Path, into: &Path, all: bool) -> Result<std::result::Result<PathBuf, String>> {
    let root = p.locate(&*run.eng.probe)?;
    let _ = std::fs::remove_file(tmp);
    let mut src = match hash::open_read(&paths::safe_join(&root, &c.path)?) {
        Ok(f) => f,
        Err(e) => {
            run.must_be_present(p, &root)?;
            return Ok(Err(explain_io(&e)));
        }
    };
    let modified = src.metadata()?.modified().ok();
    let mut out = std::fs::File::create_new(tmp)?;
    match hash::hash_stream(&mut src, Some(&mut out), &run.ctl) {
        Ok(_) => {}
        Err(StreamError::Stopped(e)) => return Err(e),
        Err(StreamError::Write(e)) => return Err(e.into()),
        Err(StreamError::Read(e)) => {
            run.must_be_present(p, &root)?;
            return Ok(Err(explain_io(&e)));
        }
    }
    if let Some(t) = modified {
        let _ = out.set_modified(t);
    }
    out.sync_all()?;
    drop(out);
    match hash::hash_file(tmp, &run.ctl) {
        ReadOutcome::Hashed(h, _) if c.hash == Some(h) => Ok(place_file(tmp, into, &c.path, all)),
        ReadOutcome::Hashed(..) => Ok(Err(
            "This copy has changed since it was last checked, so the result did not match the record and was not kept. Check the folder again, then choose a version.".into(),
        )),
        ReadOutcome::Stopped(e) => Err(e),
        _ => Err(Error::failed("The restored file could not be read back from the destination.")),
    }
}

/// Used by the interface to name a file's copies without exposing database details.
pub fn file_source(db: &Connection, file: i64) -> Result<i64> {
    db.query_row("SELECT source_id FROM files WHERE id=?", [file], |r| r.get(0)).optional()?.ok_or_else(|| Error::failed("That file is no longer listed."))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delivering_never_replaces() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.txt"), "mine").unwrap();
        for i in 0..3 {
            let s = d.path().join("staged");
            std::fs::write(&s, format!("new{i}")).unwrap();
            deliver(&s, d.path(), "a.txt").unwrap();
        }
        assert_eq!(std::fs::read_to_string(d.path().join("a.txt")).unwrap(), "mine");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 4);
    }
    #[test]
    fn exclusive_rename_reports_a_taken_name() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        std::fs::write(&a, "1").unwrap();
        std::fs::write(&b, "2").unwrap();
        assert_eq!(rename_new(&a, &b).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&b).unwrap(), b"2");
    }
}
