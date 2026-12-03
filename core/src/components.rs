//! Optional heavy components (a headless Chromium and ffmpeg) that the app
//! downloads on demand into its data folder, keeping the installer small.
//!
//! Layout under `dir`:
//!   browser/installed.json   {"version": "...", "exe": "chrome-headless-shell-win64/chrome-headless-shell.exe"}
//!   browser/...              extracted Chrome for Testing "chrome-headless-shell" zip
//!   ffmpeg/installed.json    {"version": "...", "exe": "ffmpeg.exe"}
//!   ffmpeg/ffmpeg(.exe)

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use futures::StreamExt;
use serde::{Deserialize, Serialize};

use crate::Cancelled;

const CFT_JSON: &str =
    "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
/// Used if the Chrome for Testing index can't be reached.
const CFT_FALLBACK_VERSION: &str = "157.0.8103.50";
const FFMPEG_TAG: &str = "b6.1.1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentId {
    Browser,
    Ffmpeg,
}

impl ComponentId {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "browser" => Some(Self::Browser),
            "ffmpeg" => Some(Self::Ffmpeg),
            _ => None,
        }
    }
    fn folder(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Ffmpeg => "ffmpeg",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ComponentStatus {
    pub id: ComponentId,
    pub name: &'static str,
    pub description: &'static str,
    /// Approximate download size, for the button label.
    pub download_mb: u32,
    /// Installed by this app (in its data folder).
    pub downloaded: Option<Installed>,
    /// A usable copy that is already on the computer (e.g. Microsoft Edge).
    pub system: Option<PathBuf>,
    /// The program that will actually be used, if any.
    pub active: Option<PathBuf>,
    /// Required to export when nothing is active.
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Installed {
    pub version: String,
    pub exe: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct DownloadProgress {
    pub id: ComponentId,
    /// "downloading" | "reconnecting" | "extracting" | "done"
    pub phase: &'static str,
    pub bytes: u64,
    pub total: Option<u64>,
    pub bytes_per_sec: f64,
}

#[derive(Debug, Clone)]
pub struct Components {
    pub dir: PathBuf,
}

impl Components {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn installed(&self, id: ComponentId) -> Option<Installed> {
        let base = self.dir.join(id.folder());
        let s = std::fs::read_to_string(base.join("installed.json")).ok()?;
        let mut i: Installed = serde_json::from_str(&s).ok()?;
        i.exe = base.join(&i.exe);
        i.exe.is_file().then_some(i)
    }

    /// Browser to render with: the downloaded headless shell (fastest), else a system browser.
    pub fn browser(&self) -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("FRAMECAST_BROWSER").map(PathBuf::from).filter(|p| p.is_file()) {
            return Some(p);
        }
        self.installed(ComponentId::Browser).map(|i| i.exe).or_else(crate::browser::find_system_browser)
    }

    /// ffmpeg: env override, downloaded copy, next to the app, then PATH.
    pub fn ffmpeg(&self) -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("FRAMECAST_FFMPEG").map(PathBuf::from).filter(|p| p.is_file()) {
            return Some(p);
        }
        self.installed(ComponentId::Ffmpeg).map(|i| i.exe).or_else(crate::encode::find_ffmpeg)
    }

    pub fn status(&self) -> Vec<ComponentStatus> {
        let b_dl = self.installed(ComponentId::Browser);
        let b_sys = crate::browser::find_system_browser();
        let f_dl = self.installed(ComponentId::Ffmpeg);
        let f_sys = crate::encode::find_ffmpeg();
        vec![
            ComponentStatus {
                id: ComponentId::Browser,
                name: "Video renderer (Chromium)",
                description: "Draws each frame of the video. Microsoft Edge works too, \
                              but the downloaded renderer is faster and more reliable.",
                download_mb: 125,
                active: self.browser(),
                ready: b_dl.is_some() || b_sys.is_some(),
                downloaded: b_dl,
                system: b_sys,
            },
            ComponentStatus {
                id: ComponentId::Ffmpeg,
                name: "Video encoder (FFmpeg)",
                description: "Turns the frames into an MP4 file. Required.",
                download_mb: 30,
                active: self.ffmpeg(),
                ready: f_dl.is_some() || f_sys.is_some(),
                downloaded: f_dl,
                system: f_sys,
            },
        ]
    }

    pub fn remove(&self, id: ComponentId) -> Result<()> {
        let _ = std::fs::remove_file(self.dir.join(format!("{}.download", id.folder())));
        let _ = std::fs::remove_file(self.dir.join(format!("{}.download-url", id.folder())));
        let p = self.dir.join(id.folder());
        if p.exists() {
            std::fs::remove_dir_all(&p).with_context(|| format!("Could not remove {}", p.display()))?;
        }
        Ok(())
    }

    /// Download and install a component. Safe to cancel: nothing is replaced until it is complete.
    pub async fn install<F>(&self, id: ComponentId, cancel: Arc<AtomicBool>, on_progress: F) -> Result<Installed>
    where
        F: Fn(DownloadProgress) + Send + Sync,
    {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("Cannot create {}", self.dir.display()))?;
        let client = reqwest::Client::builder()
            .user_agent("framecast")
            .connect_timeout(Duration::from_secs(20))
            .build()?;

        let (url, version) = match id {
            ComponentId::Browser => browser_url(&client).await?,
            ComponentId::Ffmpeg => (ffmpeg_url()?, FFMPEG_TAG.to_string()),
        };

        // A partial download from an earlier attempt (same URL) is resumed, not restarted.
        let download = self.dir.join(format!("{}.download", id.folder()));
        let url_note = self.dir.join(format!("{}.download-url", id.folder()));
        let resume = std::fs::read_to_string(&url_note).is_ok_and(|u| u == url);
        if !resume {
            let _ = std::fs::remove_file(&download);
            std::fs::write(&url_note, &url)?;
        }
        fetch(&client, &url, &download, id, &cancel, &on_progress).await?;
        let _ = std::fs::remove_file(&url_note);

        on_progress(DownloadProgress { id, phase: "extracting", bytes: 0, total: None, bytes_per_sec: 0.0 });
        let staging = self.dir.join(format!("{}.staging", id.folder()));
        let _ = std::fs::remove_dir_all(&staging);
        let dl = download.clone();
        let st = staging.clone();
        let exe_rel = tokio::task::spawn_blocking(move || match id {
            ComponentId::Browser => extract_zip(&dl, &st),
            ComponentId::Ffmpeg => extract_gz_exe(&dl, &st),
        })
        .await
        .map_err(|e| anyhow!(e))?;
        let _ = std::fs::remove_file(&download);
        let exe_rel = match exe_rel {
            Ok(p) => p,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(e);
            }
        };
        let manifest = Installed { version, exe: exe_rel };
        std::fs::write(staging.join("installed.json"), serde_json::to_string_pretty(&manifest)?)?;

        // Swap into place.
        self.remove(id)?;
        std::fs::rename(&staging, self.dir.join(id.folder())).context("Could not finish installing")?;
        on_progress(DownloadProgress { id, phase: "done", bytes: 0, total: None, bytes_per_sec: 0.0 });
        self.installed(id).ok_or_else(|| anyhow!("Installed files are incomplete"))
    }
}

fn cft_platform() -> Result<&'static str> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") | ("windows", "aarch64") => "win64",
        ("windows", "x86") => "win32",
        ("linux", "x86_64") => "linux64",
        ("macos", "aarch64") => "mac-arm64",
        ("macos", "x86_64") => "mac-x64",
        (os, arch) => bail!("No renderer download available for {os}/{arch}"),
    })
}

async fn browser_url(client: &reqwest::Client) -> Result<(String, String)> {
    let platform = cft_platform()?;
    let lookup = async {
        let v: serde_json::Value = serde_json::from_slice(&client.get(CFT_JSON).send().await?.error_for_status()?.bytes().await?)?;
        let stable = &v["channels"]["Stable"];
        let version = stable["version"].as_str().ok_or_else(|| anyhow!("no version"))?.to_string();
        let url = stable["downloads"]["chrome-headless-shell"]
            .as_array()
            .and_then(|a| a.iter().find(|d| d["platform"] == platform))
            .and_then(|d| d["url"].as_str())
            .ok_or_else(|| anyhow!("no download for {platform}"))?
            .to_string();
        anyhow::Ok((url, version))
    };
    match lookup.await {
        Ok(r) => Ok(r),
        Err(_) => Ok((
            format!(
                "https://storage.googleapis.com/chrome-for-testing-public/{v}/{p}/chrome-headless-shell-{p}.zip",
                v = CFT_FALLBACK_VERSION,
                p = platform
            ),
            CFT_FALLBACK_VERSION.to_string(),
        )),
    }
}

fn ffmpeg_url() -> Result<String> {
    let p = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") | ("windows", "aarch64") => "win32-x64",
        ("windows", "x86") => "win32-ia32",
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", "x86_64") => "darwin-x64",
        (os, arch) => bail!("No encoder download available for {os}/{arch}"),
    };
    Ok(format!("https://github.com/eugeneware/ffmpeg-static/releases/download/{FFMPEG_TAG}/ffmpeg-{p}.gz"))
}

/// Download `url` to `dest`. Survives flaky connections: on a dropped or stalled
/// connection it waits a moment and resumes from where it stopped (HTTP Range),
/// up to `MAX_RETRIES` times in a row without progress.
async fn fetch<F>(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    id: ComponentId,
    cancel: &AtomicBool,
    on_progress: &F,
) -> Result<()>
where
    F: Fn(DownloadProgress),
{
    const MAX_RETRIES: u32 = 15;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dest)
        .with_context(|| format!("Cannot write {}", dest.display()))?;
    let mut bytes = file.metadata()?.len();
    let (resumed_at, start) = (bytes, Instant::now());
    let mut total: Option<u64> = None;
    let mut last = Instant::now() - Duration::from_secs(1);
    let mut failures = 0u32;

    'attempt: loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Cancelled.into());
        }
        if failures > 0 {
            if failures > MAX_RETRIES {
                bail!("The download keeps failing. Check your internet connection and try again.");
            }
            on_progress(DownloadProgress { id, phase: "reconnecting", bytes, total, bytes_per_sec: 0.0 });
            tokio::time::sleep(Duration::from_secs(u64::from(failures.min(5)) * 2)).await;
        }
        let mut req = client.get(url);
        if bytes > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={bytes}-"));
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(_) if failures < MAX_RETRIES => {
                failures += 1;
                continue;
            }
            Err(e) => return Err(e).context("Could not connect. Check your internet connection and try again."),
        };
        if resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            break; // we already have every byte
        }
        let resp = resp.error_for_status().context("The download server returned an error")?;
        if bytes > 0 && resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            // Server ignored the range request: start over.
            file.set_len(0)?;
            bytes = 0;
        }
        if total.is_none() {
            total = resp.content_length().map(|n| n + bytes);
        }
        let mut stream = resp.bytes_stream();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Cancelled.into());
            }
            let chunk = match tokio::time::timeout(Duration::from_secs(30), stream.next()).await {
                Ok(None) => break,
                Ok(Some(Ok(c))) => c,
                Err(_) | Ok(Some(Err(_))) => {
                    failures += 1;
                    continue 'attempt;
                }
            };
            failures = 0;
            file.write_all(&chunk).context("Could not save the download (is the disk full?)")?;
            bytes += chunk.len() as u64;
            if last.elapsed() >= Duration::from_millis(150) {
                last = Instant::now();
                let bps = (bytes - resumed_at.min(bytes)) as f64 / start.elapsed().as_secs_f64().max(1e-3);
                on_progress(DownloadProgress { id, phase: "downloading", bytes, total, bytes_per_sec: bps });
            }
        }
        match total {
            Some(t) if bytes < t => {
                failures += 1;
                continue 'attempt;
            }
            _ => break,
        }
    }
    file.flush()?;
    on_progress(DownloadProgress { id, phase: "downloading", bytes, total: Some(bytes), bytes_per_sec: 0.0 });
    Ok(())
}

/// Extract a Chrome-for-Testing zip; returns the path of the browser exe relative to `to`.
fn extract_zip(zip_path: &Path, to: &Path) -> Result<PathBuf> {
    let f = std::fs::File::open(zip_path)?;
    let mut z = zip::ZipArchive::new(f).context("The downloaded file is damaged. Please try again.")?;
    z.extract(to).context("Could not unpack the renderer")?;
    let name = if cfg!(windows) { "chrome-headless-shell.exe" } else { "chrome-headless-shell" };
    find_file(to, name)
        .and_then(|p| p.strip_prefix(to).ok().map(Path::to_path_buf))
        .ok_or_else(|| anyhow!("The renderer download did not contain {name}"))
}

fn extract_gz_exe(gz_path: &Path, to: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(to)?;
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let mut dec = flate2::read::GzDecoder::new(std::fs::File::open(gz_path)?);
    let mut out = std::fs::File::create(to.join(name))?;
    std::io::copy(&mut dec, &mut out).context("The downloaded encoder is damaged. Please try again.")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(to.join(name), std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(PathBuf::from(name))
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = find_file(&p, name) {
                return Some(f);
            }
        } else if p.file_name().is_some_and(|n| n == name) {
            return Some(p);
        }
    }
    None
}
