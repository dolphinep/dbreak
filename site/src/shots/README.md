Landing-page screenshots, 2x, from the app's demo modes (never hand-edited),
stored as webp (quality 92) and resized again at build time. Re-shoot with
the demo databases up (`demo/up.sh`), from the repo root:

```sh
DBREAK_THEME=dbreak-light cargo xtask shots --duckdb --out /tmp/light --run \
  proposal-preview access-modes settings-privacy layout duckdb-file \
  design-code structure explain-graph assistant-cli
DBREAK_THEME=dbreak-dark  cargo xtask shots --bin target/release/dbreak --out /tmp/dark --run …
```

then convert each PNG to `light/<shot>.webp` / `dark/<shot>.webp`. Both themes
of a shot must be the same size (the page overlays them for the slider).
