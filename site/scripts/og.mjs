// Writes public/og.png (1200×630) from docs/logo-mark.svg and the pitch.
// Text sits in the centre so X / LINE / Discord crops keep it. Run with
// `bun run og` after changing the pitch; the PNG is committed.
import sharp from "sharp";
import { readFileSync } from "node:fs";

const mark = readFileSync("../docs/logo-mark.svg");
const W = 1200, H = 630;
// Wordmark A (decision D16): lowercase mono "dbreak" + yolk caret, tagline as
// SQL comments, on white. Menlo stands in for JetBrains Mono (sharp/librsvg
// cannot load the site's web fonts).
const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}">
  <rect width="100%" height="100%" fill="#ffffff"/>
  <rect x="0" y="0" width="${W}" height="8" fill="#d9651f"/>
  <text x="300" y="268" font-family="Menlo, monospace" font-size="104" font-weight="500" letter-spacing="-4" fill="#1f2328">dbreak</text>
  <rect x="672" y="190" width="44" height="92" fill="#d9651f"/>
  <text x="140" y="360" font-family="Menlo, monospace" font-size="30" fill="#8c959f">-- open source, no telemetry</text>
  <text x="140" y="404" font-family="Menlo, monospace" font-size="30" fill="#8c959f">-- any MCP agent, safely</text>
  <text x="140" y="470" xml:space="preserve" font-family="Menlo, monospace" font-size="32"><tspan fill="#2f5bea">design</tspan><tspan fill="#59636e"> → </tspan><tspan fill="#d9651f">apply</tspan><tspan fill="#59636e"> → </tspan><tspan fill="#2f5bea">changes</tspan></text>
  <text x="140" y="560" font-family="Helvetica Neue, Arial, sans-serif" font-size="26" fill="#59636e">Open-source database IDE for PostgreSQL, MySQL, SQLite, DuckDB</text>
</svg>`;
const logo = await sharp(mark).resize(140, 140).png().toBuffer();
await sharp(Buffer.from(svg))
  .composite([{ input: logo, top: 150, left: 140 }])
  .png({ compressionLevel: 9 })
  .toFile("public/og.png");
console.log("wrote public/og.png");
