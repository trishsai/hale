//! Unplugged drives, pauses, crashes, battery, and drives that come back changed.
mod common;
use common::*;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Enough data that a 1 MB/s limit leaves time to interrupt.
fn big(w: &World) -> (PathBuf, PathBuf) {
    let (a, b) = (w.drive("A", Some("d1")), w.drive("B", Some("d2")));
    for i in 0..40u32 {
        write(&a, &format!("d/{i:02}.bin"), (0..100_000u32).map(|x| (x.wrapping_mul(i + 7) >> 3) as u8).collect::<Vec<_>>());
    }
    w.settings(|s| s.speed = "1".into());
    (a, b)
}

#[test]
fn a_paused_scan_continues_where_it_stopped() {
    let mut w = World::new();
    let (a, _) = big(&w);
    let s = w.source(&a.join("d"));
    w.midway("reading", |e, id| e.pause(id).unwrap());
    w.call("check", json!({"place": s}));
    w.run();
    let id = w.count("SELECT id FROM jobs");
    let j = w.job_by_id(id);
    let done = j["files_done"].as_i64().unwrap();
    assert_eq!(j["state"], "paused");
    assert!(done > 0 && done < 40, "{j}");
    // The app is closed and opened again.
    w.restart();
    assert_eq!(w.job_by_id(id)["state"], "paused", "a pause survives a restart");
    let marker = w.count("SELECT COUNT(*) FROM copies WHERE checked_at IS NOT NULL");
    assert_eq!(marker, done);
    w.settings(|s| s.speed = "full".into());
    w.call("resume", json!({"job": id}));
    w.run();
    let j = w.job_by_id(id);
    assert_eq!((j["state"].as_str(), j["result"]["read"].as_i64()), (Some("done"), Some(40)), "{j}");
    assert_eq!(w.count("SELECT COUNT(*) FROM versions"), 40, "each file was read and recorded once");
    assert_eq!(w.count("SELECT COUNT(*) FROM queue"), 0);
}

#[test]
fn unplugging_mid_scan_concludes_nothing() {
    let w = World::new();
    let (a, b) = big(&w);
    copy_tree(&a.join("d"), &b.join("d"));
    let s = w.source(&a.join("d"));
    let m = w.mirror(s, &b.join("d"));
    w.settings(|s| s.speed = "full".into());
    w.check(s, false);
    assert_eq!(w.overview()["buckets"]["one"], 40);
    w.settings(|s| s.speed = "1".into());
    let (tx, rx) = std::sync::mpsc::channel();
    w.midway("reading", move |_, _| tx.send(()).unwrap());
    w.call("check", json!({"place": m, "full": true}));
    std::thread::scope(|t| {
        t.spawn(|| w.run());
        rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the scan never got under way");
        w.unplug("B");
    });
    let id = w.count("SELECT MAX(id) FROM jobs");
    let j = w.job_by_id(id);
    assert_eq!((j["state"].as_str(), j["reason"].as_str()), (Some("waiting"), Some("drive")), "{j}");
    let o = w.overview();
    assert_eq!(o["buckets"]["one"], 40, "disconnected is not missing: {o}");
    assert!(o["issues"].as_object().unwrap().is_empty());
    w.engine.release_waiting().unwrap();
    assert_eq!(w.job_by_id(id)["state"], "waiting", "it waits while the drive is away");
    // Back under another name, as after a rename or a new drive letter.
    w.plug_in("B", "B renamed");
    assert_eq!(w.overview()["sources"][0]["copies"][0]["volume"], "B renamed");
    w.settings(|s| s.speed = "full".into());
    w.engine.release_waiting().unwrap();
    w.run();
    let j = w.job_by_id(id);
    assert_eq!((j["state"].as_str(), j["result"]["read"].as_i64()), (Some("done"), Some(40)), "{j}");
    assert_eq!(w.overview()["buckets"]["one"], 40);
}

#[test]
fn a_different_drive_at_the_same_path_is_not_trusted() {
    let w = World::new();
    let (a, b) = (w.drive("A", Some("d1")), w.drive("B", Some("d2")));
    write(&a, "d/f", "x");
    copy_tree(&a.join("d"), &b.join("d"));
    let s = w.source(&a.join("d"));
    let m = w.mirror(s, &b.join("d"));
    w.check(s, false);
    w.unplug("B");
    // An empty folder is left at the old mount point, as macOS sometimes does.
    std::fs::create_dir_all(b.join("d")).unwrap();
    w.engine.refresh_drives(true).unwrap();
    w.call("check", json!({"place": m}));
    w.run();
    let id = w.count("SELECT MAX(id) FROM jobs");
    assert_eq!(w.job_by_id(id)["state"], "waiting");
    assert_eq!(w.verdict("f", m), "match");
}

#[test]
fn a_changing_file_gets_no_hash() {
    use backproof_core::{control::Control, hash};
    let w = World::new();
    let p = write(&w.base, "log", vec![1u8; 3_000_000]);
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|t| {
        t.spawn(|| {
            let mut n = 0u8;
            while !stop.load(Ordering::SeqCst) {
                use std::io::Write;
                n = n.wrapping_add(1);
                std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(&[n]).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        });
        let r = hash::hash_file(&p, &Control::new(20_000_000, None));
        stop.store(true, Ordering::SeqCst);
        assert!(matches!(r, hash::ReadOutcome::Changing), "{r:?}");
    });
}

#[test]
fn waits_for_power_unless_told_otherwise() {
    let w = World::new();
    let a = w.drive("A", Some("d1"));
    write(&a, "d/f", "x");
    let s = w.source(&a.join("d"));
    w.battery.store(true, Ordering::SeqCst);
    let id = w.call("check", json!({"place": s, "full": true}))[0].as_i64().unwrap();
    w.run();
    let j = w.job_by_id(id);
    assert_eq!((j["state"].as_str(), j["reason"].as_str()), (Some("waiting"), Some("battery")));
    w.engine.release_waiting().unwrap();
    assert_eq!(w.job_by_id(id)["state"], "waiting");
    w.call("resume", json!({"job": id, "on_battery": true}));
    w.run();
    assert_eq!(w.job_by_id(id)["state"], "done");
}

#[test]
fn an_interrupted_restore_resumes_without_repeating() {
    let mut w = World::new();
    let (a, b) = big(&w);
    copy_tree(&a.join("d"), &b.join("d"));
    let s = w.source(&a.join("d"));
    w.mirror(s, &b.join("d"));
    w.settings(|s| s.speed = "full".into());
    w.check(s, false);
    let original = tree(&a.join("d"));
    std::fs::remove_dir_all(a.join("d")).unwrap();
    let out = w.base.join("out");
    std::fs::create_dir(&out).unwrap();
    // Restores are not throttled, so stop at the very first progress report instead.
    let (e, once) = (std::sync::Arc::downgrade(&w.engine), std::sync::atomic::AtomicBool::new(false));
    w.engine.listen(move |n, v| {
        if n == "progress" && v["phase"] == "restoring" && !once.swap(true, Ordering::SeqCst) {
            e.upgrade().unwrap().pause(v["id"].as_i64().unwrap()).unwrap();
        }
    });
    let id = w.call("restore", json!({"all": true, "source": s, "dest": out})).as_i64().unwrap();
    w.run();
    assert_eq!(w.job_by_id(id)["state"], "paused");
    assert_eq!(w.count("SELECT COUNT(*) FROM temp_dirs"), 0, "partial files are not left in the destination");
    w.restart();
    w.call("resume", json!({"job": id}));
    w.run();
    let j = w.job_by_id(id);
    assert_eq!(j["result"]["restored"], 40, "{j}");
    assert_eq!(tree(j["result"]["folder"].as_str().unwrap().as_ref()), original);
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);
}

// ---- a real crash ----

/// Runs only as a child process of the test below: starts a backup and expects to be killed.
#[test]
fn crash_child() {
    let Some(base) = std::env::var_os("BACKPROOF_CRASH_BASE") else { return };
    let base = PathBuf::from(base);
    let drives = std::sync::Arc::new(FakeDrives::default());
    let keys = std::sync::Arc::new(backproof_core::secrets::InMemory::default());
    let e = engine_at(&base.join("app"), &drives, keys.clone(), &Default::default());
    let w = World { tmp: tempfile::tempdir().unwrap(), base: base.clone(), drives, keys, battery: Default::default(), engine: e };
    let (a, b) = big(&w);
    let s = w.source(&a.join("d"));
    let m = w.managed(s, &b);
    std::fs::write(base.join("key"), w.call("reveal_key", json!({})).as_str().unwrap()).unwrap();
    w.settings(|s| s.speed = "full".into());
    w.job("backup", json!({"place": m}));
    write(&a, "d/new.bin", vec![9u8; 30_000_000]);
    w.settings(|s| s.speed = std::env::var("BACKPROOF_CRASH_SPEED").unwrap());
    w.call("backup", json!({"place": m}));
    std::fs::write(base.join("ready"), "").unwrap();
    w.run();
}

fn crash_during(phase: &str) {
    use backproof_core::secrets::SecretStore;
    let tmp = tempfile::tempdir().unwrap();
    let base = backproof_core::place::clean(tmp.path()).unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_child"])
        .env("BACKPROOF_CRASH_BASE", &base)
        .env("BACKPROOF_CRASH_SPEED", "10")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        assert!(std::time::Instant::now() < until, "the child never reached “{phase}”");
        std::thread::sleep(std::time::Duration::from_millis(20));
        if !base.join("ready").exists() {
            continue;
        }
        let c = backproof_core::db::open(&base.join("app/history.sqlite")).unwrap();
        let now: Option<String> = c.query_row("SELECT phase FROM jobs ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap();
        if now.as_deref() == Some(phase) {
            std::thread::sleep(std::time::Duration::from_millis(400));
            break;
        }
    }
    child.kill().unwrap(); // SIGKILL / TerminateProcess: no chance to clean up
    child.wait().unwrap();

    let drives = std::sync::Arc::new(FakeDrives::default());
    let keys = std::sync::Arc::new(backproof_core::secrets::InMemory::default());
    keys.set(&std::fs::read_to_string(base.join("key")).unwrap()).unwrap();
    let e = engine_at(&base.join("app"), &drives, keys.clone(), &Default::default());
    let w = World { tmp, base: base.clone(), drives, keys, battery: Default::default(), engine: e };
    w.drive("A", Some("d1"));
    w.drive("B", Some("d2"));
    let id = w.count("SELECT MAX(id) FROM jobs");
    assert_eq!(w.job_by_id(id)["state"], "queued", "unfinished work goes back in line");
    assert_eq!(w.leftovers(), 0, "temporary folders from before the crash are cleaned up");
    assert_eq!(w.count("SELECT COUNT(*) FROM snapshots"), 1, "the first backup is still on record");
    w.settings(|s| s.speed = "full".into());
    w.run();
    let j = w.job_by_id(id);
    assert_eq!(j["state"], "done", "{j}");
    let m = w.count("SELECT id FROM places WHERE role='managed'");
    w.call("check", json!({"place": m, "full": true}));
    w.run();
    let o = w.overview();
    assert_eq!(o["buckets"]["one"], 41, "every file verifies after the crash: {o}");
}
#[test]
fn killed_while_reading() {
    crash_during("reading");
}
#[test]
fn killed_while_storing() {
    crash_during("storing");
}

/// The window writes settings and adds work while a job is writing its results. Two database
/// connections must take turns; neither may see "database is locked".
#[test]
fn using_the_window_while_work_runs_never_breaks_the_work() {
    let w = World::new();
    let (a, b) = (w.drive("A", Some("a")), w.drive("B", Some("b")));
    let (photos, copy) = (a.join("Photos"), b.join("Photos"));
    for i in 0..1500 {
        let body = format!("photo {i}");
        write(&photos, &format!("{}/p{i}.jpg", i % 30), &body);
        write(&copy, &format!("{}/p{i}.jpg", i % 30), &body);
    }
    let s = w.source(&photos);
    let m = w.mirror(s, &copy);
    let r = w.managed(s, &b);
    let stop = Arc::new(AtomicBool::new(false));
    let threads: Vec<_> = (0..3)
        .map(|n| {
            let (e, stop) = (w.engine.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut errors = vec![];
                while !stop.load(Ordering::SeqCst) {
                    let settings = backproof_core::api::dispatch(&e, "settings", &json!({})).unwrap();
                    for (cmd, args) in [("save_settings", settings), ("rename_place", json!({"id": 1, "name": format!("Photos {n}")})), ("overview", json!({}))] {
                        if let Err(x) = backproof_core::api::dispatch(&e, cmd, &args) {
                            errors.push(x.msg);
                        }
                    }
                }
                errors
            })
        })
        .collect();
    for _ in 0..2 {
        for (cmd, p, full) in [("check", s, true), ("check", m, true), ("backup", r, false), ("check", r, true), ("drill", r, false), ("drill", m, false)] {
            let j = w.job(cmd, json!({"place": p, "full": full}));
            assert_eq!(j["state"], "done", "{j}");
        }
    }
    stop.store(true, Ordering::SeqCst);
    for t in threads {
        assert_eq!(t.join().unwrap(), Vec::<String>::new());
    }
}
