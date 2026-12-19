## What and why

<!-- What changes, and the problem it solves. Link the issue: "Closes #123". -->

## Checklist

- [ ] `cargo xtask check` passes (or `cargo test -p <crate>` for a pure-crate change, and CI is green)
- [ ] UI change: a screenshot from a demo mode (`cargo xtask shots --run <mode>`), not a hand-cropped one
- [ ] Docs / CHANGELOG updated where behaviour changed
- [ ] New SQL that DBreak builds is listed in `docs/SAFETY.md`
- [ ] No code or text copied from JetBrains products or from AGPL / GPL projects (DrawDB, ChartDB, pgModeler, DBDelve); no passwords, tokens or home paths in the diff
