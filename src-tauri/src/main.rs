#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod engine;
mod xtc;

use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::Mutex;
use tauri::{ipc::Response, State};

struct Book {
    path: String,
    ir: engine::Ir,
    images: HashMap<String, (u32, u32)>,
    issues: Value,
    layout: Option<engine::Layout>,
}

#[derive(Default)]
struct App {
    books: Vec<Book>,
    current: usize,
}
type AppState<'a> = State<'a, Mutex<App>>;

impl App {
    fn book(&mut self) -> Result<&mut Book, String> {
        let i = self.current;
        self.books.get_mut(i).ok_or_else(|| "no book open".into())
    }
}

// ---- Python sidecar: one long-lived process, one JSON line per request ----

struct Py {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}
static PY: Mutex<Option<Py>> = Mutex::new(None);

fn spawn_py() -> Result<Py, String> {
    // shortcut: dev-only path to the Python side via uv; bundle it (PyInstaller sidecar) for release builds
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../python");
    let mut cmd = std::process::Command::new("uv");
    cmd.args(["run", "--project", dir, "python", "-m", "epub2xtc", "--serve"])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("cannot run uv: {e}"))?;
    let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let mut py = Py { child, stdin, stdout: BufReader::new(stdout) };
    let mut ready = String::new();
    py.stdout.read_line(&mut ready).map_err(|e| e.to_string())?;
    if !ready.contains("ready") {
        return Err("Python side failed to start (run `uv sync` in python/)".into());
    }
    Ok(py)
}

fn py_request(req: &Value) -> Result<Value, String> {
    let mut guard = PY.lock().unwrap();
    for _ in 0..2 {
        if guard.is_none() {
            *guard = Some(spawn_py()?);
        }
        let py = guard.as_mut().unwrap();
        let mut line = serde_json::to_vec(req).unwrap();
        line.push(10);
        let mut reply = String::new();
        let ok = py.stdin.write_all(&line).and_then(|_| py.stdin.flush()).and_then(|_| py.stdout.read_line(&mut reply));
        if matches!(ok, Ok(n) if n > 0) {
            let mut v: Value = serde_json::from_str(&reply).map_err(|e| format!("bad reply from Python: {e}"))?;
            if let Some(e) = v.get("error") {
                return Err(e.as_str().unwrap_or("Python error").to_string());
            }
            return Ok(v["ok"].take());
        }
        let _ = py.child.kill(); // died: restart once
        *guard = None;
    }
    Err("Python side stopped".into())
}

fn read_book(path: &str, decisions: Option<&Value>) -> Result<Book, String> {
    let mut req = json!({ "path": path });
    if let Some(d) = decisions {
        req["decisions"] = d.clone();
    }
    let mut ir: engine::Ir = serde_json::from_value(py_request(&req)?).map_err(|e| format!("bad IR from Python: {e}"))?;
    let issues = std::mem::take(&mut ir.issues);
    let images = engine::image_sizes(path, &ir);
    Ok(Book { path: path.to_string(), ir, images, issues, layout: None })
}

fn library(app: &App) -> Value {
    let books: Vec<Value> = app.books.iter().map(|b| json!({ "title": b.ir.title, "author": b.ir.author, "path": b.path })).collect();
    json!({ "books": books, "current": app.current, "issues": app.books.get(app.current).map(|b| b.issues.clone()) })
}

#[tauri::command]
async fn open_books(paths: Vec<String>, state: AppState<'_>) -> Result<Value, String> {
    let mut errors = Vec::new();
    for path in paths {
        match read_book(&path, None) {
            Ok(book) => {
                let mut app = state.lock().unwrap();
                app.books.retain(|b| b.path != path);
                app.books.push(book);
                app.current = app.books.len() - 1;
            }
            Err(e) => errors.push(format!("{path}: {e}")),
        }
    }
    let app = state.lock().unwrap();
    let mut lib = library(&app);
    lib["errors"] = json!(errors);
    Ok(lib)
}

#[tauri::command]
async fn select_book(index: usize, state: AppState<'_>) -> Result<Value, String> {
    let mut app = state.lock().unwrap();
    if index >= app.books.len() {
        return Err("no such book".into());
    }
    app.current = index;
    Ok(library(&app))
}

#[tauri::command]
async fn remove_book(index: usize, state: AppState<'_>) -> Result<Value, String> {
    let mut app = state.lock().unwrap();
    if index < app.books.len() {
        app.books.remove(index);
        app.current = app.current.min(app.books.len().saturating_sub(1));
    }
    Ok(library(&app))
}

/// Stores decisions (incl. "forget"), re-reads the book with them applied, returns the library + issues.
#[tauri::command]
async fn apply_review(decisions: Value, state: AppState<'_>) -> Result<Value, String> {
    let path = state.lock().unwrap().book()?.path.clone();
    let book = read_book(&path, Some(&decisions))?;
    let mut app = state.lock().unwrap();
    *app.book()? = book;
    Ok(library(&app))
}

#[tauri::command]
async fn review_store(state: AppState<'_>) -> Result<Value, String> {
    let path = state.lock().unwrap().book()?.path.clone();
    py_request(&json!({ "path": path, "cmd": "store" }))
}

#[tauri::command]
async fn layout(settings: engine::Settings, state: AppState<'_>) -> Result<Value, String> {
    let mut app = state.lock().unwrap();
    let b = app.book()?;
    let l = engine::layout(&b.ir, &b.images, &b.path, &settings, b.layout.take())?;
    let (width, height) = settings.page_size();
    let info = json!({
        "title": b.ir.title, "author": b.ir.author, "width": width, "height": height,
        "pages": l.pages.len(), "chapters": l.chapters, "report": l.report,
        "chapterIds": l.chapters.iter().map(|(_, p)| l.pages[*p].chapter).collect::<Vec<_>>(),
    });
    b.layout = Some(l);
    Ok(info)
}

#[tauri::command]
async fn page(n: usize, overlay: bool, state: AppState<'_>) -> Result<Response, String> {
    let mut app = state.lock().unwrap();
    let l = app.book()?.layout.as_ref().ok_or("no layout")?;
    if n >= l.pages.len() {
        return Err("page out of range".into());
    }
    Ok(Response::new(engine::render_page(l, n, overlay)))
}

#[tauri::command]
async fn locate(chapter: usize, block: usize, state: AppState<'_>) -> Result<Option<usize>, String> {
    let mut app = state.lock().unwrap();
    let l = app.book()?.layout.as_ref().ok_or("no layout")?;
    Ok(l.block_pages.get(&(chapter, block)).copied())
}

/// The paragraph under a point on page `n`, for editing its text in place.
#[tauri::command]
async fn hit(n: usize, y: f32, state: AppState<'_>) -> Result<Option<Value>, String> {
    let mut app = state.lock().unwrap();
    let b = app.book()?;
    let l = b.layout.as_ref().ok_or("no layout")?;
    Ok(engine::hit(l, n, y).map(|(c, i)| json!({ "chapter": c, "block": i, "text": b.ir.chapters[c].blocks[i].t })))
}

fn write_xtc(b: &Book, path: &str) -> Result<(), String> {
    let l = b.layout.as_ref().ok_or("no layout")?;
    let mut out = BufWriter::new(File::create(path).map_err(|e| e.to_string())?);
    engine::export(&b.ir, l, &mut out).map_err(|e| e.to_string())
}

#[tauri::command]
async fn export(path: String, state: AppState<'_>) -> Result<(), String> {
    write_xtc(state.lock().unwrap().book()?, &path)
}

#[tauri::command]
async fn export_page(n: usize, path: String, state: AppState<'_>) -> Result<(), String> {
    let mut app = state.lock().unwrap();
    let l = app.book()?.layout.as_ref().ok_or("no layout")?;
    if n >= l.pages.len() {
        return Err("page out of range".into());
    }
    std::fs::write(&path, engine::encode_page(l, n)).map_err(|e| e.to_string())
}

/// Lays out every open book with `settings` and writes `<dir>/<title>.xtc(h)`; returns the files written.
#[tauri::command]
async fn export_all(dir: String, settings: engine::Settings, state: AppState<'_>) -> Result<Vec<String>, String> {
    let mut app = state.lock().unwrap();
    let ext = if settings.two_bit { "xtch" } else { "xtc" };
    let mut written = Vec::new();
    for b in app.books.iter_mut() {
        b.layout = Some(engine::layout(&b.ir, &b.images, &b.path, &settings, b.layout.take())?);
        let stem = std::path::Path::new(&b.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let name: String = if b.ir.title.trim().is_empty() { stem } else { b.ir.title.clone() }
            .chars()
            .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '|' | '?' | '*') || c == 92 as char || c.is_control() { '_' } else { c })
            .collect();
        let path = std::path::Path::new(&dir).join(format!("{}.{ext}", name.trim())).to_string_lossy().into_owned();
        write_xtc(b, &path)?;
        written.push(path);
    }
    Ok(written)
}

/// Installed fonts that have Thai glyphs: (name, path). Scanned once, in the background.
#[tauri::command]
async fn thai_fonts() -> Vec<(String, String)> {
    static CACHE: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let mut dirs = vec![std::path::PathBuf::from("C:/Windows/Fonts")];
            if let Ok(local) = std::env::var("LOCALAPPDATA") {
                dirs.push(std::path::Path::new(&local).join("Microsoft/Windows/Fonts"));
            }
            let mut out: Vec<(String, String)> = dirs
                .iter()
                .filter_map(|d| std::fs::read_dir(d).ok())
                .flatten()
                .flatten()
                .filter_map(|e| {
                    let path = e.path();
                    let ext = path.extension()?.to_string_lossy().to_lowercase();
                    if !matches!(ext.as_str(), "ttf" | "otf" | "ttc") || e.metadata().ok()?.len() > 40_000_000 {
                        return None; // skip huge CJK collections: not Thai, slow to read
                    }
                    let data = std::fs::read(&path).ok()?;
                    let face = rustybuzz::ttf_parser::Face::parse(&data, 0).ok()?;
                    face.glyph_index('ก')?;
                    let name = face
                        .names()
                        .into_iter()
                        .find(|n| n.name_id == rustybuzz::ttf_parser::name_id::FULL_NAME && n.is_unicode())
                        .and_then(|n| n.to_string())
                        .unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into_owned());
                    Some((name, path.to_string_lossy().replace(92 as char, "/")))
                })
                .collect();
            out.sort();
            out.dedup_by(|a, b| a.0 == b.0);
            out
        })
        .clone()
}

fn main() {
    std::thread::spawn(|| drop(PY.lock().map(|mut g| *g = spawn_py().ok()))); // warm up PyThaiNLP while the window opens
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Mutex::new(App::default()))
        .invoke_handler(tauri::generate_handler![
            open_books, select_book, remove_book, thai_fonts, apply_review, review_store, layout, page, locate, hit, export, export_page, export_all
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
