// @ts-check
import { defineConfig } from "astro/config";

// One static page on Cloudflare Pages (build command `bun run build`,
// root directory `site`, output `dist`).
export default defineConfig({
  site: "https://dbreak.breakfastz.dev",
  output: "static",
  compressHTML: false,
  build: { inlineStylesheets: "always" },
  image: { service: { entrypoint: "astro/assets/services/sharp" } },
  vite: { server: { fs: { allow: [".."] } } },
});
