//! ffmpeg process that receives JPEG frames on stdin and writes an H.264 MP4.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};

use anyhow::{anyhow, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};

/// Which H.264 encoder an ffmpeg build offers. Distro builds (e.g. Fedora's
/// `ffmpeg-free`) often lack libx264 but ship Cisco's libopenh264.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H264 {
    X264,
    OpenH264,
}

/// Ask `ffmpeg -encoders` (once per binary, cached) which H.264 encoder it has.
pub fn h264_encoder(ffmpeg: &Path) -> Option<H264> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<H264>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = cache.lock().unwrap().get(ffmpeg) {
        return *v;
    }
    let mut cmd = std::process::Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-encoders"]).stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let found = cmd.output().ok().and_then(|o| {
        let list = String::from_utf8_lossy(&o.stdout);
        let has = |name: &str| list.lines().any(|l| l.split_whitespace().nth(1) == Some(name));
        if has("libx264") {
            Some(H264::X264)
        } else if has("libopenh264") {
            Some(H264::OpenH264)
        } else {
            None
        }
    });
    cache.lock().unwrap().insert(ffmpeg.to_path_buf(), found);
    found
}

/// Find a usable ffmpeg: `FRAMECAST_FFMPEG`, next to the running executable, then PATH.
/// Copies that can't encode H.264 are skipped.
pub fn find_ffmpeg() -> Option<PathBuf> {
    let exe_name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = std::env::var_os("FRAMECAST_FFMPEG") {
        candidates.push(PathBuf::from(p));
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|me| me.parent().map(Path::to_path_buf)) {
        candidates.push(dir.join(exe_name));
    }
    if let Some(paths) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&paths).map(|d| d.join(exe_name)));
    }
    candidates.into_iter().find(|p| p.is_file() && h264_encoder(p).is_some())
}

pub struct Encoder {
    child: Child,
    stdin: Option<ChildStdin>,
    stderr_task: tokio::task::JoinHandle<String>,
}

impl Encoder {
    pub fn spawn(ffmpeg: &Path, width: u32, height: u32, fps: u32, out: &Path, low_priority: bool) -> Result<Self> {
        let codec = h264_encoder(ffmpeg).ok_or_else(|| {
            anyhow!(
                "This copy of ffmpeg ({}) cannot make MP4 (H.264) videos. \
                 Open the Components tab and download the video encoder.",
                ffmpeg.display()
            )
        })?;
        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(["-f", "image2pipe", "-framerate", &fps.to_string(), "-c:v", "mjpeg", "-i", "-"]);
        match codec {
            H264::X264 => {
                cmd.args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "18", "-tune", "animation"]);
            }
            H264::OpenH264 => {
                // No quality (CRF) mode: use a generous bitrate for crisp text and flat
                // colors, about 8 Mbit/s at 1080p30, scaled by pixels and frame rate.
                let kbps = (u64::from(width) * u64::from(height) * u64::from(fps) / 7_800).clamp(1_500, 40_000);
                cmd.args(["-c:v", "libopenh264", "-b:v", &format!("{kbps}k"), "-maxrate", &format!("{}k", kbps * 2)]);
            }
        }
        cmd.args(["-pix_fmt", "yuv420p", "-r", &fps.to_string(), "-movflags", "+faststart"]);
        if low_priority {
            // Leave CPU for the rest of the computer (and for the browser that feeds us).
            cmd.args(["-threads", "2"]);
        }
        cmd.args(["-f", "mp4"])
            .arg(out)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        crate::sys::hide_window_and_priority(&mut cmd, low_priority);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("Could not start the video encoder ({})", ffmpeg.display()))?;
        let stdin = child.stdin.take();
        let mut stderr = child.stderr.take().expect("stderr piped");
        let stderr_task = tokio::spawn(async move {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s).await;
            s
        });
        Ok(Self { child, stdin, stderr_task })
    }

    pub async fn write_frame(&mut self, jpeg: &[u8]) -> Result<()> {
        let stdin = self.stdin.as_mut().ok_or_else(|| anyhow!("encoder closed"))?;
        if let Err(e) = stdin.write_all(jpeg).await {
            // ffmpeg died; surface its own error message if it printed one.
            self.stdin = None;
            let _ = self.child.wait().await;
            let msg = (&mut self.stderr_task).await.unwrap_or_default();
            return Err(anyhow!("The video encoder stopped unexpectedly: {}", pick_err(&msg, &e.to_string())));
        }
        Ok(())
    }

    pub async fn finish(mut self) -> Result<()> {
        drop(self.stdin.take()); // EOF -> ffmpeg finalizes the file
        let status = self.child.wait().await.context("Video encoder did not finish")?;
        let msg = self.stderr_task.await.unwrap_or_default();
        if !status.success() {
            return Err(anyhow!("The video encoder failed: {}", pick_err(&msg, &status.to_string())));
        }
        Ok(())
    }

    pub async fn abort(mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill().await;
    }
}

fn pick_err(stderr: &str, fallback: &str) -> String {
    let s = stderr.trim();
    if s.is_empty() {
        fallback.to_string()
    } else {
        s.lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ")
    }
}
