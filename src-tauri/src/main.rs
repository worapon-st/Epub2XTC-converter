#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod engine;
mod xtc;

use std::fs::File;
use std::io::{BufWriter, Write};
use std::process::Stdio;
use std::sync::Mutex;
use tauri::{ipc::Response, State};

#[derive(Default)]
struct App {
    path: String,
    ir: Option<engine::Ir>,
    layout: Option<engine::Layout>,
}
type AppState<'a> = State<'a, Mutex<App>>;

#[derive(serde::Serialize)]
struct LayoutInfo {
    title: String,
    author: String,
    width: u32,
    height: u32,
    pages: usize,
    chapters: Vec<(String, usize)>,
}

/// `decisions`: review decisions (JSON) for Python to store before re-reading the book.
fn run_python(epub: &str, decisions: Option<&str>) -> Result<engine::Ir, String> {
    // shortcut: dev-only path to the Python side via uv; bundle it (PyInstaller sidecar) for release builds
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../python");
    let mut cmd = std::process::Command::new("uv");
    cmd.args(["run", "--project", dir, "python", "-m", "epub2xtc", epub]).current_dir(dir);
    if decisions.is_some() {
        cmd.arg("-").stdin(Stdio::piped()); // via stdin: the Windows command line caps at 32K chars
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("cannot run uv: {e}"))?;
    if let (Some(d), Some(mut stdin)) = (decisions, child.stdin.take()) {
        stdin.write_all(d.as_bytes()).map_err(|e| e.to_string())?;
    } // stdin dropped here so Python sees EOF
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("bad IR from Python: {e}"))
}

fn load(state: &AppState<'_>, path: String, decisions: Option<&str>) -> Result<serde_json::Value, String> {
    let mut ir = run_python(&path, decisions)?;
    let issues = std::mem::take(&mut ir.issues);
    let mut st = state.lock().unwrap();
    *st = App { path, ir: Some(ir), layout: None };
    Ok(issues)
}

/// Returns the miswording review groups.
#[tauri::command]
async fn open_book(path: String, state: AppState<'_>) -> Result<serde_json::Value, String> {
    load(&state, path, None)
}

/// Stores decisions, re-reads the book with them applied, returns the remaining review groups.
#[tauri::command]
async fn apply_review(decisions: serde_json::Value, state: AppState<'_>) -> Result<serde_json::Value, String> {
    let path = state.lock().unwrap().path.clone();
    if path.is_empty() {
        return Err("no book open".into());
    }
    load(&state, path, Some(&decisions.to_string()))
}

#[tauri::command]
async fn layout(settings: engine::Settings, state: AppState<'_>) -> Result<LayoutInfo, String> {
    let mut st = state.lock().unwrap();
    let ir = st.ir.as_ref().ok_or("no book open")?;
    let l = engine::layout(ir, &settings)?;
    let (width, height) = settings.size();
    let info = LayoutInfo { title: ir.title.clone(), author: ir.author.clone(), width, height, pages: l.pages.len(), chapters: l.chapters.clone() };
    st.layout = Some(l);
    Ok(info)
}

#[tauri::command]
async fn page(n: usize, state: AppState<'_>) -> Result<Response, String> {
    let st = state.lock().unwrap();
    let l = st.layout.as_ref().ok_or("no layout")?;
    if n >= l.pages.len() {
        return Err("page out of range".into());
    }
    Ok(Response::new(engine::page_gray(l, n)))
}

#[tauri::command]
async fn export(path: String, state: AppState<'_>) -> Result<(), String> {
    let st = state.lock().unwrap();
    let (Some(ir), Some(l)) = (st.ir.as_ref(), st.layout.as_ref()) else { return Err("nothing to export".into()) };
    let mut out = BufWriter::new(File::create(&path).map_err(|e| e.to_string())?);
    engine::export(ir, l, &mut out).map_err(|e| e.to_string())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Mutex::new(App::default()))
        .invoke_handler(tauri::generate_handler![open_book, apply_review, layout, page, export])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
