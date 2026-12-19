# dbreak.breakfastz.dev

The DBreak landing page: one static page, Astro, no requests to other sites,
no analytics beacon. The only script is a few lines inline for the light /
dark compare slider (its hash goes into the CSP at build time); row picking
and the page's Light / Dark switch are CSS only.

```sh
npm install
npm run dev      # http://localhost:4321
npm run build    # dist/ + scripts/check.mjs (external loads, first view ≤ 300 KB,
                 # JetBrains disclaimer = README, CSP hashes of the inline scripts)
npm run og       # regenerate public/og.png after changing the pitch
```

Rules
- Every claim maps to a shipped line in `../README.md` or `../docs/*.md`.
  No audit log / per-client token wording until those ship.
- Images are the demo-mode screenshots in `../docs/screenshots/` (dark) and
  their light twins in `src/shots/light/` (same demo modes, `DBREAK_THEME=dbreak-light`,
  see the README there), resized to webp at build time.
- Fonts: Latin woff2 subsets of `../assets/fonts/` in `public/fonts/` (OFL).
- Download buttons point at `releases/latest/download/<fixed name>`; the
  release must keep these names: `DBreak-macos-universal.dmg`,
  `DBreak-linux-x86_64.AppImage`, `DBreak-linux-x86_64.tar.gz`,
  `DBreak-windows-x64.zip`, `SHA256SUMS`.

Deploy (Cloudflare Pages, Git integration): root directory `site`, build
command `npm run build`, output `dist`, custom domain
`dbreak.breakfastz.dev`. Goes live on the day v0.1.0 is released.

## Launch day (v0.1.0, decision D11)

Not before the release: the download links 404 until the assets exist.

1. Push the tag `v0.1.0` → `release.yml` opens a draft release with the fixed asset names + `SHA256SUMS` → Publish it;
   open `https://github.com/dolphinep/dbreak/releases/latest/download/DBreak-macos-universal.dmg`.
2. Make the repo public (every GitHub link on the page needs it).
3. Cloudflare Workers → Create → Import a repository: this repo, project
   name `dbreak`, root directory `site`, build command `npm run build`,
   deploy command `npx wrangler deploy` (reads `site/wrangler.jsonc`: static
   assets from `dist`), variable `NODE_VERSION=22` → Settings → Domains &
   Routes → custom domain `dbreak.breakfastz.dev`. (Pages works too: root
   `site`, build `npm run build`, output `dist`.)
4. Check `/_headers` came through (`curl -sI https://dbreak.breakfastz.dev | grep -i content-security`)
   and the OG card in X / LINE / Discord.
5. `gh repo edit dolphinep/dbreak --homepage https://dbreak.breakfastz.dev`.
6. Hub card `hub/src/content/episodes/ep009.yaml` (`status: live`, `url:` this page,
   `repo:` the GitHub repo, cover in `src/assets/episodes/ep009.png`).
