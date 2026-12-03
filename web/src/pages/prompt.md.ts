import prompt from "../../../VIDEO-PROMPT.md?raw";

// The raw prompt, for "Download .md" and for linking to directly.
export function GET() {
  return new Response(prompt, { headers: { "Content-Type": "text/markdown; charset=utf-8" } });
}
