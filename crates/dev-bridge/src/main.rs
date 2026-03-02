//! Development only; never shipped. Runs the real engine behind the real interface in a browser
//! so the interface can be tested automatically. Listens on this computer only.
//! Usage: dev-bridge <data-dir> <restic> <ui-dist> [port]
use backproof_core::{api, drives::OsProbe, engine::Engine, power, secrets::InMemory};
use serde_json::{Value, json};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tiny_http::{Header, Method, Response, Server};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let port = a.get(4).cloned().unwrap_or("4785".into());
    let e = Engine::new(a[1].as_ref(), a[2].as_ref(), Arc::new(OsProbe), Arc::new(InMemory::default()), Arc::new(power::on_battery)).expect("engine");
    let log: Arc<(Mutex<Vec<Value>>, Condvar)> = Default::default();
    let l = log.clone();
    e.listen(move |n, v| {
        l.0.lock().unwrap().push(json!({"name": n, "payload": v}));
        l.1.notify_all();
    });
    e.start();
    let s = Arc::new(Server::http(format!("127.0.0.1:{port}")).expect("port"));
    println!("http://127.0.0.1:{port}");
    let dist = std::path::PathBuf::from(&a[3]);
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let (s, e, log, dist, origin) = (s.clone(), e.clone(), log.clone(), dist.clone(), format!("127.0.0.1:{port}"));
            std::thread::spawn(move || {
                while let Ok(mut r) = s.recv() {
                    let kind = |t: &str| Header::from_bytes("Content-Type", t).unwrap();
                    // Only this page may talk to it, not another site open in the same browser.
                    if r.headers().iter().find(|h| h.field.equiv("Host")).map(|h| h.value.as_str()) != Some(&origin) {
                        let _ = r.respond(Response::empty(403));
                        continue;
                    }
                    let url = r.url().to_string();
                    let _ = match (r.method().clone(), url.as_str()) {
                        (Method::Post, u) if u.starts_with("/api/") => {
                            let mut b = String::new();
                            let _ = std::io::Read::read_to_string(r.as_reader(), &mut b);
                            let v = match api::dispatch(&e, &u[5..], &serde_json::from_str(&b).unwrap_or(Value::Null)) {
                                Ok(v) => json!({"ok": v}),
                                Err(x) => json!({"error": x.msg}),
                            };
                            r.respond(Response::from_string(v.to_string()).with_header(kind("application/json")))
                        }
                        (Method::Get, u) if u.starts_with("/poll?") => {
                            let since: usize = u[6..].parse().unwrap_or(0);
                            let mut g = log.0.lock().unwrap();
                            if g.len() <= since {
                                g = log.1.wait_timeout(g, Duration::from_secs(10)).unwrap().0;
                            }
                            let v = json!({"next": g.len(), "events": g.iter().skip(since).collect::<Vec<_>>()}).to_string();
                            drop(g);
                            r.respond(Response::from_string(v).with_header(kind("application/json")))
                        }
                        (_, u) => {
                            let f = u.split('?').next().unwrap().trim_start_matches('/');
                            let f = if f.is_empty() { "index.html" } else { f };
                            let t = match f.rsplit('.').next() {
                                Some("js") => "text/javascript",
                                Some("css") => "text/css",
                                Some("svg") => "image/svg+xml",
                                Some("woff2") => "font/woff2",
                                _ => "text/html; charset=utf-8",
                            };
                            match std::fs::read(dist.join(f)) {
                                Ok(b) if !f.contains("..") => r.respond(Response::from_data(b).with_header(kind(t))),
                                _ => r.respond(Response::empty(404)),
                            }
                        }
                    };
                }
            })
        })
        .collect();
    threads.into_iter().for_each(|t| drop(t.join()));
}
