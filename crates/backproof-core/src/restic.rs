//! Runs the bundled Restic program. Backproof adds no backup format of its own.
//! Behaviour relied on here is from https://restic.readthedocs.io (0.20) and is covered by tests.
use crate::control::Control;
use crate::error::{Error, Kind, Result};
use crate::paths;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub const FILES_TAG: &str = "backproof-files";
pub const MANIFEST_TAG: &str = "backproof-manifest";
pub const HOST: &str = "backproof";

pub struct Restic {
    bin: PathBuf,
    repo: PathBuf,
    key: String,
    ctl: Control,
}

#[derive(Debug, Default)]
pub struct Finished {
    pub code: i32,
    /// (item, message)
    pub errors: Vec<(String, String)>,
    pub fatal: String,
}
impl Finished {
    pub fn explain(&self) -> String {
        match self.code {
            10 => "The backup folder no longer contains a Restic repository.".into(),
            11 => "Another program is using this backup right now. Try again when it has finished.".into(),
            12 => "The recovery key does not open this backup.".into(),
            _ if self.fatal.contains("no space left") || self.fatal.contains("not enough space") => "The backup drive is full.".into(),
            _ => {
                let m = if self.fatal.is_empty() { self.errors.first().map(|e| e.1.as_str()).unwrap_or("no details were given") } else { &self.fatal };
                format!("The backup engine reported: {}", m.trim_start_matches("Fatal: ").trim())
            }
        }
    }
    pub fn into_error(self) -> Error {
        let full = self.fatal.contains("no space left") || self.fatal.contains("not enough space") || self.errors.iter().any(|e| e.1.contains("no space left"));
        Error::new(if full { Kind::NoSpace } else { Kind::Failed }, self.explain())
    }
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub id: String,
    pub time_ms: i64,
}
#[derive(Debug, Clone)]
pub struct Node {
    pub path: String,
    pub size: i64,
    pub mtime_ns: i64,
}

impl Restic {
    pub fn new(bin: &Path, repo: &Path, key: &str, ctl: &Control) -> Self {
        Self { bin: bin.into(), repo: repo.into(), key: key.into(), ctl: ctl.clone() }
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(&self.bin);
        // Settings in the user's environment must not redirect or alter our runs.
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().to_uppercase().starts_with("RESTIC_") {
                c.env_remove(k);
            }
        }
        let half = thread::available_parallelism().map(|n| n.get() / 2).unwrap_or(1).max(1);
        c.env("RESTIC_REPOSITORY", &self.repo).env("RESTIC_PASSWORD", &self.key).env("RESTIC_PROGRESS_FPS", "2").env("GOMAXPROCS", half.to_string());
        c.args(["--no-cache", "--json"]);
        let limit = self.ctl.limit() / 1024;
        if limit > 0 {
            c.arg(format!("--limit-upload={limit}")).arg(format!("--limit-download={limit}"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000 | 0x0000_0200); // no console window, own process group
        }
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    fn spawn(&self, mut c: Command) -> Result<Child> {
        c.spawn().map_err(|e| Error::failed(format!("The backup engine (Restic) could not be started: {e}")))
    }

    /// Runs to completion, handing each JSON line to `line`. Stops Restic when the job stops.
    fn run(&self, c: Command, mut line: impl FnMut(Value) -> Result<()>) -> Result<Finished> {
        let mut child = self.spawn(c)?;
        let errs = collect_errors(child.stderr.take().unwrap());
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::sync_channel::<String>(256);
        thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(std::result::Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        let outcome = loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(l) => {
                    // Older messages can be plain text; only JSON carries data.
                    if let Ok(v) = serde_json::from_str(&l)
                        && let Err(e) = line(v)
                    {
                        break Err(e);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if let Err(e) = self.ctl.check() {
                break Err(e);
            }
        };
        if let Err(e) = outcome {
            drop(rx);
            stop(&mut child);
            return Err(e);
        }
        finish(child, errs)
    }

    fn simple(&self, args: &[&str]) -> Result<Finished> {
        let mut c = self.cmd();
        c.args(args);
        self.run(c, |_| Ok(()))
    }

    pub fn init(&self) -> Result<String> {
        let mut c = self.cmd();
        c.args(["init"]);
        let mut id = String::new();
        let f = self.run(c, |v| {
            if let Some(i) = v["id"].as_str() {
                id = i.into();
            }
            Ok(())
        })?;
        if f.code == 0 { Ok(id) } else { Err(f.into_error()) }
    }
    /// The repository's own identity, or `None` when there is no repository.
    pub fn repo_id(&self) -> Result<Option<String>> {
        let mut c = self.cmd();
        c.args(["--no-lock", "cat", "config"]);
        // `cat config` prints one indented document, so join its lines.
        let o = c.output().map_err(|e| Error::failed(format!("The backup engine (Restic) could not be started: {e}")))?;
        match o.status.code() {
            Some(0) => Ok(serde_json::from_slice::<Value>(&o.stdout)?["id"].as_str().map(Into::into)),
            Some(10) => Ok(None),
            code => {
                let errs = parse_errors(&String::from_utf8_lossy(&o.stderr));
                Err(Finished { code: code.unwrap_or(1), errors: errs.0, fatal: errs.1 }.into_error())
            }
        }
    }
    /// Clears locks left by a crash. Restic keeps locks that are still in use.
    pub fn clear_stale_locks(&self) {
        let _ = self.simple(&["unlock"]);
    }
    pub fn check_structure(&self) -> Result<Finished> {
        self.simple(&["check"])
    }

    /// Backs up `folder`. Returns the new snapshot, or `None` when nothing changed.
    pub fn backup(&self, folder: &Path, exclude_file: &Path, extra: &[String], parent: Option<&str>, progress: &mut dyn FnMut(i64, i64)) -> Result<(Option<String>, Finished)> {
        let mut c = self.cmd();
        c.current_dir(folder).args(["backup", ".", "--host", HOST, "--tag", FILES_TAG, "--skip-if-unchanged"]);
        // Restic refuses this option on Windows, where a mounted drive is a link it does not enter.
        #[cfg(not(windows))]
        c.arg("--one-file-system");
        // Restic resolves "." through PWD when it can; patterns are anchored to this same path.
        c.env("PWD", folder).arg("--exclude-file").arg(exclude_file);
        c.args(extra.iter().map(|e| format!("--exclude={e}")));
        if let Some(p) = parent {
            c.args(["--parent", p]);
        }
        let mut snap = None;
        let mut summary = false;
        let mut f = self.run(c, |v| {
            match v["message_type"].as_str() {
                Some("status") => progress(v["files_done"].as_i64().unwrap_or(0), v["bytes_done"].as_i64().unwrap_or(0)),
                Some("summary") => {
                    summary = true;
                    snap = v["snapshot_id"].as_str().map(String::from);
                }
                _ => {}
            }
            Ok(())
        })?;
        // 3 = a snapshot was made, but some files could not be read.
        if (f.code == 0 || f.code == 3) && !summary {
            f.code = 1;
        }
        Ok((snap, f))
    }

    pub fn save_manifest(&self, bytes: &[u8]) -> Result<()> {
        use std::io::Write;
        let mut c = self.cmd();
        c.args(["backup", "--stdin", "--stdin-filename", "manifest.b3", "--host", HOST, "--tag", MANIFEST_TAG]);
        c.stdin(Stdio::piped()).stdout(Stdio::null());
        let mut child = self.spawn(c)?;
        let errs = collect_errors(child.stderr.take().unwrap());
        let r = child.stdin.take().unwrap().write_all(bytes);
        let f = finish(child, errs)?;
        if f.code != 0 {
            return Err(f.into_error());
        }
        Ok(r?)
    }
    pub fn load_manifest(&self) -> Result<Option<String>> {
        let Some(s) = self.snapshots(MANIFEST_TAG)?.pop() else { return Ok(None) };
        let mut c = self.cmd();
        c.args(["--no-lock", "dump", &s.id, "/manifest.b3"]);
        let o = c.output()?;
        Ok(o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned()))
    }

    /// Oldest first.
    pub fn snapshots(&self, tag: &str) -> Result<Vec<Snapshot>> {
        let mut c = self.cmd();
        c.args(["--no-lock", "snapshots", "--tag", tag]);
        let mut out = vec![];
        let f = self.run(c, |v| {
            for s in v.as_array().into_iter().flatten() {
                out.push(Snapshot { id: s["id"].as_str().unwrap_or_default().into(), time_ms: parse_ns(s["time"].as_str().unwrap_or_default()).unwrap_or(0) / 1_000_000 });
            }
            Ok(())
        })?;
        if f.code != 0 {
            return Err(f.into_error());
        }
        out.sort_by_key(|s| s.time_ms);
        Ok(out)
    }

    pub fn list_files(&self, snapshot: &str, mut each: impl FnMut(Node) -> Result<()>) -> Result<()> {
        let mut c = self.cmd();
        c.args(["--no-lock", "ls", snapshot]);
        let f = self.run(c, |v| {
            if v["type"] == "file" {
                each(Node {
                    path: v["path"].as_str().unwrap_or_default().trim_start_matches('/').into(),
                    size: v["size"].as_i64().unwrap_or(0),
                    mtime_ns: v["mtime"].as_str().and_then(parse_ns).unwrap_or(0),
                })?;
            }
            Ok(())
        })?;
        if f.code == 0 { Ok(()) } else { Err(f.into_error()) }
    }

    /// Streams a whole snapshot as tar without writing anything to disk.
    pub fn dump_tar(&self, snapshot: &str) -> Result<Dump> {
        let mut c = self.cmd();
        c.args(["dump", "--archive", "tar", snapshot, "/"]);
        let mut child = self.spawn(c)?;
        let errs = collect_errors(child.stderr.take().unwrap());
        Ok(Dump { out: child.stdout.take(), child: Some(child), errs: Some(errs) })
    }

    /// Restores exactly the listed files into `target`, which must be a new, empty folder.
    /// Restic continues past damaged data, so callers check each file afterwards.
    pub fn restore(&self, snapshot: &str, files: &[String], target: &Path, work: &Path) -> Result<Finished> {
        let list = work.join("include.txt");
        let mut body = String::new();
        let mut c = self.cmd();
        c.args(["restore", snapshot, "--target"]).arg(target);
        for f in files {
            let raw = format!("/{f}");
            if paths::needs_raw_pattern(&raw) {
                // `$` is only special inside pattern files, not on the command line.
                c.arg(format!("--include={}", paths::restic_escape(&raw).replace("$$", "$")));
            } else {
                body.push_str(&paths::restic_escape(&raw));
                body.push('\n');
            }
        }
        if !body.is_empty() {
            std::fs::write(&list, body)?;
            c.arg("--include-file").arg(&list);
        }
        let r = self.run(c, |_| Ok(()));
        let _ = std::fs::remove_file(&list);
        r
    }
    pub fn restore_all(&self, snapshot: &str, target: &Path, progress: &mut dyn FnMut(i64, i64, i64, i64)) -> Result<Finished> {
        let mut c = self.cmd();
        c.args(["restore", snapshot, "--target"]).arg(target);
        self.run(c, |v| {
            if v["message_type"] == "status" {
                let n = |k: &str| v[k].as_i64().unwrap_or(0);
                progress(n("files_restored"), n("total_files"), n("bytes_restored"), n("total_bytes"));
            }
            Ok(())
        })
    }
}

type ErrThread = thread::JoinHandle<(Vec<(String, String)>, String)>;

fn collect_errors(r: impl Read + Send + 'static) -> ErrThread {
    thread::spawn(move || {
        let mut s = String::new();
        // Keep reading so Restic never blocks, but remember only a bounded amount.
        for l in BufReader::new(r).lines().map_while(std::result::Result::ok) {
            if s.len() < 1 << 20 {
                s.push_str(&l);
                s.push('\n');
            } else if l.contains("exit_error") {
                s.push_str(&l);
            }
        }
        parse_errors(&s)
    })
}
fn parse_errors(s: &str) -> (Vec<(String, String)>, String) {
    let (mut errors, mut fatal) = (vec![], String::new());
    for l in s.lines() {
        match serde_json::from_str::<Value>(l) {
            Ok(v) if v["message_type"] == "exit_error" => fatal = v["message"].as_str().unwrap_or("").into(),
            Ok(v) if v["message_type"] == "error" => {
                errors.push((v["item"].as_str().unwrap_or("").into(), v["error"]["message"].as_str().or(v["message"].as_str()).unwrap_or("").into()))
            }
            Ok(_) => {}
            Err(_) if l.starts_with("Fatal:") => fatal = l.into(),
            Err(_) => {}
        }
    }
    (errors, fatal)
}
fn finish(mut child: Child, errs: ErrThread) -> Result<Finished> {
    let st = child.wait()?;
    let (errors, fatal) = errs.join().unwrap_or_default();
    Ok(Finished { code: st.code().unwrap_or(-1), errors, fatal })
}
/// Asks Restic to stop and clean up its lock, then insists.
fn stop(child: &mut Child) {
    #[cfg(unix)]
    {
        // SAFETY: the child has not been waited on, so its id is still ours.
        unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    let _ = Instant::now();
    let _ = child.kill();
    let _ = child.wait();
}

pub struct Dump {
    out: Option<ChildStdout>,
    child: Option<Child>,
    errs: Option<ErrThread>,
}
impl Dump {
    pub fn reader(&mut self) -> &mut ChildStdout {
        self.out.as_mut().unwrap()
    }
    pub fn finish(mut self) -> Result<Finished> {
        // Drain trailing padding so Restic can exit normally.
        let _ = std::io::copy(self.out.as_mut().unwrap(), &mut std::io::sink());
        finish(self.child.take().unwrap(), self.errs.take().unwrap())
    }
}
impl Drop for Dump {
    fn drop(&mut self) {
        self.out = None;
        if let Some(mut c) = self.child.take() {
            stop(&mut c);
        }
    }
}

fn parse_ns(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>().ok().and_then(|t| i64::try_from(t.as_nanosecond()).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn times_keep_nanoseconds() {
        assert_eq!(parse_ns("1970-01-01T00:00:01.000000005Z"), Some(1_000_000_005));
        assert_eq!(parse_ns("2026-12-25T04:33:39.05535969-05:00").unwrap() % 1_000_000_000, 55_359_690);
    }
    #[test]
    fn errors_are_plain_language() {
        let (e, f) =
            parse_errors("{\"message_type\":\"error\",\"error\":{\"message\":\"bad\"},\"item\":\"/a\"}\n{\"message_type\":\"exit_error\",\"code\":1,\"message\":\"Fatal: x\"}");
        assert_eq!(e, vec![("/a".into(), "bad".into())]);
        assert!(Finished { code: 1, errors: e, fatal: f }.explain().ends_with("reported: x"));
        assert!(Finished { code: 12, ..Default::default() }.explain().contains("recovery key"));
    }
}
