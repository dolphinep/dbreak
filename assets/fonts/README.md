# Bundled fonts

All SIL Open Font License 1.1; the licence texts are next to the files.
Every font is embedded in the binary (`crates/dbreak/src/ui/fonts.rs`).

| File | Use | Source | Licence | Changes |
|---|---|---|---|---|
| `Inter-Regular.ttf`, `Inter-SemiBold.ttf` | UI face "Inter"; fallback for key symbols (⌘ ⌥ ⇧ ↵) under the other UI faces | rsms/inter | `OFL-Inter.txt` (no Reserved Font Name) | subset with fontTools to drop U+E000–F8FF (they hid Phosphor icons) |
| `IBMPlexSans-Regular.ttf`, `IBMPlexSans-SemiBold.ttf` | UI face "IBM Plex Sans" (default since X6b) | IBM/plex `packages/plex-sans/fonts/complete/ttf/` | `OFL-IBM-Plex.txt` (Reserved Font Name "Plex") | none (unmodified upstream files) |
| `SourceSans3-Regular.ttf`, `SourceSans3-Semibold.ttf` | UI face "Source Sans 3" | adobe-fonts/source-sans `release/TTF/` | `OFL-Source-Sans-3.txt` (Reserved Font Name "Source") | none (unmodified upstream files) |
| `IBMPlexMono-Regular.ttf` | editor, grid values, terminal | IBM/plex | `OFL-IBM-Plex.txt` | none |
| `IBMPlexSansThaiLooped-Regular.ttf` | Thai fallback of every family | IBM/plex | `OFL-IBM-Plex.txt` | none |

IBM Plex and Source Sans 3 carry Reserved Font Names, so they are shipped
exactly as published (a modified copy would have to be renamed). IBM Plex
Sans maps four private-use codepoints; one (U+ECE0) is a Phosphor icon
(`DOT_OUTLINE`), which the app therefore does not use — a unit test in
`ui/fonts.rs` scans the sources for icons on those codepoints.

Phosphor (icons) comes from the `egui-phosphor` crate (MIT).
