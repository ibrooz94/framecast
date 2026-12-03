//! Quick, browser-free inspection of a user-chosen HTML video page:
//! is it compatible, how long is it, and which way round is it?

use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Landscape,
    Portrait,
    Square,
}

#[derive(Debug, Clone, Serialize)]
pub struct HtmlInfo {
    pub file_name: String,
    /// Has a `render(...)` function and a `total` value: the exporter contract.
    pub compatible: bool,
    /// Length in seconds, when `total` is a plain number in the source.
    pub seconds: Option<f64>,
    /// Best guess from `aspect-ratio:` / fixed canvas sizes in the CSS.
    pub orientation: Option<Orientation>,
    pub title: Option<String>,
    /// Built on the shared runtime: the page lays itself out for any shape.
    pub responsive: bool,
}

pub fn inspect(path: &Path) -> Result<HtmlInfo> {
    let html = std::fs::read_to_string(path).with_context(|| format!("Could not read {}", path.display()))?;
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // Runtime pages: shape is in the markup; length too when every scene sets data-dur
    // (otherwise the runtime works it out from the content, and the export reports it).
    if uses_runtime(&html) {
        let seconds = runtime_seconds(&html);
        return Ok(HtmlInfo {
            file_name,
            compatible: true,
            seconds,
            orientation: runtime_orientation(&html),
            title: title(&html),
            responsive: true,
        });
    }
    // v1 contract: `window.video = { width, height, duration, render(t) }` states it exactly.
    if let Some(v) = video_object(&html) {
        let (w, h) = (prop(&html, v, "width"), prop(&html, v, "height"));
        return Ok(HtmlInfo {
            file_name,
            compatible: v.contains("render"),
            seconds: prop(&html, v, "duration"),
            orientation: w.zip(h).map(|(w, h)| classify(w, h)).or_else(|| find_orientation(&html)),
            title: title(&html),
            responsive: false,
        });
    }
    Ok(HtmlInfo {
        file_name,
        compatible: has_render(&html) && html.contains("total"),
        seconds: find_total(&html),
        orientation: find_orientation(&html),
        title: title(&html),
        responsive: false,
    })
}

/// A page written for the Framecast runtime: `<section>` scenes that either load the
/// runtime script (`.../runtime/v1.js`, or the npm copy `framecast-runtime@1`) or set
/// `data-dur`, and that don't define `window.video` themselves (reading it is fine).
/// The host injects the runtime into these.
pub fn uses_runtime(html: &str) -> bool {
    let tags = || html.split("<section").skip(1).map(|rest| &rest[..rest.find('>').unwrap_or(rest.len())]);
    let loads_runtime = html.contains("runtime/v1.js") || html.contains("framecast-runtime@");
    !defines_video(html) && tags().next().is_some() && (loads_runtime || tags().any(|t| attr(t, "data-dur").is_some()))
}

/// `window.video = ...` (an assignment, not `==` or a read like `window.video.duration`).
fn defines_video(html: &str) -> bool {
    html.match_indices("window.video").any(|(i, m)| {
        let rest = html[i + m.len()..].trim_start();
        rest.starts_with('=') && !rest.starts_with("==")
    })
}

/// Sum of the scenes' `data-dur` times `<body data-pace>`, when every scene sets one. A scene
/// without it gets its length from its content, which only the runtime can measure: None.
fn runtime_seconds(html: &str) -> Option<f64> {
    let total: Option<f64> = html
        .split("<section")
        .skip(1)
        .map(|rest| {
            let tag = &rest[..rest.find('>').unwrap_or(rest.len())];
            attr(tag, "data-dur").and_then(|v| v.trim().parse::<f64>().ok())
        })
        .sum();
    let pace = html
        .split("<body")
        .nth(1)
        .and_then(|rest| attr(&rest[..rest.find('>').unwrap_or(rest.len())], "data-pace"))
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|p| *p > 0.0)
        .unwrap_or(1.0);
    total.map(|t| t * pace).filter(|t| *t > 0.0)
}

/// `<body data-size="9:16">` (presets, or `WxH`); the runtime default is 16:9.
fn runtime_orientation(html: &str) -> Option<Orientation> {
    let size = html
        .split("<body")
        .nth(1)
        .and_then(|rest| attr(&rest[..rest.find('>').unwrap_or(rest.len())], "data-size"));
    let Some(size) = size else { return Some(Orientation::Landscape) };
    let (w, h) = size.split_once(['x', '×', ':'])?;
    Some(classify(w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// The value of `name="…"` (or `'…'`) inside one tag's text.
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    while let Some(i) = rest.find(name) {
        let before = rest[..i].chars().last();
        rest = &rest[i + name.len()..];
        if before.is_some_and(|c| !c.is_whitespace()) {
            continue;
        }
        let Some(v) = rest.trim_start().strip_prefix('=') else { continue };
        let v = v.trim_start();
        let q = v.chars().next()?;
        if q == '"' || q == '\'' {
            let v = &v[1..];
            return v.find(q).map(|j| &v[..j]);
        }
        return Some(&v[..v.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(v.len())]);
    }
    None
}

fn title(html: &str) -> Option<String> {
    between(html, "<title>", "</title>").map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

/// The text of the `window.video = { ... }` object literal (balanced braces).
fn video_object(html: &str) -> Option<&str> {
    let i = html.find("window.video")?;
    let rest = &html[i + "window.video".len()..];
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    if !rest.starts_with('{') {
        return None;
    }
    let mut depth = 0usize;
    for (j, c) in rest.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&rest[..=j]);
                }
            }
            _ => {}
        }
    }
    None
}

/// A property of the `window.video` object: a literal number, or a constant
/// defined elsewhere as `NAME = number` (e.g. `const W = 1920, H = 1080`).
fn prop(html: &str, obj: &str, key: &str) -> Option<f64> {
    number_after(obj, key).or_else(|| {
        let ident = ident_after(obj, key)?;
        assignment(html, &ident)
    })
}

fn ident_after(src: &str, key: &str) -> Option<String> {
    let i = src.find(&format!("{key}:"))?;
    let id: String = src[i + key.len() + 1..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
        .collect();
    (!id.is_empty() && !id.starts_with(|c: char| c.is_ascii_digit())).then_some(id)
}

/// `IDENT = 123` anywhere in the source (not `==`).
fn assignment(html: &str, ident: &str) -> Option<f64> {
    let mut rest = html;
    while let Some(i) = rest.find(ident) {
        let before = rest[..i].chars().last();
        let after = &rest[i + ident.len()..];
        rest = after;
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.') {
            continue;
        }
        let Some(a) = after.trim_start().strip_prefix('=') else { continue };
        if a.starts_with('=') {
            continue;
        }
        let num: String = a.trim_start().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        if let Ok(v) = num.parse::<f64>() {
            return Some(v);
        }
    }
    None
}

/// `key: 123` / `key:12.5` (first occurrence as an object property).
fn number_after(src: &str, key: &str) -> Option<f64> {
    let mut rest = src;
    while let Some(i) = rest.find(key) {
        let before = rest[..i].chars().last();
        let after = &rest[i + key.len()..];
        rest = after;
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        if let Some(a) = after.trim_start().strip_prefix(':') {
            let num: String = a.trim_start().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            if let Ok(v) = num.parse::<f64>() {
                return Some(v);
            }
        }
    }
    None
}

fn has_render(html: &str) -> bool {
    html.contains("function render(") || html.contains("render=") || html.contains("render =")
}

/// `total=49` / `total = 49.5` / `const total=49,SL=7` / `window.total = 12`
fn find_total(html: &str) -> Option<f64> {
    let mut rest = html;
    while let Some(i) = rest.find("total") {
        let before = rest[..i].chars().last();
        let after = &rest[i + 5..];
        rest = after;
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$') {
            continue;
        }
        let a = after.trim_start();
        let Some(a) = a.strip_prefix('=') else { continue };
        if a.starts_with('=') {
            continue; // `==` comparison
        }
        let num: String = a.trim_start().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        if let Ok(v) = num.parse::<f64>() {
            if v > 0.0 {
                return Some(v);
            }
        }
    }
    None
}

fn find_orientation(html: &str) -> Option<Orientation> {
    // 1) CSS `aspect-ratio: W/H` (first one wins: usually the stage).
    let mut rest = html;
    while let Some(i) = rest.find("aspect-ratio") {
        rest = &rest[i + 12..];
        let v = rest.trim_start().strip_prefix(':').unwrap_or("");
        let v: String = v.chars().take_while(|c| *c != ';' && *c != '}' && *c != '!').collect();
        let parts: Vec<f64> = v.split('/').filter_map(|p| p.trim().parse().ok()).collect();
        if let [w, h] = parts[..] {
            return Some(classify(w, h));
        }
    }
    // 2) A fixed-size canvas `width:1280px;height:720px`.
    let w = css_px(html, "width:")?;
    let h = css_px(html, "height:")?;
    Some(classify(w, h))
}

fn css_px(html: &str, prop: &str) -> Option<f64> {
    let i = html.find(".canvas")?;
    let block = &html[i..];
    let block = &block[..block.find('}').unwrap_or(block.len())];
    let j = block.find(prop)?;
    let num: String = block[j + prop.len()..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    num.parse().ok()
}

fn classify(w: f64, h: f64) -> Orientation {
    let r = w / h;
    if r > 1.1 {
        Orientation::Landscape
    } else if r < 0.9 {
        Orientation::Portrait
    } else {
        Orientation::Square
    }
}

fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let i = s.find(a)? + a.len();
    let j = s[i..].find(b)? + i;
    Some(&s[i..j])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn total_variants() {
        assert_eq!(find_total("const total=49,SL=7"), Some(49.0));
        assert_eq!(find_total("let total = 12.5;"), Some(12.5));
        assert_eq!(find_total("if(total==3) x; subtotal=4; window.total = 8"), Some(8.0));
        assert_eq!(find_total("nothing here"), None);
    }

    #[test]
    fn v1_object() {
        let html = "<script>window.video = { width: 1080, height: 1920, duration: 24.5, \
                    render(t) { if (t > 1) { x({a: 1}); } } };</script>";
        let v = video_object(html).unwrap();
        assert_eq!(number_after(v, "width"), Some(1080.0));
        assert_eq!(number_after(v, "height"), Some(1920.0));
        assert_eq!(number_after(v, "duration"), Some(24.5));
        assert!(v.ends_with('}'));
    }

    #[test]
    fn v1_object_with_constants() {
        let html = "const W = 1080, H = 1920; let DURATION = acc; if (W == 3) {}\n\
                    window.video = { width: W, height: H, duration: DURATION, render };";
        let v = video_object(html).unwrap();
        assert_eq!(prop(html, v, "width"), Some(1080.0));
        assert_eq!(prop(html, v, "height"), Some(1920.0));
        assert_eq!(prop(html, v, "duration"), None);
    }

    #[test]
    fn runtime_page() {
        let html = r#"<body data-size="9:16" data-font="Inter">
            <section data-dur="4.5"><h1 data-in=".2">A</h1></section>
            <section class="center" data-dur='5'></section>
            <section></section>"#;
        assert!(uses_runtime(html));
        assert!(!uses_runtime("<section><script>window.video = {}</script>"));
        assert!(!uses_runtime("<section data-dur=\"4\"></section><script>window.video = { render }</script>"));
        // No data-dur, but loads the runtime script; reading window.video is fine.
        let auto = r#"<script src="https://framecast.bruh.top/runtime/v1.js"></script>
            <body data-pace="1.5"><section><h1>A</h1></section><section data-dur="4"></section>
            <script>const n = window.video.duration; if (window.video == null) {}</script>"#;
        assert!(uses_runtime(auto));
        // Only the jsDelivr fallback copy (e.g. a hand-edited page).
        assert!(uses_runtime(r#"<script src="https://cdn.jsdelivr.net/npm/framecast-runtime@1/v1.js"></script><section></section>"#));
        assert!(!uses_runtime("<section><h1>plain page</h1></section>"));
        assert!(!uses_runtime("<script src=\"x/runtime/v1.js\"></script><p>no scenes</p>"));
        assert_eq!(runtime_seconds(html), None); // the last scene's length is automatic
        assert_eq!(runtime_seconds(auto), None);
        assert_eq!(runtime_seconds(r#"<body data-pace="1.5"><section data-dur="4"><section data-dur='2'>"#), Some(9.0));
        assert_eq!(runtime_orientation(html), Some(Orientation::Portrait));
        assert_eq!(runtime_orientation("<body data-size=1080x1080>"), Some(Orientation::Square));
        assert_eq!(runtime_orientation("<body>"), Some(Orientation::Landscape));
        assert_eq!(runtime_seconds("<p>no scenes</p>"), None);
    }

    #[test]
    fn orientation_variants() {
        assert_eq!(find_orientation(".stage{aspect-ratio:16/9}"), Some(Orientation::Landscape));
        assert_eq!(find_orientation(".stage{aspect-ratio: 9 / 16;}"), Some(Orientation::Portrait));
        assert_eq!(find_orientation(".canvas{width:1080px;height:1080px}"), Some(Orientation::Square));
        assert_eq!(find_orientation("<p>hi</p>"), None);
    }
}
