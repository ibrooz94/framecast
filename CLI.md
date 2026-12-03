# framecast-cli

Turns a Framecast video page (one HTML file) into an MP4, or into PNG stills for
checking. Made to be driven by AI agents and scripts as well as people. The full
reference is `framecast-cli --help`.

## Setup
Put `framecast-cli` (or `framecast-cli.exe`) somewhere on your PATH, then once:
```
framecast-cli setup
```
This downloads the renderer (headless Chromium) and the encoder (FFmpeg), about 155 MB,
unless the computer already has them. It shares one downloads folder with the Framecast
desktop app.

## For agents
```
framecast-cli guide                                         # the page format: read first
framecast-cli still page.html check.png --at 2,6,end --size 9:16   # look, fix, repeat
framecast-cli render page.html video.mp4 --size 9:16 --json
```
- `guide` prints the rules for writing a page. Write the page yourself, check it with
  `still`, and only then `render`.
- One page renders in every shape: `--size 16:9`, `9:16`, `1:1`, `4:5` or `WxH`.
  Without `--size`, the page's own `<body data-size>` is used.
- `--json` prints one result object on stdout (`{"ok":true,...}` or
  `{"ok":false,"error":...}`) and JSON progress lines on stderr.
- `info page.html` reports the length (when every scene sets `data-dur`), the shape, and
  whether the page can be exported.
- Exit codes: `0` done, `1` failed, `2` bad command line, `130` cancelled.

## Pointing your agent at it
Add something like this to your agent's instructions (`CLAUDE.md`, `AGENTS.md`, …):

> To make a video, run `framecast-cli guide` and follow it to write one HTML page. Check
> it with `framecast-cli still <page> check.png --at 1,4,end` and look at the images,
> then export with `framecast-cli render <page> <out.mp4> --json`.
