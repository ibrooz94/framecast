// In-browser MP4 export: no server, no desktop app.
//
// 1. The video page runs in a hidden same-origin iframe at the export size, in export
//    mode (no preview loop), with the Framecast runtime injected.
// 2. For each frame: render(t), seek CSS animations to t, then snapshot the DOM as an
//    SVG <foreignObject> image and draw it on a canvas. Web fonts are embedded as data
//    URLs, because an SVG image may not load anything from the network.
// 3. The canvas frames go to the browser's video encoder (WebCodecs) and into an MP4
//    (mediabunny).
//
// Limits compared with the desktop app (which screenshots real Chromium): SVG snapshots
// don't render nested iframes/videos, and some effects (backdrop-filter) may differ.

import { BufferTarget, CanvasSource, Mp4OutputFormat, Output, QUALITY_HIGH, canEncodeVideo } from "mediabunny";

export interface ExportOptions {
  /** The video page's HTML with the runtime already injected. */
  html: string;
  width: number;
  height: number;
  fps: number;
  signal?: AbortSignal;
  onProgress?: (frame: number, total: number, canvas: HTMLCanvasElement) => void;
}

export async function exportMp4(o: ExportOptions): Promise<Blob> {
  if (typeof VideoEncoder === "undefined") {
    throw new Error("This browser can't encode video. Use a recent Chrome, Edge or Brave, or the desktop app.");
  }
  const { width: W, height: H, fps } = o;
  const codec = (await canEncodeVideo("avc", { width: W, height: H })) ? "avc"
    : (await canEncodeVideo("vp9", { width: W, height: H })) ? "vp9"
    : null;
  if (!codec) throw new Error(`This browser can't encode ${W}×${H} video. Try a smaller size.`);

  const frame = await loadPage(o.html, W, H);
  try {
    const win = frame.contentWindow as any;
    const doc = frame.contentDocument!;
    await win.video.ready;
    const duration = Number(win.video.duration);
    if (!(duration > 0)) throw new Error("The video page reports a length of 0 seconds.");
    const fontCss = await embedFonts(doc);

    const canvas = document.createElement("canvas");
    canvas.width = W;
    canvas.height = H;
    const ctx = canvas.getContext("2d")!;

    const output = new Output({ format: new Mp4OutputFormat({ fastStart: "in-memory" }), target: new BufferTarget() });
    const source = new CanvasSource(canvas, { codec, bitrate: QUALITY_HIGH });
    output.addVideoTrack(source, { frameRate: fps });
    await output.start();

    const total = Math.ceil(duration * fps);
    // Pipeline: snapshot the next frames while earlier ones decode; encode in order.
    // A frame identical to the one before (scenes holding still) reuses its image.
    const AHEAD = 4;
    const ms = { render: 0, snapshot: 0, decode: 0, encode: 0, reused: 0 }; // timing, logged at the end
    const pending: Promise<HTMLImageElement>[] = [];
    let prevSvg = "", prevImg: Promise<HTMLImageElement> | null = null, written = 0;
    const writeOne = async () => {
      let t0 = performance.now();
      const img = await pending.shift()!;
      ms.decode += performance.now() - t0;
      t0 = performance.now();
      ctx.fillStyle = "#000";
      ctx.fillRect(0, 0, W, H);
      ctx.drawImage(img, 0, 0, W, H);
      await source.add(written / fps, 1 / fps);
      ms.encode += performance.now() - t0;
      written++;
      o.onProgress?.(written, total, canvas);
    };
    for (let i = 0; i < total; i++) {
      if (o.signal?.aborted) {
        await output.cancel();
        throw new DOMException("Export cancelled", "AbortError");
      }
      const t = i / fps;
      let t0 = performance.now();
      await win.video.render(t);
      for (const a of doc.getAnimations()) { a.pause(); a.currentTime = t * 1000; }
      ms.render += performance.now() - t0;
      t0 = performance.now();
      const svg = snapshotSvg(doc, W, H, fontCss);
      ms.snapshot += performance.now() - t0;
      if (svg === prevSvg && prevImg) ms.reused++;
      if (svg !== prevSvg || !prevImg) {
        prevSvg = svg;
        prevImg = loadImage(svg, W, H);
        prevImg.catch(() => {}); // surfaced when it's written
      }
      pending.push(prevImg);
      if (pending.length >= AHEAD) await writeOne();
    }
    while (pending.length) await writeOne();
    console.info("Framecast export timing (ms total) " + JSON.stringify({ frames: total, fontKB: Math.round(fontCss.length / 1024), ...Object.fromEntries(Object.entries(ms).map(([k, v]) => [k, Math.round(v)])) }));
    source.close();
    await output.finalize();
    const buf = (output.target as BufferTarget).buffer!;
    return new Blob([buf], { type: "video/mp4" });
  } finally {
    frame.remove();
  }
}

/** A hidden iframe at the export size running the page in export mode. */
function loadPage(html: string, W: number, H: number): Promise<HTMLIFrameElement> {
  const f = document.createElement("iframe");
  // Laid out at full size (so the page's layout is the export's), but off screen.
  f.style.cssText = `position:fixed;left:-${W + 100}px;top:0;width:${W}px;height:${H}px;border:0;pointer-events:none`;
  f.setAttribute("aria-hidden", "true");
  const exportMode =
    "<script>window.__EXPORT__=true;window.requestAnimationFrame=function(){return 0};window.cancelAnimationFrame=function(){};</" + "script>";
  const m = /^\s*<!doctype[^>]*>/i.exec(html);
  f.srcdoc = m ? m[0] + exportMode + html.slice(m[0].length) : exportMode + html;
  return new Promise((resolve, reject) => {
    f.onload = () => (f.contentWindow as any)?.video ? resolve(f) : reject(new Error("This file isn't a Framecast video page."));
    document.body.appendChild(f);
  });
}

/**
 * Google Fonts used by the page, as @font-face rules with the font files inlined.
 *
 * The font CSS is copied into every frame's snapshot, so its size costs time on every
 * frame. Only the faces the page actually uses are kept: the families and weights its
 * elements are styled with, and the character subsets its text needs.
 */
async function embedFonts(doc: Document): Promise<string> {
  const links = [...doc.querySelectorAll<HTMLLinkElement>('link[rel="stylesheet"]')].filter((l) =>
    /^https:\/\/fonts\.googleapis\.com\//.test(l.href),
  );
  if (!links.length) return "";
  const used = usedFaces(doc);
  const chars = usedChars(doc);
  const faces: Array<{ family: string; italic: boolean; lo: number; hi: number; css: string }> = [];
  await Promise.all(links.map(async (l) => {
    try {
      // Ask Google Fonts for just these glyphs (its `text` option): a few KB instead of
      // hundreds. If that fails, fall back to the full font.
      const glyphs = String.fromCodePoint(...[...chars].filter((c) => c > 32));
      const sep = l.href.includes("?") ? "&" : "?";
      let res = await fetch(l.href + sep + "text=" + encodeURIComponent(glyphs)).catch(() => null);
      if (!res?.ok) res = await fetch(l.href);
      const css = await res.text();
      for (const [rule] of css.matchAll(/@font-face\s*{[^}]*}/g)) {
        const family = /font-family:\s*['"]?([^;'"]+)/.exec(rule)?.[1].trim().toLowerCase() ?? "";
        const [lo, hi = lo] = (/font-weight:\s*(\d+)(?:\s+(\d+))?/.exec(rule) ?? ["", "400"]).slice(1).filter(Boolean).map(Number);
        const italic = /font-style:\s*italic/.test(rule);
        const range = /unicode-range:([^;]+)/.exec(rule)?.[1];
        if (range && !coversAny(range, chars)) continue;
        faces.push({ family, italic, lo, hi, css: rule });
      }
    } catch {
      // Offline or blocked: the snapshot falls back to system fonts.
    }
  }));
  // For each family/style/weight in use, keep the face the browser would pick: one whose
  // weight range covers it, otherwise the nearest.
  const keep = new Set<(typeof faces)[number]>();
  for (const u of used) {
    const options = faces.filter((f) => f.family === u.family && f.italic === u.italic);
    if (!options.length) continue;
    const dist = (f: (typeof faces)[number]) => (u.weight < f.lo ? f.lo - u.weight : u.weight > f.hi ? u.weight - f.hi : 0);
    const best = Math.min(...options.map(dist));
    // Faces with the same weight but different unicode ranges are all needed.
    for (const f of options) if (dist(f) === best) keep.add(f);
  }
  return (await Promise.all([...keep].map(async (f) => {
    let out = f.css;
    for (const [, url] of f.css.matchAll(/url\((https:[^)]+)\)/g)) {
      try {
        out = out.replace(url, await dataUrl(await (await fetch(url)).blob()));
      } catch {
        return "";
      }
    }
    return out;
  }))).join("\n");
}

/** Every family/weight/style any element (or its ::before/::after) is styled with. */
function usedFaces(doc: Document) {
  const win = doc.defaultView!;
  const seen = new Map<string, { family: string; weight: number; italic: boolean }>();
  const add = (cs: CSSStyleDeclaration) => {
    const weight = Number(cs.fontWeight) || 400;
    const italic = /italic|oblique/.test(cs.fontStyle);
    for (const name of cs.fontFamily.split(",")) {
      const family = name.trim().replace(/^['"]|['"]$/g, "").toLowerCase();
      if (family) seen.set(`${family}|${weight}|${italic}`, { family, weight, italic });
    }
  };
  for (const el of doc.querySelectorAll("body, body *")) {
    add(win.getComputedStyle(el));
    for (const pseudo of ["::before", "::after"]) {
      const cs = win.getComputedStyle(el, pseudo);
      if (cs.content && cs.content !== "none" && cs.content !== "normal") add(cs);
    }
  }
  return [...seen.values()];
}

/** Characters the video may show: its text, attribute values (counters, chart labels,
 *  typed text) and common symbols. */
function usedChars(doc: Document): Set<number> {
  // All printable ASCII is included, for text a custom script may produce later.
  let text = (doc.body?.textContent ?? "") + "−–—‘’“”…•·×€£¥₦";
  for (let c = 32; c < 127; c++) text += String.fromCharCode(c);
  for (const el of doc.querySelectorAll("body *")) for (const a of el.attributes) text += a.value;
  const set = new Set<number>();
  for (const ch of text) set.add(ch.codePointAt(0)!);
  return set;
}

function coversAny(range: string, chars: Set<number>): boolean {
  const spans = range.split(",").map((r) => {
    const [a, b] = r.trim().replace(/^U\+/i, "").split("-");
    const lo = parseInt(a.replace(/\?/g, "0"), 16);
    const hi = b ? parseInt(b, 16) : a.includes("?") ? parseInt(a.replace(/\?/g, "F"), 16) : lo;
    return [lo, hi] as const;
  });
  for (const c of chars) if (c > 32 && spans.some(([lo, hi]) => c >= lo && c <= hi)) return true;
  return false;
}

function dataUrl(blob: Blob): Promise<string> {
  return new Promise((res, rej) => {
    const r = new FileReader();
    r.onload = () => res(r.result as string);
    r.onerror = () => rej(r.error);
    r.readAsDataURL(blob);
  });
}

/** Styles that make the snapshot match the page at this instant. */
const SNAPSHOT_CSS = (W: number, H: number) => `
  html { width: ${W}px !important; height: ${H}px !important; overflow: hidden !important; }
  body { width: 100% !important; height: 100% !important; }
  #fc-stage { position: absolute !important; }
  *, *::before, *::after { animation: none !important; transition: none !important; }
`;

/** The DOM at this instant as SVG markup (a foreignObject holding the page). */
function snapshotSvg(doc: Document, W: number, H: number, fontCss: string): string {
  // CSS animations can't be seeked inside an SVG image: write their current values inline.
  const restore: Array<() => void> = [];
  for (const a of doc.getAnimations()) {
    const el = (a.effect as KeyframeEffect | null)?.target as HTMLElement | null;
    if (!el?.style) continue;
    const cs = getComputedStyle(el);
    const props = new Set<string>();
    for (const k of (a.effect as KeyframeEffect).getKeyframes()) {
      for (const p of Object.keys(k)) if (!["offset", "computedOffset", "easing", "composite"].includes(p)) props.add(p);
    }
    for (const p of props) {
      const prev = (el.style as any)[p];
      (el.style as any)[p] = (cs as any)[p];
      restore.push(() => { (el.style as any)[p] = prev; });
    }
  }
  const root = doc.documentElement.cloneNode(true) as HTMLElement;
  restore.forEach((r) => r());
  root.querySelectorAll("script, link, iframe, noscript").forEach((n) => n.remove());
  const extra = doc.createElement("style");
  extra.textContent = fontCss + SNAPSHOT_CSS(W, H);
  (root.querySelector("head") ?? root).appendChild(extra);

  const xhtml = new XMLSerializer().serializeToString(root);
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}"><foreignObject x="0" y="0" width="100%" height="100%">${xhtml}</foreignObject></svg>`;
}

async function loadImage(svg: string, W: number, H: number): Promise<HTMLImageElement> {
  // A data: URL, not a blob: URL. Chrome marks a canvas "tainted" after drawing a
  // foreignObject SVG from a blob URL, and tainted frames can't be encoded.
  const img = new Image(W, H);
  img.src = "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);
  await img.decode();
  return img;
}
