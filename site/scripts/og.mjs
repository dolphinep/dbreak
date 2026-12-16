// Writes public/og.png (1200×630) from docs/logo-mark.svg and the pitch.
// Text sits in the centre so X / LINE / Discord crops keep it. Run with
// `bun run og` after changing the pitch; the PNG is committed.
import sharp from "sharp";
import { readFileSync } from "node:fs";

const mark = readFileSync("../docs/logo-mark.svg");
const W = 1200, H = 630;
const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}">
  <rect width="100%" height="100%" fill="#0f1729"/>
  <rect x="0" y="${H - 10}" width="${W}" height="10" fill="#ffa94d"/>
  <text x="600" y="330" text-anchor="middle" font-family="Helvetica Neue, Arial, sans-serif" font-size="92" font-weight="800" fill="#eef1f7">DBreak</text>
  <text x="600" y="405" text-anchor="middle" font-family="Helvetica Neue, Arial, sans-serif" font-size="36" font-weight="600" fill="#f2df8e">Open-source database IDE</text>
  <text x="600" y="455" text-anchor="middle" font-family="Helvetica Neue, Arial, sans-serif" font-size="36" font-weight="600" fill="#f2df8e">with an MCP server you can trust</text>
  <text x="600" y="540" text-anchor="middle" font-family="Menlo, monospace" font-size="24" fill="#a9b4c9">PostgreSQL · MySQL · SQLite · DuckDB  ·  dbreak.breakfastz.dev</text>
</svg>`;
const logo = await sharp(mark).resize(150, 150).png().toBuffer();
await sharp(Buffer.from(svg))
  .composite([{ input: logo, top: 105, left: (W - 150) / 2 }])
  .png({ compressionLevel: 9 })
  .toFile("public/og.png");
console.log("wrote public/og.png");
