//! Managed backups, restore tests, and getting files back.
mod common;
use common::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn setup(w: &World) -> (PathBuf, PathBuf, i64, i64) {
    let (a, b) = (w.drive("A", Some("d1")), w.drive("B", Some("d2")));
    for (n, body) in [
        ("notes.txt", "hello"),
        ("With Space/ünïcode 文.txt", "text"),
        ("With Space/[odd] $name*.txt".trim_end_matches("*.txt"), "odd"),
        ("empty.bin", ""),
        ("Ω/deep/er/file.dat", "deep"),
    ] {
        write(&a, &format!("Docs/{n}"), body);
    }
    let s = w.source(&a.join("Docs"));
    let m = w.managed(s, &b);
    (a.join("Docs"), b.join("Backproof - Docs"), s, m)
}
fn backup(w: &World, m: i64) -> Value {
    w.job("backup", json!({"place": m}))
}
/// Damages every data file in a repository. These are fixture bytes only.
fn wreck_packs(repo: &Path) -> usize {
    let mut n = 0;
    for (rel, _) in tree(&repo.join("repository/data")) {
        let p = repo.join("repository/data").join(rel);
        let mut perm = std::fs::metadata(&p).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&p, perm).unwrap();
        shred(&p);
        n += 1;
    }
    n
}

#[test]
fn backup_verify_test_and_restore() {
    let w = World::new();
    let (a, b, s, m) = setup(&w);
    let j = backup(&w, m);
    assert_eq!(j["state"], "done", "{j}");
    // Backed up is not the same claim as verified, and verified is not the same as restore tested.
    let o = w.overview();
    assert_eq!((o["buckets"]["unverified"].as_i64(), o["buckets"]["one"].as_i64(), o["tested"].as_i64()), (Some(5), Some(0), Some(0)), "{o}");
    assert_eq!(o["drives"][0]["what_if"]["unverified"], 5);
    let j = w.job_by_id(
        w.call("check", json!({"place": m, "full": true}))[0]
            .as_i64()
            .inspect(|_| {
                w.run();
            })
            .unwrap(),
    );
    assert_eq!(j["result"]["files"], 5, "{j}");
    let o = w.overview();
    assert_eq!((o["buckets"]["one"].as_i64(), o["tested"].as_i64()), (Some(5), Some(0)));
    let j = w.job("drill", json!({"place": m}));
    assert_eq!((j["state"].as_str(), j["result"]["passed"].as_i64()), (Some("done"), Some(5)), "{j}");
    let o = w.overview();
    assert_eq!((o["tested"].as_i64(), o["last_drill"]["passed"].as_i64()), (Some(5), Some(5)));
    assert_eq!(w.leftovers(), 0, "temporary copies are removed");

    // Lose the whole original, then recover all of it.
    let original = tree(&a);
    std::fs::remove_dir_all(&a).unwrap();
    let out = w.base.join("out");
    std::fs::create_dir(&out).unwrap();
    let p = w.call("preview_restore_all", json!({"source": s, "dest": out}));
    assert_eq!((p["verified"].as_i64(), p["without"].as_i64()), (Some(5), Some(0)));
    let j = w.job("restore", json!({"all": true, "source": s, "dest": out}));
    assert_eq!(j["result"]["restored"], 5, "{j}");
    assert_eq!(tree(Path::new(j["result"]["folder"].as_str().unwrap())), original, "byte for byte");
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1, "no staging folder left behind");
    assert!(b.join("HOW TO RECOVER.txt").is_file());
}

#[test]
fn repeated_backups_store_nothing_new() {
    let w = World::new();
    let (a, _, _, m) = setup(&w);
    backup(&w, m);
    let count = |w: &World| (w.count("SELECT COUNT(*) FROM snapshots"), w.count("SELECT COUNT(*) FROM stored"));
    assert_eq!(count(&w), (1, 5));
    let j = backup(&w, m);
    assert!(j["result"]["snapshot"].is_null() && j["message"].as_str().unwrap().contains("Nothing new"), "{j}");
    assert_eq!(count(&w), (1, 5));
    edit(&a.join("notes.txt"), "hello again");
    backup(&w, m);
    assert_eq!(count(&w), (2, 6), "one changed file adds one stored version");
}

#[test]
fn older_versions_stay_restorable() {
    let w = World::new();
    let (a, _, _, m) = setup(&w);
    backup(&w, m);
    edit(&a.join("notes.txt"), "second draft");
    backup(&w, m);
    std::fs::remove_file(a.join("empty.bin")).unwrap();
    backup(&w, m);
    let f = w.file("notes.txt");
    let c = f["choices"].as_array().unwrap();
    assert_eq!((c.len(), c[0]["relation"].as_str(), c[1]["relation"].as_str()), (2, Some("current"), Some("older")), "{f}");
    let out = w.base.join("out");
    write(&out, "notes.txt", "do not replace me");
    let args = json!({"file": f["id"], "choice": c[1]["id"], "dest": out});
    let p = w.call("preview_restore", args);
    assert_eq!((p["renamed"].as_bool(), p["blocked"].as_bool()), (Some(true), Some(false)), "{p}");
    let j = w.job("restore", json!({"dest": out, "items": [{"file": f["id"], "choice": c[1]["id"]}]}));
    assert_eq!(j["state"], "done", "{j}");
    let t = tree(&out);
    assert_eq!(t["notes.txt"], b"do not replace me");
    assert_eq!((t.len(), t.values().any(|v| v == b"hello")), (2, true));
    // A file deleted from the original is still in the earlier snapshot.
    let gone = w.file("empty.bin");
    assert_eq!((gone["issue"].as_str(), gone["bucket"].as_str()), (Some("original_missing"), Some("unverified")));
    // The rotation includes superseded versions.
    w.job("drill", json!({"place": m}));
    let d = w.call("drills", json!({}))[0]["id"].clone();
    let d = w.call("drill_detail", json!({"id": d}));
    assert!(d["files"].as_array().unwrap().iter().any(|f| f["why"] == "older version" && f["result"] == "passed"), "{d}");
}

#[test]
fn a_damaged_backup_is_found_and_never_delivered() {
    let w = World::new();
    let (_, b, s, m) = setup(&w);
    backup(&w, m);
    w.job("drill", json!({"place": m}));
    assert_eq!(w.overview()["buckets"]["one"], 5);
    assert!(wreck_packs(&b) > 0);
    let j = w.job("drill", json!({"place": m}));
    assert_eq!(j["state"], "done", "{j}");
    assert!(j["result"]["failed"].as_i64().unwrap() >= 4 && j["message"].as_str().unwrap().contains("failed"), "{j}");
    let o = w.overview();
    assert_eq!(o["buckets"]["one"].as_i64().unwrap() + j["result"]["failed"].as_i64().unwrap(), 5, "{o}");
    w.call("check", json!({"place": m, "full": true}));
    w.run();
    assert_eq!(w.last_job()["state"], "done", "one bad file does not stop the others: {}", w.last_job());
    let out = w.base.join("out");
    std::fs::create_dir(&out).unwrap();
    let f = w.file("notes.txt");
    assert_eq!(f["choices"][0]["relation"], "damaged");
    let j = w.job("restore", json!({"dest": out, "items": [{"file": f["id"], "choice": f["choices"][0]["id"]}]}));
    assert_eq!(j["result"]["restored"], 0, "{j}");
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0, "a damaged result is not handed over");
    assert_eq!(w.leftovers(), 0);
    let _ = s;
}

#[test]
fn suspicious_changes_are_held_back_from_backups() {
    let w = World::new();
    let (a, _, s, m) = setup(&w);
    backup(&w, m);
    corrupt(&a.join("notes.txt"));
    w.check(s, true);
    edit(&a.join("With Space/ünïcode 文.txt"), "a normal edit");
    let j = backup(&w, m);
    assert_eq!(j["result"]["held_back"], json!(["notes.txt"]), "{j}");
    let f = w.file("notes.txt");
    assert_eq!(f["choices"].as_array().unwrap().len(), 1, "no copy of the suspicious contents was made: {f}");
    let out = w.base.join("out");
    std::fs::create_dir(&out).unwrap();
    w.job("restore", json!({"dest": out, "items": [{"file": f["id"], "choice": f["choices"][0]["id"]}]}));
    assert_eq!(tree(&out)["notes.txt"], b"hello");
}

#[test]
fn failed_backups_leave_earlier_ones_alone() {
    let w = World::new();
    let (a, b, _, m) = setup(&w);
    backup(&w, m);
    let before = tree(&b.join("repository"));
    write(&a, "big.bin", vec![7u8; 3_000_000]);
    w.set_free("B", Some(1_000_000));
    let j = backup(&w, m);
    assert_eq!(j["state"], "failed");
    assert!(j["message"].as_str().unwrap().contains("not be enough space"), "{j}");
    assert_eq!(tree(&b.join("repository")), before, "nothing was written");
    w.set_free("B", None);
    // A repository swapped for a different one is refused rather than adopted.
    std::fs::rename(b.join("repository"), b.join("elsewhere")).unwrap();
    let j = backup(&w, m);
    assert_eq!(j["state"], "failed", "{j}");
    assert!(!b.join("repository").exists(), "a missing backup is reported, not silently recreated");
    std::fs::rename(b.join("elsewhere"), b.join("repository")).unwrap();
    assert_eq!(backup(&w, m)["state"], "done");
}

#[test]
fn restore_tests_of_ordinary_folders() {
    let w = World::new();
    let (a, b) = (w.drive("A", Some("d1")), w.drive("B", Some("d2")));
    for i in 0..5 {
        write(&a, &format!("d/{i}.txt"), format!("file {i}"));
    }
    copy_tree(&a.join("d"), &b.join("d"));
    let s = w.source(&a.join("d"));
    let m = w.mirror(s, &b.join("d"));
    w.check(s, false);
    let before = tree(&b);
    corrupt(&b.join("d/0.txt"));
    edit(&b.join("d/1.txt"), "someone changed this copy");
    let j = w.job("drill", json!({"place": m}));
    assert_eq!((j["result"]["passed"].as_i64(), j["result"]["failed"].as_i64(), j["result"]["inconclusive"].as_i64()), (Some(3), Some(1), Some(1)), "{j}");
    assert_eq!(w.verdict("0.txt", m), "damaged");
    assert_eq!(tree(&b).len(), before.len(), "nothing is written to a mirror");
    assert_eq!(w.leftovers(), 0);
    assert!(w.try_call("restore", json!({"all": true, "source": s, "dest": b.join("d")})).is_err(), "restoring into a backup is refused");
}

#[test]
fn backups_do_not_follow_links_out_of_the_folder() {
    let w = World::new();
    let (a, b, _, m) = setup(&w);
    write(&w.base, "outside/secret.txt", "do not store");
    link_folder(&w.base.join("outside"), &a.join("link"));
    let j = backup(&w, m);
    assert_eq!(j["state"], "done", "{j}");
    let key = w.call("reveal_key", json!({}));
    let out = w.base.join("out");
    std::fs::create_dir(&out).unwrap();
    let o = w.call("open_backup", json!({"path": b, "key": key}));
    let j = w.job("recover_backup", json!({"repo": o["repo"], "snapshot": o["snapshots"][0]["id"], "token": o["token"], "dest": out}));
    assert_eq!((j["state"].as_str(), j["result"]["matched"].as_i64()), (Some("done"), Some(5)), "{j}");
    let back = tree(Path::new(j["result"]["folder"].as_str().unwrap()));
    assert!(!back.values().any(|v| v == b"do not store"), "{:?}", back.keys());
}

#[test]
fn recovering_on_another_computer() {
    let w = World::new();
    let (a, b, _, m) = setup(&w);
    backup(&w, m);
    let key = w.call("reveal_key", json!({})).as_str().unwrap().to_string();
    let original = tree(&a);
    // A different install, with its own history and an empty keychain.
    let other = World::new();
    let out = other.base.join("out");
    std::fs::create_dir(&out).unwrap();
    assert!(other.try_call("open_backup", json!({"path": b})).is_err());
    let e = other.try_call("open_backup", json!({"path": b, "key": "AAAAA-BBBBB"})).unwrap_err();
    assert!(e.msg.contains("recovery key does not open"), "{e}");
    let o = other.call("open_backup", json!({"path": b, "key": key.to_lowercase()}));
    assert_eq!(o["snapshots"].as_array().unwrap().len(), 1);
    let j = other.job("recover_backup", json!({"repo": o["repo"], "snapshot": o["snapshots"][0]["id"], "token": o["token"], "dest": out}));
    assert_eq!((j["state"].as_str(), j["result"]["matched"].as_i64()), (Some("done"), Some(5)), "{j}");
    assert_eq!(tree(Path::new(j["result"]["folder"].as_str().unwrap())), original);
    // The key must not have been written to either history.
    for w in [&w, &other] {
        for f in ["history.sqlite", "history.sqlite-wal"] {
            let raw = std::fs::read(w.base.join("app").join(f)).unwrap_or_default();
            assert!(!raw.windows(key.len()).any(|x| x == key.as_bytes()), "key found in {f}");
        }
    }
}

#[test]
fn reports_are_useful_without_the_app() {
    let w = World::new();
    let (_, _, _, m) = setup(&w);
    backup(&w, m);
    w.job("drill", json!({"place": m}));
    let out = w.base.join("out");
    std::fs::create_dir(&out).unwrap();
    let dir = PathBuf::from(w.call("export_report", json!({"dest": out})).as_str().unwrap());
    let html = std::fs::read_to_string(dir.join("report.html")).unwrap();
    assert!(html.contains("If one drive failed") && html.contains("5 of 5 files matched"), "{html}");
    let key = w.call("reveal_key", json!({})).as_str().unwrap().to_string();
    for (name, body) in tree(&dir) {
        assert!(!String::from_utf8_lossy(&body).contains(&key), "key leaked into {name}");
    }
    let csv = std::fs::read_to_string(dir.join("files.csv")).unwrap();
    assert_eq!(csv.lines().count(), 1 + 10, "one line per file and place");
    assert!(!w.leftovers().ne(&0));
    let sheet = w.call("save_key_sheet", json!({"dest": out}));
    assert!(std::fs::read_to_string(sheet.as_str().unwrap()).unwrap().contains(&key));
}

#[test]
fn schedules_run_only_what_is_due() {
    let w = World::new();
    let (_, _, s, m) = setup(&w);
    assert_eq!(w.engine.schedule_due().unwrap(), 0, "nothing starts before the user has started it once");
    backup(&w, m);
    let n = w.engine.schedule_due().unwrap();
    assert_eq!(n, 1, "a backup that was never tested is due for a restore test");
    w.run();
    assert_eq!(w.overview()["last_drill"]["passed"], 5);
    assert_eq!(w.engine.schedule_due().unwrap(), 0);
    let day = 86_400_000i64;
    w.engine.db.lock().unwrap().execute("UPDATE places SET last_check_at=last_check_at-?1,last_backup_at=last_backup_at-?1", [2 * day]).unwrap();
    assert!(w.engine.schedule_due().unwrap() >= 2, "daily check and backup");
    w.run();
    let _ = s;
}

#[test]
fn the_self_test_used_on_packaged_builds_passes() {
    let r = backproof_core::selftest::run(&restic(), std::sync::Arc::new(backproof_core::secrets::InMemory::default()));
    assert_eq!(r["ok"], true, "{r:#}");
    assert_eq!(r["cleaned"], true);
}
