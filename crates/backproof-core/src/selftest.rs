//! Proves that an installed copy works on this computer: real Restic, real drive detection,
//! the real keychain, and real files, all in one temporary folder that is removed afterwards.
use crate::drives::{DriveProbe, OsProbe};
use crate::engine::Engine;
use crate::error::{Error, Result};
use crate::secrets::{Keychain, SecretStore};
use crate::{api, place};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

/// The version the installed program runs, with a keychain entry of its own.
pub fn run_with_keychain(restic: &Path) -> Value {
    let k = Arc::new(Keychain { service: format!("Backproof self-test {}", crate::util::random_id()) });
    let mut v = run(restic, k.clone());
    let removed = k.forget();
    v["keychain"] = json!(if v["ok"] == true && removed.is_ok() { "stored, read, used and removed a key" } else { "not confirmed" });
    if let Err(e) = removed {
        v["ok"] = json!(false);
        v["error"] = json!(v["error"].as_str().map(String::from).unwrap_or(e.msg));
    }
    v
}

pub fn run(restic: &Path, secrets: Arc<dyn SecretStore>) -> Value {
    let base = std::env::temp_dir().join(format!("backproof-self-test-{}", crate::util::random_id()));
    let mut steps: Vec<Value> = vec![];
    let r = std::fs::create_dir(&base).map_err(Error::from).and_then(|_| work(restic, secrets, &base, &mut steps));
    crate::restore::make_deletable(&base);
    let cleaned = std::fs::remove_dir_all(&base).is_ok();
    json!({"ok": r.is_ok(), "error": r.err().map(|e| e.msg), "steps": steps, "cleaned": cleaned, "os": std::env::consts::OS, "arch": std::env::consts::ARCH, "version": env!("CARGO_PKG_VERSION")})
}

fn work(restic: &Path, secrets: Arc<dyn SecretStore>, base: &Path, steps: &mut Vec<Value>) -> Result<()> {
    let base = place::clean(base)?;
    let (src, mirror, dest, out) = (base.join("source"), base.join("mirror"), base.join("backup drive"), base.join("restored"));
    for d in [&src, &mirror, &dest, &out, &src.join("Ünïcode folder")] {
        std::fs::create_dir_all(d)?;
    }
    for (n, body) in [("plain.txt", "one"), ("with space [1].txt", "two"), ("Ünïcode folder/日本.txt", "three")] {
        std::fs::write(src.join(n), body)?;
        let to = mirror.join(n);
        std::fs::create_dir_all(to.parent().unwrap())?;
        std::fs::write(to, body)?;
    }
    let vol = OsProbe.volume_of(&src).ok_or_else(|| Error::failed("The drive holding the temporary folder was not recognised."))?;
    steps.push(json!({"step": "identify drive", "file_system": vol.fs, "kind": vol.kind, "hardware_identified": vol.device.is_some()}));
    let e = Engine::new(&base.join("app"), restic, Arc::new(OsProbe), secrets, Arc::new(|| false))?;
    let call = |cmd: &str, a: Value| api::dispatch(&e, cmd, &a);
    let job = |cmd: &str, a: Value| -> Result<Value> {
        let id = call(cmd, a)?;
        let id = id[0].as_i64().or(id.as_i64());
        e.run_until_idle()?;
        let j = call("jobs", json!({}))?.as_array().into_iter().flatten().find(|j| j["id"].as_i64() == id).cloned().unwrap_or(Value::Null);
        if j["state"] != "done" {
            return Err(Error::failed(format!("{cmd}: {}", j["message"].as_str().unwrap_or("did not finish"))));
        }
        Ok(j)
    };
    let s = call("add_source", json!({"path": src}))?;
    let m = call("add_mirror", json!({"source": s, "path": mirror}))?;
    let b = call("add_managed", json!({"source": s, "path": dest}))?;
    for (step, cmd, args) in [
        ("read originals", "check", json!({"place": s})),
        ("check mirror", "check", json!({"place": m})),
        ("back up with Restic", "backup", json!({"place": b})),
        ("read back the backup", "check", json!({"place": b, "full": true})),
        ("restore test: backup", "drill", json!({"place": b})),
        ("restore test: mirror", "drill", json!({"place": m})),
    ] {
        let j = job(cmd, args)?;
        steps.push(json!({"step": step, "message": j["message"]}));
    }
    std::fs::remove_file(src.join("plain.txt"))?;
    let j = job("restore", json!({"all": true, "source": s, "dest": out}))?;
    let folder = Path::new(j["result"]["folder"].as_str().unwrap_or_default());
    if std::fs::read(folder.join("plain.txt"))? != b"one" || std::fs::read(folder.join("Ünïcode folder").join("日本.txt"))? != b"three" {
        return Err(Error::failed("Restored files did not match."));
    }
    steps.push(json!({"step": "recover after deletion", "message": j["message"]}));
    let o = call("overview", json!({}))?;
    // Everything here is on one drive, so claiming separate-drive protection would be a bug.
    if o["buckets"]["one"].as_i64() != Some(0) || o["buckets"]["same_drive"].as_i64() != Some(3) {
        return Err(Error::failed(format!("Unexpected protection result: {}", o["buckets"])));
    }
    steps.push(json!({"step": "same drive is not called separate", "message": "3 files verified, none counted as protected from drive failure"}));
    Ok(())
}
