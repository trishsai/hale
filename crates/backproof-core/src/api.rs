//! The single entry point the interface uses. Every call takes and returns JSON, so the same
//! surface is exercised by the desktop shell, the tests, and the browser test bridge.
use crate::classify::Seen;
use crate::db::{self, Event};
use crate::engine::{Engine, Settings};
use crate::error::{Error, Result};
use crate::place::{self, Place};
use crate::secrets;
use crate::status::{self, Mix};
use crate::util::{hex, now_ms};
use crate::{managed, paths, report, restore, scan};
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

fn int(a: &Value, k: &str) -> Result<i64> {
    a[k].as_i64().ok_or_else(|| Error::failed(format!("Missing “{k}”.")))
}
fn text<'a>(a: &'a Value, k: &str) -> Result<&'a str> {
    a[k].as_str().ok_or_else(|| Error::failed(format!("Missing “{k}”.")))
}
fn flag(a: &Value, k: &str) -> bool {
    a[k].as_bool().unwrap_or(false)
}

pub fn dispatch(e: &Engine, cmd: &str, a: &Value) -> Result<Value> {
    let out = match cmd {
        "overview" => overview(e)?,
        "files" => list_files(&e.open_db()?, a)?,
        "file" => file(e, int(a, "id")?)?,
        "inspect" => inspect(e, Path::new(text(a, "path")?))?,
        "add_source" => add_source(e, Path::new(text(a, "path")?), a["name"].as_str())?,
        "add_mirror" => add_copy(e, "mirror", int(a, "source")?, Path::new(text(a, "path")?))?,
        "add_managed" => add_copy(e, "managed", int(a, "source")?, Path::new(text(a, "path")?))?,
        "remove_place" => remove_place(e, int(a, "id")?)?,
        "rename_place" => {
            let name = text(a, "name")?.trim();
            if name.is_empty() {
                return Err(Error::failed("Enter a name."));
            }
            e.db.lock().unwrap().execute("UPDATE places SET name=? WHERE id=?", params![name, int(a, "id")?])?;
            Value::Null
        }
        "check" => check(e, a)?,
        "backup" | "drill" => {
            let c = e.db.lock().unwrap();
            let p = place::get(&c, int(a, "place")?)?;
            json!(e.enqueue(&c, cmd, Some(p.id), Some(p.source_id), false, false, flag(a, "on_battery"), None)?)
        }
        "pause" => unit(e.pause(int(a, "job")?))?,
        "resume" => unit(e.resume(int(a, "job")?, flag(a, "on_battery")))?,
        "cancel" => unit(e.cancel(int(a, "job")?))?,
        "accept" => accept(e, a)?,
        "retire" => retire(e, a)?,
        "preview_restore" => restore::preview(&e.open_db()?, &*e.probe, int(a, "file")?, text(a, "choice")?, Path::new(text(a, "dest")?))?,
        "preview_restore_all" => restore::preview_all(&e.open_db()?, &*e.probe, int(a, "source")?, flag(a, "older"), a["dest"].as_str().map(Path::new))?,
        "restore" => start_restore(e, a)?,
        "events" => events(&e.open_db()?, a)?,
        "drills" => drills(&e.open_db()?, a["place"].as_i64())?,
        "drill_detail" => drill(&e.open_db()?, int(a, "id")?)?,
        "jobs" => recent_jobs(&e.open_db()?)?,
        "settings" => serde_json::to_value(Settings::load(&e.open_db()?)?)?,
        "save_settings" => {
            let s = serde_json::from_value::<Settings>(a.clone())?.clamp();
            s.save(&e.db.lock().unwrap())?;
            e.apply_speed(&s);
            e.changed();
            serde_json::to_value(s)?
        }
        "key_status" => {
            let c = e.open_db()?;
            json!({"exists": key_made(&c)?, "saved_at": db::get_setting(&c, "key_saved_at")?.and_then(|s| s.parse::<i64>().ok())})
        }
        "reveal_key" => json!(e.secrets.get()?),
        "save_key_sheet" => {
            let key = e.secrets.get()?.ok_or_else(|| Error::failed("There is no recovery key yet."))?;
            let c = e.open_db()?;
            let to = restore::free_name(Path::new(text(a, "dest")?), "Backproof recovery sheet.txt");
            std::fs::write(&to, report::recovery_sheet(&c, &key)?)?;
            json!(to)
        }
        "confirm_key_saved" => {
            db::set_setting(&e.db.lock().unwrap(), "key_saved_at", &now_ms().to_string())?;
            e.changed();
            Value::Null
        }
        "enter_key" => enter_key(e, text(a, "key")?)?,
        "open_backup" => open_backup(e, a)?,
        "recover_backup" => {
            let c = e.db.lock().unwrap();
            let dest = restore::check_destination(&restore::place_map(&c, &*e.probe)?, Path::new(text(a, "dest")?))?;
            json!(e.enqueue(
                &c,
                "recover",
                None,
                None,
                false,
                false,
                true,
                Some(json!({"repo": text(a, "repo")?, "snapshot": text(a, "snapshot")?, "token": int(a, "token")?, "dest": dest}))
            )?)
        }
        "export_report" => json!(report::export(&e.open_db()?, Path::new(text(a, "dest")?))?),
        "locate" => locate(e, a)?,
        _ => return Err(Error::failed(format!("Unknown request “{cmd}”."))),
    };
    if matches!(cmd, "check" | "backup" | "drill" | "restore" | "recover_backup" | "rename_place") {
        e.changed();
    }
    Ok(out)
}
fn unit(r: Result<()>) -> Result<Value> {
    r.map(|_| Value::Null)
}

// ---- overview ----

fn overview(e: &Engine) -> Result<Value> {
    let c = e.open_db()?;
    let set = Settings::load(&c)?;
    let places = place::all(&c)?;
    let stale_before = now_ms() - set.stale_days * 86_400_000;
    let mut mixes: HashMap<i64, Mix> = HashMap::new();
    let mut sources = vec![];
    let mut buckets: BTreeMap<String, i64> = BTreeMap::new();
    let mut issues: BTreeMap<String, i64> = BTreeMap::new();
    let (mut stale_all, mut files_all, mut bytes_all, mut tested_all, mut unread_all) = (0, 0, 0, 0, 0);
    for s in places.iter().filter(|p| p.role == "source") {
        let mix = status::load_mix(&c, s.id)?;
        let b = status::bucket_counts(&c, s.id)?;
        let stale: i64 = c.query_row(
            "SELECT COUNT(*) FROM files WHERE source_id=? AND origin='source' AND retired_at IS NULL AND bucket IN('one','many','same_drive') AND checked_at<?",
            params![s.id, stale_before],
            |r| r.get(0),
        )?;
        let extras: i64 = c.query_row("SELECT COUNT(*) FROM files WHERE source_id=? AND origin='copy_only'", [s.id], |r| r.get(0))?;
        let files: i64 = b.values().sum();
        let bytes: i64 = mix.rows.iter().map(|r| r.bytes).sum();
        for (k, n) in &b {
            *buckets.entry(k.clone()).or_default() += n;
        }
        for (k, n) in &mix.issues {
            *issues.entry(k.clone()).or_default() += n;
        }
        stale_all += stale;
        files_all += files;
        bytes_all += bytes;
        tested_all += mix.tested;
        unread_all += mix.unread;
        let copies: Vec<Value> = places.iter().filter(|p| p.source_id == s.id && p.id != s.id).map(|p| place_json(&c, p, mix.verdicts.get(&p.id))).collect::<Result<_>>()?;
        let mut o = place_json(&c, s, None)?;
        o["files"] = json!(files);
        o["bytes"] = json!(bytes);
        o["buckets"] = json!(b);
        o["issues"] = json!(mix.issues);
        o["stale"] = json!(stale);
        o["unread"] = json!(mix.unread);
        o["tested"] = json!(mix.tested);
        o["extras"] = json!(extras);
        o["copies"] = json!(copies);
        sources.push(o);
        mixes.insert(s.id, mix);
    }
    let drives = {
        let mut st = c.prepare("SELECT d.id,d.name,d.kind,d.known,d.last_seen,MAX(v.connected) FROM drives d JOIN volumes v ON v.drive_id=d.id JOIN places p ON p.volume_id=v.id GROUP BY d.id ORDER BY MIN(p.id)")?;
        st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, bool>(3)?, r.get::<_, i64>(4)?, r.get::<_, bool>(5)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(|(id, name, kind, known, seen, connected)| {
                let vols: Vec<Value> = c
                    .prepare_cached("SELECT DISTINCT v.label,v.connected,v.total,v.free FROM volumes v JOIN places p ON p.volume_id=v.id WHERE v.drive_id=? ORDER BY v.label")?
                    .query_map([id], |r| {
                        Ok(json!({"label": r.get::<_, String>(0)?, "connected": r.get::<_, bool>(1)?, "total": r.get::<_, i64>(2)?, "free": r.get::<_, i64>(3)?}))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                Ok(json!({"id": id, "name": name, "kind": kind, "known": known, "connected": connected, "last_seen": seen, "volumes": vols,
                    "places": places.iter().filter(|p| p.drive_id == id).map(|p| p.id).collect::<Vec<_>>(), "what_if": status::what_if(&places, &mixes, id)}))
            })
            .collect::<Result<Vec<_>>>()?
    };
    let last_drill =
        c.query_row("SELECT id FROM drills WHERE state='done' ORDER BY id DESC LIMIT 1", [], |r| r.get::<_, i64>(0)).optional()?.map(|id| drill_summary(&c, id)).transpose()?;
    let last_backup: Option<i64> = c.query_row("SELECT MAX(last_backup_at) FROM places", [], |r| r.get(0))?;
    let key_saved = db::get_setting(&c, "key_saved_at")?.is_some();
    Ok(json!({
        "files": files_all, "bytes": bytes_all, "buckets": buckets, "issues": issues, "stale": stale_all, "tested": tested_all, "unread": unread_all,
        "sources": sources, "drives": drives, "last_drill": last_drill, "last_backup": last_backup,
        "key_needs_saving": key_made(&c)? && !key_saved, "jobs": active_jobs(&c)?, "failures": recent_failures(&c)?, "live": e.live(), "stale_days": set.stale_days, "now": now_ms(),
        "schedules": {"drill_days": set.drill_days, "full_days": set.full_days, "backup_days": set.backup_days, "quick_days": set.quick_days},
    }))
}

fn place_json(c: &Connection, p: &Place, verdicts: Option<&BTreeMap<String, i64>>) -> Result<Value> {
    let (check, full, backup, problem): (Option<i64>, Option<i64>, Option<i64>, Option<String>) =
        c.query_row("SELECT last_check_at,last_full_at,last_backup_at,problem FROM places WHERE id=?", [p.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    let drill: Option<i64> = c.query_row("SELECT MAX(started_at) FROM drills WHERE place_id=? AND state='done'", [p.id], |r| r.get(0))?;
    Ok(json!({
        "id": p.id, "role": p.role, "name": p.name, "path": p.root(), "volume": p.volume_label, "drive": p.drive_id, "drive_known": p.drive_known, "connected": p.connected,
        "last_check": check, "last_full": full, "last_backup": backup, "last_drill": drill, "problem": problem, "verdicts": verdicts,
    }))
}

fn active_jobs(c: &Connection) -> Result<Vec<Value>> {
    jobs_where(c, "j.state IN('running','queued','waiting','paused') ORDER BY j.state='running' DESC, j.id")
}
/// Jobs whose most recent run failed, so a failure stays visible until something succeeds.
fn recent_failures(c: &Connection) -> Result<Vec<Value>> {
    jobs_where(
        c,
        "j.state='failed' AND j.kind NOT IN('restore','recover') AND j.place_id IS NOT NULL AND p.id IS NOT NULL
        AND NOT EXISTS(SELECT 1 FROM jobs n WHERE n.kind=j.kind AND n.place_id=j.place_id AND n.id>j.id AND n.state<>'cancelled') ORDER BY j.id DESC LIMIT 20",
    )
}
fn recent_jobs(c: &Connection) -> Result<Value> {
    Ok(json!(jobs_where(c, "j.state IN('done','failed','cancelled') ORDER BY j.finished_at DESC LIMIT 60")?))
}
fn jobs_where(c: &Connection, w: &str) -> Result<Vec<Value>> {
    let mut st = c.prepare(&format!(
        "SELECT j.id,j.kind,j.place_id,p.name,p.role,j.full,j.state,j.reason,j.message,j.phase,j.files_done,j.files_total,j.bytes_done,j.bytes_total,j.created_at,j.finished_at,j.by_schedule,j.result
         FROM jobs j LEFT JOIN places p ON p.id=j.place_id WHERE {w}"))?;
    Ok(st
        .query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "kind": r.get::<_, String>(1)?, "place": r.get::<_, Option<i64>>(2)?, "place_name": r.get::<_, Option<String>>(3)?, "role": r.get::<_, Option<String>>(4)?,
                "full": r.get::<_, bool>(5)?, "state": r.get::<_, String>(6)?, "reason": r.get::<_, Option<String>>(7)?, "message": r.get::<_, Option<String>>(8)?, "phase": r.get::<_, Option<String>>(9)?,
                "files_done": r.get::<_, i64>(10)?, "files_total": r.get::<_, i64>(11)?, "bytes_done": r.get::<_, i64>(12)?, "bytes_total": r.get::<_, i64>(13)?,
                "created": r.get::<_, i64>(14)?, "finished": r.get::<_, Option<i64>>(15)?, "scheduled": r.get::<_, bool>(16)?,
                "result": r.get::<_, Option<String>>(17)?.and_then(|s| serde_json::from_str::<Value>(&s).ok()),
            }))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

// ---- files ----

fn list_files(c: &Connection, a: &Value) -> Result<Value> {
    let mut w = vec!["f.retired_at IS NULL".to_string()];
    let mut p: Vec<rusqlite::types::Value> = vec![];
    if let Some(s) = a["source"].as_i64() {
        w.push("f.source_id=?".into());
        p.push(s.into());
    }
    let filter = a["filter"].as_str().unwrap_or("all");
    w.push(if filter == "extras" { "f.origin='copy_only'".into() } else { "f.origin='source'".into() });
    match filter {
        "all" | "extras" => {}
        "attention" => w.push("f.issue IS NOT NULL".into()),
        "protected" => w.push("f.bucket IN('one','many')".into()),
        "unprotected" => w.push("f.bucket NOT IN('one','many')".into()),
        "tested" => w.push("f.tested_at IS NOT NULL".into()),
        "stale" => {
            w.push("f.bucket IN('one','many','same_drive') AND f.checked_at<?".into());
            p.push((now_ms() - Settings::load(c)?.stale_days * 86_400_000).into());
        }
        x if x.starts_with("issue:") => {
            w.push("f.issue=?".into());
            p.push(x[6..].to_string().into());
        }
        x => {
            w.push("f.bucket=?".into());
            p.push(x.to_string().into());
        }
    }
    if let Some(q) = a["query"].as_str().map(str::trim).filter(|q| !q.is_empty()) {
        w.push("f.fold LIKE ? ESCAPE '\\'".into());
        p.push(format!("%{}%", paths::fold(q).replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")).into());
    }
    let w = w.join(" AND ");
    let total: i64 = c.query_row(&format!("SELECT COUNT(*) FROM files f WHERE {w}"), params_from_iter(p.iter()), |r| r.get(0))?;
    p.push(a["limit"].as_i64().unwrap_or(100).clamp(1, 500).into());
    p.push(a["offset"].as_i64().unwrap_or(0).max(0).into());
    let mut st = c.prepare(&format!(
        "SELECT f.id,f.source_id,f.path,f.bucket,f.issue,f.checked_at,f.tested_at,COALESCE(v.size,(SELECT MAX(size) FROM copies WHERE file_id=f.id),0),f.origin,v.id IS NULL
         FROM files f LEFT JOIN versions v ON v.id=f.version_id WHERE {w} ORDER BY f.source_id,f.path LIMIT ? OFFSET ?"
    ))?;
    let rows: Vec<Value> = st
        .query_map(params_from_iter(p.iter()), |r| {
            Ok(json!({"id": r.get::<_, i64>(0)?, "source": r.get::<_, i64>(1)?, "path": r.get::<_, String>(2)?, "bucket": r.get::<_, String>(3)?, "issue": r.get::<_, Option<String>>(4)?,
                "checked": r.get::<_, Option<i64>>(5)?, "tested": r.get::<_, Option<i64>>(6)?, "size": r.get::<_, i64>(7)?, "origin": r.get::<_, String>(8)?, "unread": r.get::<_, bool>(9)?}))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(json!({"total": total, "rows": rows}))
}

fn file(e: &Engine, id: i64) -> Result<Value> {
    let c = e.open_db()?;
    let places = restore::place_map(&c, &*e.probe)?;
    let head = c
        .query_row(
            "SELECT f.source_id,f.path,f.bucket,f.issue,f.checked_at,f.tested_at,f.origin,f.first_seen,o.state,o.hash,o.size,o.mtime_ns,o.checked_at,o.note
             FROM files f LEFT JOIN copies o ON o.file_id=f.id AND o.place_id=f.source_id WHERE f.id=?",
            [id],
            |r| {
                Ok(json!({"id": id, "source": r.get::<_, i64>(0)?, "path": r.get::<_, String>(1)?, "bucket": r.get::<_, String>(2)?, "issue": r.get::<_, Option<String>>(3)?,
                    "checked": r.get::<_, Option<i64>>(4)?, "tested": r.get::<_, Option<i64>>(5)?, "origin": r.get::<_, String>(6)?, "first_seen": r.get::<_, i64>(7)?,
                    "original": r.get::<_, Option<String>>(8)?.map(|s| json!({"state": s, "hash": db::hash_col(r, 9).ok().flatten().map(|h| hex(&h)), "size": r.get::<_, i64>(10).ok(),
                        "modified": r.get::<_, i64>(11).ok().map(|m| m / 1_000_000), "read_at": r.get::<_, Option<i64>>(12).ok().flatten(), "note": r.get::<_, Option<String>>(13).ok().flatten()}))}))
            },
        )
        .optional()?
        .ok_or_else(|| Error::failed("That file is no longer listed."))?;
    let mut st = c.prepare("SELECT v.id,v.hash,v.size,v.mtime_ns,v.recorded_at,v.confirmed_at,v.reason,f.version_id=v.id FROM versions v JOIN files f ON f.id=v.file_id WHERE v.file_id=? ORDER BY v.id DESC")?;
    let versions: Vec<Value> = st
        .query_map([id], |r| {
            Ok(json!({"id": r.get::<_, i64>(0)?, "hash": db::hash_col(r, 1)?.map(|h| hex(&h)), "size": r.get::<_, i64>(2)?, "modified": r.get::<_, i64>(3)? / 1_000_000,
                "recorded": r.get::<_, i64>(4)?, "confirmed": r.get::<_, i64>(5)?, "reason": r.get::<_, String>(6)?, "current": r.get::<_, bool>(7)?}))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut st = c.prepare("SELECT place_id,path,state,verdict,hash,size,mtime_ns,checked_at,tested_at,note FROM copies WHERE file_id=? AND place_id<>?")?;
    let source = head["source"].as_i64().unwrap_or(0);
    let copies: Vec<Value> = st
        .query_map([id, source], |r| {
            let pid: i64 = r.get(0)?;
            let p = places.get(&pid);
            Ok(json!({"place": pid, "name": p.map(|p| &p.0.name), "role": p.map(|p| &p.0.role), "drive": p.map(|p| p.0.drive_id), "drive_known": p.map(|p| p.0.drive_known), "volume": p.map(|p| &p.0.volume_label),
                "connected": p.is_some_and(|p| p.1), "path": r.get::<_, String>(1)?, "state": r.get::<_, String>(2)?, "verdict": r.get::<_, Option<String>>(3)?, "hash": db::hash_col(r, 4)?.map(|h| hex(&h)),
                "size": r.get::<_, i64>(5)?, "modified": r.get::<_, i64>(6)? / 1_000_000, "read_at": r.get::<_, Option<i64>>(7)?, "tested_at": r.get::<_, Option<i64>>(8)?, "note": r.get::<_, Option<String>>(9)?}))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = head;
    let src = places.get(&source);
    out["source_name"] = json!(src.map(|p| &p.0.name));
    out["source_drive"] = json!(src.map(|p| p.0.drive_id));
    out["source_drive_known"] = json!(src.map(|p| p.0.drive_known));
    out["source_volume"] = json!(src.map(|p| &p.0.volume_label));
    out["source_connected"] = json!(src.is_some_and(|p| p.1));
    out["versions"] = json!(versions);
    out["copies"] = json!(copies);
    out["choices"] = json!(restore::choices(&c, &places, id)?);
    out["events"] = json!(report::events_for(&c, id)?);
    Ok(out)
}

// ---- adding and removing folders ----

/// What the app can tell about a folder before anything is read from it.
fn inspect(e: &Engine, path: &Path) -> Result<Value> {
    let (v, rel) = place::identify(&*e.probe, path)?;
    e.refresh_drives(false)?;
    let c = e.open_db()?;
    let d: Option<(i64, String, bool)> =
        c.query_row("SELECT d.id,d.name,d.known FROM volumes v JOIN drives d ON d.id=v.drive_id WHERE v.id=?", [&v.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    Ok(
        json!({"path": place::clean(path)?, "whole_volume": rel.is_empty(), "volume": v.label, "kind": v.kind, "free": v.free, "total": v.total, "drive": d.as_ref().map(|d| d.0), "drive_name": d.as_ref().map(|d| &d.1), "drive_known": d.is_some_and(|d| d.2),
        "has_repository": managed::find_repo(path).is_some()}),
    )
}

fn folder_name(p: &Path, label: &str) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| label.to_string())
}

fn prepare(e: &Engine, path: &Path) -> Result<(PathBuf, crate::drives::Volume, String)> {
    let path = place::clean(path).map_err(|_| Error::failed("That folder does not exist."))?;
    if !path.is_dir() {
        return Err(Error::failed("Choose a folder, not a file."));
    }
    std::fs::read_dir(&path)?;
    let (v, rel) = place::identify(&*e.probe, &path)?;
    e.refresh_drives(true)?;
    Ok((path, v, rel))
}

fn add_source(e: &Engine, path: &Path, name: Option<&str>) -> Result<Value> {
    let (path, v, rel) = prepare(e, path)?;
    let c = e.db.lock().unwrap();
    for p in place::all(&c)?.iter().filter(|p| p.connected) {
        if paths::overlaps(&p.root(), &path) {
            return Err(Error::failed(match p.role.as_str() {
                "source" => format!("This folder overlaps with {}, which is already protected.", p.name),
                _ => format!("This folder overlaps with {}, which holds copies of another folder.", p.name),
            }));
        }
    }
    let name = name.map(str::to_string).unwrap_or_else(|| folder_name(&path, &v.label));
    let id = place::insert(&c, "source", None, &name, &v.id, &rel)?;
    db::log(&c, Event { level: "info", kind: "folder_added", source: Some(id), place: Some(id), msg: format!("Started protecting {name}."), ..Default::default() })?;
    drop(c);
    e.changed();
    Ok(json!(id))
}

fn add_copy(e: &Engine, role: &str, source: i64, path: &Path) -> Result<Value> {
    let (path, mut v, mut rel) = prepare(e, path)?;
    let src = place::get(&e.open_db()?, source)?;
    let mut final_path = path.clone();
    if role == "managed" {
        if managed::find_repo(&path).is_some() {
            return Err(Error::failed("This folder already holds a backup. Choose the folder that should contain the new backup, not the backup itself."));
        }
        let safe: String = src.name.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '-' } else { c }).collect();
        final_path = path.join(format!("Backproof - {}", safe.trim().trim_end_matches('.')));
    }
    let all = place::all(&e.open_db()?)?;
    for p in all.iter().filter(|p| p.connected) {
        if paths::overlaps(&p.root(), &final_path) {
            return Err(Error::failed(match p.role.as_str() {
                "source" if p.id == source => "This folder overlaps with the original. A backup has to be somewhere else.".to_string(),
                "source" => format!("This folder overlaps with {}, which is a protected original.", p.name),
                _ => format!("This folder overlaps with {}, which is already used for copies.", p.name),
            }));
        }
    }
    if role == "managed" {
        if e.secrets.get()?.is_none() {
            if key_made(&e.open_db()?)? {
                return Err(Error::failed(
                    "The recovery key is missing from this computer’s keychain. Enter it in Settings before adding another backup, so all backups keep using one key.",
                ));
            }
            e.secrets.set(&secrets::generate())?;
            // Confirm it can be read back before anything is encrypted with it.
            if e.secrets.get()?.is_none() {
                return Err(Error::failed("The system keychain did not keep the recovery key, so no backup was created."));
            }
        }
        db::set_setting(&e.db.lock().unwrap(), "key_made", "1")?;
        match std::fs::create_dir(&final_path) {
            Err(x) if x.kind() == std::io::ErrorKind::AlreadyExists && std::fs::read_dir(&final_path)?.next().is_none() => {}
            Err(x) if x.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(Error::failed(format!("“{}” already exists and is not empty. Nothing was changed.", final_path.display())));
            }
            r => r?,
        }
        (v, rel) = place::identify(&*e.probe, &final_path)?;
    }
    let c = e.db.lock().unwrap();
    let name = if role == "managed" { format!("{} backup on {}", src.name, v.label) } else { format!("{} on {}", folder_name(&path, &v.label), v.label) };
    let id = place::insert(&c, role, Some(source), &name, &v.id, &rel)?;
    db::log(
        &c,
        Event {
            level: "info",
            kind: "copy_added",
            source: Some(source),
            place: Some(id),
            msg: format!("Added {name} as {} for {}.", if role == "managed" { "a managed backup" } else { "a read-only copy to check" }, src.name),
            ..Default::default()
        },
    )?;
    drop(c);
    status::evaluate(&mut e.db.lock().unwrap(), source, None)?;
    e.changed();
    Ok(json!(id))
}

/// Forgets a folder. Never touches the files in it.
fn remove_place(e: &Engine, id: i64) -> Result<Value> {
    let mut c = e.db.lock().unwrap();
    let p = place::get(&c, id)?;
    let ids: Vec<i64> = place::of_source(&c, p.source_id)?.iter().filter(|q| p.role == "source" || q.id == id).map(|q| q.id).collect();
    for i in &ids {
        if c.prepare("SELECT 1 FROM jobs WHERE place_id=? AND state='running'")?.exists([i])? {
            return Err(Error::failed("Backproof is working on this folder. Stop that first."));
        }
    }
    let tx = c.transaction()?;
    for i in &ids {
        tx.execute("UPDATE jobs SET state='cancelled',finished_at=? WHERE place_id=? AND state IN('queued','waiting','paused')", params![now_ms(), i])?;
        if *i != p.source_id {
            tx.execute("DELETE FROM places WHERE id=?", [i])?;
        }
    }
    if p.role == "source" {
        tx.execute("DELETE FROM places WHERE id=?", [id])?;
        tx.execute("DELETE FROM settings WHERE key=?", [format!("mix:{id}")])?;
    } else {
        tx.execute("DELETE FROM files WHERE source_id=? AND origin='copy_only' AND NOT EXISTS(SELECT 1 FROM copies WHERE file_id=files.id)", [p.source_id])?;
    }
    db::log(&tx, Event { level: "info", kind: "folder_removed", msg: format!("Stopped tracking {}. No files in it were touched.", p.name), ..Default::default() })?;
    tx.commit()?;
    if p.role != "source" {
        status::evaluate(&mut c, p.source_id, None)?;
    }
    drop(c);
    e.changed();
    Ok(Value::Null)
}

/// Checks one place, or a source together with every connected copy of it.
fn check(e: &Engine, a: &Value) -> Result<Value> {
    let (full, battery) = (flag(a, "full"), flag(a, "on_battery"));
    let c = e.db.lock().unwrap();
    let p = place::get(&c, int(a, "place")?)?;
    let mut ids = vec![e.enqueue(&c, "check", Some(p.id), Some(p.source_id), full, false, battery, None)?];
    if p.role == "source" && flag(a, "copies") {
        for q in place::of_source(&c, p.id)?.iter().filter(|q| q.id != p.id && q.connected && (q.role == "mirror" || q.repo_id.is_some())) {
            ids.push(e.enqueue(&c, "check", Some(q.id), Some(p.id), full, false, battery, None)?);
        }
    }
    Ok(json!(ids))
}

// ---- decisions only the user can make ----

/// The user reviewed a difference and says the original, as it is now, is right.
fn accept(e: &Engine, a: &Value) -> Result<Value> {
    let ids = id_list(a)?;
    let mut c = e.db.lock().unwrap();
    let mut sources = std::collections::BTreeSet::new();
    let tx = c.transaction()?;
    for id in ids {
        let (src, path, h, size, mt): (i64, String, Option<[u8; 32]>, i64, i64) = tx
            .query_row(
                "SELECT f.source_id,f.path,o.hash,o.size,o.mtime_ns FROM files f JOIN copies o ON o.file_id=f.id AND o.place_id=f.source_id WHERE f.id=? AND o.state='present'",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, db::hash_col(r, 2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?
            .ok_or_else(|| Error::failed("The original is not present, so there is nothing to accept."))?;
        let Some(hash) = h else { return Err(Error::failed("The original has not been read yet.")) };
        let now = now_ms();
        scan::add_version(&tx, id, Seen { hash, size, mtime_ns: mt }, "accepted", now)?;
        tx.execute("UPDATE copies SET drift=NULL WHERE file_id=? AND place_id=?", params![id, src])?;
        db::log(
            &tx,
            Event {
                level: "info",
                kind: "accepted",
                source: Some(src),
                file: Some(id),
                msg: format!("You reviewed “{path}” and accepted the original as it is now."),
                detail: Some(json!({"accepted_blake3": hex(&hash)})),
                ..Default::default()
            },
        )?;
        sources.insert(src);
    }
    tx.commit()?;
    for s in sources {
        status::evaluate(&mut c, s, None)?;
    }
    drop(c);
    e.changed();
    Ok(Value::Null)
}

/// The user deleted a file on purpose. Its copies and backups are left alone.
fn retire(e: &Engine, a: &Value) -> Result<Value> {
    let ids = id_list(a)?;
    let mut c = e.db.lock().unwrap();
    let mut sources = std::collections::BTreeSet::new();
    let tx = c.transaction()?;
    for id in ids {
        let r: Option<(i64, String)> = tx
            .query_row("SELECT f.source_id,f.path FROM files f JOIN copies o ON o.file_id=f.id AND o.place_id=f.source_id WHERE f.id=? AND o.state='missing'", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let Some((src, path)) = r else { return Err(Error::failed("Only a missing file can be marked as deleted on purpose.")) };
        tx.execute("UPDATE files SET retired_at=? WHERE id=?", params![now_ms(), id])?;
        db::log(
            &tx,
            Event {
                level: "info",
                kind: "retired",
                source: Some(src),
                file: Some(id),
                msg: format!("You marked “{path}” as deleted on purpose. Existing copies were left alone."),
                ..Default::default()
            },
        )?;
        sources.insert(src);
    }
    tx.commit()?;
    for s in sources {
        status::evaluate(&mut c, s, None)?;
    }
    drop(c);
    e.changed();
    Ok(Value::Null)
}
fn id_list(a: &Value) -> Result<Vec<i64>> {
    let v: Vec<i64> = a["files"].as_array().into_iter().flatten().filter_map(|v| v.as_i64()).collect();
    if v.is_empty() { Err(Error::failed("Choose at least one file.")) } else { Ok(v) }
}

fn start_restore(e: &Engine, a: &Value) -> Result<Value> {
    let c = e.db.lock().unwrap();
    let dest = restore::check_destination(&restore::place_map(&c, &*e.probe)?, Path::new(text(a, "dest")?))?;
    let (source, p) = if flag(a, "all") {
        (int(a, "source")?, json!({"dest": dest, "all": true, "older": flag(a, "older")}))
    } else {
        let first = a["items"][0]["file"].as_i64().ok_or_else(|| Error::failed("Choose at least one file."))?;
        (restore::file_source(&c, first)?, json!({"dest": dest, "items": a["items"]}))
    };
    Ok(json!(e.enqueue(&c, "restore", Some(source), Some(source), false, false, true, Some(p))?))
}

// ---- history ----

fn events(c: &Connection, a: &Value) -> Result<Value> {
    let before = a["before"].as_i64().unwrap_or(i64::MAX);
    let level = match a["level"].as_str() {
        Some("problems") => "AND level IN('problem','caution')",
        _ => "",
    };
    // Per-file entries belong to a file's own history unless they report trouble.
    let mut st = c.prepare(&format!(
        "SELECT id,ts,level,kind,message,detail,file_id FROM events WHERE id<? {level} AND (file_id IS NULL OR level IN('problem','caution')) ORDER BY id DESC LIMIT 100"
    ))?;
    let v: Vec<Value> = st
        .query_map([before], |r| {
            Ok(json!({"id": r.get::<_, i64>(0)?, "ts": r.get::<_, i64>(1)?, "level": r.get::<_, String>(2)?, "kind": r.get::<_, String>(3)?, "message": r.get::<_, String>(4)?,
                "detail": r.get::<_, Option<String>>(5)?.and_then(|d| serde_json::from_str::<Value>(&d).ok()), "file": r.get::<_, Option<i64>>(6)?}))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(json!(v))
}

fn drill_summary(c: &Connection, id: i64) -> Result<Value> {
    Ok(c.query_row(
        "SELECT d.id,d.place_id,p.name,p.role,d.started_at,d.finished_at,d.state,d.passed,d.failed,d.inconclusive,d.bytes,d.eligible,d.too_large,d.cleaned,
                (SELECT COUNT(DISTINCT x.file_id) FROM drill_files x JOIN drills y ON y.id=x.drill_id WHERE y.place_id=d.place_id AND x.result='passed'),v.label
         FROM drills d JOIN places p ON p.id=d.place_id JOIN volumes v ON v.id=p.volume_id WHERE d.id=?", [id],
        |r| Ok(json!({"id": r.get::<_, i64>(0)?, "place": r.get::<_, i64>(1)?, "place_name": r.get::<_, String>(2)?, "role": r.get::<_, String>(3)?, "started": r.get::<_, i64>(4)?, "finished": r.get::<_, Option<i64>>(5)?,
            "state": r.get::<_, String>(6)?, "passed": r.get::<_, i64>(7)?, "failed": r.get::<_, i64>(8)?, "inconclusive": r.get::<_, i64>(9)?, "bytes": r.get::<_, i64>(10)?, "eligible": r.get::<_, i64>(11)?,
            "too_large": r.get::<_, i64>(12)?, "cleaned": r.get::<_, bool>(13)?, "ever_tested": r.get::<_, i64>(14)?, "volume": r.get::<_, String>(15)?})))?)
}
fn drills(c: &Connection, place: Option<i64>) -> Result<Value> {
    let mut st = c.prepare("SELECT id FROM drills WHERE (?1 IS NULL OR place_id=?1) AND state<>'running' ORDER BY id DESC LIMIT 100")?;
    let ids: Vec<i64> = st.query_map([place], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(json!(ids.into_iter().map(|i| drill_summary(c, i)).collect::<Result<Vec<_>>>()?))
}
fn drill(c: &Connection, id: i64) -> Result<Value> {
    let mut d = drill_summary(c, id)?;
    let mut st = c.prepare("SELECT file_id,path,size,why,expected,actual,result,note,at FROM drill_files WHERE drill_id=? ORDER BY result='passed',seq")?;
    let f: Vec<Value> = st
        .query_map([id], |r| {
            Ok(json!({"file": r.get::<_, i64>(0)?, "path": r.get::<_, String>(1)?, "size": r.get::<_, i64>(2)?, "why": r.get::<_, String>(3)?, "expected": db::hash_col(r, 4)?.map(|h| hex(&h)),
                "actual": db::hash_col(r, 5)?.map(|h| hex(&h)), "result": r.get::<_, String>(6)?, "note": r.get::<_, Option<String>>(7)?, "at": r.get::<_, Option<i64>>(8)?}))
        })?
        .collect::<rusqlite::Result<_>>()?;
    d["files"] = json!(f);
    Ok(d)
}

// ---- recovery key ----

fn key_made(c: &Connection) -> Result<bool> {
    Ok(db::get_setting(c, "key_made")?.is_some())
}

/// Puts a key back into the keychain, after proving it opens a connected backup.
fn enter_key(e: &Engine, typed: &str) -> Result<Value> {
    let key = secrets::normalise(typed);
    let c = e.open_db()?;
    let mut tried = false;
    for p in place::all(&c)?.iter().filter(|p| p.role == "managed" && p.repo_id.is_some()) {
        if let Ok(root) = p.locate(&*e.probe) {
            tried = true;
            let r = crate::restic::Restic::new(&e.restic, &root.join(managed::REPO_DIR), &key, &crate::control::Control::free());
            if r.repo_id()?.is_some() {
                e.secrets.set(&key)?;
                db::set_setting(&c, "key_made", "1")?;
                e.changed();
                return Ok(Value::Null);
            }
        }
    }
    Err(Error::failed(if tried { "That key does not open your backup." } else { "Connect a drive with one of your managed backups first, so the key can be checked." }))
}

/// Opens a backup made elsewhere: the "my computer died" path.
fn open_backup(e: &Engine, a: &Value) -> Result<Value> {
    let path = Path::new(text(a, "path")?);
    let repo = managed::find_repo(path).ok_or_else(|| Error::failed("No backup was found in that folder. Choose the folder named “Backproof - …”."))?;
    let key = match a["key"].as_str().filter(|k| !k.trim().is_empty()) {
        Some(k) => secrets::normalise(k),
        None => e.secrets.get()?.ok_or_else(|| Error::failed("Enter the recovery key for this backup."))?,
    };
    let r = crate::restic::Restic::new(&e.restic, &repo, &key, &crate::control::Control::free());
    r.repo_id()?.ok_or_else(|| Error::failed("No backup was found in that folder."))?;
    let snaps: Vec<Value> = r.snapshots(crate::restic::FILES_TAG)?.iter().rev().map(|s| json!({"id": s.id, "time": s.time_ms})).collect();
    let token = i64::from(u32::from_le_bytes(crate::util::random_bytes()));
    e.typed_keys.lock().unwrap().insert(token, key);
    Ok(json!({"repo": repo, "snapshots": snaps, "token": token}))
}

/// Resolves something Backproof tracks to a path the shell may show in Finder or Explorer.
fn locate(e: &Engine, a: &Value) -> Result<Value> {
    let c = e.open_db()?;
    let p = place::get(&c, int(a, "place")?)?;
    let root = p.locate(&*e.probe)?;
    let Some(f) = a["file"].as_i64() else { return Ok(json!(root)) };
    let rel: String = c
        .query_row("SELECT path FROM copies WHERE file_id=? AND place_id=?", [f, p.id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| Error::failed("There is no copy of this file there."))?;
    Ok(json!(if p.role == "managed" { root } else { paths::safe_join(&root, &rel)? }))
}
