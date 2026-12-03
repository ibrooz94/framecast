//! `framecast-cli`: render Framecast video pages to MP4 or PNG from the command line.
//! Made for people, scripts and AI agents alike: run `framecast-cli --help`.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use framecast_core::components::{ComponentId, Components};
use framecast_core::probe::{self, Orientation};
use framecast_core::{export, is_cancelled, stills, ExportOptions, Performance, Stage};
use serde_json::json;

const HELP: &str = "\
framecast-cli: turn a Framecast video page (one HTML file) into an MP4 or still frames.

USAGE
  framecast-cli render <page.html> <out.mp4> [options]   render the video
  framecast-cli still  <page.html> <out.png> --at <t>[,<t>...] [options]
                                                         PNG frames at those seconds
  framecast-cli info   <page.html>                       length, shape, compatible? (JSON)
  framecast-cli guide                                    how to write a video page
  framecast-cli setup                                    download what rendering needs
  framecast-cli components | install <browser|ffmpeg> | remove <browser|ffmpeg>
  (`framecast-cli <page.html> <out.mp4>` also renders)

OPTIONS
  --size <shape>     16:9, 9:16, 1:1, 4:5 or WxH (e.g. 1280x720). Shapes use 1080 for
                     the short side. Default: the page's own shape (<body data-size>).
  --width W --height H   exact size in pixels (even numbers)
  --fps N            frames per second (default 30)
  --performance P    gentle | balanced | fastest (default: suits this computer)
  --workers N        parallel browser tabs (overrides --performance)
  --quality Q        JPEG quality of frames before encoding, 1-100 (default 92)
  --at T[,T...]      still: seconds into the video; `end` = the last frame.
                     Several times write <out>-<t>s.png each.
  --components DIR   where downloads live. Default: shared with the Framecast app,
                     or $FRAMECAST_COMPONENTS.
  --json             print the result as one JSON object on stdout, and progress as
                     JSON lines on stderr
  -h, --help         this help;  -V, --version   the version

AGENT WORKFLOW
  1. framecast-cli setup                    once per machine (downloads ~155 MB)
  2. framecast-cli guide                    read the page format, then write page.html
  3. framecast-cli still page.html check.png --at 2,6,end --size 9:16
                                            look at the frames; fix the page; repeat
  4. framecast-cli render page.html video.mp4 --size 9:16 --json

EXIT CODES
  0 done   1 failed (message on stderr, or {\"ok\":false,...} with --json)
  2 bad command line   130 cancelled (Ctrl+C)

ENVIRONMENT
  FRAMECAST_COMPONENTS, FRAMECAST_BROWSER, FRAMECAST_FFMPEG (use this program),
  FRAMECAST_RUNTIME (a local runtime v1.js), FRAMECAST_WEB_URL (where it downloads from)
";

const GUIDE: &str = include_str!("../../VIDEO-PROMPT.md");

/// Printed before the guide: it is written for chat assistants.
const GUIDE_PREFACE: &str = "\
<!-- For agents using framecast-cli: the guide below is written for chat. You are the
     one making the video: save the page as an .html file yourself (skip the reply,
     download and code-block instructions), check it with
     `framecast-cli still page.html check.png --at 1,4,end`, look at the PNGs and fix what
     looks wrong, then `framecast-cli render page.html video.mp4`. Every shape comes from
     the same page: --size 16:9, 9:16 or 1:1. Never invent facts; ask the user instead. -->

";

/// Flags that take no value.
const SWITCHES: &[&str] = &["--json", "--help", "-h", "--version", "-V"];

struct Args {
    pos: Vec<String>,
    opts: Vec<(String, String)>,
    switches: Vec<String>,
}

impl Args {
    fn parse() -> Self {
        let mut a = Args { pos: vec![], opts: vec![], switches: vec![] };
        let mut it = std::env::args().skip(1);
        while let Some(s) = it.next() {
            if SWITCHES.contains(&s.as_str()) {
                a.switches.push(s);
            } else if let Some(name) = s.strip_prefix("--") {
                let (k, v) = match name.split_once('=') {
                    Some((k, v)) => (k.to_string(), v.to_string()),
                    None => (name.to_string(), it.next().unwrap_or_else(|| usage(format!("--{name} needs a value")))),
                };
                a.opts.push((k, v));
            } else {
                a.pos.push(s);
            }
        }
        a
    }
    fn opt(&self, name: &str) -> Option<&str> {
        self.opts.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    fn has(&self, s: &str) -> bool {
        self.switches.iter().any(|x| x == s)
    }
    fn num<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.opt(name).map(|v| v.parse().unwrap_or_else(|_| usage(format!("bad --{name}: {v}"))))
    }
}

/// Bad command line: exit 2.
fn usage(msg: impl std::fmt::Display) -> ! {
    eprintln!("{msg}\nRun `framecast-cli --help` for usage.");
    std::process::exit(2)
}

/// A failure: exit 1 (130 when cancelled). With --json the error is also on stdout.
fn fail(json: bool, e: anyhow::Error) -> ! {
    let code = if is_cancelled(&e) { 130 } else { 1 };
    let msg = format!("{e:#}");
    if json {
        println!("{}", json!({ "ok": false, "error": msg, "cancelled": code == 130 }));
    }
    eprintln!("{msg}");
    std::process::exit(code)
}

/// Same folder as the desktop app (Tauri's app_local_data_dir/components), so a machine
/// with the app installed doesn't download anything twice.
fn default_components_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("FRAMECAST_COMPONENTS").filter(|d| !d.is_empty()) {
        return d.into();
    }
    const APP: &str = "com.framecast.app";
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share")))
    };
    base.unwrap_or_else(std::env::temp_dir).join(APP).join("components")
}

fn ctrl_c_flag() -> Arc<AtomicBool> {
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            c2.store(true, Ordering::Relaxed);
        }
    });
    cancel
}

/// "16:9" -> (1920, 1080), "9:16" -> (1080, 1920), "1280x720" -> (1280, 720).
fn parse_size(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.split_once([':', 'x', 'X', '×'])?;
    let (a, b): (f64, f64) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    if !(a > 0.0 && b > 0.0) {
        return None;
    }
    let even = |x: f64| ((x / 2.0).round() * 2.0) as u32;
    if s.contains(':') {
        // An aspect ratio: short side 1080, like the runtime's design size.
        Some(if a >= b { (even(1080.0 * a / b), 1080) } else { (1080, even(1080.0 * b / a)) })
    } else {
        Some((a as u32, b as u32))
    }
}

/// The page's own shape: <body data-size> when present, else its orientation.
fn page_size(html: &str, orientation: Option<Orientation>) -> (u32, u32) {
    let declared = html.split("<body").nth(1).and_then(|rest| {
        let tag = &rest[..rest.find('>').unwrap_or(rest.len())];
        let i = tag.find("data-size=")? + "data-size=".len();
        let v = tag[i..].trim_start_matches(['"', '\'']);
        parse_size(&v[..v.find(['"', '\'', ' ']).unwrap_or(v.len())])
    });
    declared.unwrap_or(match orientation {
        Some(Orientation::Portrait) => (1080, 1920),
        Some(Orientation::Square) => (1080, 1080),
        _ => (1920, 1080),
    })
}

/// Options shared by render and still.
fn options(a: &Args, input: &str, output: &str) -> ExportOptions {
    let mut o = ExportOptions::new(input, output);
    let html = std::fs::read_to_string(input).unwrap_or_default();
    let orientation = probe::inspect(Path::new(input)).ok().and_then(|i| i.orientation);
    (o.width, o.height) = match a.opt("size") {
        Some(s) => parse_size(s).unwrap_or_else(|| usage(format!("bad --size: {s} (try 16:9, 9:16, 1:1 or 1280x720)"))),
        None => page_size(&html, orientation),
    };
    if let Some(v) = a.num("width") { o.width = v; }
    if let Some(v) = a.num("height") { o.height = v; }
    if let Some(v) = a.num("fps") { o.fps = v; }
    if let Some(v) = a.num("workers") { o.workers = Some(v); }
    if let Some(v) = a.num("quality") { o.jpeg_quality = v; }
    if let Some(v) = a.opt("performance") {
        o.performance = match v {
            "gentle" => Performance::Gentle,
            "balanced" => Performance::Balanced,
            "fastest" => Performance::Fastest,
            _ => usage(format!("bad --performance: {v} (gentle, balanced or fastest)")),
        };
    }
    let c = Components::new(a.opt("components").map(PathBuf::from).unwrap_or_else(default_components_dir));
    o.browser = c.browser();
    o.ffmpeg = c.ffmpeg();
    o.runtime_dir = Some(c.dir);
    o
}

/// `--at 2,6.5,end`: (seconds, file) pairs. One time writes `out` itself.
fn shots(at: &str, out: &Path) -> Vec<(f64, PathBuf)> {
    let times: Vec<f64> = at
        .split(',')
        .map(|t| match t.trim() {
            "end" | "last" => f64::INFINITY,
            t => t.trim_end_matches('s').parse().ok().filter(|x: &f64| *x >= 0.0)
                .unwrap_or_else(|| usage(format!("bad --at time: {t}"))),
        })
        .collect();
    if times.len() == 1 {
        return vec![(times[0], out.to_path_buf())];
    }
    let stem = out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "still".into());
    times
        .into_iter()
        .map(|t| {
            let label = if t.is_finite() { format!("{t}s") } else { "end".into() };
            (t, out.with_file_name(format!("{stem}-{label}.png")))
        })
        .collect()
}

#[tokio::main]
async fn main() {
    let a = Args::parse();
    let json = a.has("--json");
    if a.has("--help") || a.has("-h") || a.pos.first().map(String::as_str) == Some("help") {
        print!("{HELP}");
        return;
    }
    if a.has("--version") || a.has("-V") {
        println!("framecast-cli {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let pos: Vec<&str> = a.pos.iter().map(String::as_str).collect();
    let dir = || a.opt("components").map(PathBuf::from).unwrap_or_else(default_components_dir);

    match pos.as_slice() {
        [] => {
            print!("{HELP}");
            std::process::exit(2)
        }
        ["guide"] => print!("{GUIDE_PREFACE}{GUIDE}"),
        ["info", page] => match probe::inspect(Path::new(page)) {
            Ok(info) => println!("{}", serde_json::to_string_pretty(&info).unwrap()),
            Err(e) => fail(true, e),
        },
        // `components [DIR]` is the old form, still accepted.
        ["components", rest @ ..] if rest.len() <= 1 => {
            let c = Components::new(rest.first().map(PathBuf::from).unwrap_or_else(dir));
            println!("{}", serde_json::to_string_pretty(&json!({ "dir": c.dir, "components": c.status() })).unwrap());
        }
        ["setup"] => setup(Components::new(dir()), json).await,
        [cmd @ ("install" | "remove"), which, rest @ ..] if rest.len() <= 1 => {
            let id = ComponentId::parse(which).unwrap_or_else(|| usage("which: browser or ffmpeg"));
            let c = Components::new(rest.first().map(PathBuf::from).unwrap_or_else(dir));
            if *cmd == "remove" {
                c.remove(id).unwrap_or_else(|e| fail(json, e));
                if json { println!("{}", json!({ "ok": true, "removed": id })); }
            } else {
                install(&c, id, json).await;
            }
        }
        ["still", page, out] => {
            let at = a.opt("at").unwrap_or_else(|| usage("still needs --at, e.g. --at 2 or --at 1,5,end"));
            let o = options(&a, page, out);
            let shots = shots(at, Path::new(out));
            match stills(&o, &shots).await {
                Ok(duration) => {
                    let files: Vec<_> = shots.iter().map(|(_, p)| p.display().to_string()).collect();
                    if json {
                        println!("{}", json!({ "ok": true, "files": files, "width": o.width, "height": o.height, "duration": duration }));
                    } else {
                        for f in &files { println!("{f}"); }
                        eprintln!("{}x{} · video is {duration:.1}s long", o.width, o.height);
                    }
                }
                Err(e) => fail(json, e),
            }
        }
        ["render", page, out] | [page, out] if !matches!(*page, "still" | "info" | "install" | "remove") => {
            render(options(&a, page, out), json).await
        }
        _ => usage(format!("unknown command: {}", pos.join(" "))),
    }
}

async fn render(o: ExportOptions, json: bool) {
    let tty = std::io::stderr().is_terminal() && !json;
    if !json { eprintln!(
        "{}x{} @ {} fps · {:?} ({} tabs) · browser: {} · ffmpeg: {}",
        o.width, o.height, o.fps, o.performance,
        o.workers.unwrap_or_else(|| o.performance.workers()),
        o.browser.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "none".into()),
        o.ffmpeg.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "none".into()),
    ); }
    let last_step = Arc::new(AtomicU64::new(u64::MAX / 2)); // last tenth (or second) reported
    let res = export(o, ctrl_c_flag(), move |p| {
        let mut err = std::io::stderr().lock();
        if json {
            // One line per second of work, plus every stage change.
            let step = if p.stage == Stage::Rendering { p.elapsed_secs as u64 } else { u64::MAX - p.stage as u64 };
            if last_step.swap(step, Ordering::Relaxed) != step {
                let _ = writeln!(err, "{}", serde_json::to_string(&p).unwrap());
            }
            return;
        }
        match p.stage {
            Stage::StartingBrowser => { let _ = writeln!(err, "Starting browser…"); }
            Stage::Rendering if tty => {
                let _ = write!(err, "\r{:>5}/{} frames  {:5.1} fps  ETA {:4.0}s   ", p.frame, p.total_frames, p.speed, p.eta_secs);
            }
            Stage::Rendering => {
                // Not a terminal (a log, an agent): a plain line every 10%.
                let tenth = (p.frame * 10 / p.total_frames.max(1)) as u64;
                if last_step.swap(tenth, Ordering::Relaxed) != tenth {
                    let _ = writeln!(err, "{:>3}%  {}/{} frames  ETA {:.0}s", tenth * 10, p.frame, p.total_frames, p.eta_secs);
                }
            }
            Stage::Finishing => { let _ = write!(err, "{}Finishing video…\n", if tty { "\r\x1b[K" } else { "" }); }
            Stage::Done => {}
        }
        let _ = err.flush();
    })
    .await;
    match res {
        Ok(r) if json => println!("{}", json!({ "ok": true, "output": r.output, "frames": r.frames, "seconds": r.seconds, "workers": r.workers, "elapsed_secs": r.elapsed_secs })),
        Ok(r) => eprintln!("Done: {} ({} frames, {:.1}s video) in {:.1}s", r.output.display(), r.frames, r.seconds, r.elapsed_secs),
        Err(e) => fail(json, e),
    }
}

async fn install(c: &Components, id: ComponentId, json: bool) {
    let tty = std::io::stderr().is_terminal() && !json;
    let r = c
        .install(id, ctrl_c_flag(), move |p| {
            if tty {
                let total = p.total.map(|t| format!("{:.1} MB", t as f64 / 1e6)).unwrap_or_default();
                eprint!("\r{:<12} {:7.1} MB / {total}  {:5.1} MB/s   ", p.phase, p.bytes as f64 / 1e6, p.bytes_per_sec / 1e6);
                let _ = std::io::stderr().flush();
            }
        })
        .await;
    match r {
        Ok(i) => {
            if tty { eprintln!(); }
            eprintln!("Installed {:?} {} -> {}", id, i.version, i.exe.display());
            if json { println!("{}", json!({ "ok": true, "installed": id, "version": i.version, "exe": i.exe })); }
        }
        Err(e) => fail(json, e),
    }
}

/// Download whatever is missing (renderer, encoder) and cache the page runtime.
async fn setup(c: Components, json: bool) {
    for s in c.status() {
        if s.ready {
            eprintln!("{}: ready ({})", s.name, s.active.map(|p| p.display().to_string()).unwrap_or_default());
        } else {
            eprintln!("{}: downloading about {} MB…", s.name, s.download_mb);
            install(&c, s.id, false).await;
        }
    }
    match framecast_core::runtime::load(&c.dir).await {
        Ok(_) => eprintln!("Video engine: ready"),
        Err(e) => fail(json, e),
    }
    if json {
        println!("{}", json!({ "ok": true, "dir": c.dir, "components": c.status() }));
    } else {
        eprintln!("Ready. Try: framecast-cli guide");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("16:9"), Some((1920, 1080)));
        assert_eq!(parse_size("9:16"), Some((1080, 1920)));
        assert_eq!(parse_size("1:1"), Some((1080, 1080)));
        assert_eq!(parse_size("4:5"), Some((1080, 1350)));
        assert_eq!(parse_size("1280x720"), Some((1280, 720)));
        assert_eq!(parse_size("wide"), None);
        assert_eq!(page_size(r#"<body data-size="9:16" data-font="Inter">"#, None), (1080, 1920));
        assert_eq!(page_size("<body>", Some(Orientation::Square)), (1080, 1080));
        assert_eq!(page_size("<p>", None), (1920, 1080));
    }

    #[test]
    fn still_names() {
        let s = shots("2,6.5,end", Path::new("out/check.png"));
        assert_eq!(s[0].1, PathBuf::from("out/check-2s.png"));
        assert_eq!(s[1].1, PathBuf::from("out/check-6.5s.png"));
        assert_eq!(s[2], (f64::INFINITY, PathBuf::from("out/check-end.png")));
        assert_eq!(shots("3", Path::new("a.png")), vec![(3.0, PathBuf::from("a.png"))]);
    }
}
