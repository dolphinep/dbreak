# DataFastz

A database IDE written in Rust, built as a learning project: we studied how
DataGrip behaves (clean-room, by observing the running product and reading its
shipped bytecode for *behaviour*, never copying code) and rebuilt the parts we
like one release at a time. Named after the channel, breakfastz.

> DataFastz is not affiliated with or endorsed by JetBrains. DataGrip is a
> trademark of JetBrains s.r.o. No JetBrains code, assets or text are included.

![DataFastz R1: schema tree, SQL console and a paged result grid](docs/screenshots/r1-console.png)

## Status — R1 "console"

- PostgreSQL only (more dialects planned)
- schema explorer: schemas → tables/views → columns (PK, type, nullability); double-click a table to open it
- SQL console with keyword highlighting; **Cmd/Ctrl+Enter** runs the statement under the caret, or every statement in the selection; `;` splitting understands strings, quoted identifiers, comments and `$$` bodies
- one result tab per statement, paged grid (default 500 rows a page, first/prev/next/last, `1-500 of 2,500`), numbers right-aligned, `<null>` distinct from empty strings, column types under the headers
- inline error panel (first 5 lines / 1,024 chars), output log with timings
- one connection per window, all requests queued on it; the UI never blocks

## Run

```sh
cargo run --release
```

Connection settings can be prefilled with the usual libpq variables; setting
`PGHOST` also connects at start:

```sh
PGHOST=localhost PGPORT=5432 PGUSER=me PGPASSWORD=secret PGDATABASE=mydb cargo run --release
```

Developer switches: `DATAFASTZ_AUTORUN=1` runs the console once after connecting,
`DATAFASTZ_SCREENSHOT=path.png` saves a frame once results arrive and quits
(used for the screenshots in `docs/`).

## Roadmap

| Release | Scope |
|---|---|
| R1 | connect, run, paged grid (this one) |
| R2 | data grid editing: staged cell edits, submit / revert, DELETE → UPDATE → INSERT, transactions |
| R3 | schema explorer with DDL and completion |
| R4 | sessions, query history, export, keymap |
| R5 | in-editor results, explain plan, more dialects, our own redesign |

## Fonts

Bundles IBM Plex Sans Thai Looped (SIL Open Font License 1.1,
`assets/fonts/OFL-IBM-Plex.txt`) so Thai text renders.

## License

MIT — see `LICENSE`.
