// Copies ../runtime into public/runtime and builds public/runtime/v1.js: the CSS, the
// engine and the shipped plugins as one script. Keep it in step with
// runtime_bootstrap() in core/src/lib.rs, which builds the same bundle for the app.
import { mkdirSync, readFileSync, readdirSync, writeFileSync, cpSync, rmSync } from "node:fs";
import { dirname, join } from "node:path";
import { createHash } from "node:crypto";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const src = join(here, "../runtime"); // the runtime lives in the website
const out = join(here, "../public/runtime");

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
cpSync(src, out, { recursive: true });

const css = readFileSync(join(src, "framecast.css"), "utf8");
const engine = readFileSync(join(src, "framecast.js"), "utf8");
const plugins = readdirSync(join(src, "plugins"))
  .filter((f) => f.endsWith(".js"))
  .sort()
  .map((f) => readFileSync(join(src, "plugins", f), "utf8"));

// The whole bundle installs once: a page may load a second copy (the site's or npm's)
// after the host injected one, and that copy's plugins must not replace the first's.
const bundle = "if (!window.Framecast) {\n" +
  [`window.__FRAMECAST_CSS__=${JSON.stringify(css)};`, engine, ...plugins].join("\n;") + "\n}\n";
writeFileSync(join(out, "v1.js"), bundle);
// The same bundle, committed at the repo root and published to npm as framecast-runtime:
// pages fall back to it (cdn.jsdelivr.net/npm/framecast-runtime@1/v1.js) when the site is blocked.
mkdirSync(join(here, "../../runtime"), { recursive: true });
writeFileSync(join(here, "../../runtime/v1.js"), bundle);
// Content hash, so the player asks for ?v=<hash> and never runs a stale cached copy.
const hash = createHash("sha256").update(bundle).digest("hex").slice(0, 10);
writeFileSync(join(here, "../src/runtime-version.json"), JSON.stringify({ hash }) + "\n");
console.log(`runtime: public/runtime/v1.js (${(bundle.length / 1024).toFixed(1)} KB)`);
