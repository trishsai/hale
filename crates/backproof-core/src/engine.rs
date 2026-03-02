//! Owns the database, the job queue, and the two background threads.
//! One job runs at a time: parallel work on one spinning drive is slower, not faster.
use crate::control::Control;
use crate::db::{self, Event};
use crate::drives::{self, DriveProbe};
use crate::error::{Error, Kind, Result};
use crate::place::{self, Place};
use crate::secrets::SecretStore;
use crate::util::{files, now_ms};
use crate::{drill, managed, restore, scan, status};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Days between scheduled runs; 0 turns that schedule off.
    pub quick_days: i64,
    pub full_days: i64,
    pub drill_days: i64,
    pub backup_days: i64,
    /// A verified copy older than this is shown as "not checked recently".
    pub stale_days: i64,
    /// "gentle", "balanced", "full", or a number of MB per second.
    pub speed: String,
    pub run_on_battery: bool,
    pub drill_files: i64,
    pub drill_mb: i64,
}
impl Default for Settings {
    fn default() -> Self {
        Self { quick_days: 1, full_days: 30, drill_days: 7, backup_days: 1, stale_days: 45, speed: "balanced".into(), run_on_battery: false, drill_files: 12, drill_mb: 1000 }
    }
}
impl Settings {
    pub fn load(c: &Connection) -> Result<Self> {
        Ok(db::get_setting(c, "settings")?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
    }
    pub fn save(&self, c: &Connection) -> Result<()> {
        db::set_setting(c, "settings", &serde_json::to_string(self)?)
    }
    pub fn clamp(mut self) -> Self {
        for d in [&mut self.quick_days, &mut self.full_days, &mut self.drill_days, &mut self.backup_days] {
            *d = (*d).clamp(0, 3650);
        }
        self.stale_days = self.stale_days.clamp(1, 3650);
        self.drill_files = self.drill_files.clamp(1, 500);
        self.drill_mb = self.drill_mb.clamp(10, 1_000_000);
        self
    }
    fn limit(&self) -> u64 {
        match self.speed.as_str() {
            "gentle" => 40_000_000,
            "full" => 0,
            // A number is a limit in MB per second.
            s => s.parse::<u64>().map(|mb| mb.clamp(1, 100_000) * 1_000_000).unwrap_or(150_000_000),
        }
    }
}

type Listener = Box<dyn Fn(&str, &Value) + Send + Sync>;

pub struct Engine {
    pub data: PathBuf,
    pub probe: Arc<dyn DriveProbe>,
    pub secrets: Arc<dyn SecretStore>,
    pub restic: PathBuf,
    pub on_battery: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Connection for the interface. The worker uses its own, so the window stays responsive.
    pub db: Mutex<Connection>,
    running: Mutex<Option<(i64, Control)>>,
    live: Mutex<Value>,
    wake: (Mutex<bool>, Condvar),
    listeners: Mutex<Vec<Listener>>,
    fingerprint: Mutex<Option<String>>,
    stop: AtomicBool,
    /// Keys typed to open a backup from another computer. Held in memory only.
    pub typed_keys: Mutex<HashMap<i64, String>>,
}

/// Everything a running job needs.
pub struct Run<'a> {
    pub eng: &'a Engine,
    pub db: Connection,
    pub job: i64,
    pub full: bool,
    pub ctl: Control,
    pub started: i64,
    pub source_case_sensitive: bool,
    begun: Instant,
    prior_ms: i64,
    prior_bytes: i64,
    phase: String,
    done: (i64, i64, i64, i64),
    listed: i64,
    path: String,
    published: Instant,
}

impl Run<'_> {
    pub fn phase(&mut self, p: &str) -> Result<()> {
        self.phase = p.into();
        self.path.clear();
        self.db.execute("UPDATE jobs SET phase=?,updated_at=? WHERE id=?", params![p, now_ms(), self.job])?;
        self.publish(true);
        Ok(())
    }
    pub fn totals(&mut self, files: i64, bytes: i64, files_done: i64, bytes_done: i64) -> Result<()> {
        self.done = (files_done, files, bytes_done, bytes);
        self.begun = Instant::now();
        self.prior_ms = 0;
        self.prior_bytes = bytes_done;
        self.save()?;
        self.publish(true);
        Ok(())
    }
    pub fn advance(&mut self, files: i64, bytes: i64) -> Result<()> {
        self.done.0 += files;
        self.done.2 += bytes;
        self.save()?;
        self.publish(false);
        Ok(())
    }
    pub fn set_done(&mut self, files: i64, bytes: i64) {
        self.done.0 = files;
        self.done.2 = bytes;
        self.publish(false);
    }
    pub fn set_progress(&mut self, files: i64, files_total: i64, bytes: i64, bytes_total: i64) {
        self.done = (files, files_total, bytes, bytes_total);
        self.publish(false);
    }
    fn save(&self) -> Result<()> {
        self.db.prepare_cached("UPDATE jobs SET files_done=?,files_total=?,bytes_done=?,bytes_total=?,updated_at=? WHERE id=?")?.execute(params![
            self.done.0,
            self.done.1,
            self.done.2,
            self.done.3,
            now_ms(),
            self.job
        ])?;
        Ok(())
    }
    pub fn listed(&mut self, n: i64) -> Result<()> {
        self.listed = n;
        self.publish(false);
        Ok(())
    }
    pub fn current(&mut self, path: &str) {
        self.path = path.into();
        self.publish(false);
    }
    fn publish(&mut self, now: bool) {
        if !now && self.published.elapsed() < Duration::from_millis(250) {
            return;
        }
        self.published = Instant::now();
        let ms = self.prior_ms + self.begun.elapsed().as_millis() as i64;
        let moved = (self.done.2 - self.prior_bytes).max(0);
        let rate = if ms > 1500 { moved * 1000 / ms } else { 0 };
        let left = self.done.3 - self.done.2;
        let v = json!({
            "id": self.job, "phase": self.phase, "path": self.path, "listed": self.listed,
            "files_done": self.done.0, "files_total": self.done.1, "bytes_done": self.done.2, "bytes_total": self.done.3,
            "rate": rate, "seconds_left": if rate > 0 && ms > 5000 { Some(left / rate) } else { None },
        });
        *self.eng.live.lock().unwrap() = v.clone();
        self.eng.emit("progress", &v);
    }
    /// Call before concluding anything from a failed or absent read.
    pub fn must_be_present(&self, p: &Place, root: &Path) -> Result<()> {
        if self.eng.probe.is_present(&p.volume_id, Path::new(&p.mount), root) { Ok(()) } else { p.locate(&*self.eng.probe).map(|_| ()) }
    }
    pub fn key(&self) -> Result<String> {
        self.eng.secrets.get()?.ok_or_else(|| {
            Error::failed("The recovery key is not in this computer’s keychain, so this backup cannot be opened. Enter the key from your recovery sheet in Settings.")
        })
    }
}

impl Engine {
    pub fn new(data: &Path, restic: &Path, probe: Arc<dyn DriveProbe>, secrets: Arc<dyn SecretStore>, on_battery: Arc<dyn Fn() -> bool + Send + Sync>) -> Result<Arc<Self>> {
        std::fs::create_dir_all(data)?;
        let c = db::open(&data.join("history.sqlite"))?;
        let e = Arc::new(Self {
            data: data.into(),
            probe,
            secrets,
            restic: restic.into(),
            on_battery,
            db: Mutex::new(c),
            running: Mutex::new(None),
            live: Mutex::new(Value::Null),
            wake: (Mutex::new(false), Condvar::new()),
            listeners: Mutex::new(vec![]),
            fingerprint: Mutex::new(None),
            stop: AtomicBool::new(false),
            typed_keys: Mutex::new(HashMap::new()),
        });
        e.recover_from_restart()?;
        e.refresh_drives(true)?;
        Ok(e)
    }
    pub fn open_db(&self) -> Result<Connection> {
        db::open(&self.data.join("history.sqlite"))
    }
    pub fn listen(&self, f: impl Fn(&str, &Value) + Send + Sync + 'static) {
        self.listeners.lock().unwrap().push(Box::new(f));
    }
    pub fn emit(&self, name: &str, v: &Value) {
        for l in self.listeners.lock().unwrap().iter() {
            l(name, v);
        }
    }
    pub fn changed(&self) {
        self.emit("changed", &Value::Null);
    }
    pub fn live(&self) -> Value {
        self.live.lock().unwrap().clone()
    }

    /// Work that was running when the app closed or the computer lost power goes back in line.
    fn recover_from_restart(&self) -> Result<()> {
        let c = self.db.lock().unwrap();
        let n = c.execute("UPDATE jobs SET state='queued',reason='resumed' WHERE state='running'", [])?;
        if n > 0 {
            db::log(
                &c,
                Event {
                    level: "info",
                    kind: "resumed",
                    msg: "Backproof closed while work was in progress. It will continue from the last saved point.".into(),
                    ..Default::default()
                },
            )?;
        }
        c.execute("UPDATE drills SET state='interrupted' WHERE state='running'", [])?;
        // A backup opened with a typed key cannot continue without that key.
        c.execute(
            "UPDATE jobs SET state='failed',message='Backproof was closed before this finished. Start it again.' WHERE kind='recover' AND state IN('queued','waiting','paused')",
            [],
        )?;
        restore::clean_temp_dirs(&c, None)?;
        Ok(())
    }

    /// Returns true when something about the connected drives changed.
    pub fn refresh_drives(&self, force: bool) -> Result<bool> {
        let fp = self.probe.fingerprint();
        {
            let mut last = self.fingerprint.lock().unwrap();
            if !force && last.as_deref() == Some(&fp) {
                return Ok(false);
            }
            *last = Some(fp);
        }
        let vols = self.probe.volumes();
        let mut c = self.db.lock().unwrap();
        let layout = |c: &Connection| -> Result<Vec<(i64, i64, bool)>> { Ok(place::all(c)?.iter().map(|p| (p.id, p.drive_id, p.drive_known)).collect()) };
        let before = layout(&c)?;
        let tx = c.transaction()?;
        drives::register(&tx, &vols, now_ms())?;
        tx.commit()?;
        if layout(&c)? != before {
            for p in place::all(&c)?.iter().filter(|p| p.role == "source") {
                status::evaluate(&mut c, p.id, None)?;
            }
        }
        drop(c);
        self.changed();
        self.poke();
        Ok(true)
    }

    // ---- queue ----

    /// Adds a job unless the same one is already waiting or running.
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue(
        &self,
        c: &Connection,
        kind: &str,
        place: Option<i64>,
        source: Option<i64>,
        full: bool,
        scheduled: bool,
        allow_battery: bool,
        params_json: Option<Value>,
    ) -> Result<i64> {
        if params_json.is_none() {
            let same: Option<i64> = c
                .query_row(
                    "SELECT id FROM jobs WHERE kind=? AND place_id IS ? AND full=? AND state IN('queued','running','waiting','paused') ORDER BY id LIMIT 1",
                    params![kind, place, full],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(id) = same {
                if !scheduled {
                    c.execute("UPDATE jobs SET state='queued',reason=NULL WHERE id=? AND state='paused'", [id])?;
                    c.execute("UPDATE jobs SET by_schedule=0,allow_battery=MAX(allow_battery,?) WHERE id=?", params![allow_battery, id])?;
                }
                self.poke();
                return Ok(id);
            }
        }
        let now = now_ms();
        c.execute(
            "INSERT INTO jobs(kind,place_id,source_id,full,by_schedule,allow_battery,params,state,created_at,updated_at) VALUES(?,?,?,?,?,?,?,'queued',?,?)",
            params![kind, place, source, full, scheduled, allow_battery, params_json.map(|p| p.to_string()), now, now],
        )?;
        let id = c.last_insert_rowid();
        self.poke();
        Ok(id)
    }

    pub fn poke(&self) {
        *self.wake.0.lock().unwrap() = true;
        self.wake.1.notify_all();
    }
    pub fn pause(&self, id: i64) -> Result<()> {
        if let Some((j, c)) = &*self.running.lock().unwrap()
            && *j == id
        {
            c.pause();
            return Ok(());
        }
        self.db.lock().unwrap().execute("UPDATE jobs SET state='paused' WHERE id=? AND state IN('queued','waiting')", [id])?;
        self.changed();
        Ok(())
    }
    pub fn resume(&self, id: i64, allow_battery: bool) -> Result<()> {
        self.db.lock().unwrap().execute(
            "UPDATE jobs SET state='queued',reason=NULL,allow_battery=MAX(allow_battery,?) WHERE id=? AND state IN('paused','waiting','failed')",
            params![allow_battery, id],
        )?;
        self.poke();
        self.changed();
        Ok(())
    }
    pub fn cancel(&self, id: i64) -> Result<()> {
        if let Some((j, c)) = &*self.running.lock().unwrap()
            && *j == id
        {
            c.cancel();
            return Ok(());
        }
        let c = self.db.lock().unwrap();
        c.execute("UPDATE jobs SET state='cancelled',finished_at=? WHERE id=? AND state IN('queued','waiting','paused')", params![now_ms(), id])?;
        forget_journal(&c, id)?;
        drop(c);
        self.changed();
        Ok(())
    }
    /// Applies a new speed setting to the job already running.
    pub fn apply_speed(&self, s: &Settings) {
        if let Some((_, c)) = &*self.running.lock().unwrap() {
            c.set_limit(s.limit());
        }
    }

    /// Runs the next queued job on this thread. Returns false when there is none.
    pub fn run_next(&self) -> Result<bool> {
        let c = self.open_db()?;
        let next: Option<(i64, String, Option<i64>, bool, bool, Option<String>, Option<i64>)> = c
            .query_row(
                "SELECT id,kind,place_id,full,allow_battery,params,started_at FROM jobs WHERE state='queued' ORDER BY kind IN('restore','recover') DESC, by_schedule, id LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
            )
            .optional()?;
        let Some((id, kind, place_id, full, allow_battery, params_json, started)) = next else { return Ok(false) };
        let set = Settings::load(&c)?;
        // Recovering files is urgent and always allowed.
        let urgent = matches!(kind.as_str(), "restore" | "recover");
        let battery = if set.run_on_battery || allow_battery || urgent { None } else { Some(self.on_battery.clone()) };
        if battery.as_ref().is_some_and(|b| b()) {
            c.execute("UPDATE jobs SET state='waiting',reason='battery',updated_at=? WHERE id=?", params![now_ms(), id])?;
            self.changed();
            return Ok(true);
        }
        let ctl = Control::new(if urgent { 0 } else { set.limit() }, battery);
        let started = started.unwrap_or_else(now_ms);
        // A pause or cancel that arrives between these lines must not be lost.
        {
            let mut r = self.running.lock().unwrap();
            if c.execute("UPDATE jobs SET state='running',reason=NULL,message=NULL,started_at=?,updated_at=? WHERE id=? AND state='queued'", params![started, now_ms(), id])? == 0 {
                return Ok(true);
            }
            *r = Some((id, ctl.clone()));
        }
        self.changed();
        let mut run = Run {
            eng: self,
            db: c,
            job: id,
            full,
            ctl,
            started,
            source_case_sensitive: true,
            begun: Instant::now(),
            prior_ms: 0,
            prior_bytes: 0,
            phase: String::new(),
            done: (0, 0, 0, 0),
            listed: 0,
            path: String::new(),
            published: Instant::now(),
        };
        let place = place_id.map(|p| place::get(&run.db, p)).transpose();
        let outcome = place.and_then(|p| {
            if let Some(p) = &p {
                run.source_case_sensitive = place::get(&run.db, p.source_id)?.case_sensitive;
            }
            self.perform(&mut run, &kind, p.as_ref(), params_json.as_deref())
        });
        let r = self.conclude(&run.db, id, &kind, place_id, outcome);
        *self.running.lock().unwrap() = None;
        *self.live.lock().unwrap() = Value::Null;
        self.changed();
        r?;
        Ok(true)
    }

    fn perform(&self, run: &mut Run, kind: &str, place: Option<&Place>, params: Option<&str>) -> Result<(String, String, Value)> {
        let args: Value = params.map(serde_json::from_str).transpose()?.unwrap_or(Value::Null);
        let need = || place.ok_or_else(|| Error::failed("This job has no folder to work on."));
        match kind {
            "check" => {
                let p = need()?;
                if p.role == "managed" {
                    return managed::verify(run, p);
                }
                let r = scan::scan(run, p, "check")?;
                Ok(if p.role == "source" { scan_message(p, &r, run.full) } else { copy_message(&run.db, p, &r, run.full)? })
            }
            "backup" => managed::backup(run, need()?),
            "drill" => drill::run(run, need()?),
            "restore" => restore::run(run, need()?, &args),
            "recover" => managed::recover(run, &args),
            k => Err(Error::failed(format!("Unknown job “{k}”."))),
        }
    }

    fn conclude(&self, c: &Connection, id: i64, kind: &str, place_id: Option<i64>, outcome: Result<(String, String, Value)>) -> Result<()> {
        let now = now_ms();
        let source: Option<i64> = place_id.and_then(|p| place::get(c, p).ok()).map(|p| p.source_id);
        let (state, reason, level, msg, result) = match &outcome {
            Ok((level, msg, v)) => ("done", None, level.as_str(), msg.clone(), Some(v.to_string())),
            Err(e) => match e.kind {
                Kind::Paused => ("paused", None, "info", e.msg.clone(), None),
                Kind::Cancelled => ("cancelled", None, "info", e.msg.clone(), None),
                Kind::OnBattery => ("waiting", Some("battery"), "info", e.msg.clone(), None),
                // A restore waits for the user, who may want to choose another copy instead.
                Kind::Disconnected if matches!(kind, "restore" | "recover") => {
                    ("failed", None, "problem", format!("{} Reconnect it and try again; files already restored are kept.", e.msg), None)
                }
                Kind::Disconnected => ("waiting", Some("drive"), "caution", e.msg.clone(), None),
                Kind::NoSpace | Kind::Failed => ("failed", None, "problem", e.msg.clone(), None),
            },
        };
        let finished = matches!(state, "done" | "failed" | "cancelled").then_some(now);
        c.execute("UPDATE jobs SET state=?,reason=?,message=?,result=?,updated_at=?,finished_at=?,phase=NULL WHERE id=?", params![state, reason, msg, result, now, finished, id])?;
        if matches!(state, "done" | "cancelled") {
            forget_journal(c, id)?;
        }
        if let (Err(_), Some(s)) = (&outcome, source) {
            // Whatever was learned before stopping still counts.
            let mut c2 = self.open_db()?;
            status::evaluate(&mut c2, s, Some(id))?;
        }
        if state != "paused" {
            db::log(
                c,
                Event {
                    level,
                    kind: &format!("{kind}_{state}"),
                    source,
                    place: place_id,
                    job: Some(id),
                    msg: if state == "cancelled" { format!("{} was cancelled.", kind_name(kind)) } else { msg },
                    detail: outcome.as_ref().ok().map(|o| o.2.clone()),
                    ..Default::default()
                },
            )?;
        }
        Ok(())
    }

    /// Runs everything queued, on this thread. For tests and command-line use.
    pub fn run_until_idle(&self) -> Result<()> {
        while self.run_next()? {}
        Ok(())
    }

    // ---- background threads ----

    pub fn start(self: &Arc<Self>) {
        let e = self.clone();
        std::thread::Builder::new()
            .name("worker".into())
            .spawn(move || {
                while !e.stop.load(Ordering::SeqCst) {
                    match e.run_next() {
                        Ok(true) => continue,
                        Ok(false) => {}
                        Err(err) => e.emit("error", &json!(err.msg)),
                    }
                    let mut g = e.wake.0.lock().unwrap();
                    if !*g {
                        g = e.wake.1.wait_timeout(g, Duration::from_secs(5)).unwrap().0;
                    }
                    *g = false;
                }
            })
            .expect("thread");
        let e = self.clone();
        std::thread::Builder::new()
            .name("monitor".into())
            .spawn(move || {
                let mut last_schedule: Option<Instant> = None;
                while !e.stop.load(Ordering::SeqCst) {
                    let drives_changed = e.refresh_drives(false).unwrap_or(false);
                    let _ = e.release_waiting();
                    if drives_changed || last_schedule.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
                        last_schedule = Some(Instant::now());
                        let _ = e.schedule_due();
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
            })
            .expect("thread");
    }
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let id = self.running.lock().unwrap().as_ref().map(|(id, c)| {
            c.pause();
            *id
        });
        self.poke();
        let t = Instant::now();
        while self.running.lock().unwrap().is_some() && t.elapsed() < Duration::from_secs(12) {
            std::thread::sleep(Duration::from_millis(50));
        }
        // Closing the app is not the same as pressing Pause: continue next time.
        // If the job did not stop in time its row still says "running", which has the same effect.
        if let Some(id) = id {
            let _ = self.db.lock().unwrap().execute("UPDATE jobs SET state='queued',reason='resumed' WHERE id=? AND state='paused'", [id]);
        }
    }

    /// Puts jobs back in line once the drive is back or the computer is plugged in.
    pub fn release_waiting(&self) -> Result<()> {
        let c = self.open_db()?;
        let rows: Vec<(i64, Option<String>, Option<i64>)> = {
            let mut st = c.prepare("SELECT id,reason,place_id FROM jobs WHERE state='waiting'")?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?
        };
        if rows.is_empty() {
            return Ok(());
        }
        let mut any = false;
        let plugged = !(self.on_battery)();
        for (id, reason, place_id) in rows {
            let ready = match reason.as_deref() {
                Some("battery") => plugged,
                _ => match place_id.map(|p| place::get(&c, p)) {
                    Some(Ok(p)) => p.locate(&*self.probe).is_ok() && place::get(&c, p.source_id)?.locate(&*self.probe).is_ok(),
                    _ => false,
                },
            };
            if ready {
                any = true;
                c.execute("UPDATE jobs SET state='queued',reason='resumed' WHERE id=?", [id])?;
            }
        }
        drop(c);
        if any {
            self.poke();
            self.changed();
        }
        Ok(())
    }

    /// Queues whatever is due for folders that are connected right now.
    pub fn schedule_due(&self) -> Result<usize> {
        let c = self.open_db()?;
        let s = Settings::load(&c)?;
        let now = now_ms();
        let due = |last: Option<i64>, days: i64| days > 0 && last.is_none_or(|t| now - t >= days * 86_400_000);
        let places = place::all(&c)?;
        let mut n = 0;
        for p in &places {
            if p.locate(&*self.probe).is_err() {
                continue;
            }
            let (check, full, backup): (Option<i64>, Option<i64>, Option<i64>) =
                c.query_row("SELECT last_check_at,last_full_at,last_backup_at FROM places WHERE id=?", [p.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            // After a failure, wait before trying again on our own.
            let failed = |kind: &str| -> Result<bool> {
                Ok(c.prepare("SELECT 1 FROM jobs WHERE kind=? AND place_id=? AND state IN('failed','cancelled') AND finished_at>?")?.exists(params![
                    kind,
                    p.id,
                    now - 12 * 3_600_000
                ])?)
            };
            let mut add = |kind: &str, full: bool| -> Result<()> {
                if !failed(kind)? {
                    self.enqueue(&c, kind, Some(p.id), Some(p.source_id), full, true, false, None)?;
                    n += 1;
                }
                Ok(())
            };
            // The first check is started by the user, who sees the size of the work first.
            if p.role != "managed" && check.is_none() || p.role == "managed" && backup.is_none() {
                continue;
            }
            if p.role == "managed" && due(backup, s.backup_days) && places.iter().any(|q| q.id == p.source_id && q.locate(&*self.probe).is_ok()) {
                add("backup", false)?;
            }
            if due(full.or(check).or(backup), s.full_days) {
                add("check", true)?;
            } else if due(check.or(backup), s.quick_days) {
                add("check", false)?;
            }
            if p.role != "source" {
                let last: Option<i64> = c.query_row("SELECT MAX(started_at) FROM drills WHERE place_id=? AND state='done'", [p.id], |r| r.get(0))?;
                if due(last, s.drill_days) {
                    add("drill", false)?;
                }
            }
        }
        Ok(n)
    }
}

/// Removes the resume points of a job that will never resume.
fn forget_journal(c: &Connection, id: i64) -> Result<()> {
    c.execute("DELETE FROM queue WHERE job_id=?", [id])?;
    c.execute("DELETE FROM settings WHERE key LIKE ?", [format!("scan:{id}:%")])?;
    Ok(())
}

pub fn kind_name(k: &str) -> &'static str {
    match k {
        "check" => "Check",
        "backup" => "Backup",
        "drill" => "Restore test",
        "restore" | "recover" => "Restore",
        _ => "Work",
    }
}

/// For a copy, what matters is how it compares with the original, not what moved since last time.
fn copy_message(c: &Connection, p: &Place, r: &scan::ScanReport, full: bool) -> Result<(String, String, Value)> {
    let mix = status::load_mix(c, p.source_id)?;
    let n = |k: &str| mix.verdicts.get(&p.id).and_then(|v| v.get(k)).copied().unwrap_or(0);
    let parts: Vec<String> = [
        ("match", "identical to the original"),
        ("damaged", "probably damaged"),
        ("unreadable", "could not be read"),
        ("undetermined", "different, with no record of which is right"),
        ("diverged", "changed separately"),
        ("missing", "missing"),
        ("outdated", "an older version"),
        ("changing", "in use and skipped"),
        ("unverified", "not read yet"),
        ("set_aside", "different, already reviewed"),
    ]
    .iter()
    .filter(|(k, _)| n(k) > 0)
    .map(|(k, what)| format!("{} {what}", crate::util::group(n(k))))
    .collect();
    let level = if n("damaged") + n("unreadable") > 0 || !r.folders_unreadable.is_empty() {
        "problem"
    } else if n("undetermined") + n("diverged") + n("missing") > 0 {
        "caution"
    } else {
        "good"
    };
    let how = how(p, r, full);
    let mut v = serde_json::to_value(r)?;
    v["compared"] = json!(mix.verdicts.get(&p.id));
    Ok((level.into(), if parts.is_empty() { format!("{how}. None of them belong to the original folder.") } else { format!("{how}. {}.", parts.join(", ")) }, v))
}

fn how(p: &Place, r: &scan::ScanReport, full: bool) -> String {
    match (full, r.read) {
        (true, n) => format!("Read all {} in {}", files(n), p.name),
        (_, 0) => format!("Checked {} in {}, none of which needed reading again", files(r.listed), p.name),
        (_, n) if n == r.listed => format!("Checked {} in {}, reading every one", files(n), p.name),
        (_, n) => format!("Checked {} in {}, reading the {} that needed it", files(r.listed), p.name, crate::util::group(n)),
    }
}

pub fn scan_message(p: &Place, r: &scan::ScanReport, full: bool) -> (String, String, Value) {
    let mut parts = vec![];
    let mut add = |n: i64, what: &str| {
        if n > 0 {
            parts.push(format!("{} {what}", crate::util::files(n)));
        }
    };
    add(r.first_seen, "recorded for the first time");
    add(r.edited, "edited since last time");
    add(r.moved, "moved");
    add(r.suspicious, "changed in a way that needs review");
    add(r.missing, "missing");
    add(r.unreadable, "could not be read");
    add(r.changing, "in use and skipped");
    let level = if r.suspicious + r.unreadable > 0 || !r.folders_unreadable.is_empty() {
        "problem"
    } else if r.missing > 0 {
        "caution"
    } else {
        "good"
    };
    let how = how(p, r, full);
    let msg = if parts.is_empty() { format!("{how}. Nothing had changed.") } else { format!("{how}. {}.", parts.join(", ")) };
    (level.into(), msg, serde_json::to_value(r).unwrap_or(Value::Null))
}
