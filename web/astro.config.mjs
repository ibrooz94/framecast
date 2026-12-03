import { defineConfig } from "astro/config";

// Static site (Netlify). The prompt and examples come from the repo root
// (../VIDEO-PROMPT.md, ../examples), so the dev server may read one level up.
export default defineConfig({
  site: "https://framecast.bruh.top", // canonical URLs, sitemap, social cards
  output: "static",
  vite: { server: { fs: { allow: [".."] } } },
});
