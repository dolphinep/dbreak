# Bundled fonts

All SIL Open Font License 1.1; the licence texts are next to the files.
Every font is embedded in the binary (`crates/dbreak-ui/src/ui/fonts.rs`).

| File | Use | Source | Licence | Changes |
|---|---|---|---|---|
| `Inter-Regular.ttf`, `Inter-SemiBold.ttf` | UI face "Inter"; fallback for key symbols (⌘ ⌥ ⇧ ↵) under the other UI faces | rsms/inter | `OFL-Inter.txt` (no Reserved Font Name) | subset with fontTools to drop U+E000–F8FF (they hid Phosphor icons) |
| `IBMPlexSans-Regular.ttf`, `IBMPlexSans-SemiBold.ttf` | UI face "IBM Plex Sans" (default since X6b) | IBM/plex `packages/plex-sans/fonts/complete/ttf/` | `OFL-IBM-Plex.txt` (Reserved Font Name "Plex") | none (unmodified upstream files) |
| `SourceSans3-Regular.ttf`, `SourceSans3-Semibold.ttf` | UI face "Source Sans 3" | adobe-fonts/source-sans `release/TTF/` | `OFL-Source-Sans-3.txt` (Reserved Font Name "Source") | none (unmodified upstream files) |
| `IBMPlexMono-Regular.ttf` | editor, grid values, terminal | IBM/plex | `OFL-IBM-Plex.txt` | none |
| `IBMPlexSansThaiLooped-Regular.ttf` | Thai fallback of every family (unless the UI face is Anuphan) | IBM/plex | `OFL-IBM-Plex.txt` | none |
| `Geist-Regular.ttf`, `Geist-SemiBold.ttf` | UI face "Geist" (X15) | vercel/geist-font release 1.10.0, `Geist/ttf/` | `OFL-Geist.txt` (no Reserved Font Name) | none (unmodified upstream files) |
| `Anuphan-Regular.ttf`, `Anuphan-SemiBold.ttf` | UI face "Anuphan" (X15); also the Thai of every family when it is the UI face | googlefonts/Anuphan commit `a8ee844`, `Fonts/TTF/` — the commit google/fonts records; google/fonts itself ships only the variable `Anuphan[wght].ttf` | `OFL-Anuphan.txt` (no Reserved Font Name) | none (unmodified upstream static files) |
| `JetBrainsMono-Regular.ttf`, `JetBrainsMono-Medium.ttf` | editor faces "JetBrains Mono" / "JetBrains Mono Medium" (X15) | JetBrains/JetBrainsMono release 2.304, `fonts/ttf/` | `OFL-JetBrains-Mono.txt` (no Reserved Font Name) | subset to drop the Powerline glyphs U+E0A0–E0A2, U+E0B0–E0B3 (they hid Phosphor icons), see below |
| `GeistMono-Regular.ttf` | editor face "Geist Mono" (X15) | vercel/geist-font release 1.10.0, `GeistMono/ttf/` | `OFL-Geist.txt` | none (unmodified upstream file) |

IBM Plex and Source Sans 3 carry Reserved Font Names, so they are shipped
exactly as published (a modified copy would have to be renamed). A face
comes first in its font family, so a private-use codepoint it maps hides
the Phosphor icon on the same codepoint. IBM Plex Sans and Anuphan map
U+ECE0, which is a Phosphor icon (`DOT_OUTLINE`) the app therefore does not
use; Geist maps U+F8FF and the Thai fallback U+EC00–EC12. A unit test in
`ui/fonts.rs` reads the private-use codepoints of every bundled file and
scans the sources for icons on them; another pins that list.

The subset files (Inter, JetBrains Mono) keep every glyph, feature and
name, only the private-use codepoints leave the cmap. With fontTools 4.x:

```sh
pyftsubset JetBrainsMono-Regular.ttf \
  --unicodes="U+0000-DFFF,U+F900-10FFFF" --layout-features='*' \
  --name-IDs='*' --name-languages='*' --name-legacy \
  --notdef-glyph --notdef-outline --recommended-glyphs --legacy-kern \
  --output-file=out/JetBrainsMono-Regular.ttf
```

(The OFL allows a modified copy under the same name when the font has no
Reserved Font Name; JetBrains Mono and Inter have none.)

A file of your own (Settings → Appearance → UI font / Editor font →
Custom file…) is read at start and when picked; it is not copied here.

Phosphor (icons) comes from the `egui-phosphor` crate (MIT).
