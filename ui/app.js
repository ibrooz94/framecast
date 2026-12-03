// Framecast UI. Plain JS; talks to Rust through Tauri commands + channels.
const { invoke, Channel, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (s) => document.querySelector(s);
const $$ = (s) => [...document.querySelectorAll(s)];

const state = {
  info: null,
  input: null, // { path, file_name, compatible, seconds, orientation, title, suggested_output }
  orientation: "landscape",
  quality: "hd",
  performance: "balanced",
  output: null,
  outputTouched: false,
  exporting: false,
  installing: null, // component id being downloaded
  lastError: "",
  lastResult: null,
};

// ---------- helpers ----------
function toast(text) {
  const t = $("#toast");
  t.textContent = text;
  t.hidden = false;
  clearTimeout(toast.t);
  toast.t = setTimeout(() => (t.hidden = true), 2600);
}
const mb = (b) => (b / 1e6).toFixed(b < 1e7 ? 1 : 0) + " MB";
function dur(s) {
  s = Math.max(0, Math.round(s));
  if (s < 60) return s + " s";
  return Math.floor(s / 60) + " min " + String(s % 60).padStart(2, "0") + " s";
}
function show(id) {
  for (const v of ["pickStep", "exportForm", "exportProgress", "exportDone", "exportError"]) $("#" + v).hidden = v !== id;
}
// Step A (choose a file) until a file is picked, then step B (preview + options).
const showForm = () => show(state.input ? "exportForm" : "pickStep");
function setSeg(el, value) {
  el.querySelectorAll("button").forEach((b) => b.classList.toggle("on", b.dataset.v === value));
}

// ---------- tabs ----------
function openTab(name) {
  $$(".tab").forEach((t) => {
    const on = t.dataset.tab === name;
    t.classList.toggle("active", on);
    t.setAttribute("aria-selected", on);
  });
  $("#tab-export").hidden = name !== "export";
  $("#tab-components").hidden = name !== "components";
}
$$(".tab").forEach((t) => t.addEventListener("click", () => openTab(t.dataset.tab)));

// ---------- input file ----------
async function useFile(promise) {
  try {
    const info = await promise;
    if (!info) return; // dialog cancelled
    state.input = info;
    state.orientation = info.orientation || "landscape";
    setSeg($("#orientation"), state.orientation);
    if (!state.outputTouched) state.output = info.suggested_output;
    renderInput();
    renderOutput();
    renderSetupState();
    showForm();
  } catch (e) {
    toast(String(e));
  }
}
const chooseFile = () => useFile(invoke("choose_input"));
$("#chooseBtn").addEventListener("click", chooseFile);
$("#changeFileBtn").addEventListener("click", chooseFile);
$("#clearFileBtn").addEventListener("click", clearFile);
function clearFile() {
  state.input = null;
  state.output = null;
  state.outputTouched = false;
  const f = $("#previewIframe");
  f.dataset.src = "";
  f.src = "about:blank";
  renderOutput();
  renderSetupState();
  showForm();
}
$("#replayBtn").addEventListener("click", () => {
  const f = $("#previewIframe");
  f.src = f.src;
});

// The app's preview:// protocol serves the file with its real path (so links next to it
// work) and the Framecast runtime from the copy bundled in the app (works offline).
function previewUrl(path) {
  const base = convertFileSrc("", "preview").replace(/\/?$/, "/"); // preview://localhost/ or http://preview.localhost/
  return base + path.replace(/\\/g, "/").split("/").filter(Boolean).map(encodeURIComponent).join("/");
}
function renderInput() {
  const i = state.input;
  if (!i) return;
  $("#fileName").textContent = i.title ? `${i.title}` : i.file_name;
  const bits = [i.file_name];
  if (i.seconds) bits.push(dur(i.seconds) + " long");
  $("#fileDetails").textContent = bits.join(" · ");
  const warn = $("#fileWarn");
  warn.hidden = i.compatible;
  warn.textContent = "This file doesn't look like an exportable video (it needs a render(t) function and a total length). You can still try.";
  const url = previewUrl(i.path);
  const f = $("#previewIframe");
  if (f.dataset.src !== url) {
    f.dataset.src = url;
    f.src = url;
  }
  renderOrientation();
}
function renderOrientation() {
  $("#previewFrame").className = "frame " + (state.orientation === "landscape" ? "" : state.orientation);
  const detected = state.input?.orientation;
  $("#orientHint").textContent = !state.input
    ? ""
    : state.input.responsive
      ? "This video adapts to any shape. Pick the one you need."
    : detected === state.orientation
      ? "Detected from your file."
      : detected
        ? `Your file looks ${detected}. The picture may be cropped or have borders.`
        : "Could not detect the shape from the file. Check the preview.";
}
$("#orientation").addEventListener("click", (e) => {
  const b = e.target.closest("button");
  if (!b) return;
  state.orientation = b.dataset.v;
  setSeg($("#orientation"), state.orientation);
  renderOrientation();
});

// Drag & drop a file anywhere on the window (works in both steps).
const overlay = (on) => ($("#dropOverlay").hidden = !on || state.exporting);
listen("tauri://drag-enter", () => overlay(true));
listen("tauri://drag-leave", () => overlay(false));
listen("tauri://drag-drop", (e) => {
  overlay(false);
  const p = e.payload?.paths?.[0];
  if (!p || state.exporting) return;
  openTab("export");
  useFile(invoke("inspect_input", { path: p }));
});

// ---------- export form ----------
function renderOutput() {
  const p = $("#outPath");
  $("#changeOut").disabled = !state.output;
  if (!state.output) {
    p.textContent = "Choose a video file first";
    p.title = "";
    return;
  }
  p.textContent = "‎" + state.output; // LRM keeps the path readable with rtl ellipsis
  p.title = state.output;
}
$("#quality").addEventListener("click", (e) => {
  const b = e.target.closest("button");
  if (!b) return;
  state.quality = b.dataset.v;
  setSeg($("#quality"), state.quality);
});
$("#performance").addEventListener("click", (e) => {
  const b = e.target.closest("button");
  if (!b) return;
  state.performance = b.dataset.v;
  setSeg($("#performance"), state.performance);
  renderPerfHint();
});
function renderPerfHint() {
  const i = state.info;
  const hints = {
    gentle: "Uses one core at low priority. Slower, but you can keep working while it runs.",
    balanced: "Uses about half of this computer's power. You can still browse and type comfortably.",
    fastest: "Uses most of this computer's power. Other programs may feel slow until it finishes.",
  };
  let h = hints[state.performance];
  if (i.low_resource && state.performance !== "gentle")
    h += " This computer looks low on resources, so Gentle is recommended.";
  $("#perfHint").textContent = h;
}
$("#changeOut").addEventListener("click", async () => {
  if (!state.output) return;
  try {
    const p = await invoke("choose_output_path", { current: state.output });
    if (p) {
      state.output = p;
      state.outputTouched = true;
      renderOutput();
    }
  } catch (e) {
    toast(String(e));
  }
});

// ---------- export run ----------
const STAGES = {
  starting_browser: "Getting ready…",
  rendering: "Creating your video…",
  finishing: "Finishing up…",
  done: "Done",
};
async function startExport() {
  if (state.exporting) return;
  if (!componentsReady()) {
    openTab("components");
    return;
  }
  if (!state.input) {
    toast("Choose a video file first");
    return;
  }
  state.exporting = true;
  show("exportProgress");
  $("#livePreview").removeAttribute("src");
  $("#stageText").textContent = STAGES.starting_browser;
  $("#statsText").innerHTML = "&nbsp;";
  const bar = $("#bar");
  bar.style.width = "0";
  bar.parentElement.classList.add("indeterminate");
  $("#cancelBtn").disabled = false;

  const ch = new Channel();
  ch.onmessage = (ev) => {
    if (ev.kind === "preview") {
      $("#livePreview").src = "data:image/jpeg;base64," + ev.jpeg_base64;
      return;
    }
    $("#stageText").textContent = STAGES[ev.stage] || "";
    const indeterminate = ev.stage !== "rendering";
    bar.parentElement.classList.toggle("indeterminate", indeterminate);
    if (ev.stage === "rendering" && ev.total_frames) {
      const pct = (ev.frame / ev.total_frames) * 100;
      bar.style.width = pct.toFixed(1) + "%";
      const eta = ev.frame > 10 && isFinite(ev.eta_secs) ? " · about " + dur(ev.eta_secs) + " left" : "";
      $("#statsText").textContent = `${Math.floor(pct)}% · frame ${ev.frame} of ${ev.total_frames}${eta}`;
      document.title = `${Math.floor(pct)}% · Framecast`;
    }
  };
  try {
    const r = await invoke("start_export", {
      req: {
        input: state.input.path,
        orientation: state.orientation,
        quality: state.quality,
        performance: state.performance,
        output: state.output,
      },
      onEvent: ch,
    });
    state.lastResult = r;
    $("#doneText").textContent = `Saved to ${r.output} · ${dur(r.seconds)} video · made in ${dur(r.elapsed_secs)}`;
    show("exportDone");
  } catch (e) {
    const m = String(e);
    if (m === "cancelled") {
      showForm();
      toast("Export cancelled");
    } else {
      state.lastError = m;
      $("#errText").textContent = m;
      show("exportError");
    }
  } finally {
    state.exporting = false;
    document.title = "Framecast";
  }
}
$("#exportBtn").addEventListener("click", startExport);
$("#cancelBtn").addEventListener("click", () => {
  $("#cancelBtn").disabled = true;
  $("#stageText").textContent = "Cancelling…";
  invoke("cancel_export");
});
$("#openBtn").addEventListener("click", () => invoke("open_file", { path: state.lastResult.output }).catch((e) => toast(String(e))));
$("#revealBtn").addEventListener("click", () => invoke("show_in_folder", { path: state.lastResult.output }).catch((e) => toast(String(e))));
$("#againBtn").addEventListener("click", () => {
  state.outputTouched = false;
  // Re-inspect so the suggested name skips the file we just made.
  if (state.input) useFile(invoke("inspect_input", { path: state.input.path }));
  showForm();
});
$("#retryBtn").addEventListener("click", showForm);
$("#copyErrBtn").addEventListener("click", async () => {
  try {
    await navigator.clipboard.writeText(state.lastError);
    toast("Copied");
  } catch {
    toast("Could not copy");
  }
});

// ---------- components ----------
function componentsReady() {
  return state.info.components.every((c) => c.ready);
}
function renderSetupState() {
  const missing = state.info.components.filter((c) => !c.ready);
  const banner = $("#setupBanner");
  banner.hidden = missing.length === 0 || state.installing !== null;
  if (missing.length) {
    const size = missing.reduce((a, c) => a + c.download_mb, 0);
    $("#setupText").textContent =
      `The app needs to download ${missing.map((c) => c.name.toLowerCase()).join(" and ")} ` +
      `(about ${size} MB, one time only).`;
  }
  $("#exportBtn").disabled = missing.length > 0 || !state.input;
  $("#compDot").hidden = missing.length === 0;
}

function renderComponents() {
  const list = $("#compList");
  list.innerHTML = "";
  for (const c of state.info.components) {
    const el = document.createElement("div");
    el.className = "card comp";
    let chip, detail;
    if (c.downloaded) {
      chip = `<span class="chip good">Installed</span>`;
      detail = `Version ${c.downloaded.version}`;
    } else if (c.system) {
      chip = `<span class="chip good">Ready</span>`;
      detail = c.id === "browser" ? `Using the browser already on this computer` : `Using the copy already on this computer`;
    } else {
      chip = `<span class="chip warn">Not installed</span>`;
      detail = "Needed to export videos";
    }
    const busy = state.installing === c.id;
    const other = state.installing !== null && !busy;
    let buttons = "";
    if (!busy) {
      if (c.downloaded) {
        buttons = `<button class="btn small danger" data-act="remove" ${other ? "disabled" : ""}>Remove</button>`;
      } else {
        const label = c.system ? `Download faster version (${c.download_mb} MB)` : `Download (${c.download_mb} MB)`;
        buttons = `<button class="btn ${c.system ? "" : "primary"}" data-act="install" ${other ? "disabled" : ""}>${label}</button>`;
      }
    }
    el.innerHTML = `
      <div class="info">
        <h3>${c.name} ${chip}</h3>
        <p>${c.description}</p>
        <p><small>${detail}</small></p>
        <div class="dl" ${busy ? "" : "hidden"}>
          <div class="progress"><i></i></div>
          <small class="dlText">Starting download…</small>
        </div>
      </div>
      <div class="side">${buttons}${busy ? `<button class="btn small" data-act="cancel">Cancel</button>` : ""}</div>`;
    el.querySelector('[data-act="install"]')?.addEventListener("click", () => installComponent(c.id));
    el.querySelector('[data-act="remove"]')?.addEventListener("click", () => removeComponent(c.id));
    el.querySelector('[data-act="cancel"]')?.addEventListener("click", () => invoke("cancel_install"));
    el.dataset.id = c.id;
    list.appendChild(el);
  }
  $("#compDir").textContent = "Stored in: " + state.info.components_dir;
  renderSetupState();
}

async function installComponent(id) {
  if (state.installing) return;
  state.installing = id;
  renderComponents();
  const card = $(`.comp[data-id="${id}"]`);
  const bar = card.querySelector(".progress i");
  const text = card.querySelector(".dlText");
  const ch = new Channel();
  ch.onmessage = (p) => {
    if (p.phase === "downloading" || p.phase === "reconnecting") {
      const pct = p.total ? (p.bytes / p.total) * 100 : 0;
      bar.style.width = pct.toFixed(1) + "%";
      const speed = p.bytes_per_sec > 0 ? ` · ${mb(p.bytes_per_sec)}/s` : "";
      const left = p.total && p.bytes_per_sec > 0 ? ` · about ${dur((p.total - p.bytes) / p.bytes_per_sec)} left` : "";
      text.textContent =
        p.phase === "reconnecting"
          ? `Connection lost, reconnecting… (${mb(p.bytes)} saved so far)`
          : `${mb(p.bytes)}${p.total ? " of " + mb(p.total) : ""}${speed}${left}`;
    } else if (p.phase === "extracting") {
      bar.parentElement.classList.add("indeterminate");
      text.textContent = "Unpacking…";
    }
  };
  try {
    state.info.components = await invoke("install_component", { id, onProgress: ch });
    toast("Installed");
  } catch (e) {
    const m = String(e);
    toast(m === "cancelled" ? "Download paused. Press Download again to continue." : m);
  } finally {
    state.installing = null;
    renderComponents();
  }
}
async function removeComponent(id) {
  try {
    state.info.components = await invoke("remove_component", { id });
  } catch (e) {
    toast(String(e));
  }
  renderComponents();
}

// "Set up now": download everything missing, one after another.
$("#setupBtn").addEventListener("click", async () => {
  openTab("components");
  for (const c of state.info.components.filter((c) => !c.ready)) {
    await installComponent(c.id);
    if (!state.info.components.find((x) => x.id === c.id)?.ready) break;
  }
  if (componentsReady()) openTab("export");
});

// ---------- boot ----------
(async function init() {
  try {
    state.info = await invoke("app_info");
  } catch (e) {
    document.body.innerHTML = `<p style="padding:24px">Could not start: ${e}</p>`;
    return;
  }
  const i = state.info;
  state.performance = i.recommended_performance;
  setSeg($("#performance"), state.performance);
  setSeg($("#quality"), state.quality);
  renderPerfHint();
  setSeg($("#orientation"), state.orientation);
  renderOutput();
  renderComponents();
  showForm();
  $("#machineInfo").textContent =
    `${i.cpu_count} processor cores` +
    (i.memory_mb ? ` · ${(i.memory_mb / 1024).toFixed(1)} GB memory` : "") +
    (i.low_resource ? " · low-resource mode recommended (Gentle)" : "");
})();
