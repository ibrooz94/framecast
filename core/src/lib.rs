//! Frame-exact HTML-animation → MP4 renderer.
//!
//! Contract with the page (same as the old export.js): it exposes a global
//! `render(t)` that draws the frame for time `t` seconds, and a global `total`
//! (length in seconds). Because `render(t)` is a pure function of `t`, frames
//! are rendered by several browser tabs in parallel and re-ordered before
//! they are piped to ffmpeg.

pub mod browser;
pub mod components;
pub mod encode;
pub mod probe;
pub mod runtime;
pub mod sys;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use chromiumoxide::cdp::browser_protocol::page::{
    AddScriptToEvaluateOnNewDocumentParams, CaptureScreenshotFormat, CaptureScreenshotParams,
};
use chromiumoxide::cdp::js_protocol::runtime::EvaluateParams;
use chromiumoxide::Page;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

/// CSS injected into the page while exporting: the stage fills the whole frame.
/// (Adapted from the original export.js. Its `.bar,.note{display:none}` rule was
/// dropped: these pages have no player chrome, and `.bar` is the blue accent
/// line above the slide-1 title, which that rule wrongly hid.)
fn export_css(w: u32, h: u32) -> String {
    format!(
        "body{{padding:0!important;display:block!important}}\
         .stage{{max-width:none!important;width:{w}px!important;height:{h}px!important;\
         border-radius:0!important;aspect-ratio:auto!important}}"
    )
}

/// How hard the export is allowed to work the computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Performance {
    /// One tab, low CPU priority: slowest, but the computer stays usable. For older/low-end PCs.
    Gentle,
    /// Half the CPU cores, low CPU priority. The default.
    Balanced,
    /// Most CPU cores, normal priority.
    Fastest,
}

impl Performance {
    pub fn recommended() -> Self {
        if sys::is_low_resource_machine() {
            Self::Gentle
        } else {
            Self::Balanced
        }
    }
    pub fn workers(self) -> usize {
        let cores = sys::cpu_count();
        match self {
            Self::Gentle => 1,
            Self::Balanced => (cores / 2).clamp(1, 4),
            Self::Fastest => (cores * 3 / 4).clamp(2, 8),
        }
    }
    pub fn low_priority(self) -> bool {
        !matches!(self, Self::Fastest)
    }
}

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub input: PathBuf,
    pub output: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub performance: Performance,
    /// Override the number of parallel tabs chosen by `performance`.
    pub workers: Option<usize>,
    pub jpeg_quality: i64,
    pub browser: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    /// Where the page runtime is cached (see [`runtime`]); usually the components folder.
    /// Only used for pages written for the runtime.
    pub runtime_dir: Option<PathBuf>,
}

impl ExportOptions {
    pub fn new(input: impl Into<PathBuf>, output: impl Into<PathBuf>) -> Self {
        Self {
            input: input.into(),
            output: output.into(),
            width: 1920,
            height: 1080,
            fps: 30,
            performance: Performance::recommended(),
            workers: None,
            jpeg_quality: 92,
            browser: None,
            ffmpeg: None,
            runtime_dir: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    StartingBrowser,
    Rendering,
    Finishing,
    Done,
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub stage: Stage,
    pub frame: usize,
    pub total_frames: usize,
    /// Rendering speed in frames per second.
    pub speed: f64,
    pub eta_secs: f64,
    pub elapsed_secs: f64,
    /// Latest frame as JPEG (sent roughly twice a second), for a live thumbnail.
    #[serde(skip)]
    pub preview_jpeg: Option<Arc<Vec<u8>>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportReport {
    pub output: PathBuf,
    pub frames: usize,
    pub seconds: f64,
    pub workers: usize,
    pub elapsed_secs: f64,
}

/// Returned (inside `anyhow::Error`) when the user cancels.
#[derive(Debug)]
pub struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cancelled")
    }
}
impl std::error::Error for Cancelled {}

pub fn is_cancelled(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Cancelled>().is_some()
}

/// Render `opts.input` to `opts.output`. The file is written to a temporary
/// name first and only renamed into place on success, so a cancelled or failed
/// export never leaves a broken MP4 behind.
pub async fn export<F>(opts: ExportOptions, cancel: Arc<AtomicBool>, on_progress: F) -> Result<ExportReport>
where
    F: Fn(Progress) + Send + Sync + 'static,
{
    let started = Instant::now();
    let simple = |stage, frame, total_frames| Progress {
        stage,
        frame,
        total_frames,
        speed: 0.0,
        eta_secs: 0.0,
        elapsed_secs: started.elapsed().as_secs_f64(),
        preview_jpeg: None,
    };
    on_progress(simple(Stage::StartingBrowser, 0, 0));

    if opts.width % 2 == 1 || opts.height % 2 == 1 {
        bail!("Width and height must be even numbers");
    }
    let input = std::fs::canonicalize(&opts.input)
        .with_context(|| format!("Video page not found: {}", opts.input.display()))?;
    let url = url::Url::from_file_path(&input).map_err(|_| anyhow!("Bad input path"))?;

    let browser_exe = opts.browser.clone().or_else(browser::find_system_browser).ok_or_else(|| {
        anyhow!("No video renderer found. Open the Components tab and download the renderer.")
    })?;
    let ffmpeg = opts.ffmpeg.clone().or_else(encode::find_ffmpeg).ok_or_else(|| {
        anyhow!("No video encoder found. Open the Components tab and download the encoder.")
    })?;

    if let Some(dir) = opts.output.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("Cannot create the folder {}", dir.display()))?;
    }
    let runtime_js = runtime_for(&opts, &input).await?;
    let partial = partial_path(&opts.output);
    let low = opts.performance.low_priority();
    let n_workers = opts.workers.unwrap_or_else(|| opts.performance.workers()).max(1);

    let launched = browser::launch(&browser_exe, opts.width, opts.height, low).await?;
    let on_progress = Arc::new(on_progress);
    let result = run(&opts, &url, runtime_js.as_deref(), &partial, &ffmpeg, &launched.browser, n_workers, low, cancel, on_progress.clone(), started).await;
    launched.shutdown().await;

    match result {
        Ok((frames, seconds)) => {
            replace_file(&partial, &opts.output)?;
            let elapsed = started.elapsed().as_secs_f64();
            on_progress(Progress { speed: frames as f64 / elapsed, ..simple(Stage::Done, frames, frames) });
            Ok(ExportReport { output: opts.output.clone(), frames, seconds, workers: n_workers, elapsed_secs: elapsed })
        }
        Err(e) => {
            let _ = std::fs::remove_file(&partial);
            Err(e)
        }
    }
}

/// Runtime pages get the runtime injected; it comes from the website (cached for offline).
async fn runtime_for(opts: &ExportOptions, input: &Path) -> Result<Option<String>> {
    if !probe::uses_runtime(&std::fs::read_to_string(input).unwrap_or_default()) {
        return Ok(None);
    }
    let dir = opts.runtime_dir.clone().unwrap_or_else(|| std::env::temp_dir().join("framecast-components"));
    Ok(Some(runtime::load(&dir).await?))
}

/// Render single frames as PNG: `shots` pairs a time in seconds with the file to write.
/// Uses `input`, `width`, `height`, `browser` and `runtime_dir` from `opts` (no ffmpeg).
/// Times past the end show the last frame. Returns the video's length in seconds.
pub async fn stills(opts: &ExportOptions, shots: &[(f64, PathBuf)]) -> Result<f64> {
    let browser_exe = opts.browser.clone().or_else(browser::find_system_browser).ok_or_else(|| {
        anyhow!("No video renderer found. Run `framecast-cli setup` or open the Components tab.")
    })?;
    let input = std::fs::canonicalize(&opts.input)
        .with_context(|| format!("Video page not found: {}", opts.input.display()))?;
    let url = url::Url::from_file_path(&input).map_err(|_| anyhow!("Bad input path"))?;
    let runtime_js = runtime_for(opts, &input).await?;
    let launched = browser::launch(&browser_exe, opts.width, opts.height, false).await?;
    let result = async {
        let (page, total) = open_page(&launched.browser, &url, opts, runtime_js.as_deref()).await?;
        for (t, path) in shots {
            // The last scene is visible while t < duration, so "the end" is just before it.
            let t = t.clamp(0.0, (total - 0.001).max(0.0));
            let png = capture(&page, t, Shot::Png).await?;
            if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir).with_context(|| format!("Cannot create the folder {}", dir.display()))?;
            }
            std::fs::write(path, png).with_context(|| format!("Could not save {}", path.display()))?;
        }
        let _ = page.close().await;
        Ok(total)
    }
    .await;
    launched.shutdown().await;
    result
}

fn partial_path(out: &Path) -> PathBuf {
    let name = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "video.mp4".into());
    out.with_file_name(format!(".{name}.partial"))
}

fn replace_file(from: &Path, to: &Path) -> Result<()> {
    if to.exists() {
        std::fs::remove_file(to).with_context(|| {
            format!("Could not replace {} — is it open in another program?", to.display())
        })?;
    }
    std::fs::rename(from, to).with_context(|| format!("Could not save {}", to.display()))
}

#[allow(clippy::too_many_arguments)]
async fn run<F>(
    opts: &ExportOptions,
    url: &url::Url,
    runtime_js: Option<&str>,
    partial: &Path,
    ffmpeg: &Path,
    browser: &chromiumoxide::Browser,
    n_workers: usize,
    low_priority: bool,
    cancel: Arc<AtomicBool>,
    on_progress: Arc<F>,
    started: Instant,
) -> Result<(usize, f64)>
where
    F: Fn(Progress) + Send + Sync + 'static,
{
    // Open and prepare all tabs concurrently.
    let pages = futures::future::try_join_all((0..n_workers).map(|_| open_page(browser, url, opts, runtime_js))).await?;
    let total: f64 = pages[0].1;
    let frames = (total * opts.fps as f64).ceil() as usize;
    if frames == 0 {
        bail!("The video page reports a length of 0 seconds");
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(Cancelled.into());
    }

    let mut encoder = encode::Encoder::spawn(ffmpeg, opts.width, opts.height, opts.fps, partial, low_priority)?;

    let next = Arc::new(AtomicUsize::new(0));
    let (tx, mut rx) = mpsc::channel::<Result<(usize, Vec<u8>)>>(n_workers * 4);
    let mut tasks = Vec::new();
    for (page, _) in pages {
        let (tx, next, cancel) = (tx.clone(), next.clone(), cancel.clone());
        let fps = opts.fps as f64;
        let q = opts.jpeg_quality;
        tasks.push(tokio::spawn(async move {
            loop {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= frames {
                    break;
                }
                let r = capture(&page, i as f64 / fps, Shot::Jpeg(q)).await.map(|b| (i, b));
                let failed = r.is_err();
                if tx.send(r).await.is_err() || failed {
                    break;
                }
            }
            let _ = page.close().await;
        }));
    }
    drop(tx);

    // Writer: re-order and pipe to ffmpeg.
    let render_start = Instant::now();
    let mut pending: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    let mut written = 0usize;
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut last_preview = Instant::now() - Duration::from_secs(1);
    let outcome: Result<()> = async {
        while written < frames {
            if cancel.load(Ordering::Relaxed) {
                return Err(Cancelled.into());
            }
            let msg = tokio::select! {
                m = rx.recv() => m,
                _ = tokio::time::sleep(Duration::from_millis(200)) => continue,
            };
            let (i, jpeg) = match msg {
                Some(r) => r?,
                None => bail!("Rendering stopped unexpectedly at frame {written}"),
            };
            pending.insert(i, jpeg);
            while let Some(jpeg) = pending.remove(&written) {
                encoder.write_frame(&jpeg).await?;
                written += 1;
                let now = Instant::now();
                if now - last_emit >= Duration::from_millis(100) || written == frames {
                    last_emit = now;
                    let el = render_start.elapsed().as_secs_f64().max(1e-3);
                    let speed = written as f64 / el;
                    let preview = if now - last_preview >= Duration::from_millis(500) {
                        last_preview = now;
                        Some(Arc::new(jpeg))
                    } else {
                        None
                    };
                    on_progress(Progress {
                        stage: Stage::Rendering,
                        frame: written,
                        total_frames: frames,
                        speed,
                        eta_secs: (frames - written) as f64 / speed,
                        elapsed_secs: started.elapsed().as_secs_f64(),
                        preview_jpeg: preview,
                    });
                }
            }
        }
        Ok(())
    }
    .await;

    if let Err(e) = outcome {
        cancel.store(true, Ordering::Relaxed); // stop workers
        rx.close();
        encoder.abort().await;
        for t in tasks {
            let _ = t.await;
        }
        return Err(e);
    }
    for t in tasks {
        let _ = t.await;
    }
    on_progress(Progress {
        stage: Stage::Finishing,
        frame: frames,
        total_frames: frames,
        speed: 0.0,
        eta_secs: 0.0,
        elapsed_secs: started.elapsed().as_secs_f64(),
        preview_jpeg: None,
    });
    encoder.finish().await?;
    Ok((frames, total))
}

async fn open_page(browser: &chromiumoxide::Browser, url: &url::Url, opts: &ExportOptions, runtime_js: Option<&str>) -> Result<(Page, f64)> {
    let page = browser.new_page("about:blank").await.context("Could not open a browser tab")?;
    // Before any page script runs: flag export mode, and neuter requestAnimationFrame so a
    // page that autoplays itself can't fight our render(t) calls for the frame.
    page.execute(AddScriptToEvaluateOnNewDocumentParams::new(
        "window.__EXPORT__=true;\
         try{Object.defineProperty(navigator,'webdriver',{get:()=>true})}catch(e){}\
         window.requestAnimationFrame=function(){return 0};window.cancelAnimationFrame=function(){};",
    ))
        .await
        .context("Browser setup failed")?;
    if let Some(js) = runtime_js {
        page.execute(AddScriptToEvaluateOnNewDocumentParams::new(js))
            .await
            .context("Browser setup failed")?;
    }
    page.goto(url.as_str()).await.context("Could not load the video page")?;
    let setup = SETUP_JS.replace("__CSS__", &serde_json::to_string(&export_css(opts.width, opts.height))?);
    let v = eval(&page, setup, true).await?;
    let total = v["duration"].as_f64().ok_or_else(|| anyhow!("The video page did not report its length"))?;
    Ok((page, total))
}

/// Runs once per tab after load. Supports two page contracts and installs a
/// single per-frame entry point, `window.__framecastFrame(t)`:
///
/// * v1 (preferred, see VIDEO-PROMPT.md): `window.video = { width, height,
///   duration, render(t), ready? }`. `render` may return a Promise. CSS
///   animations are paused and seeked to `t` (they count from t = 0).
/// * legacy (older pages): global `render(t)` + `total`.
const SETUP_JS: &str = r#"(async () => {
    const v = window.video;
    if (v && typeof v === 'object' && typeof v.render === 'function') {
        if (v.ready) await v.ready;
        if (document.fonts) await document.fonts.ready;
        const d = Number(v.duration);
        if (!(d > 0)) throw new Error('window.video.duration must be a positive number of seconds');
        window.__framecastFrame = async (t) => {
            await v.render(t);
            const ms = t * 1000;
            for (const a of document.getAnimations()) { a.pause(); a.currentTime = ms; }
        };
        await window.__framecastFrame(0);
        return { duration: d, width: Number(v.width) || null, height: Number(v.height) || null, kind: 'v1' };
    }
    const s = document.createElement('style');
    s.textContent = __CSS__;
    document.head.appendChild(s);
    if (document.fonts) await document.fonts.ready;
    if (typeof render !== 'function' || typeof total !== 'number')
        throw new Error('This page is not an exportable video: it needs window.video = { width, height, duration, render(t) }');
    window.__framecastFrame = (t) => { render(t); };
    render(0);
    return { duration: total, kind: 'legacy' };
})()"#;

async fn eval(page: &Page, expr: String, await_promise: bool) -> Result<serde_json::Value> {
    let params = EvaluateParams::builder()
        .expression(expr)
        .await_promise(await_promise)
        .return_by_value(true)
        .build()
        .map_err(|e| anyhow!(e))?;
    let r = page.execute(params).await.context("Browser stopped responding")?;
    if let Some(ex) = &r.result.exception_details {
        let msg = ex
            .exception
            .as_ref()
            .and_then(|o| o.description.clone())
            .unwrap_or_else(|| ex.text.clone());
        bail!("Error in the video page: {msg}");
    }
    Ok(r.result.result.value.clone().unwrap_or(serde_json::Value::Null))
}

enum Shot {
    /// Video frames: fast, with this JPEG quality.
    Jpeg(i64),
    /// Stills: lossless.
    Png,
}

/// Draw frame at `t` (awaiting it if the page's render is async) and grab it:
/// two CDP round-trips, no extra waits.
async fn capture(page: &Page, t: f64, kind: Shot) -> Result<Vec<u8>> {
    eval(page, format!("window.__framecastFrame({t})"), true).await?;
    let b = CaptureScreenshotParams::builder();
    let b = match kind {
        Shot::Jpeg(q) => b.format(CaptureScreenshotFormat::Jpeg).quality(q).optimize_for_speed(true),
        Shot::Png => b.format(CaptureScreenshotFormat::Png),
    };
    let shot = b
        .from_surface(true)
        .capture_beyond_viewport(false)
        .build();
    let r = page.execute(shot).await.context("Screenshot failed")?;
    base64::engine::general_purpose::STANDARD
        .decode(r.result.data.as_ref() as &str)
        .context("Bad screenshot data")
}
