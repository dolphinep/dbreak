// Post-build checks from the landing-page acceptance list:
// no request to another site, page weight under budget, the one-liner and
// the JetBrains disclaimer match README.md, and the CSP hash of the JSON-LD
// block is written into dist/_headers.
import { existsSync, readFileSync, writeFileSync, statSync } from "node:fs";
import { createHash } from "node:crypto";

const html = readFileSync("dist/index.html", "utf8");
const fail = (m) => { console.error(`check: ${m}`); process.exitCode = 1; };

// Anything the browser loads by itself (src=, <link href>, url()) must be same-origin.
const loads = [...html.matchAll(/\s(?:src|srcset)="([^"]+)"/g), ...html.matchAll(/<link[^>]+href="([^"]+)"/g)]
  .flatMap((m) => m[1].split(",").map((s) => s.trim().split(/\s+/)[0]))
  .filter((u) => /^(https?:)?\/\//.test(u) && !u.startsWith("https://dbreak.breakfastz.dev/"));
if (loads.length) fail(`external loads: ${loads.join(", ")}`);
if (/url\(\s*['"]?(https?:)?\/\//.test(html)) fail("external url() in CSS");

// Weight of the first view: HTML + fonts + per eager <img> the largest srcset
// candidate (what a 2x desktop screen loads; `src` is only the full-size
// fallback). Lazy images (the other rows of the result grid, the dark half of
// each compare) load only when shown.
let bytes = Buffer.byteLength(html);
for (const [, f] of html.matchAll(/<link rel="preload" href="(\/fonts\/[^"]+)"/g)) bytes += statSync(`dist${f}`).size;
for (const [tag] of html.matchAll(/<img[^>]*>/g)) {
  if (/loading="lazy"/.test(tag)) continue;
  const set = tag.match(/srcset="([^"]+)"/);
  const pick = set
    ? set[1].split(",").map((c) => c.trim().split(/\s+/)).sort((a, b) => parseInt(b[1]) - parseInt(a[1]))[0][0]
    : tag.match(/src="([^"]+)"/)?.[1];
  if (pick?.startsWith("/")) bytes += statSync(`dist${pick}`).size;
}
const kb = Math.round(bytes / 1024);
console.log(`check: first view ${kb} KB (html + preloaded fonts + eager images, largest srcset candidate each)`);
if (kb > 300) fail(`page is ${kb} KB, budget 300 KB`);

// Wording that must match README.md word for word.
// (Markdown emphasis and line breaks do not count, nor does the capital of
// a phrase inside a sentence.)
const plain = (s) => s.replace(/<[^>]+>|[*_`]|^> ?/gm, "").replace(/\s+/g, " ").toLowerCase();
const readme = plain(readFileSync("../README.md", "utf8"));
const disclaimer = "DBreak is not affiliated with or endorsed by JetBrains. DataGrip is a trademark of JetBrains s.r.o. No JetBrains code, assets or text are included.";
if (!readme.includes(plain(disclaimer))) fail("JetBrains disclaimer drifted from README.md");
if (!html.replace(/\s+/g, " ").includes(disclaimer)) fail("JetBrains disclaimer missing from the page");
const pitch = "An open-source database IDE with an MCP server you can trust with real databases.";
const sub = "Agents read what you allow and only propose changes. You click Apply";
if (!readme.includes(plain(pitch))) fail("one-liner drifted from README.md");
if (!html.includes(pitch) || !html.includes(sub)) fail("one-liner missing from the page");

// CSP: allow exactly the inline scripts on the page (JSON-LD + the compare slider).
if (!/<script type="application\/ld\+json">/.test(html)) fail("JSON-LD block missing");
const scripts = [...html.matchAll(/<script(?![^>]*\ssrc=)[^>]*>([\s\S]*?)<\/script>/g)].map((m) => m[1]);
const hashes = scripts.map((s) => `'sha256-${createHash("sha256").update(s).digest("base64")}'`).join(" ");
const h = readFileSync("dist/_headers", "utf8");
if (!h.includes("'sha256-JSONLD'")) fail("no place for the script hashes in _headers");
writeFileSync("dist/_headers", h.replace("'sha256-JSONLD'", hashes));

// Links into the repository must name files that exist.
for (const [, f] of html.matchAll(/href="https:\/\/github\.com\/dolphinep\/dbreak\/blob\/main\/([^"#]+)/g))
  if (!existsSync(`../${f}`)) fail(`link to a missing file: ${f}`);
if (!existsSync("dist/404.html")) fail("404.html missing (wrangler.jsonc serves it)");
if (process.exitCode) process.exit(1);
console.log("check: ok");
