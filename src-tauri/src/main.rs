#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! The desktop shell: a window, native dialogs, and a bridge to `backproof-core`.
use backproof_core::{api, drives::OsProbe, engine::Engine, power, secrets::Keychain, selftest};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

type Core<'a> = State<'a, Arc<Engine>>;

#[tauri::command]
async fn api_call(core: Core<'_>, cmd: String, args: Value) -> Result<Value, String> {
    let e = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || api::dispatch(&e, &cmd, &args).map_err(|e| e.msg))
        .await
        .map_err(|_| "Something went wrong inside Backproof. Please try again.".to_string())?
}

#[tauri::command]
async fn pick_folder(app: AppHandle, title: String) -> Option<PathBuf> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.dialog().file().set_title(title).pick_folder(move |p| {
        let _ = tx.send(p.and_then(|p| p.into_path().ok()));
    });
    tauri::async_runtime::spawn_blocking(move || rx.recv().ok().flatten()).await.ok().flatten()
}

#[tauri::command]
async fn reveal(app: AppHandle, path: PathBuf) -> Result<(), String> {
    if !path.exists() {
        return Err("It is no longer there, or its drive is not connected.".into());
    }
    app.opener().reveal_item_in_dir(path).map_err(|e| e.to_string())
}

#[tauri::command]
fn app_info() -> Value {
    serde_json::json!({"version": env!("CARGO_PKG_VERSION"), "platform": std::env::consts::OS})
}

/// The bundled Restic sits beside the app's own executable.
fn restic_path() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().unwrap_or(Path::new(".")).join(if cfg!(windows) { "restic.exe" } else { "restic" })
}

fn show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Exercises the installed program end to end in a temporary folder, without a window.
    if let Some(i) = args.iter().position(|a| a == "--self-test") {
        let report = selftest::run_with_keychain(&restic_path());
        let ok = report["ok"] == true;
        let text = serde_json::to_string_pretty(&report).unwrap_or_default();
        match args.get(i + 1) {
            Some(file) => drop(std::fs::write(file, text)),
            None => println!("{text}"),
        }
        std::process::exit(if ok { 0 } else { 1 });
    }

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![api_call, pick_folder, reveal, app_info])
        .setup(|app| {
            // A separate data folder also gets a separate keychain entry, so trying things out
            // can never touch the real recovery key.
            let custom = std::env::var_os("BACKPROOF_DATA_DIR").map(PathBuf::from);
            let service = match &custom {
                Some(d) => format!("Backproof ({})", d.display()),
                None => "Backproof".into(),
            };
            let data = match custom {
                Some(d) => d,
                None => app.path().app_local_data_dir()?,
            };
            let engine = match Engine::new(&data, &restic_path(), Arc::new(OsProbe), Arc::new(Keychain { service }), Arc::new(power::on_battery)) {
                Ok(e) => e,
                Err(e) => {
                    app.dialog().message(format!("Backproof could not open its history in {}.\n\n{}", data.display(), e.msg)).title("Backproof").blocking_show();
                    std::process::exit(1);
                }
            };
            let handle = app.handle().clone();
            engine.listen(move |name, v| {
                let _ = handle.emit(name, v);
            });
            engine.start();
            app.manage(engine);
            show(app.handle());
            Ok(())
        })
        .on_window_event(|w, e| {
            // On a Mac, closing the window keeps the app in the Dock so schedules still run.
            if let WindowEvent::CloseRequested { api, .. } = e
                && cfg!(target_os = "macos")
            {
                api.prevent_close();
                let _ = w.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("Backproof could not start");
    app.run(|app, e| match e {
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => show(app),
        tauri::RunEvent::Exit => {
            if let Some(e) = app.try_state::<Arc<Engine>>() {
                e.shutdown();
            }
        }
        _ => {}
    });
}
