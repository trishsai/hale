//! Folders the user chose, and finding them again after renames, new letters, or reconnects.
use crate::drives::DriveProbe;
use crate::error::{Error, Result};
use crate::paths;
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::path::{Path, PathBuf};

pub const MAC_DATA: &str = "/System/Volumes/Data";

#[derive(Debug, Clone)]
pub struct Place {
    pub id: i64,
    pub role: String,
    pub source_id: i64,
    pub name: String,
    pub volume_id: String,
    pub rel_path: String,
    pub repo_id: Option<String>,
    pub volume_label: String,
    pub mount: String,
    pub connected: bool,
    pub case_sensitive: bool,
    pub drive_id: i64,
    pub drive_known: bool,
}

const SELECT: &str = "SELECT p.id,p.role,COALESCE(p.source_id,p.id),p.name,p.volume_id,p.rel_path,p.repo_id,v.label,v.mount,v.connected,v.case_sensitive,d.id,d.known
  FROM places p JOIN volumes v ON v.id=p.volume_id JOIN drives d ON d.id=v.drive_id";

fn row(r: &Row) -> rusqlite::Result<Place> {
    Ok(Place {
        id: r.get(0)?,
        role: r.get(1)?,
        source_id: r.get(2)?,
        name: r.get(3)?,
        volume_id: r.get(4)?,
        rel_path: r.get(5)?,
        repo_id: r.get(6)?,
        volume_label: r.get(7)?,
        mount: r.get(8)?,
        connected: r.get(9)?,
        case_sensitive: r.get(10)?,
        drive_id: r.get(11)?,
        drive_known: r.get(12)?,
    })
}

pub fn get(db: &Connection, id: i64) -> Result<Place> {
    db.query_row(&format!("{SELECT} WHERE p.id=?"), [id], row).optional()?.ok_or_else(|| Error::failed("That folder is no longer part of Backproof."))
}
pub fn all(db: &Connection) -> Result<Vec<Place>> {
    let mut st = db.prepare(&format!("{SELECT} ORDER BY COALESCE(p.source_id,p.id), p.source_id IS NOT NULL, p.id"))?;
    Ok(st.query_map([], row)?.collect::<rusqlite::Result<_>>()?)
}
pub fn of_source(db: &Connection, source: i64) -> Result<Vec<Place>> {
    Ok(all(db)?.into_iter().filter(|p| p.source_id == source).collect())
}

impl Place {
    /// Where the folder is now, assuming its volume is mounted where last seen.
    pub fn root(&self) -> PathBuf {
        join_mount(&self.mount, &self.rel_path)
    }
    /// The drive, only when its hardware identity is certain.
    pub fn certain_drive(&self) -> Option<i64> {
        self.drive_known.then_some(self.drive_id)
    }
    /// Checks that the right volume is mounted and the folder can be listed.
    pub fn locate(&self, probe: &dyn DriveProbe) -> Result<PathBuf> {
        if !self.connected {
            return Err(Error::disconnected(&self.volume_label));
        }
        let root = self.root();
        if probe.is_present(&self.volume_id, Path::new(&self.mount), &root) {
            return Ok(root);
        }
        if probe.is_present(&self.volume_id, Path::new(&self.mount), Path::new(&self.mount)) {
            return Err(match std::fs::read_dir(&root) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Error::failed(format!("“{}” could not be opened. {}", root.display(), crate::error::explain_io(&e))),
                _ => Error::failed(format!("“{}” is connected, but the folder “{}” is no longer there.", self.volume_label, root.display())),
            });
        }
        Err(Error::disconnected(&self.volume_label))
    }
    pub fn still_there(&self, probe: &dyn DriveProbe) -> bool {
        probe.is_present(&self.volume_id, Path::new(&self.mount), Path::new(&self.mount))
    }
}

fn join_mount(mount: &str, rel: &str) -> PathBuf {
    let base = if mount == MAC_DATA { "/" } else { mount };
    let mut p = PathBuf::from(base);
    for part in rel.split('/').filter(|s| !s.is_empty()) {
        p.push(part);
    }
    p
}

/// Splits an absolute path into (volume, path within it).
pub fn identify(probe: &dyn DriveProbe, path: &Path) -> Result<(crate::drives::Volume, String)> {
    let path = clean(path)?;
    let vol = probe.volume_of(&path).ok_or_else(|| Error::failed("Backproof could not work out which drive this folder is on, so it cannot use it."))?;
    let rel = paths::rel_string(&vol.mount, &path)
        .or_else(|| if vol.mount == Path::new(MAC_DATA) { paths::rel_string(Path::new("/"), &path) } else { None })
        .or_else(|| paths::rel_string(&paths::canon(&vol.mount), &path))
        .ok_or_else(|| Error::failed("This folder’s name contains characters Backproof cannot store."))?;
    Ok((vol, rel))
}

/// Resolves links and removes Windows' `\\?\` prefix.
pub fn clean(path: &Path) -> Result<PathBuf> {
    let c = std::fs::canonicalize(path)?;
    let s = c.to_string_lossy();
    Ok(match s.strip_prefix(r"\\?\") {
        Some(r) if r.starts_with(r"UNC\") => PathBuf::from(format!(r"\\{}", &r[4..])),
        Some(r) => PathBuf::from(r),
        None => c.clone(),
    })
}

pub fn insert(db: &Connection, role: &str, source: Option<i64>, name: &str, volume: &str, rel: &str) -> Result<i64> {
    db.execute("INSERT INTO places(role,source_id,name,volume_id,rel_path,created_at) VALUES(?,?,?,?,?,?)", params![role, source, name, volume, rel, crate::util::now_ms()])?;
    Ok(db.last_insert_rowid())
}
