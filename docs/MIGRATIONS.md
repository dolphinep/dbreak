# Migrations in the ERD

DBreak can read SQL into an ERD design: one file (`From SQL file…`) or a
whole migration folder (`Import migrations…`). The folder's migrations are
applied **in memory** to an empty design, one by one. A snapshot is kept
after every step, and a timeline lets you scrub through them. Nothing ever
runs on a database. A design made this way can then write the next
migration (`Export migration…`).

Where to find it (ERD tab → Design):

- `New… → From SQL file…` / `Import migrations…`, or the same two buttons
  on the empty Design page.
- Drop a folder (migrations) or a `.sql` file (one design) on the ERD tab.
- `⋯ → Export migration…`, `Snapshot`, `Compare with snapshot`.

## Supported tools

The tool is detected from the folder layout; the window lets you override
it. Detection tries the tools in the order of this table.

| Tool | Layout | Order | Down |
|---|---|---|---|
| Prisma | `<ts>_name/migration.sql` (+ `migration_lock.toml`) | timestamp | — |
| diesel | `<YYYY-MM-DD-HHMMSS>_name/up.sql` + `down.sql` | timestamp | `down.sql`, checked |
| Flyway | `V<version>__desc.sql`, `U<version>__desc.sql`, `R__desc.sql` | version parts (`1.10` > `1.9`), repeatables last | `U` files |
| Liquibase | formatted SQL: `-- liquibase formatted sql`, `--changeset author:id`, `--rollback …` | file order, then changeset order | rollback lines |
| dbmate | `<version>_name.sql` with `-- migrate:up` / `-- migrate:down` | version | down section, checked |
| golang-migrate | `<version>_name.up.sql` + `.down.sql` | version | `.down.sql`, checked |
| sqlx | `<timestamp>_name.sql` or `.up.sql` / `.down.sql` | timestamp | `.down.sql` |
| plain | any `.sql` files | natural file order | — |

Folders are read up to six levels deep. Hidden folders, `node_modules` and
`target` are skipped. Two migrations with the same version are an error.
A date is shown for timestamp versions: 14 digits, or 10-digit Unix time.

**Down check** (golang-migrate, diesel, dbmate). Applying the up and then
the down must give the design you had before the up. Anything left over is
a warning on that step, for example `column orders.note remains` or
`enum order_status remains`.

## Dialects

Statements are split with DBreak's own splitter, so `$$` bodies and
`DELIMITER` blocks stay in one piece. Each statement is then parsed on its
own with [`sqlparser`](https://crates.io/crates/sqlparser) 0.64
(Apache-2.0), using the PostgreSQL, MySQL or SQLite dialect. One bad
statement costs one warning, and the rest of the file still applies.

The dialect comes from Prisma's `migration_lock.toml` provider when there
is one. Otherwise it is guessed from the SQL:

- PostgreSQL: `serial`, `::`, `$$`, `jsonb`, `timestamptz`, `CREATE TYPE`
- MySQL: backticks, `AUTO_INCREMENT`, `ENGINE=`, `UNSIGNED`
- SQLite: `AUTOINCREMENT`, `PRAGMA`, `WITHOUT ROWID`

You can override it in the window.

| | PostgreSQL | MySQL | SQLite |
|---|---|---|---|
| Names | unquoted names fold to lower case | case-insensitive lookups | case-insensitive lookups |
| Auto ids | `serial`, `bigserial`, `GENERATED … AS IDENTITY`, `ADD GENERATED … AS IDENTITY` (pg_dump) | `AUTO_INCREMENT` | `INTEGER PRIMARY KEY` (rowid alias), `AUTOINCREMENT` |
| Enums | `CREATE TYPE … AS ENUM`, `ALTER TYPE … ADD / RENAME VALUE` | `enum(…)` column types | — |
| Default constraint names | `t_pkey`, `t_col_key`, `t_col_fkey`, `t_cols_idx` | `PRIMARY`, the column name, `t_ibfk_N` | — |

What is applied:

- `CREATE TABLE`, including PK, UNIQUE, NOT NULL, DEFAULT, CHECK, COMMENT,
  and inline or table-level FKs with their actions. An FK that points
  forward is resolved once its table exists.
- `CREATE [UNIQUE] INDEX`.
- `ALTER TABLE`:
  - add, drop, rename or alter a column; MySQL `MODIFY` and `CHANGE`
  - add, drop or rename a constraint
  - drop the primary key, a foreign key or an index
  - rename the table
- `DROP TABLE`, `DROP INDEX` and `DROP TYPE`.
- `RENAME TABLE`.
- `COMMENT ON`.
- `CREATE SCHEMA`.

## What is ignored (and said so)

- **Data statements**, counted as "data statements ignored": `INSERT`,
  `UPDATE`, `DELETE`, `COPY` (its `FROM stdin` data is blanked out first),
  `SELECT`, `SET`, `GRANT`, `ALTER … OWNER`, `CREATE` / `ALTER` /
  `DROP SEQUENCE`, `CREATE EXTENSION`, transaction control, and psql `\`
  meta-commands.
- **Not part of the design**, each one a warning: views, functions,
  triggers, and any other statement DBreak does not model (for example
  "CREATE POLICY skipped (not part of the design)").
- **Procedural code**, a warning: `DO $$ … $$` blocks.
- **Parse errors** in schema statements are errors on that file, with line
  numbers. In the window, a failed file can be skipped; the migrations after
  it then apply to the step before.

Known `sqlparser` gaps:

| Statement | What DBreak does |
|---|---|
| `ALTER SEQUENCE … OWNED BY` | ignored as data |
| `ADD GENERATED … AS IDENTITY (SEQUENCE NAME …)` | retried without the options |
| SQLite `PRAGMA x = on` | ignored |
| `DO` blocks | skipped with a warning |

## Export migration

The new migration's contents:

- **Up:** this design against the folder's HEAD (opened from a timeline),
  or against the live schema (the Pending DDL) when there is no timeline.
- **Down:** the reverse diff. HEAD is the target, and its names are mapped
  through the design's stable ids, so renames, drops and re-adds all revert.
  A step that cannot be derived, such as a table rebuild on SQLite, is
  written as `-- TODO:` lines that give the reason.
- **Version:**

  | Tool | Next version |
  |---|---|
  | golang-migrate, dbmate, plain | the next number, zero-padded like the last one |
  | Flyway | `V1.3` after `V1.2` |
  | sqlx, Prisma | a timestamp |
  | diesel | `YYYY-MM-DD-HHMMSS_name/` |
  | Liquibase | a new changeset with `--rollback` lines |

Existing files are never overwritten. The new file becomes the last step of
the open timeline.

`export_then_reimport_gives_the_edited_design` tests the round trip:
1. Edit HEAD.
2. Export a golang-migrate migration.
3. Re-import the folder. The diff against the edited design is empty, and
   the generated down passes the down check.

## Snapshots

`⋯ → Snapshot` saves a timestamped copy of the design to
`<workspace>/erd/<design>.snapshots/<YYYYmmdd-HHMMSS>_<label>.design.json`.
`Compare with snapshot` opens the schema-compare tab with the design on the
left and the snapshot on the right.

## Timeline keys

| Key | Action |
|---|---|
| ⌥← / ⌥→ | previous / next step |
| ⌥P | play / pause (one step every 0.8 s) |

You can rebind them in the Keymap window. Every step before HEAD is
read-only: edits are dropped, nothing is autosaved, and Apply is refused.
Highlights:

- a green outline marks a table the step added
- a yellow outline marks a table it changed
- a tint marks each added or changed column
- a dashed ghost marks where a dropped table was
