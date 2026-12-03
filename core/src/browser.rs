//! Finding and launching a Chromium-based browser in headless mode.
//!
//! We spawn the process ourselves (instead of letting chromiumoxide do it) so
//! that on Windows no console window flashes up and so we control its CPU
//! priority; then we attach to it over the DevTools websocket.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use chromiumoxide::handler::viewport::Viewport;
use chromiumoxide::handler::HandlerConfig;
use chromiumoxide::Browser;
use futures::StreamExt;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

/// Where the system browsers usually live. Edge is preinstalled on Windows 10/11.
pub fn find_system_browser() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("FRAMECAST_BROWSER").map(PathBuf::from) {
        if p.is_file() {
            return Some(p);
        }
    }
    candidates().into_iter().find(|p| p.is_file())
}

fn candidates() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        for sub in [
            r"Microsoft\Edge\Application\msedge.exe",
            r"Google\Chrome\Application\chrome.exe",
            r"Chromium\Application\chrome.exe",
            r"BraveSoftware\Brave-Browser\Application\brave.exe",
        ] {
            for r in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
                if let Some(base) = std::env::var_os(r) {
                    v.push(Path::new(&base).join(sub));
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        v.push("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into());
        v.push("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into());
        v.push("/Applications/Chromium.app/Contents/MacOS/Chromium".into());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(paths) = std::env::var_os("PATH") {
            for name in [
                "microsoft-edge",
                "microsoft-edge-stable",
                "google-chrome",
                "google-chrome-stable",
                "chromium",
                "chromium-browser",
            ] {
                for dir in std::env::split_paths(&paths) {
                    v.push(dir.join(name));
                }
            }
        }
    }
    v
}

pub struct Launched {
    pub browser: Browser,
    child: Child,
    handler_task: tokio::task::JoinHandle<()>,
    _profile: tempfile::TempDir,
}

impl Launched {
    pub async fn shutdown(mut self) {
        let _ = tokio::time::timeout(Duration::from_secs(3), self.browser.close()).await;
        let _ = tokio::time::timeout(Duration::from_secs(3), self.child.wait()).await;
        let _ = self.child.kill().await;
        self.handler_task.abort();
    }
}

pub async fn launch(executable: &Path, width: u32, height: u32, low_priority: bool) -> Result<Launched> {
    // Fresh profile each run: never collides with the user's open browser window.
    let profile = tempfile::Builder::new()
        .prefix("framecast-browser-")
        .tempdir()
        .context("Could not create a temporary folder")?;

    let mut cmd = Command::new(executable);
    cmd.arg("--headless=new")
        .arg("--remote-debugging-port=0")
        .arg(format!("--user-data-dir={}", profile.path().display()))
        .arg(format!("--window-size={width},{height}"))
        .args([
            "--hide-scrollbars",
            "--mute-audio",
            "--force-device-scale-factor=1",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--disable-sync",
            "--disable-background-networking",
            "--disable-background-timer-throttling",
            "--disable-backgrounding-occluded-windows",
            "--disable-renderer-backgrounding",
            "--disable-breakpad",
            "--disable-component-update",
            "--disable-default-apps",
            "--disable-popup-blocking",
            "--metrics-recording-only",
            "--password-store=basic",
            "--use-mock-keychain",
            "--allow-file-access-from-files",
            "--disable-features=Translate,MediaRouter,OptimizationHints,CalculateNativeWinOcclusion",
        ])
        .args(std::env::var("FRAMECAST_CHROME_ARGS").unwrap_or_default().split_whitespace())
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    crate::sys::hide_window_and_priority(&mut cmd, low_priority);

    let mut child = cmd
        .spawn()
        .with_context(|| format!("Could not start the browser ({})", executable.display()))?;

    // Chromium prints "DevTools listening on ws://..." to stderr once ready.
    let stderr = child.stderr.take().expect("stderr piped");
    let mut lines = BufReader::new(stderr).lines();
    let ws = tokio::time::timeout(Duration::from_secs(60), async {
        let mut seen = Vec::new();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(i) = line.find("ws://") {
                return Ok(line[i..].trim().to_string());
            }
            seen.push(line);
        }
        bail!("The browser closed right after starting. {}", seen.join(" | "))
    })
    .await
    .map_err(|_| anyhow!("The browser took too long to start"))??;
    // Keep draining stderr so the browser never blocks on a full pipe.
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });

    let config = HandlerConfig {
        viewport: Some(Viewport {
            width,
            height,
            device_scale_factor: Some(1.0),
            emulating_mobile: false,
            is_landscape: width >= height,
            has_touch: false,
        }),
        request_timeout: Duration::from_secs(60),
        ..Default::default()
    };
    let (browser, mut handler) = Browser::connect_with_config(ws, config)
        .await
        .context("Could not connect to the browser")?;
    let handler_task = tokio::spawn(async move { while handler.next().await.is_some() {} });
    Ok(Launched { browser, child, handler_task, _profile: profile })
}
