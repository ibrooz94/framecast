// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use framecast_core::components::{ComponentId, ComponentStatus, Components, DownloadProgress};
use framecast_core::probe::{HtmlInfo, Orientation};
use framecast_core::{ExportOptions, Performance, Progress};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

#[derive(Default)]
struct AppState {
    export_cancel: Mutex<Option<Arc<AtomicBool>>>,
    install_cancel: Mutex<Option<Arc<AtomicBool>>>,
}

/// Errors are sent to the UI as plain strings it can show as-is.
type CmdResult<T> = Result<T, String>;
fn msg(e: anyhow::Error) -> String {
    if framecast_core::is_cancelled(&e) {
        "cancelled".into()
    } else {
        format!("{e:#}")
    }
}

fn components(app: &AppHandle) -> CmdResult<Components> {
    let dir = app.path().app_local_data_dir().map_err(|e| e.to_string())?.join("components");
    Ok(Components::new(dir))
}

/// "<name>.mp4" in the Videos folder, with " (2)", " (3)"… if taken.
fn suggest_output(input: &Path) -> PathBuf {
    let dir = dirs::video_dir().or_else(dirs::desktop_dir).or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir);
    let base = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "video".into());
    let mut p = dir.join(format!("{base}.mp4"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{base} ({n}).mp4"));
        n += 1;
    }
    p
}

#[derive(Serialize)]
struct AppInfo {
    recommended_performance: Performance,
    cpu_count: usize,
    memory_mb: Option<u64>,
    low_resource: bool,
    components: Vec<ComponentStatus>,
    components_dir: PathBuf,
}

#[tauri::command]
fn app_info(app: AppHandle) -> CmdResult<AppInfo> {
    let c = components(&app)?;
    Ok(AppInfo {
        recommended_performance: Performance::recommended(),
        cpu_count: framecast_core::sys::cpu_count(),
        memory_mb: framecast_core::sys::total_memory_mb(),
        low_resource: framecast_core::sys::is_low_resource_machine(),
        components: c.status(),
        components_dir: c.dir.clone(),
    })
}

// ---------- input file ----------

#[derive(Serialize)]
struct InputInfo {
    path: PathBuf,
    #[serde(flatten)]
    info: HtmlInfo,
    suggested_output: PathBuf,
}

/// Inspect a chosen/dropped file and allow the preview iframe to load it (and its
/// folder, for images/scripts next to it) through the asset protocol.
#[tauri::command]
fn inspect_input(app: AppHandle, path: PathBuf) -> CmdResult<InputInfo> {
    let ext_ok = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"));
    if !ext_ok {
        return Err("Please choose an .html video file.".into());
    }
    let info = framecast_core::probe::inspect(&path).map_err(msg)?;
    if let Some(dir) = path.parent() {
        let _ = app.asset_protocol_scope().allow_directory(dir, true);
        if let Ok(dir) = std::fs::canonicalize(dir) {
            let mut dirs = PREVIEW_DIRS.lock().unwrap();
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    Ok(InputInfo { suggested_output: suggest_output(&path), path, info })
}

#[tauri::command]
async fn choose_input(app: AppHandle) -> CmdResult<Option<InputInfo>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut d = app.dialog().file().add_filter("HTML video", &["html", "htm"]).set_title("Choose a video file");
    if let Some(dir) = dirs::download_dir().or_else(dirs::document_dir) {
        d = d.set_directory(dir);
    }
    d.pick_file(move |p| {
        let _ = tx.send(p);
    });
    match rx.await.map_err(|e| e.to_string())?.and_then(|p| p.into_path().ok()) {
        Some(p) => inspect_input(app, p).map(Some),
        None => Ok(None),
    }
}

#[tauri::command]
async fn choose_output_path(app: AppHandle, current: PathBuf) -> CmdResult<Option<PathBuf>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut d = app.dialog().file().add_filter("MP4 video", &["mp4"]);
    if let Some(dir) = current.parent() {
        d = d.set_directory(dir);
    }
    if let Some(name) = current.file_name() {
        d = d.set_file_name(name.to_string_lossy());
    }
    d.save_file(move |p| {
        let _ = tx.send(p);
    });
    let picked = rx.await.map_err(|e| e.to_string())?;
    Ok(picked.and_then(|p| p.into_path().ok()).map(|mut p| {
        if p.extension().is_none_or(|e| !e.eq_ignore_ascii_case("mp4")) {
            p.set_extension("mp4");
        }
        p
    }))
}

// ---------- components ----------

#[tauri::command]
fn component_status(app: AppHandle) -> CmdResult<Vec<ComponentStatus>> {
    Ok(components(&app)?.status())
}

#[tauri::command]
async fn install_component(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    on_progress: Channel<DownloadProgress>,
) -> CmdResult<Vec<ComponentStatus>> {
    let id = ComponentId::parse(&id).ok_or("Unknown component")?;
    let c = components(&app)?;
    let cancel = Arc::new(AtomicBool::new(false));
    *state.install_cancel.lock().unwrap() = Some(cancel.clone());
    let r = c
        .install(id, cancel, move |p| {
            let _ = on_progress.send(p);
        })
        .await;
    *state.install_cancel.lock().unwrap() = None;
    r.map_err(msg)?;
    Ok(c.status())
}

#[tauri::command]
fn cancel_install(state: State<'_, AppState>) {
    if let Some(c) = state.install_cancel.lock().unwrap().as_ref() {
        c.store(true, Ordering::Relaxed);
    }
}

#[tauri::command]
fn remove_component(app: AppHandle, id: String) -> CmdResult<Vec<ComponentStatus>> {
    let id = ComponentId::parse(&id).ok_or("Unknown component")?;
    let c = components(&app)?;
    c.remove(id).map_err(msg)?;
    Ok(c.status())
}

// ---------- export ----------

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Quality {
    Draft,
    Hd,
    Smooth,
}

#[derive(Deserialize)]
struct ExportRequest {
    input: PathBuf,
    orientation: Orientation,
    quality: Quality,
    performance: Performance,
    output: PathBuf,
}

/// What the UI receives while exporting.
#[derive(Serialize, Clone)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ExportEvent {
    Progress(Progress),
    Preview { jpeg_base64: String },
}

#[derive(Serialize)]
struct ExportResult {
    output: PathBuf,
    frames: usize,
    seconds: f64,
    elapsed_secs: f64,
    workers: usize,
}

#[tauri::command]
async fn start_export(
    app: AppHandle,
    state: State<'_, AppState>,
    req: ExportRequest,
    on_event: Channel<ExportEvent>,
) -> CmdResult<ExportResult> {
    if !req.input.is_file() {
        return Err("The video file can no longer be found. Please choose it again.".into());
    }
    let c = components(&app)?;

    let (long, short, fps) = match req.quality {
        Quality::Draft => (1280, 720, 24),
        Quality::Hd => (1920, 1080, 30),
        Quality::Smooth => (1920, 1080, 60),
    };
    let (width, height) = match req.orientation {
        Orientation::Landscape => (long, short),
        Orientation::Portrait => (short, long),
        Orientation::Square => (short, short),
    };

    let mut opts = ExportOptions::new(req.input, req.output);
    opts.width = width;
    opts.height = height;
    opts.fps = fps;
    opts.performance = req.performance;
    opts.browser = c.browser();
    opts.ffmpeg = c.ffmpeg();
    opts.runtime_dir = Some(c.dir.clone());

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut slot = state.export_cancel.lock().unwrap();
        if slot.is_some() {
            return Err("An export is already running.".into());
        }
        *slot = Some(cancel.clone());
    }
    let r = framecast_core::export(opts, cancel, move |p| {
        if let Some(jpeg) = &p.preview_jpeg {
            let b64 = base64::engine::general_purpose::STANDARD.encode(jpeg.as_slice());
            let _ = on_event.send(ExportEvent::Preview { jpeg_base64: b64 });
        }
        let _ = on_event.send(ExportEvent::Progress(p));
    })
    .await;
    *state.export_cancel.lock().unwrap() = None;
    let r = r.map_err(msg)?;
    Ok(ExportResult {
        output: r.output,
        frames: r.frames,
        seconds: r.seconds,
        elapsed_secs: r.elapsed_secs,
        workers: r.workers,
    })
}

#[tauri::command]
fn cancel_export(state: State<'_, AppState>) {
    if let Some(c) = state.export_cancel.lock().unwrap().as_ref() {
        c.store(true, Ordering::Relaxed);
    }
}

#[tauri::command]
fn open_file(app: AppHandle, path: PathBuf) -> CmdResult<()> {
    app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn show_in_folder(app: AppHandle, path: PathBuf) -> CmdResult<()> {
    app.opener().reveal_item_in_dir(path).map_err(|e| e.to_string())
}

// ----- preview:// — serves the chosen page and its folder to the preview frame -----
// The asset protocol percent-encodes the whole path (slashes too), which breaks
// relative links. This protocol keeps real paths, and injects the Framecast runtime
// into runtime pages (they don't load it themselves).

/// Folders the preview may read (folders of files the user chose).
static PREVIEW_DIRS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// Where the runtime downloaded from the website is cached (the components folder).
static RUNTIME_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
const RUNTIME_PATH: &str = "/__framecast/runtime.js";

fn preview_protocol(req: &tauri::http::Request<Vec<u8>>) -> tauri::http::Response<Vec<u8>> {
    let respond = |status: u16, mime: &str, body: Vec<u8>| {
        tauri::http::Response::builder()
            .status(status)
            .header("Content-Type", mime)
            .header("Access-Control-Allow-Origin", "*")
            .body(body)
            .unwrap()
    };
    let not_found = || respond(404, "text/plain", b"Not found".to_vec());
    let path = percent_decode(req.uri().path());
    if path == RUNTIME_PATH {
        // The cached runtime from the website; with no cache yet, load it from the site
        // (document.write keeps it synchronous, so it's ready before the page's scripts).
        let js = RUNTIME_DIR.get().and_then(|d| framecast_core::runtime::cached(d)).unwrap_or_else(|| {
            format!(
                "document.write('<script src=\"{}\"><\\/script>');",
                framecast_core::runtime::script_url()
            )
        });
        return respond(200, "text/javascript; charset=utf-8", js.into_bytes());
    }
    // Windows paths arrive as "/C:/Users/...".
    let file = PathBuf::from(if cfg!(windows) { path.trim_start_matches('/') } else { path.as_str() });
    let Ok(file) = std::fs::canonicalize(&file) else { return not_found() };
    if !PREVIEW_DIRS.lock().unwrap().iter().any(|d| file.starts_with(d)) {
        return respond(403, "text/plain", b"Forbidden".to_vec());
    }
    let Ok(body) = std::fs::read(&file) else { return not_found() };
    let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let mime = match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    };
    if mime.starts_with("text/html") {
        let html = String::from_utf8_lossy(&body);
        if framecast_core::probe::uses_runtime(&html) {
            return respond(200, mime, with_runtime(&html).into_bytes());
        }
    }
    respond(200, mime, body)
}

/// Insert the runtime script before anything else in the page (after the doctype).
fn with_runtime(html: &str) -> String {
    let tag = format!("<script src=\"{RUNTIME_PATH}\"></script>");
    let head = html.trim_start();
    let at = if head.len() >= 9 && head[..9].eq_ignore_ascii_case("<!doctype") {
        html.len() - head.len() + head.find('>').map_or(0, |i| i + 1)
    } else {
        0
    };
    format!("{}{tag}{}", &html[..at], &html[at..])
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            // Keep the cached runtime current; previews and exports use the cache.
            if let Ok(c) = components(app.handle()) {
                let _ = RUNTIME_DIR.set(c.dir.clone());
                tauri::async_runtime::spawn(async move {
                    let _ = framecast_core::runtime::refresh(&c.dir).await;
                });
            }
            Ok(())
        })
        .register_uri_scheme_protocol("preview", |_ctx, req| preview_protocol(&req))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            app_info,
            inspect_input,
            choose_input,
            choose_output_path,
            component_status,
            install_component,
            cancel_install,
            remove_component,
            start_export,
            cancel_export,
            open_file,
            show_in_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running the app");
}
