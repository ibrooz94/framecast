/*! Framecast runtime v1
 *
 * A small engine plus registries. Every built-in (helpers, transitions, easings,
 * sizes) is registered through the same public API a page can use, so any
 * default can be replaced by registering the same name again, and a page can add
 * its own:
 *
 *   Framecast.plugin(name, make)      element helper, used as data-<name>
 *       make(el, c) runs once at build and returns (lt, t) => {...} for each frame
 *   Framecast.transition(name, fn)    scene in/out: fn(el, { in, out, lt, dur })
 *   Framecast.ease(name, fn)          easing 0..1 -> 0..1, picked with data-ease
 *   Framecast.size(name, [w, h])      a data-size preset
 *   Framecast.set({ fade, transition, ease, size })   change defaults
 *   Framecast.on(scene, (lt, el, t) => {...})          per-scene custom motion
 *
 * Page format: <body data-size="16:9" data-font="Inter"> with <section data-dur="4">
 * scenes. Pages don't load this file; the host injects it (with window.__FRAMECAST_CSS__)
 * before the page's own scripts run. The runtime sets window.video = { width, height, duration, render(t), ready }.
 * Rule for all code: what is drawn must be a pure function of t (frames render out
 * of order, in parallel). No timers, Date.now(), Math.random() or state between frames.
 */
(() => {
  "use strict";
  if (window.Framecast) return; // already installed (e.g. injected by the host and also linked by the page)

  // ===================== Engine =====================
  const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
  const progress = (t, start, dur) => clamp((t - start) / (dur || 1e-9));
  const rng = (seed) => () => ((seed = (seed * 16807) % 2147483647) / 2147483647);
  const num = (v, d) => (v == null || v === "" || isNaN(+v) ? d : +v);
  const esc = (s) => String(s).replace(/[&<>"]/g, (ch) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[ch]);

  const plugins = new Map();     // name -> make(el, c)
  const transitions = new Map(); // name -> fn(el, k)
  const eases = new Map();       // name -> fn(x)
  const sizes = new Map();       // name -> [w, h]
  const hooks = [];              // [scene ref, fn]
  const defaults = { fade: 0.6, transition: "fade", ease: "out", size: "16:9", pace: 1 };

  let W = 1920, H = 1080, duration = 0, pace = 1, built = false;
  const scenes = []; // { el, start, dur, fade, tr, parts }
  let markReady;
  const ready = new Promise((r) => (markReady = r));

  const easeFn = (name) => eases.get(name) || eases.get(defaults.ease) || ((x) => x);

  /** Context handed to a plugin for one element. */
  function context(el, name) {
    const d = el.dataset;
    const at = num(d.at, num(d.in, 0));
    const c = {
      el, d, name, at, clamp, rng, esc,
      value: d[name.replace(/-([a-z])/g, (_, ch) => ch.toUpperCase())], // the data-<name> value
      num: (key, def) => num(d[key], def),
      json(key) { try { return JSON.parse(d[key]); } catch (e) { console.error(`Framecast: bad JSON in data-${key}`, el); return []; } },
      ease: (x) => easeFn(d.ease)(clamp(x)),
      /** 0..1 progress from data-at over data-len (or `len`), unless `start` is given. */
      p: (lt, len, start = at) => progress(lt, start, num(d.len, len)),
      /** Eased progress: c.e(lt, 1.2). */
      e: (lt, len, start) => c.ease(c.p(lt, len, start)),
      /** Number with data-prefix / data-suffix / data-decimals. */
      fmt(v) {
        const n = num(d.decimals, 0);
        return (d.prefix || "") + v.toLocaleString("en", { minimumFractionDigits: n, maximumFractionDigits: n }) + (d.suffix || "");
      },
    };
    return c;
  }

  // ----- Shape: one page works in every shape -----
  // Layout is always in design pixels where the short side is 1080, so text sizes stay
  // the same in 16:9, 9:16 and 1:1; applyShape() scales that to the real window or video size.
  const normalize = (w, h) => (w >= h ? [Math.round((1080 * w) / h / 2) * 2, 1080] : [1080, Math.round((1080 * h) / w / 2) * 2]);
  const parseSize = (v) => {
    if (!v) return null;
    if (sizes.has(v)) return sizes.get(v);
    const m = /^(\d+(?:\.\d+)?)\s*[x×:]\s*(\d+(?:\.\d+)?)$/.exec(v.trim());
    return m ? [+m[1], +m[2]] : null;
  };
  let chosen = null; // shape picked in the preview switcher
  /** Export: the video's own size. App preview (in a frame): the frame. Opened as a file:
   *  ?size=9:16, the switcher, or <body data-size>. */
  function pickShape() {
    if (window.__EXPORT__ || (window.top !== window && !chosen)) return normalize(innerWidth || 1920, innerHeight || 1080);
    const q = new URLSearchParams(location.search).get("size");
    return normalize(...(chosen || parseSize(q) || parseSize(document.body.dataset.size) || sizes.get(defaults.size)));
  }
  function applyShape() {
    const c = document.getElementById("fc-canvas");
    [W, H] = pickShape();
    c.className = H > W * 1.1 ? "fc-portrait" : W > H * 1.1 ? "fc-landscape" : "fc-square";
    c.style.width = W + "px"; c.style.height = H + "px";
    c.style.transform = `translate(-50%, -50%) scale(${Math.min(innerWidth / W, innerHeight / H)})`;
  }

  /** A scene without data-dur lasts long enough to read it and to let every animation
   *  finish, then holds 2 s: max(4 s, 2 s + 1 s per 3 words, last animation end + 2 s). */
  const LENGTHS = { in: 0.9, pop: 0.7, count: 2.2, progress: 1.6, line: 2.2, bars: 1.5, type: null, draw: 1, cycle: 0 };
  function autoDuration(scene) {
    const words = (scene.innerText || scene.textContent || "").split(/\s+/).filter(Boolean).length;
    let end = 0;
    for (const e of scene.querySelectorAll("*")) {
      const d = e.dataset;
      if (!d) continue;
      for (const [k, def] of Object.entries(LENGTHS)) {
        if (!(k in d)) continue;
        const start = k === "in" || k === "pop" ? num(d[k], 0) : num(d.at, num(d.in, 0));
        let len = num(d.len, def ?? 0);
        if (k === "type") len = num(d.len, (d.type || e.textContent || "").length * 0.055);
        if (k === "bars") len += (e.children.length - 1) * num(d.stagger, 0.35);
        if (k === "draw") len += e.querySelectorAll("path,line,polyline,polygon,rect,circle,ellipse").length * num(d.gap, 0.12);
        if (k === "cycle") len = e.children.length * num(d.step, 1.2);
        end = Math.max(end, start + len);
      }
    }
    const t = Math.max(4, 2 + words / 3, end + 2);
    return Math.round(t * 10) / 10;
  }

  function build() {
    const body = document.body;
    // CSS injected by the host (exporter, app, website): first, so the page's styles win.
    if (typeof window.__FRAMECAST_CSS__ === "string" && !document.getElementById("fc-css")) {
      const st = document.createElement("style");
      st.id = "fc-css";
      st.textContent = window.__FRAMECAST_CSS__;
      document.head.prepend(st);
    }
    const stage = document.createElement("div"), canvas = document.createElement("div");
    stage.id = "fc-stage"; canvas.id = "fc-canvas";
    stage.appendChild(canvas);
    const sections = [...document.querySelectorAll("section[data-dur], body > section")]
      .filter((s) => !s.parentElement.closest("section"));
    body.insertBefore(stage, body.firstChild);

    let acc = 0;
    for (const el of sections) {
      canvas.appendChild(el);
      el.classList.add("scene");
      el.style.display = "none";
      const parts = [];
      // Plugins run in registration order; a re-registered name keeps its place.
      for (const [name, make] of plugins) {
        for (const e of el.querySelectorAll(`[data-${name}]`)) {
          const f = make(e, context(e, name));
          if (typeof f === "function") parts.push(f);
        }
      }
      const dur = num(el.dataset.dur, autoDuration(el));
      scenes.push({ el, start: acc, dur, parts, fade: num(el.dataset.fade, defaults.fade), tr: el.dataset.transition });
      acc += dur;
    }
    // <body data-pace="1.3"> plays everything 30% slower (scene lengths and all motion).
    // CSS @keyframes are not stretched.
    pace = Math.max(0.1, num(document.body.dataset.pace, defaults.pace));
    duration = acc * pace;
    built = true;
    applyShape();
    addEventListener("resize", () => { applyShape(); render(now); });
    render(0);
  }

  let now = 0;
  function render(t) {
    if (!built) return;
    now = t;
    t /= pace; // timeline time
    scenes.forEach(({ el, start, dur, parts, fade, tr }, i) => {
      const lt = t - start; // time inside this scene
      const visible = lt >= -fade && lt < dur;
      el.style.display = visible ? "" : "none";
      if (!visible) return;
      const k = {
        in: i === 0 ? 1 : clamp(lt / fade),
        out: i === scenes.length - 1 ? 1 : clamp((dur - lt) / fade),
        lt, dur,
      };
      (transitions.get(tr) || transitions.get(defaults.transition))(el, k);
      for (const f of parts) f(lt, t);
      for (const [ref, fn] of hooks) if (ref === i + 1 || ref === el.id) fn(lt, el, t);
    });
  }

  // Google Fonts, by role:
  //   <body data-font="Nunito">            body text (--font)
  //         data-font-heading="Fredoka"     h1-h3, .big, .tag (--font-heading)
  //         data-fonts="Caveat, Space Mono" extra families, used by name in the page's CSS
  // A family may carry its own axis spec: "Inter:wght@400;900".
  function loadFonts() {
    const d = document.body.dataset;
    const specs = [d.font, d.fontHeading, ...(d.fonts || "").split(",")].map((s) => (s || "").trim()).filter(Boolean);
    const family = (spec) => spec.split(":")[0].trim();
    const stack = (spec) => `"${family(spec)}", system-ui, "Segoe UI", sans-serif`;
    const root = document.documentElement.style;
    if (d.font) root.setProperty("--font", stack(d.font));
    if (d.fontHeading) root.setProperty("--font-heading", stack(d.fontHeading));
    const url = (q) => `https://fonts.googleapis.com/css2?family=${q.trim().replace(/ /g, "+")}&display=swap`;
    const add = (href) => new Promise((res) => {
      const l = document.createElement("link");
      l.rel = "stylesheet"; l.href = href;
      l.onload = () => res(true); l.onerror = () => { l.remove(); res(false); };
      document.head.appendChild(l);
    });
    const loadOne = async (spec) => {
      const f = family(spec);
      // Not every family has 800: fall back to the plain family.
      if (!(await add(url(spec.includes(":") ? spec : f + ":wght@400;700;800")))) await add(url(f));
      await Promise.all(["400", "700", "800"].map((w) => document.fonts.load(`${w} 1em "${f}"`).catch(() => {})));
    };
    return Promise.all([...new Set(specs)].map(loadOne));
  }

  async function init() {
    build();
    // Preview plays at once; a web font swaps in when it arrives. Export waits for fonts
    // (window.video.ready), but never longer than 10 s: browsers with tracking or
    // fingerprinting protection (e.g. Brave) can block or stall font loading for good.
    if (!window.__EXPORT__) preview();
    // Tell an embedding player (the website) the length, without needing same-origin access.
    if (window.parent !== window) parent.postMessage({ framecast: "ready", duration, width: W, height: H }, "*");
    const fonts = (async () => {
      await loadFonts();
      if (document.fonts) await document.fonts.ready;
    })().catch(() => {});
    await Promise.race([fonts, new Promise((r) => setTimeout(r, 10000))]);
    render(now);
    markReady();
  }

  // Preview player (never during export): plays once when opened and stops on the last
  // frame; play starts it again from the beginning. Click or space toggles pause.
  // An embedding page (the website's player) drives it with postMessage:
  //   { framecast: "play" | "pause" | "toggle" } and { framecast: "seek", t }
  // and gets { framecast: "time", t, playing, duration } back every frame.
  function preview() {
    const embedded = window.parent !== window;
    let playing = true, base = 0, t0 = null, cur = 0, lastSent = -1;
    const restart = () => { base = 0; t0 = null; playing = true; };
    const seek = (t) => { base = clamp(t, 0, duration); cur = base; t0 = null; };
    const pause = () => { base = cur; playing = false; };
    const play = () => { if (cur >= duration) base = 0; t0 = null; playing = true; };
    const tick = (now) => {
      if (playing) {
        t0 ??= now;
        cur = Math.min(base + (now - t0) / 1000, duration);
        if (cur >= duration) pause(); // stop on the last frame
      }
      render(cur);
      for (const a of document.getAnimations()) { a.pause(); a.currentTime = cur * 1000; } // same as export
      if (embedded && (cur !== lastSent || !playing)) {
        lastSent = cur;
        parent.postMessage({ framecast: "time", t: cur, playing, duration }, "*");
      }
      requestAnimationFrame(tick);
    };
    addEventListener("message", (e) => {
      const m = e.data;
      if (!m || typeof m.framecast !== "string") return;
      if (m.framecast === "play") play();
      else if (m.framecast === "restart") restart();
      else if (m.framecast === "pause") pause();
      else if (m.framecast === "toggle") playing ? pause() : play();
      else if (m.framecast === "seek") seek(+m.t || 0);
    });
    addEventListener("click", (e) => { if (!e.target.closest("#fc-shapes")) playing ? pause() : play(); });
    addEventListener("keydown", (e) => { if (e.key === " ") { e.preventDefault(); playing ? pause() : play(); } });
    requestAnimationFrame(tick);
    if (window.top === window) shapeSwitcher(restart);
  }

  // Preview only (never in the video): buttons to check the page in every shape.
  function shapeSwitcher(restart) {
    const bar = document.createElement("div");
    bar.id = "fc-shapes";
    bar.innerHTML = ["16:9", "9:16", "1:1", "4:5"].map((s) => `<button data-s="${s}">${s}</button>`).join("");
    const mark = () => bar.querySelectorAll("button").forEach((b) => b.classList.toggle("on", normalize(...parseSize(b.dataset.s)).join() === [W, H].join()));
    bar.addEventListener("click", (e) => {
      const b = e.target.closest("button");
      if (!b) return;
      chosen = parseSize(b.dataset.s);
      applyShape(); mark(); restart();
    });
    document.body.appendChild(bar);
    mark();
  }

  const reg = (map, kind) => (name, v) => {
    if (built) console.warn(`Framecast: ${kind} "${name}" registered after the page was built; it is ignored.`);
    map.set(name, v);
    return api;
  };
  const api = {
    plugin: reg(plugins, "plugin"),
    transition: reg(transitions, "transition"),
    ease: reg(eases, "ease"),
    size: reg(sizes, "size"),
    set(o) { Object.assign(defaults, o); return api; },
    on(scene, fn) { hooks.push([scene, fn]); return api; },
    has: (name) => plugins.has(name),
    get easing() { return Object.fromEntries(eases); },
    clamp, progress, rng, esc, ready,
  };
  window.Framecast = api;
  window.video = {
    // Any shape works; this is the preferred one (data-size), for tools that ask.
    get width() { return W; },
    get height() { return H; },
    responsive: true,
    get duration() { return duration; },
    render,
    ready,
  };

  // ===================== Built-ins (all overridable) =====================
  api
    .size("16:9", [1920, 1080]).size("9:16", [1080, 1920]).size("1:1", [1080, 1080]).size("4:5", [1080, 1350])

    .ease("linear", (x) => x)
    .ease("out", (x) => 1 - Math.pow(1 - x, 3))
    .ease("in", (x) => x * x * x)
    .ease("inout", (x) => (x < 0.5 ? 4 * x * x * x : 1 - Math.pow(-2 * x + 2, 3) / 2))
    .ease("back", (x) => { x -= 1; return 1 + 2.7 * x * x * x + 1.7 * x * x; })

    .transition("fade", (el, k) => { el.style.opacity = Math.min(k.in, k.out); })
    .transition("none", (el) => { el.style.opacity = 1; })
    .transition("slide", (el, k) => {
      el.style.opacity = Math.min(k.in, k.out);
      el.style.transform = `translateX(${(1 - api.easing.out(k.in)) * 120 - (1 - api.easing.out(k.out)) * 120}px)`;
    })
    .transition("zoom", (el, k) => {
      const v = Math.min(k.in, k.out);
      el.style.opacity = v;
      el.style.transform = `scale(${0.94 + 0.06 * api.easing.out(v)})`;
    });

  // data-stagger="0.15" on a parent: its children rise in one after another (registered
  // first so the data-in it adds is picked up by the "in" plugin).
  api.plugin("stagger", (el, c) => {
    if (el.hasAttribute("data-bars")) return; // bars read data-stagger themselves
    const step = num(c.value, 0.3), base = num(c.d.at, 0.4);
    [...el.children].forEach((ch, i) => { if (!("in" in ch.dataset)) ch.dataset.in = base + i * step; });
  });

  // data-in="0.4": rise and fade in at 0.4 s.
  api.plugin("in", (el, c) => {
    const s = num(c.value, 0);
    return (lt) => { const p = c.e(lt, 0.9, s); el.style.opacity = p; el.style.transform = `translateY(${(1 - p) * 40}px)`; };
  });

  // data-pop="0.4": scale in with a small overshoot.
  api.plugin("pop", (el, c) => {
    const s = num(c.value, 0);
    return (lt) => { const x = c.p(lt, 0.7, s); el.style.opacity = clamp(x * 3); el.style.transform = `scale(${0.6 + 0.4 * eases.get("back")(x)})`; };
  });

  // data-count="1200": counts up (data-from, data-prefix, data-suffix, data-decimals).
  api.plugin("count", (el, c) => {
    const to = num(c.value, 0), from = c.num("from", 0);
    return (lt) => { el.textContent = c.fmt(from + (to - from) * c.e(lt, 2.2)); };
  });

  // data-type: typewriter (text from the attribute, or the element's own text).
  api.plugin("type", (el, c) => {
    const text = c.value || el.textContent;
    let last = -1;
    return (lt) => {
      const n = Math.round(text.length * c.p(lt, text.length * 0.055));
      if (n === last) return;
      last = n; // the hidden remainder keeps the layout from jumping
      el.innerHTML = esc(text.slice(0, n)) + `<span style="opacity:0">${esc(text.slice(n))}</span>`;
    };
  });

  // data-progress="0.72": horizontal bar filling to 72%.
  api.plugin("progress", (el, c) => {
    const v = clamp(num(c.value, 1));
    el.classList.add("fc-progress");
    const fill = document.createElement("i");
    el.replaceChildren(fill);
    return (lt) => { fill.style.width = v * c.e(lt, 1.6) * 100 + "%"; };
  });

  // data-bars='[["Q1",820],["Q2",1040]]': bar chart. data-hi = highlighted bar (1-based, default last).
  api.plugin("bars", (el, c) => {
    const data = c.json("bars"), step = c.num("stagger", 0.35);
    const max = Math.max(...data.map((r) => +r[1]), 1e-9);
    const hi = c.num("hi", data.length) - 1;
    el.classList.add("fc-bars");
    el.innerHTML = data.map(([label], i) =>
      `<div class="fc-bar${i === hi ? " hi" : ""}"><b></b><i></i><span>${esc(label)}</span></div>`).join("");
    const cols = [...el.children];
    return (lt) => cols.forEach((col, i) => {
      const v = +data[i][1] * c.e(lt, 1.5, c.at + i * step); // value label follows its bar
      col.children[1].style.height = `calc((100% - 110px) * ${(v / max).toFixed(5)})`;
      col.children[0].textContent = c.fmt(v);
    });
  });

  // data-line='[["Jan",4],["Feb",7]]': line chart drawn left to right, value on the tip.
  api.plugin("line", (el, c) => {
    const data = c.json("line"), vals = data.map((r) => +r[1]), n = vals.length;
    const lo = Math.min(0, ...vals), span = Math.max(...vals) - lo || 1;
    const pts = vals.map((v, i) => [n > 1 ? (i / (n - 1)) * 1000 : 500, 950 - ((v - lo) / span) * 900]);
    el.classList.add("fc-line");
    el.innerHTML =
      `<div class="fc-plot"><svg viewBox="0 0 1000 1000" preserveAspectRatio="none">` +
      `<polygon class="fc-area"/><polyline vector-effect="non-scaling-stroke"/></svg>` +
      `<div class="fc-dot"><b></b></div></div><div class="fc-xl">` +
      data.map(([label], i) => `<span style="left:${pts[i][0] / 10}%">${esc(label)}</span>`).join("") + `</div>`;
    const [area, line] = el.querySelectorAll("polygon,polyline"), dot = el.querySelector(".fc-dot");
    return (lt) => {
      const x = c.e(lt, 2.2) * (n - 1), k = Math.floor(x), f = x - k;
      const shown = pts.slice(0, k + 1);
      let v = vals[k];
      if (k < n - 1) {
        const [a, b] = [pts[k], pts[k + 1]];
        shown.push([a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]);
        v += (vals[k + 1] - vals[k]) * f;
      }
      const str = shown.map((p) => p.join(",")).join(" "), tip = shown[shown.length - 1];
      line.setAttribute("points", str);
      area.setAttribute("points", `${shown[0][0]},1000 ${str} ${tip[0]},1000`);
      dot.style.left = tip[0] / 10 + "%"; dot.style.top = tip[1] / 10 + "%";
      dot.style.opacity = clamp((lt - c.at) / 0.2);
      dot.firstChild.textContent = c.fmt(v); // value follows the line's tip
    };
  });

  // data-draw on an SVG shape, or on a group/svg: its strokes draw themselves in, one after
  // another (data-gap seconds apart, default 0.12).
  api.plugin("draw", (el, c) => {
    const sel = "path,line,polyline,polygon,rect,circle,ellipse";
    const items = el.matches(sel) ? [el] : [...el.querySelectorAll(sel)];
    const gap = c.num("gap", 0.12);
    for (const p of items) { p.setAttribute("pathLength", "1"); p.style.strokeDasharray = "1"; }
    return (lt) => items.forEach((p, i) => {
      const e = c.e(lt, 1, c.at + i * gap);
      p.style.strokeDashoffset = String(1 - e);
      p.style.opacity = lt >= c.at + i * gap ? "1" : "0";
    });
  });

  // data-cycle on a parent: its children take turns in the same spot, slot-machine style,
  // data-step seconds each (default 1.2); the last one stays.
  api.plugin("cycle", (el, c) => {
    const kids = [...el.children], step = c.num("step", 1.2), t = 0.32;
    return (lt) => kids.forEach((k, i) => {
      const local = lt - c.at - i * step, last = i === kids.length - 1;
      const a = eases.get("out")(clamp(local / t));
      const b = last ? 0 : clamp((local - (step - t)) / t) ** 2;
      k.style.opacity = local < 0 ? 0 : a * (1 - b);
      k.style.transform = `translateY(${(1 - a) * 80 - b * 80}px) scale(${0.85 + 0.15 * a - 0.1 * b})`;
    });
  });

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init);
  else queueMicrotask(init);
})();
