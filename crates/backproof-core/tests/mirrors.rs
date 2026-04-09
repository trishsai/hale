//! Ordinary folder copies: what Backproof concludes, and what it refuses to conclude.
mod common;
use common::*;
use serde_json::json;

/// Original on drive A with an identical copy on drive B, both checked once.
fn pair(w: &World) -> (std::path::PathBuf, std::path::PathBuf, i64, i64) {
    let (a, b) = (w.drive("A", Some("d1")), w.drive("B", Some("d2")));
    write(&a, "Photos/one.jpg", "first picture");
    write(&a, "Photos/trip/two.jpg", "second picture");
    copy_tree(&a.join("Photos"), &b.join("Photos"));
    let s = w.source(&a.join("Photos"));
    let m = w.mirror(s, &b.join("Photos"));
    w.check(s, false);
    (a.join("Photos"), b.join("Photos"), s, m)
}

#[test]
fn verified_copy_on_a_separate_drive() {
    let w = World::new();
    let (_, _, s, m) = pair(&w);
    let o = w.overview();
    assert_eq!(o["buckets"]["one"], 2);
    assert_eq!(w.verdict("one.jpg", m), "match");
    let a = &o["drives"][0]["what_if"];
    assert_eq!((a["affected"].as_i64(), a["recoverable"].as_i64(), a["lost"].as_i64()), (Some(2), Some(2), Some(0)));
    let b = &o["drives"][1]["what_if"];
    assert_eq!((b["affected"].as_i64(), b["untouched"].as_i64()), (Some(0), Some(2)));
    assert_eq!(o["sources"][0]["id"], s);
}

#[test]
fn a_corrupted_copy_is_reported_and_not_counted() {
    let w = World::new();
    let (_, b, s, m) = pair(&w);
    corrupt(&b.join("one.jpg"));
    // Size and date are unchanged, so a quick check cannot see it. That is why full reads exist.
    w.check(s, false);
    assert_eq!(w.verdict("one.jpg", m), "match");
    let j = w.check(s, true);
    assert_eq!(w.verdict("one.jpg", m), "damaged");
    assert!(j["message"].as_str().unwrap().contains("1 probably damaged"), "the summary must not sound fine: {j}");
    let f = w.file("one.jpg");
    assert_eq!((f["bucket"].as_str(), f["issue"].as_str()), (Some("none"), Some("copy_damaged")));
    assert!(f["choices"].as_array().unwrap().iter().all(|c| c["recommended"] == false));
    assert_eq!(w.overview()["drives"][0]["what_if"]["lost"], 1);
    // Reading the same damage again must not talk itself into a different answer.
    w.check(s, true);
    assert_eq!(w.verdict("one.jpg", m), "damaged");
    assert_eq!(std::fs::read(b.join("one.jpg")).unwrap().len(), 13, "the copy itself was left alone");
}

#[test]
fn disagreement_without_a_baseline_is_undetermined() {
    let w = World::new();
    let (a, b) = (w.drive("A", Some("d1")), w.drive("B", Some("d2")));
    write(&a, "x/report.txt", "version one");
    write(&b, "x/report.txt", "version two");
    let s = w.source(&a.join("x"));
    let m = w.mirror(s, &b.join("x"));
    w.check(s, false);
    assert_eq!(w.verdict("report.txt", m), "undetermined");
    let f = w.file("report.txt");
    assert_eq!((f["issue"].as_str(), f["bucket"].as_str()), (Some("undetermined"), Some("none")));
    assert!(f["choices"].as_array().unwrap().iter().all(|c| c["recommended"] == false && c["relation"] == "unknown"));
    // Repeating the check adds no evidence.
    w.check(s, true);
    assert_eq!(w.verdict("report.txt", m), "undetermined");
    // Only the user can settle it, and that does not turn the other copy into a backup.
    w.call("accept", json!({"files": [f["id"]]}));
    let f = w.file("report.txt");
    assert_eq!((f["issue"].as_str(), f["bucket"].as_str()), (None, Some("none")));
    assert_eq!(w.verdict("report.txt", m), "set_aside");
}

#[test]
fn a_normal_edit_is_an_edit() {
    let w = World::new();
    let (a, b, s, m) = pair(&w);
    edit(&a.join("one.jpg"), "a longer, edited picture");
    w.check(s, false);
    let f = w.file("one.jpg");
    assert_eq!(f["issue"].as_str(), None, "{f}");
    assert_eq!(f["versions"].as_array().unwrap().len(), 2);
    assert_eq!(f["versions"][0]["reason"], "edited");
    assert_eq!(w.verdict("one.jpg", m), "outdated");
    assert_eq!(f["bucket"], "outdated");
    assert_eq!(w.overview()["drives"][0]["what_if"]["older"], 1);
    // The user's own sync tool catches the copy up.
    copy_tree(&a, &b);
    w.check(s, false);
    assert_eq!(w.verdict("one.jpg", m), "match");
}

#[test]
fn suspicious_changes_to_the_original_are_not_accepted() {
    let w = World::new();
    let (a, _, s, m) = pair(&w);
    corrupt(&a.join("one.jpg"));
    let two = a.join("trip/two.jpg");
    edit(&two, "");
    w.check(s, true);
    let f = w.file("one.jpg");
    assert_eq!(f["issue"], "original_unexplained");
    assert_eq!(f["versions"].as_array().unwrap().len(), 1, "the recorded version stands");
    assert_eq!(w.verdict("one.jpg", m), "match", "the copy still holds the recorded version");
    assert!(f["choices"][0]["recommended"].as_bool().unwrap());
    assert_eq!(w.file("trip/two.jpg")["issue"], "original_emptied");
    // Reviewing and accepting makes it the recorded version.
    w.call("accept", json!({"files": [f["id"]]}));
    assert_eq!(w.file("one.jpg")["issue"].as_str(), None);
    assert_eq!(w.verdict("one.jpg", m), "outdated");
}

#[test]
fn deleted_moved_and_retired_files() {
    let w = World::new();
    let (a, _, s, m) = pair(&w);
    std::fs::remove_file(a.join("one.jpg")).unwrap();
    std::fs::rename(a.join("trip/two.jpg"), a.join("renamed.jpg")).unwrap();
    w.check(s, false);
    let f = w.file("one.jpg");
    assert_eq!((f["issue"].as_str(), f["bucket"].as_str()), (Some("original_missing"), Some("one")));
    assert_eq!(f["choices"][0]["recommended"], true);
    let moved = w.file("renamed.jpg");
    assert_eq!(moved["issue"].as_str(), None, "{moved}");
    assert_eq!(moved["bucket"], "one", "the copy under the old name still counts");
    assert_eq!(w.verdict("renamed.jpg", m), "match");
    assert_eq!(w.overview()["files"], 2, "a move is not a new file");
    w.call("retire", json!({"files": [f["id"]]}));
    let o = w.overview();
    assert_eq!((o["files"].as_i64(), o["issues"]["original_missing"].as_i64()), (Some(1), None));
}

#[test]
fn partitions_of_one_drive_are_one_failure_point() {
    let w = World::new();
    let (a, b) = (w.drive("A", Some("d1")), w.drive("A2", Some("d1")));
    write(&a, "x/f", "data");
    copy_tree(&a.join("x"), &b.join("x"));
    let s = w.source(&a.join("x"));
    w.mirror(s, &b.join("x"));
    w.check(s, false);
    let o = w.overview();
    assert_eq!(o["buckets"]["same_drive"], 1);
    assert_eq!(o["drives"].as_array().unwrap().len(), 1);
    assert_eq!(o["drives"][0]["what_if"]["lost"], 1);
    // Hardware that cannot be identified is never assumed to be separate.
    let n = w.drive("NAS", None);
    copy_tree(&a.join("x"), &n.join("x"));
    w.mirror(s, &n.join("x"));
    w.check(s, false);
    let o = w.overview();
    assert_eq!(o["buckets"]["same_drive"], 1);
    assert_eq!(o["drives"][0]["what_if"]["uncertain"], 1);
    // A second and third real drive.
    for d in ["C", "D"] {
        let c = w.drive(d, Some(d));
        copy_tree(&a.join("x"), &c.join("x"));
        w.mirror(s, &c.join("x"));
    }
    w.check(s, false);
    assert_eq!(w.overview()["buckets"]["many"], 1);
}

#[test]
fn unchanged_files_are_not_read_again() {
    let w = World::new();
    let (a, _, s, _) = pair(&w);
    let before = (w.count("SELECT COUNT(*) FROM versions"), w.count("SELECT COUNT(*) FROM files"));
    w.call("check", json!({"place": s}));
    w.run();
    let j = w.last_job();
    assert_eq!((j["result"]["read"].as_i64(), j["result"]["unchanged"].as_i64()), (Some(0), Some(2)), "{j}");
    assert_eq!((w.count("SELECT COUNT(*) FROM versions"), w.count("SELECT COUNT(*) FROM files")), before);
    write(&a, "three.jpg", "new");
    w.call("check", json!({"place": s}));
    w.call("check", json!({"place": s}));
    assert_eq!(w.count("SELECT COUNT(*) FROM jobs WHERE state='queued'"), 1, "asking twice queues once");
    w.run();
    assert_eq!(w.last_job()["result"]["read"], 1);
}

#[test]
fn spaces_unicode_and_case() {
    let w = World::new();
    let (a, b) = (w.drive("My Drive", Some("d1")), w.drive("Бэкап 2", Some("d2")));
    let names = ["with space/ leading.txt", "日本語/ファイル.txt", "caf\u{e9}.txt", "emoji 🎞️.mov", "[brackets] $HOME #1.txt", "MiXeD.TxT"];
    for n in names {
        write(&a, &format!("d/{n}"), n);
    }
    copy_tree(&a.join("d"), &b.join("d"));
    // The same visible name in decomposed form, as an older Mac disk would store it.
    std::fs::remove_file(b.join("d/caf\u{e9}.txt")).unwrap();
    write(&b, "d/cafe\u{301}.txt", "caf\u{e9}.txt");
    let s = w.source(&a.join("d"));
    let m = w.mirror(s, &b.join("d"));
    w.check(s, false);
    let o = w.overview();
    assert_eq!((o["files"].as_i64(), o["buckets"]["one"].as_i64()), (Some(6), Some(6)), "{o}");
    let insensitive = !backproof_core::paths::case_sensitive(&a);
    std::fs::rename(a.join("d/MiXeD.TxT"), a.join("d/mixed.txt")).unwrap();
    w.check(s, false);
    let o = w.overview();
    assert_eq!(o["files"], 6, "a change of letter case is not a new file");
    if insensitive {
        assert_eq!(w.verdict("mixed.txt", m), "match", "the copy's old letter case still matches");
        assert_eq!(o["issues"].as_object().unwrap().len(), 0, "{o}");
    }
}

#[test]
fn links_are_not_followed_and_extras_are_not_counted() {
    let w = World::new();
    let (a, b, s, m) = pair(&w);
    write(&w.base, "outside/secret.txt", "do not read");
    #[cfg(unix)]
    std::os::unix::fs::symlink(w.base.join("outside"), a.join("link")).unwrap();
    // A junction is the kind of link anyone can make on Windows without special rights.
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(a.join("link")).arg(w.base.join("outside")).status().unwrap().success());
    write(&b, "only-here.txt", "extra");
    w.check(s, false);
    let o = w.overview();
    assert_eq!(o["files"], 2);
    assert_eq!(o["sources"][0]["extras"], 1);
    assert_eq!(w.call("files", json!({"filter": "extras"}))["rows"][0]["path"], "only-here.txt");
    std::fs::remove_file(b.join("only-here.txt")).unwrap();
    w.check(m, false);
    assert_eq!(w.overview()["sources"][0]["extras"], 0);
}

#[test]
fn overlapping_folders_are_refused() {
    let w = World::new();
    let (a, b, s, _) = pair(&w);
    for (cmd, p) in [("add_mirror", a.join("trip")), ("add_mirror", a.clone()), ("add_managed", a.clone()), ("add_managed", b.clone())] {
        assert!(w.try_call(cmd, json!({"source": s, "path": p})).is_err(), "{cmd} {}", p.display());
    }
    assert!(w.try_call("add_source", json!({"path": a.join("trip")})).is_err());
    assert!(!b.join("Backproof - Photos").exists(), "a refused backup leaves nothing behind");
}

#[test]
fn unusual_mass_changes_raise_a_warning() {
    let w = World::new();
    let a = w.drive("A", Some("d1"));
    for i in 0..80 {
        write(&a, &format!("d/{i}.txt"), format!("file {i}"));
    }
    let s = w.source(&a.join("d"));
    w.check(s, false);
    assert!(w.overview()["sources"][0]["problem"].is_null());
    for i in 0..80 {
        edit(&a.join(format!("d/{i}.txt")), "ENCRYPTED");
    }
    w.check(s, false);
    assert_eq!(w.overview()["sources"][0]["problem"], "mass_change:80");
}

#[cfg(unix)]
#[test]
fn permission_errors_are_not_deletions() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    let (a, _, s, _) = pair(&w);
    let set = |p: &std::path::Path, m| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    set(&a.join("trip"), 0o000);
    set(&a.join("one.jpg"), 0o000);
    w.check(s, true);
    let (one, two) = (w.file("one.jpg"), w.file("trip/two.jpg"));
    set(&a.join("trip"), 0o755);
    set(&a.join("one.jpg"), 0o644);
    assert_eq!(one["issue"], "original_unreadable");
    assert!(one["original"]["note"].as_str().unwrap().contains("permission"));
    assert_eq!(two["issue"].as_str(), None, "a file in an unreadable folder is not called missing");
    assert_eq!(one["choices"][0]["recommended"], true);
}
