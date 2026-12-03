// The mini editor's model: a parsed copy of the video file. Every element in <body> gets a
// data-fc-id so a click in the preview (which runs the same markup) maps back to it. Edits
// change this copy; the preview reloads from it, and "Download" saves it without the ids.
// Small, safe edits only (text, alignment, size, colour, delete, timing, brand colours);
// anything structural is better asked of the AI.

const ID = "data-fc-id";
const serialize = (doc: Document) => "<!doctype html>\n" + doc.documentElement.outerHTML + "\n";

export class EditableVideo {
  private doc: Document;
  private readonly original: string;
  private history: string[] = [];
  edited = false;

  constructor(html: string) {
    this.original = html;
    this.doc = parse(html);
    let n = 0;
    for (const el of this.doc.body.querySelectorAll("*")) {
      // Skip scripts and styles, and the insides of an SVG (the SVG itself is one item).
      if (el.closest("script, style") || el.parentElement?.closest("svg")) continue;
      el.setAttribute(ID, String(++n));
    }
  }

  /** Markup for the preview (with ids). */
  previewHtml() { return serialize(this.doc); }

  /** The file to save: untouched if nothing was edited, otherwise the edited copy without ids. */
  fileHtml() {
    if (!this.edited) return this.original;
    const clone = this.doc.cloneNode(true) as Document;
    clone.querySelectorAll(`[${ID}]`).forEach((e) => e.removeAttribute(ID));
    return serialize(clone);
  }

  get canUndo() { return this.history.length > 0; }
  undo() {
    const prev = this.history.pop();
    if (prev == null) return;
    this.doc = parse(prev);
    this.edited = this.history.length > 0;
  }
  /** Record an undo step, then apply the change. */
  private change(fn: () => void) {
    this.history.push(serialize(this.doc));
    if (this.history.length > 100) this.history.shift();
    fn();
    this.edited = true;
  }

  el(id: string) { return this.doc.querySelector<HTMLElement>(`[${ID}="${id}"]`); }

  /** What the panel needs to know about an element. */
  describe(id: string) {
    const el = this.el(id);
    if (!el) return null;
    const scene = el.closest("section");
    const scenes = [...this.doc.querySelectorAll("section")].filter((s) => !s.parentElement?.closest("section"));
    return {
      tag: el.tagName.toLowerCase(),
      label: describeTag(el),
      // Only plain text is editable here; markup inside (bold, line breaks…) stays the AI's job.
      text: el.children.length === 0 && !("count" in el.dataset) ? el.textContent ?? "" : null,
      count: el.dataset.count ?? null,
      align: el.style.textAlign || "",
      color: el.style.color || "",
      sceneId: scene?.getAttribute(ID) ?? null,
      sceneNumber: scene ? scenes.indexOf(scene) + 1 : null,
      sceneDur: scene?.dataset.dur ?? "",
    };
  }

  setText(id: string, text: string) { const el = this.el(id); if (el && el.textContent !== text) this.change(() => { el.textContent = text; }); }
  setStyle(id: string, prop: string, value: string) {
    const el = this.el(id);
    if (el) this.change(() => { el.style.setProperty(prop, value); if (!el.getAttribute("style")) el.removeAttribute("style"); });
  }
  /** Several style properties as one undo step ("" removes a property). */
  setStyles(id: string, styles: Record<string, string>) {
    const el = this.el(id);
    if (!el) return;
    this.change(() => {
      for (const [k, v] of Object.entries(styles)) v ? el.style.setProperty(k, v) : el.style.removeProperty(k);
      if (!el.getAttribute("style")) el.removeAttribute("style");
    });
  }
  /** The selectable element around this one (null at the scene). */
  parentId(id: string) {
    const el = this.el(id);
    if (!el || el.tagName === "SECTION") return null;
    return el.parentElement?.closest(`[${ID}]`)?.getAttribute(ID) ?? null;
  }
  setAttr(id: string, name: string, value: string) { const el = this.el(id); if (el && el.getAttribute(name) !== value) this.change(() => el.setAttribute(name, value)); }
  remove(id: string) { const el = this.el(id); if (el) this.change(() => el.remove()); }
  setSceneDur(id: string, seconds: string) {
    const s = this.el(id);
    if (!s) return;
    this.change(() => { seconds.trim() ? s.setAttribute("data-dur", seconds.trim()) : s.removeAttribute("data-dur"); });
  }

  get pace() { return Number(this.doc.body.dataset.pace) || 1; }
  setPace(v: number) { this.change(() => { this.doc.body.dataset.pace = String(Math.round(v * 100) / 100); }); }

  /** Brand colours: hex custom properties in the page's :root rule, e.g. --bg: #fff. */
  colours(): Array<[string, string]> {
    const out: Array<[string, string]> = [];
    for (const st of this.doc.querySelectorAll("style")) {
      for (const block of st.textContent?.match(/:root\s*\{[^}]*\}/g) ?? []) {
        for (const [, name, hex] of block.matchAll(/--([\w-]+)\s*:\s*(#[0-9a-fA-F]{3,8})\b/g)) {
          if (!out.some(([n]) => n === name)) out.push([name, hex]);
        }
      }
    }
    return out;
  }
  setColour(name: string, hex: string) {
    this.change(() => {
      for (const st of this.doc.querySelectorAll("style")) {
        st.textContent = (st.textContent ?? "").replace(/:root\s*\{[^}]*\}/g, (block) =>
          block.replace(new RegExp(`(--${name}\\s*:\\s*)#[0-9a-fA-F]{3,8}\\b`), `$1${hex}`));
      }
    });
  }
}

function parse(html: string) { return new DOMParser().parseFromString(html, "text/html"); }

function describeTag(el: HTMLElement) {
  const tag = el.tagName.toLowerCase();
  const names: Record<string, string> = {
    h1: "Heading", h2: "Heading", h3: "Small heading", p: "Text", span: "Text", b: "Bold text", strong: "Bold text",
    section: "Scene", svg: "Image", img: "Image", li: "List item", ul: "List", ol: "List", div: "Block",
  };
  for (const k of ["bars", "line", "count", "progress", "type", "confetti"]) if (k in el.dataset) return { bars: "Bar chart", line: "Line chart", count: "Counter", progress: "Progress bar", type: "Typed text", confetti: "Confetti" }[k]!;
  return names[tag] ?? tag;
}
