//! Reports written for someone who has to inspect or recover the data without Backproof.
//! The manifest format is the one `b3sum --check` reads, documented in docs/MANIFEST.md.
use crate::error::Result;
use crate::paths;
use crate::place;
use crate::status;
use crate::util::{files, hex, human_bytes, local_stamp, local_time, now_ms};
use crate::{db, engine::Settings};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// One `hash  path` line per file with a recorded version, sorted by path.
pub fn manifest(c: &Connection, source: i64) -> Result<String> {
    let mut st =
        c.prepare("SELECT v.hash,f.path FROM files f JOIN versions v ON v.id=f.version_id WHERE f.source_id=? AND f.origin='source' AND f.retired_at IS NULL ORDER BY f.path")?;
    let mut out = String::new();
    let mut q = st.query([source])?;
    while let Some(r) = q.next()? {
        let (h, p) = (db::hash_col(r, 0)?.unwrap_or_default(), r.get::<_, String>(1)?);
        // b3sum marks lines whose path needed escaping with a leading backslash.
        if p.contains(['\\', '\n', '\r']) {
            let _ = writeln!(out, "\\{}  {}", hex(&h), p.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r"));
        } else {
            let _ = writeln!(out, "{}  {p}", hex(&h));
        }
    }
    Ok(out)
}
/// Path key to lowercase hex hash.
pub fn parse_manifest(s: &str) -> HashMap<String, String> {
    s.lines()
        .filter_map(|l| {
            let (escaped, l) = l.strip_prefix('\\').map_or((false, l), |r| (true, r));
            let (h, p) = l.split_once("  ")?;
            let p = if escaped {
                let mut out = String::new();
                let mut it = p.chars();
                while let Some(c) = it.next() {
                    out.push(if c != '\\' {
                        c
                    } else {
                        match it.next()? {
                            'n' => '\n',
                            'r' => '\r',
                            c => c,
                        }
                    });
                }
                out
            } else {
                p.to_string()
            };
            Some((paths::key(&p), h.to_string()))
        })
        .collect()
}

fn csv(cells: &[String]) -> String {
    let mut l = cells
        .iter()
        .map(|c| {
            // Keep spreadsheets from running a file name as a formula.
            let c = if c.starts_with(['=', '+', '-', '@', '\t']) { format!("'{c}") } else { c.clone() };
            if c.contains([',', '"', '\n', '\r']) { format!("\"{}\"", c.replace('"', "\"\"")) } else { c }
        })
        .collect::<Vec<_>>()
        .join(",");
    l.push_str("\r\n");
    l
}
fn row(cells: &[&str]) -> String {
    csv(&cells.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}
fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
fn when(t: Option<i64>) -> String {
    t.map(local_time).unwrap_or_else(|| "never".into())
}

pub fn bucket_words(b: &str) -> &'static str {
    match b {
        "many" => "Verified on two or more other drives",
        "one" => "Verified on one other drive",
        "same_drive" => "Verified, but not on a separate drive",
        "unverified" => "Backed up, never read back",
        "outdated" => "Only an older version is backed up",
        _ => "No usable copy",
    }
}
pub fn issue_words(i: &str) -> &'static str {
    match i {
        "original_missing" => "Original is missing",
        "original_unreadable" => "Original could not be read",
        "original_cloud_only" => "Original is stored only in a cloud service",
        "original_changing" => "Original was in use when checked",
        "original_unexplained" => "Original changed without a new date",
        "original_older" => "Original was replaced by an older file",
        "original_emptied" => "Original is now empty",
        "copy_damaged" => "A copy is probably damaged",
        "copy_unreadable" => "A copy could not be read",
        "copy_diverged" => "A copy was changed separately",
        "copy_missing" => "A copy is missing",
        "undetermined" => "Copies disagree; undetermined",
        _ => "",
    }
}

pub fn export(c: &Connection, into: &Path) -> Result<PathBuf> {
    let dir = crate::restore::free_name(into, &format!("Backproof report {}", local_stamp(now_ms(), "%Y-%m-%d %H.%M")));
    std::fs::create_dir(&dir)?;
    let places = place::all(c)?;
    let set = Settings::load(c)?;

    // files.csv: one line per file and place, so nothing about any copy is hidden.
    let mut f = std::io::BufWriter::new(std::fs::File::create(dir.join("files.csv"))?);
    f.write_all("\u{feff}".as_bytes())?;
    f.write_all(
        row(&[
            "folder",
            "file",
            "protection",
            "issue",
            "recorded_blake3",
            "recorded_size",
            "recorded_at",
            "place",
            "place_type",
            "path_in_place",
            "state",
            "verdict",
            "blake3_when_read",
            "last_read",
            "last_restore_test",
            "note",
        ])
        .as_bytes(),
    )?;
    let names: HashMap<i64, &place::Place> = places.iter().map(|p| (p.id, p)).collect();
    {
        let mut st = c.prepare(
            "SELECT f.source_id,f.path,f.bucket,f.issue,v.hash,v.size,v.recorded_at,c.place_id,c.path,c.state,c.verdict,c.hash,c.checked_at,c.tested_at,c.note,f.origin
             FROM files f LEFT JOIN versions v ON v.id=f.version_id JOIN copies c ON c.file_id=f.id WHERE f.retired_at IS NULL ORDER BY f.source_id,f.path,c.place_id",
        )?;
        let mut q = st.query([])?;
        while let Some(r) = q.next()? {
            let name = |id: i64| names.get(&id).map(|p| p.name.clone()).unwrap_or_default();
            let hash = |i: usize| -> rusqlite::Result<String> { Ok(db::hash_col(r, i)?.map(|h| hex(&h)).unwrap_or_default()) };
            let s = |i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
            let n = |i: usize| -> rusqlite::Result<Option<i64>> { r.get(i) };
            let extra = s(15)? == "copy_only";
            let pid: i64 = r.get(7)?;
            f.write_all(
                csv(&[
                    name(r.get(0)?),
                    s(1)?,
                    if extra { "Exists only in this copy".into() } else { bucket_words(&s(2)?).into() },
                    issue_words(&s(3)?).into(),
                    hash(4)?,
                    n(5)?.map(|x| x.to_string()).unwrap_or_default(),
                    n(6)?.map(local_time).unwrap_or_default(),
                    name(pid),
                    names.get(&pid).map(|p| p.role.clone()).unwrap_or_default(),
                    s(8)?,
                    s(9)?,
                    s(10)?,
                    hash(11)?,
                    n(12)?.map(local_time).unwrap_or_default(),
                    n(13)?.map(local_time).unwrap_or_default(),
                    s(14)?,
                ])
                .as_bytes(),
            )?;
        }
    }
    f.flush()?;

    let mut f = std::io::BufWriter::new(std::fs::File::create(dir.join("history.csv"))?);
    f.write_all("\u{feff}".as_bytes())?;
    f.write_all(row(&["time", "level", "kind", "message", "evidence"]).as_bytes())?;
    {
        let mut st = c.prepare("SELECT ts,level,kind,message,detail FROM events ORDER BY id")?;
        let mut q = st.query([])?;
        while let Some(r) = q.next()? {
            f.write_all(csv(&[local_time(r.get(0)?), r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, Option<String>>(4)?.unwrap_or_default()]).as_bytes())?;
        }
    }
    f.flush()?;
    for p in places.iter().filter(|p| p.role == "source") {
        let safe: String = p.name.chars().map(|c| if c.is_alphanumeric() || " -_.".contains(c) { c } else { '_' }).collect();
        std::fs::write(dir.join(format!("manifest {} {safe}.b3", p.id)), manifest(c, p.id)?)?;
    }
    std::fs::write(dir.join("report.html"), html(c, &places, &set)?)?;
    Ok(dir)
}

fn html(c: &Connection, places: &[place::Place], set: &Settings) -> Result<String> {
    let mut h = String::from(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>Backproof report</title><style>
:root{color-scheme:light dark}body{font:15px/1.5 system-ui,sans-serif;max-width:60rem;margin:3rem auto;padding:0 1.25rem}h1{font-size:1.6rem}h2{font-size:1.15rem;margin-top:2.5rem}
table{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}th,td{text-align:left;padding:.4rem .8rem .4rem 0;border-bottom:1px solid color-mix(in srgb,currentColor 18%,transparent);vertical-align:top}
td.n,th.n{text-align:right}code{font-size:.85em;overflow-wrap:anywhere}.note{opacity:.75}@media print{body{margin:0}}</style>"#,
    );
    let _ = write!(
        h,
        "<h1>Backproof report</h1><p>Made {}. This describes what was known at that time. A file counts as verified only if a copy’s contents were read and matched the recorded version. Times shown for a copy are when it was last read.</p>",
        esc(&local_time(now_ms()))
    );
    let mixes: HashMap<i64, status::Mix> = places.iter().filter(|p| p.role == "source").map(|p| Ok((p.id, status::load_mix(c, p.id)?))).collect::<Result<_>>()?;
    let _ = write!(
        h,
        "<h2>If one drive failed</h2><table><tr><th>Drive<th class=n>Files needing a copy<th class=n>Recoverable, verified<th class=n>Backed up, never read back<th class=n>Only older version<th class=n>Cannot tell<th class=n>No copy</tr>"
    );
    let mut st = c.prepare("SELECT DISTINCT d.id,d.name,d.known FROM drives d JOIN volumes v ON v.drive_id=d.id JOIN places p ON p.volume_id=v.id ORDER BY d.id")?;
    for d in st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?)))? {
        let (id, name, known) = d?;
        let w = status::what_if(places, &mixes, id);
        let _ = write!(
            h,
            "<tr><td>{}{}<td class=n>{}<td class=n>{}<td class=n>{}<td class=n>{}<td class=n>{}<td class=n>{}</tr>",
            esc(&name),
            if known { "" } else { " <span class=note>(hardware not identified)</span>" },
            w.affected,
            w.recoverable,
            w.unverified,
            w.older,
            w.uncertain,
            w.lost
        );
    }
    h.push_str("</table>");
    for s in places.iter().filter(|p| p.role == "source") {
        let b = status::bucket_counts(c, s.id)?;
        let _ = write!(h, "<h2>{}</h2><p><code>{}</code></p><table>", esc(&s.name), esc(&s.root().to_string_lossy()));
        for k in ["many", "one", "same_drive", "unverified", "outdated", "none"] {
            let _ = write!(h, "<tr><td>{}<td class=n>{}</tr>", bucket_words(k), b.get(k).copied().unwrap_or(0));
        }
        h.push_str("</table><table><tr><th>Copy<th>Type<th>Folder<th>Last check<th>Last full read<th>Last backup</tr>");
        for p in places.iter().filter(|p| p.source_id == s.id) {
            let t: (Option<i64>, Option<i64>, Option<i64>) =
                c.query_row("SELECT last_check_at,last_full_at,last_backup_at FROM places WHERE id=?", [p.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            let kind = match p.role.as_str() {
                "source" => "Original",
                "mirror" => "Ordinary folder",
                _ => "Managed backup (Restic)",
            };
            let _ = write!(
                h,
                "<tr><td>{}<td>{kind}<td><code>{}</code>{}<td>{}<td>{}<td>{}</tr>",
                esc(&p.name),
                esc(&p.root().to_string_lossy()),
                if p.connected { "" } else { " <span class=note>(not connected)</span>" },
                when(t.0),
                when(t.1),
                if p.role == "managed" { when(t.2) } else { "–".into() }
            );
        }
        h.push_str("</table>");
    }
    h.push_str("<h2>Files needing attention</h2>");
    let mut st = c.prepare("SELECT f.path,f.issue,f.bucket,v.hash FROM files f LEFT JOIN versions v ON v.id=f.version_id WHERE f.issue IS NOT NULL AND f.retired_at IS NULL AND f.origin='source' ORDER BY f.source_id,f.path LIMIT 1001")?;
    let rows: Vec<(String, String, String, Option<[u8; 32]>)> =
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, db::hash_col(r, 3)?)))?.collect::<rusqlite::Result<_>>()?;
    if rows.is_empty() {
        h.push_str("<p>None at the last check.</p>");
    } else {
        h.push_str("<table><tr><th>File<th>Finding<th>Protection<th>Recorded BLAKE3</tr>");
        for r in rows.iter().take(1000) {
            let _ = write!(h, "<tr><td>{}<td>{}<td>{}<td><code>{}</code></tr>", esc(&r.0), issue_words(&r.1), bucket_words(&r.2), r.3.map(|x| hex(&x)).unwrap_or_default());
        }
        h.push_str("</table>");
        if rows.len() > 1000 {
            h.push_str("<p>The first 1,000 are shown. All of them are in files.csv.</p>");
        }
    }
    h.push_str("<h2>Restore tests</h2>");
    let mut st = c.prepare(
        "SELECT d.id,d.started_at,p.name,d.passed,d.failed,d.inconclusive,d.eligible,d.bytes,d.state FROM drills d JOIN places p ON p.id=d.place_id ORDER BY d.id DESC LIMIT 20",
    )?;
    let drills: Vec<(i64, i64, String, i64, i64, i64, i64, i64, String)> =
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)))?.collect::<rusqlite::Result<_>>()?;
    if drills.is_empty() {
        h.push_str("<p>No restore test has been run.</p>");
    }
    for (n, d) in drills.iter().enumerate() {
        let total = d.3 + d.4 + d.5;
        let _ = write!(
            h,
            "<details{}><summary>{} – {}: {} of {} matched ({}); {} stored versions were eligible{}</summary><table><tr><th>File<th>Why chosen<th>Result<th>Recorded BLAKE3</tr>",
            if n == 0 { " open" } else { "" },
            esc(&local_time(d.1)),
            esc(&d.2),
            d.3,
            files(total),
            human_bytes(d.7),
            d.6,
            if d.8 == "done" { "" } else { " – did not finish" }
        );
        let mut q = c.prepare_cached("SELECT path,why,result,note,expected FROM drill_files WHERE drill_id=? ORDER BY seq")?;
        for x in q.query_map([d.0], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?, db::hash_col(r, 4)?)))? {
            let x = x?;
            let _ = write!(
                h,
                "<tr><td>{}<td>{}<td>{}{}<td><code>{}</code></tr>",
                esc(&x.0),
                x.1,
                x.2,
                x.3.map(|n| format!(": {}", esc(&n))).unwrap_or_default(),
                x.4.map(|x| hex(&x)).unwrap_or_default()
            );
        }
        h.push_str("</table></details>");
    }
    let _ = write!(h, "<h2>Recovering files</h2><ul><li><b>Ordinary folders</b> can be opened and copied directly.<li><b>Managed backups</b> are Restic repositories. Each has a “HOW TO RECOVER.txt” beside it with the exact commands. They need your recovery key, which is not in this report.<li>To check recovered files yourself, install <a href=\"https://github.com/BLAKE3-team/BLAKE3\">b3sum</a>, open a terminal in the recovered folder, and run <code>b3sum --check</code> with the manifest file from this report.</ul>
<h2>What this report cannot tell you</h2><ul><li>Whether a file was already damaged before Backproof first read it.<li>The condition of files that a restore test did not include.<li>Anything that happened to a copy after its last read. Copies not read in {} days are flagged in the app.</ul></html>", set.stale_days);
    Ok(h)
}

/// The printable recovery sheet. The one place the key is written to a file, at the user's request.
pub fn recovery_sheet(c: &Connection, key: &str) -> Result<String> {
    let mut s = format!(
        "BACKPROOF RECOVERY SHEET\r\nMade {}\r\n\r\nRecovery key:\r\n\r\n    {key}\r\n\r\nThis key opens every managed backup made by Backproof on this computer:\r\n\r\n",
        local_time(now_ms())
    );
    let mut any = false;
    for p in place::all(c)?.iter().filter(|p| p.role == "managed") {
        any = true;
        let _ = write!(s, "  - {} on “{}”\r\n    {}\r\n", p.name, p.volume_label, p.root().display());
    }
    if !any {
        s.push_str("  (none yet)\r\n");
    }
    s.push_str("\r\nKeep this sheet somewhere other than this computer and the backup drives.\r\nAnyone with the key and a backup drive can read your files.\r\nWithout the key, nobody can open these backups, including the makers of Backproof.\r\n\r\nTo recover on any computer: install Backproof and choose “Recover from a Backproof\r\nbackup”, or install Restic (https://restic.net) and follow “HOW TO RECOVER.txt” in the\r\nbackup folder. When asked for a password, enter the key with its dashes.\r\n");
    Ok(s)
}

/// Used by the interface for one file's evidence.
pub fn events_for(c: &Connection, file: i64) -> Result<Vec<Value>> {
    let mut st = c.prepare_cached("SELECT ts,level,message,detail FROM events WHERE file_id=? ORDER BY id DESC LIMIT 100")?;
    Ok(st
        .query_map([file], |r| {
            Ok(serde_json::json!({"ts": r.get::<_, i64>(0)?, "level": r.get::<_, String>(1)?, "message": r.get::<_, String>(2)?,
        "detail": r.get::<_, Option<String>>(3)?.and_then(|d| serde_json::from_str::<Value>(&d).ok())}))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manifest_round_trips_odd_names() {
        let c = db::open_memory().unwrap();
        c.execute_batch("INSERT INTO drives VALUES(1,NULL,'d','internal',1,0,0); INSERT INTO volumes VALUES('v',1,'v','x','/',1,1,0,0,0); INSERT INTO places(id,role,name,volume_id,rel_path,created_at) VALUES(1,'source','s','v','',0);").unwrap();
        for (i, p) in ["a b.txt", "back\\slash", "new\nline", "ünï/ file"].iter().enumerate() {
            c.execute("INSERT INTO files(id,source_id,key,fold,path,first_seen,version_id) VALUES(?1,1,?2,?2,?2,0,?1)", rusqlite::params![i as i64 + 1, p]).unwrap();
            c.execute("INSERT INTO versions VALUES(?1,?1,?2,1,1,1,1,'first_seen')", rusqlite::params![i as i64 + 1, vec![i as u8; 32]]).unwrap();
        }
        let m = parse_manifest(&manifest(&c, 1).unwrap());
        assert_eq!(m.len(), 4);
        assert_eq!(m["new\nline"], hex(&[2; 32]));
        assert_eq!(m["back\\slash"], hex(&[1; 32]));
    }
    #[test]
    fn csv_is_safe_to_open() {
        assert_eq!(row(&["=1+1", "a,b", "q\"q"]), "'=1+1,\"a,b\",\"q\"\"q\"\r\n");
    }
}
