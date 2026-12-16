// Post-build checks from the landing-page acceptance list:
// no request to another site, page weight under budget, the one-liner and
// the JetBrains disclaimer match README.md, and the CSP hash of the JSON-LD
// block is written into dist/_headers.
import { readFileSync, writeFileSync, statSync } from "node:fs";
import { createHash } from "node:crypto";

const html = readFileSync("dist/index.html", "utf8");
const fail = (m) => { console.error(`check: ${m}`); process.exitCode = 1; };

// Anything the browser loads by itself (src=, <link href>, url()) must be same-origin.
const loads = [...html.matchAll(/\s(?:src|srcset)="([^"]+)"/g), ...html.matchAll(/<link[^>]+href="([^"]+)"/g)]
  .flatMap((m) => m[1].split(",").map((s) => s.trim().split(/\s+/)[0]))
  .filter((u) => /^(https?:)?\/\//.test(u) && !u.startsWith("https://dbreak.breakfastz.dev/"));
if (loads.length) fail(`external loads: ${loads.join(", ")}`);
if (/url\(\s*['"]?(https?:)?\/\//.test(html)) fail("external url() in CSS");

// Weight: HTML + per <img> the largest srcset candidate (what a 2x desktop
// screen loads; `src` is only the full-size fallback for old browsers).
let bytes = Buffer.byteLength(html);
for (const [tag] of html.matchAll(/<img[^>]*>/g)) {
  const set = tag.match(/srcset="([^"]+)"/);
  const pick = set
    ? set[1].split(",").map((c) => c.trim().split(/\s+/)).sort((a, b) => parseInt(b[1]) - parseInt(a[1]))[0][0]
    : tag.match(/src="([^"]+)"/)?.[1];
  if (pick?.startsWith("/")) bytes += statSync(`dist${pick}`).size;
}
const kb = Math.round(bytes / 1024);
console.log(`check: page ${kb} KB (html + images, largest srcset candidate each)`);
if (kb > 300) fail(`page is ${kb} KB, budget 300 KB`);

// Wording that must match README.md word for word.
const readme = readFileSync("../README.md", "utf8").replace(/\s+/g, " ");
const disclaimer = "DBreak is not affiliated with or endorsed by JetBrains. DataGrip is a trademark of JetBrains s.r.o. No JetBrains code, assets or text are included.";
if (!readme.replace(/> /g, "").includes(disclaimer)) fail("JetBrains disclaimer drifted from README.md");
if (!html.replace(/\s+/g, " ").includes(disclaimer)) fail("JetBrains disclaimer missing from the page");
const pitch = "An open-source database IDE with an MCP server you can trust with real databases.";
const sub = "Agents read what you allow and only propose changes. You click Apply";
if (!readme.includes(pitch) || !readme.includes(sub)) fail("one-liner drifted from README.md");
if (!html.includes(pitch) || !html.includes(sub)) fail("one-liner missing from the page");

// CSP: allow exactly the inline JSON-LD block.
const ld = html.match(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/);
if (!ld) fail("JSON-LD block missing");
else {
  const hash = createHash("sha256").update(ld[1]).digest("base64");
  const h = readFileSync("dist/_headers", "utf8").replace("sha256-JSONLD", `sha256-${hash}`);
  writeFileSync("dist/_headers", h);
}
if (process.exitCode) process.exit(1);
console.log("check: ok");
