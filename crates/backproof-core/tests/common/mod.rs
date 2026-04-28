//! Fixture drives: temporary folders that can be unplugged, renamed, or filled up.
//! No test reads or writes anything outside its own temporary folder.
#![allow(dead_code)]
use backproof_core::drives::{DriveKind, DriveProbe, Volume};
use backproof_core::engine::{Engine, Settings};
use backproof_core::secrets::{InMemory, SecretStore};
use backproof_core::{api, error};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

#[derive(Clone)]
struct Fake {
    id: String,
    mount: PathBuf,
    device: Option<String>,
    connected: bool,
    free: Option<i64>,
}
#[derive(Default)]
pub struct FakeDrives(Mutex<Vec<Fake>>);

impl DriveProbe for FakeDrives {
    fn volumes(&self) -> Vec<Volume> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|f| f.connected)
            .map(|f| {
                let label = f.mount.file_name().unwrap().to_string_lossy().into_owned();
                Volume {
                    id: f.id.clone(),
                    mount: f.mount.clone(),
                    label: label.clone(),
                    fs: "test".into(),
                    kind: DriveKind::External,
                    device: f.device.clone(),
                    hw_key: None,
                    drive_name: label,
                    total: 1 << 40,
                    free: f.free.unwrap_or(1 << 39),
                    case_sensitive: backproof_core::paths::case_sensitive(&f.mount),
                }
            })
            .collect()
    }
    fn fingerprint(&self) -> String {
        self.0.lock().unwrap().iter().filter(|f| f.connected).map(|f| format!("{}{}", f.id, f.mount.display())).collect()
    }
    fn mount_of(&self, p: &Path) -> Option<PathBuf> {
        self.0.lock().unwrap().iter().filter(|f| f.connected && p.starts_with(&f.mount)).map(|f| f.mount.clone()).next()
    }
    fn is_present(&self, id: &str, mount: &Path, root: &Path) -> bool {
        self.0.lock().unwrap().iter().any(|f| f.id == id && f.connected && f.mount == mount) && std::fs::read_dir(root).is_ok()
    }
    fn free_space(&self, p: &Path) -> Option<i64> {
        self.0.lock().unwrap().iter().find(|f| p.starts_with(&f.mount)).and_then(|f| f.free)
    }
}

pub struct World {
    pub tmp: tempfile::TempDir,
    pub base: PathBuf,
    pub drives: Arc<FakeDrives>,
    pub keys: Arc<InMemory>,
    pub battery: Arc<AtomicBool>,
    pub engine: Arc<Engine>,
}

pub fn restic() -> PathBuf {
    if let Some(p) = std::env::var_os("BACKPROOF_TEST_RESTIC") {
        return p.into();
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/binaries");
    let host = if cfg!(windows) {
        "x86_64-pc-windows-msvc.exe"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64-apple-darwin"
    } else {
        "x86_64-apple-darwin"
    };
    let p = dir.join(format!("restic-{host}"));
    assert!(p.exists(), "Restic is missing. Run: node scripts/fetch-restic.mjs");
    p
}

pub fn engine_at(data: &Path, drives: &Arc<FakeDrives>, keys: Arc<dyn SecretStore>, battery: &Arc<AtomicBool>) -> Arc<Engine> {
    let b = battery.clone();
    Engine::new(data, &restic(), drives.clone(), keys, Arc::new(move || b.load(Ordering::SeqCst))).unwrap()
}

impl World {
    pub fn new() -> Self {
        Self::at(tempfile::tempdir().unwrap())
    }
    pub fn at(tmp: tempfile::TempDir) -> Self {
        let base = backproof_core::place::clean(tmp.path()).unwrap();
        let (drives, keys, battery) = (Arc::new(FakeDrives::default()), Arc::new(InMemory::default()), Arc::new(AtomicBool::new(false)));
        let engine = engine_at(&base.join("app"), &drives, keys.clone(), &battery);
        let w = Self { tmp, base, drives, keys, battery, engine };
        w.settings(|s| s.speed = "full".into());
        w
    }
    /// Plugs in a new drive. Volumes given the same `device` are partitions of one drive.
    pub fn drive(&self, name: &str, device: Option<&str>) -> PathBuf {
        let mount = self.base.join("volumes").join(name);
        std::fs::create_dir_all(&mount).unwrap();
        self.drives.0.lock().unwrap().push(Fake { id: format!("uuid-{name}"), mount: mount.clone(), device: device.map(Into::into), connected: true, free: None });
        self.engine.refresh_drives(true).unwrap();
        mount
    }
    pub fn unplug(&self, name: &str) {
        let mut d = self.drives.0.lock().unwrap();
        let f = d.iter_mut().find(|f| f.id == format!("uuid-{name}")).unwrap();
        f.connected = false;
        // The files really become unreachable, exactly as a reader would find them.
        // Windows refuses to rename a folder with open files, so keep trying briefly.
        for _ in 0..500 {
            if std::fs::rename(&f.mount, self.base.join(format!("unplugged-{name}"))).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("could not unplug {name}");
    }
    /// Reconnects, optionally under a new volume name or drive letter.
    pub fn plug_in(&self, name: &str, as_name: &str) -> PathBuf {
        let mount = self.base.join("volumes").join(as_name);
        std::fs::rename(self.base.join(format!("unplugged-{name}")), &mount).unwrap();
        for f in self.drives.0.lock().unwrap().iter_mut().filter(|f| f.id == format!("uuid-{name}")) {
            f.connected = true;
            f.mount = mount.clone();
        }
        self.engine.refresh_drives(true).unwrap();
        mount
    }
    pub fn set_free(&self, name: &str, free: Option<i64>) {
        self.drives.0.lock().unwrap().iter_mut().filter(|f| f.id == format!("uuid-{name}")).for_each(|f| f.free = free);
    }
    pub fn settings(&self, f: impl FnOnce(&mut Settings)) {
        let mut s = Settings::load(&self.engine.db.lock().unwrap()).unwrap();
        f(&mut s);
        s.save(&self.engine.db.lock().unwrap()).unwrap();
    }
    /// Runs `f` once, on the worker thread, the first time a job in `phase` has made some progress.
    pub fn midway(&self, phase: &'static str, f: impl Fn(&Engine, i64) + Send + Sync + 'static) {
        let (e, fired) = (Arc::downgrade(&self.engine), AtomicBool::new(false));
        self.engine.listen(move |name, v| {
            if name == "progress"
                && v["phase"] == phase
                && v["files_done"].as_i64() > Some(0)
                && v["files_done"].as_i64() < v["files_total"].as_i64()
                && !fired.swap(true, Ordering::SeqCst)
            {
                f(&e.upgrade().unwrap(), v["id"].as_i64().unwrap());
            }
        });
    }
    pub fn restart(&mut self) {
        self.engine = engine_at(&self.base.join("app"), &self.drives, self.keys.clone(), &self.battery);
    }

    pub fn try_call(&self, cmd: &str, a: Value) -> error::Result<Value> {
        api::dispatch(&self.engine, cmd, &a)
    }
    pub fn call(&self, cmd: &str, a: Value) -> Value {
        self.try_call(cmd, a.clone()).unwrap_or_else(|e| panic!("{cmd} {a}: {e}"))
    }
    pub fn source(&self, p: &Path) -> i64 {
        self.call("add_source", json!({"path": p})).as_i64().unwrap()
    }
    pub fn mirror(&self, s: i64, p: &Path) -> i64 {
        self.call("add_mirror", json!({"source": s, "path": p})).as_i64().unwrap()
    }
    pub fn managed(&self, s: i64, p: &Path) -> i64 {
        self.call("add_managed", json!({"source": s, "path": p})).as_i64().unwrap()
    }
    pub fn run(&self) {
        self.engine.run_until_idle().unwrap();
    }
    /// Checks a source and all its copies, and returns the most recent job.
    pub fn check(&self, place: i64, full: bool) -> Value {
        self.call("check", json!({"place": place, "full": full, "copies": true}));
        self.run();
        self.last_job()
    }
    pub fn job(&self, cmd: &str, a: Value) -> Value {
        let id = self.call(cmd, a);
        self.run();
        self.job_by_id(id.as_i64().or(id[0].as_i64()).unwrap())
    }
    pub fn job_by_id(&self, id: i64) -> Value {
        let o = self.call("overview", json!({}));
        let r = self.call("jobs", json!({}));
        o["jobs"].as_array().unwrap().iter().chain(r.as_array().unwrap()).find(|j| j["id"] == id).unwrap_or_else(|| panic!("no job {id}")).clone()
    }
    pub fn last_job(&self) -> Value {
        self.call("jobs", json!({}))[0].clone()
    }
    pub fn overview(&self) -> Value {
        self.call("overview", json!({}))
    }
    pub fn file(&self, path: &str) -> Value {
        let rows = self.call("files", json!({"limit": 500}));
        let id = rows["rows"].as_array().unwrap().iter().find(|r| r["path"] == path).unwrap_or_else(|| panic!("{path} not in {rows}"))["id"].clone();
        self.call("file", json!({"id": id}))
    }
    pub fn verdict(&self, path: &str, place: i64) -> String {
        self.file(path)["copies"].as_array().unwrap().iter().find(|c| c["place"] == place).map(|c| c["verdict"].as_str().unwrap_or("?").to_string()).unwrap_or("absent".into())
    }
    pub fn count(&self, sql: &str) -> i64 {
        self.engine.db.lock().unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
    }
    pub fn leftovers(&self) -> usize {
        ["sandbox", "work"].iter().map(|d| std::fs::read_dir(self.base.join("app").join(d)).map(|d| d.count()).unwrap_or(0)).sum::<usize>()
            + self.count("SELECT COUNT(*) FROM temp_dirs") as usize
    }
}

pub fn write(root: &Path, rel: &str, body: impl AsRef<[u8]>) -> PathBuf {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, body).unwrap();
    p
}
pub fn mtime(p: &Path) -> SystemTime {
    std::fs::metadata(p).unwrap().modified().unwrap()
}
pub fn set_mtime(p: &Path, t: SystemTime) {
    std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
}
/// Changes contents but keeps size and date: what silent corruption looks like.
pub fn corrupt(p: &Path) {
    let t = mtime(p);
    let mut b = std::fs::read(p).unwrap();
    let i = b.len() / 2;
    b[i] ^= 0x40;
    std::fs::write(p, b).unwrap();
    set_mtime(p, t);
}
/// Damage spread through the whole file.
pub fn shred(p: &Path) {
    let mut b = std::fs::read(p).unwrap();
    b.iter_mut().step_by(16).for_each(|x| *x ^= 0x55);
    std::fs::write(p, b).unwrap();
}
/// An ordinary save, with a later date.
pub fn edit(p: &Path, body: &str) {
    let t = mtime(p);
    std::fs::write(p, body).unwrap();
    set_mtime(p, t + Duration::from_secs(60));
}
/// Copies a folder the way Finder or Explorer would, keeping dates.
/// The kind of folder link anyone can make: a symlink, or a junction on Windows.
pub fn link_folder(to: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(to).status().unwrap().success());
}
pub fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let d = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &d);
        } else {
            std::fs::copy(e.path(), &d).unwrap();
            set_mtime(&d, mtime(&e.path()));
        }
    }
}
/// Contents of real files only; links are left out.
pub fn tree(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn go(root: &Path, d: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.file_type().unwrap().is_symlink() {
                continue;
            }
            if e.path().is_dir() {
                go(root, &e.path(), out);
            } else {
                out.insert(backproof_core::paths::key(&backproof_core::paths::rel_string(root, &e.path()).unwrap()), std::fs::read(e.path()).unwrap());
            }
        }
    }
    let mut m = Default::default();
    go(root, root, &mut m);
    m
}
