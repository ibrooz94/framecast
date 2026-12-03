//! The page runtime (the engine that plays `<section data-dur>` video pages) lives on the
//! Framecast website, in `web/runtime/`, and is published as one script at
//! `<site>/runtime/v1.js`. The app doesn't ship its own copy: it downloads that script and
//! keeps the last good copy in its components folder, so exports still work offline. If the
//! site can't be reached, it tries the copy committed to the repo, through jsDelivr
//! ([`MIRROR_URL`]).
//!
//! Overrides:
//! * `FRAMECAST_WEB_URL`: the site to download from (default [`DEFAULT_WEB_URL`]).
//! * `FRAMECAST_RUNTIME`: a local `v1.js` to use instead (development, tests), e.g.
//!   `web/public/runtime/v1.js` after `npm run runtime` in `web/`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};

/// The deployed website (or set `FRAMECAST_WEB_URL`).
pub const DEFAULT_WEB_URL: &str = "https://framecast.bruh.top";

/// The same bundle, committed at `runtime/v1.js` in the public repo, served by jsDelivr.
pub const MIRROR_URL: &str = "https://cdn.jsdelivr.net/gh/ibrooz94/framecast@main/runtime/v1.js";

pub fn web_url() -> String {
    std::env::var("FRAMECAST_WEB_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_WEB_URL.to_string())
        .trim_end_matches('/')
        .to_string()
}

pub fn script_url() -> String {
    format!("{}/runtime/v1.js", web_url())
}

pub fn cache_path(dir: &Path) -> PathBuf {
    dir.join("runtime-v1.js")
}

/// A script that looks like the runtime (guards against caching an error page).
fn looks_valid(js: &str) -> bool {
    js.contains("window.video") && js.contains("Framecast")
}

/// The local override, or the cached copy, without touching the network.
pub fn cached(dir: &Path) -> Option<String> {
    if let Some(p) = std::env::var_os("FRAMECAST_RUNTIME") {
        return std::fs::read_to_string(p).ok().filter(|s| looks_valid(s));
    }
    std::fs::read_to_string(cache_path(dir)).ok().filter(|s| looks_valid(s))
}

async fn download(client: &reqwest::Client, url: &str) -> Result<String> {
    let resp = client.get(url).send().await.with_context(|| format!("Could not reach {url}"))?;
    if !resp.status().is_success() {
        bail!("{url} answered {}", resp.status());
    }
    let js = resp.text().await?;
    if !looks_valid(&js) {
        bail!("{url} didn't return the Framecast runtime");
    }
    Ok(js)
}

/// Download the current runtime (the site, else the jsDelivr mirror) and update the cache.
/// The mirror is skipped when `FRAMECAST_WEB_URL` points somewhere else (e.g. a dev site).
pub async fn refresh(dir: &Path) -> Result<String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(8)).build()?;
    let js = match download(&client, &script_url()).await {
        Ok(js) => js,
        Err(e) if web_url() == DEFAULT_WEB_URL => download(&client, MIRROR_URL).await.map_err(|_| e)?,
        Err(e) => return Err(e),
    };
    std::fs::create_dir_all(dir).ok();
    let tmp = dir.join(".runtime-v1.js.partial");
    if std::fs::write(&tmp, &js).is_ok() {
        let _ = std::fs::rename(&tmp, cache_path(dir));
    }
    Ok(js)
}

/// The runtime to use now: the local override, else a fresh download, else the cached copy.
pub async fn load(dir: &Path) -> Result<String> {
    if std::env::var_os("FRAMECAST_RUNTIME").is_some() {
        return cached(dir).ok_or_else(|| anyhow!("FRAMECAST_RUNTIME doesn't point at a Framecast runtime script"));
    }
    match refresh(dir).await {
        Ok(js) => Ok(js),
        Err(e) => cached(dir).ok_or_else(|| {
            anyhow!(
                "Framecast needs an internet connection once, to download its video engine from {}. ({e})",
                web_url()
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_round_trip_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        assert!(std::fs::read_to_string(cache_path(dir.path())).is_err());
        std::fs::write(cache_path(dir.path()), "<html>error page</html>").unwrap();
        assert!(!looks_valid(&std::fs::read_to_string(cache_path(dir.path())).unwrap()));
        assert!(looks_valid("window.Framecast = api; window.video = {}"));
    }
}
