# Framecast

Turn an AI-made animation into an MP4. Paste the Framecast prompt into ChatGPT,
Claude or Gemini with your script; the AI writes one HTML file; Framecast plays it
and exports it as a video in any shape (16:9, 9:16, 1:1) from the same file.

- **Website and player:** https://framecast.bruh.top (preview, edit and export in the browser)
- **The prompt:** [`VIDEO-PROMPT.md`](VIDEO-PROMPT.md), with a how-to in [`VIDEO-PROMPT-README.md`](VIDEO-PROMPT-README.md)
- **Desktop app (Windows):** from the releases page; see [`HOW-TO-USE.txt`](HOW-TO-USE.txt)
- **CLI for agents and scripts:** [`CLI.md`](CLI.md)
- **Example:** [`examples/launch-teaser.html`](examples/launch-teaser.html), built from [`examples/launch-teaser.md`](examples/launch-teaser.md)

## Repo layout
| Path | What |
|---|---|
| `web/runtime/` | The page runtime: a small engine plus a plugin registry. Source of truth. |
| `runtime/` | The runtime built as one script, `v1.js`, published to npm as `framecast-runtime` (the fallback pages load through jsDelivr). |
| `web/` | The website (Astro): player, in-browser editor and exporter, prompt page. Deployed on Netlify (`netlify.toml`). |
| `core/` | Rust renderer library and `framecast-cli`: drives headless Chromium over DevTools, renders frames in parallel tabs, pipes them to FFmpeg. |
| `src-tauri/`, `ui/` | The desktop app (Tauri 2) and its plain HTML/CSS/JS front end. |
| `examples/` | A sample script and the video page built from it. |

## Video pages
A Framecast page is plain HTML: `<section>` scenes, motion attributes like
`data-in`, `data-count` or `data-bars`, and two script tags:
```html
<script src="https://framecast.bruh.top/runtime/v1.js"></script>
<script>window.Framecast||document.write('<script src="https://cdn.jsdelivr.net/npm/framecast-runtime@1/v1.js"><\/script>')</script>
```
The second line loads the same runtime from npm through jsDelivr when the
site is blocked (e.g. in some AI chat previews). If neither loads,
`body > section ~ section { display: none }` leaves a still of the first scene.
The full format is in `VIDEO-PROMPT.md`.

Hosts don't rely on those tags: the website, the app and the CLI inject the runtime
themselves (`probe::uses_runtime` decides which pages get it). The app and CLI
download it from the site, fall back to jsDelivr, and keep the last good copy for
offline use (`core/src/runtime.rs`).

Every built-in helper, transition, easing and size preset is registered through
`Framecast.plugin / transition / ease / size`, the same API a page uses for its own
plugins, so any default can be overridden.

Underneath, any page can implement the export contract directly:
`window.video = { width, height, duration, render(t), ready? }`. `render` may be
async; CSS `@keyframes` are seeked to `t`. During export the exporter sets
`window.__EXPORT__`, reports `navigator.webdriver = true` and turns
`requestAnimationFrame` into a no-op.

## Building
**Runtime:** edit `web/runtime/`, then `npm run runtime` in `web/`. This rebuilds
`web/public/runtime/` and `runtime/v1.js`; commit the latter. On `main`, the
**Runtime** workflow checks it and, if it changed, stages the next
`framecast-runtime` 1.x on npm; approve it on npmjs.com (2FA) to make it public.

**Website:**
```
cd web && npm install && npm run dev
```

**CLI** (any OS):
```
cargo build --release -p framecast-core
./target/release/framecast-cli setup        # downloads headless Chromium + FFmpeg (~155 MB)
./target/release/framecast-cli still examples/launch-teaser.html check.png --at 2,end --size 9:16
./target/release/framecast-cli render examples/launch-teaser.html out.mp4 --size 16:9
```
Env overrides: `FRAMECAST_COMPONENTS`, `FRAMECAST_BROWSER`, `FRAMECAST_FFMPEG`,
`FRAMECAST_RUNTIME` (a local `v1.js`), `FRAMECAST_WEB_URL`, `FRAMECAST_CHROME_ARGS`.

**Desktop app:** `npx @tauri-apps/cli@2 build` on Windows, or run the
**Build Windows app** workflow (also runs on `v*` tags; the **Build CLI** workflow
builds the CLI for Windows, Linux and macOS).

## License
[MIT](LICENSE)
