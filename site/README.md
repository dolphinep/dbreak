# dbreak.breakfastz.dev

The DBreak landing page: one static page, Astro, no JavaScript shipped, no
requests to other sites, no analytics beacon.

```sh
npm install
npm run dev      # http://localhost:4321
npm run build    # dist/ + scripts/check.mjs (external loads, weight ≤ 300 KB,
                 # JetBrains disclaimer = README, CSP hash for the JSON-LD)
npm run og       # regenerate public/og.png after changing the pitch
```

Rules
- Every claim maps to a shipped line in `../README.md` or `../docs/*.md`.
  No audit log / per-client token wording until those ship.
- Images are the demo-mode screenshots in `../docs/screenshots/`, resized to
  webp at build time.
- Download buttons point at `releases/latest/download/<fixed name>`; the
  release must keep these names: `DBreak-macos-universal.dmg`,
  `DBreak-linux-x86_64.AppImage`, `DBreak-linux-x86_64.tar.gz`,
  `DBreak-windows-x64.zip`, `SHA256SUMS`.

Deploy (Cloudflare Pages, Git integration): root directory `site`, build
command `npm run build`, output `dist`, custom domain
`dbreak.breakfastz.dev`. Goes live on the day v0.1.0 is released.
