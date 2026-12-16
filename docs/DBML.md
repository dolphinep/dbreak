# DBML in DBreak (ERD as code)

ERD Design mode can be written as [DBML](https://dbml.dbdiagram.io/docs/), the
text format of dbdiagram.io. The parser, printer and mapping are our own
(`crates/dbreak-erd/src/erd/dbml/`), written from the public docs; no third-party
DBML code is used.

Open it with **`</> Code`** in the Design toolbar (⌥⌘E, `erd.code_pane`). The
code and the diagram are two views of one design:

- Typing re-parses 150 ms after the last key. A clean parse replaces the
  design (one undo step); the diagram, Pending DDL and design lint follow.
- An edit on the canvas, in the side pane or by undo / redo rewrites only the
  statements it touched. Comments, blank lines and the order of everything
  else stay as you wrote them.
- While the code has errors the diagram keeps the last good design. Edits
  made on the canvas meanwhile show a banner; *Replace code with the diagram*
  prints the design again (comments are lost).
- Errors: red squiggle, a dot in the gutter, the message at the line end and
  a `DBML Ln N` row in the Problems tab (click = caret on the line).
  Warnings are yellow and do not block.
- The caret in a `Table` block selects and centres its card, in a `Ref` it
  selects the line; clicking a card or a line moves the code to its block.
- ⌃Space (or typing) suggests statements, settings, column types, enum names
  and `table.column` targets.

Files: `<workspace>/erd/<name>.dbml` is written next to `<name>.design.json`
on every save. When a design is opened the `.dbml` wins (the JSON keeps card
positions, ids and what the design was seeded from). The `⋯` menu has
*Import .dbml…*, *Export .dbml…*, *Copy as DBML*, *Copy as Mermaid
erDiagram*, *Save Mermaid .mmd…* and *Export SVG / PNG*; dropping a `.dbml`
file on the ERD tab imports it.

## Supported grammar

| DBML | Supported | Notes |
|---|---|---|
| `// line` and `/* block */` comments | yes | kept by the patching printer |
| `Project name { database_type: '…' Note: '…' }` | parsed, kept | not mapped (the engine comes from the data source) |
| `Table schema.name as alias [headercolor: #hex, note: '…'] { … }` | yes | alias usable in refs; `headercolor` tints the card header |
| column `name type [pk, increment, not null, null, unique, default: …, note: '…', ref: …, check: \`…\`]` | yes | `primary key` = `pk`; multi-word types in `"…"`; `type(n,m)` |
| default values | yes | `'text'`, numbers, `true` / `false` / `null`, `` `expression` `` |
| `indexes { col  (a, b) [pk]  (a, b) [unique, name: '…']  \`expr\` }` | yes | expression indexes: warning, stay in the code, no DDL |
| `checks { \`expr\` [name: '…'] }` and column `check:` | yes | |
| `Note: '…'` / `Note { '''…''' }` in a table | yes | table comment |
| `Ref name: a.x > b.y [delete: cascade, update: no action]` | yes | `>` many-to-one, `<` one-to-many, `-` one-to-one, `<>` many-to-many |
| `Ref { a.x > b.y }` (long form), composite `a.(x, y) > b.(x, y)` | yes | |
| inline `[ref: > b.y]` | yes | printed inline when the FK has no actions and the default name |
| `Enum schema.name { value [note: '…'] }` | yes | node on the canvas, dotted link to columns of that type |
| `TableGroup name [color: #hex, note: '…'] { tables }` | yes | labelled region behind its tables |
| `Note name [color: #hex] { '…' }` (sticky note) | yes | note node on the canvas |
| `TablePartial name { … }` and `~partial` in a table | yes | columns, indexes and settings merged; local columns win |
| `records { … }` / `Records t(cols) { … }` | parsed, kept | sample data is not part of the design |
| `---` front matter | skipped | |
| ``` `a``b` ``` (doubled backtick inside an expression) | yes, **DBreak extension** | one literal backtick (for example MySQL defaults like ``(`a` + 1)``); DBML itself has no escape there, so dbdiagram.io may reject such a line |
| `'…'` escapes `\\` `\'` `\n` `\t`; `"…"` names with the same escapes | yes | the printer writes a comment as `'''…'''` only when that form reads back exactly (no `'''` inside, nothing the indentation rule would change), else as `'…'` with `\n`; `\'''` inside `'''…'''` is not an escape |
| anything else at statement level | warning | kept as text, not mapped |

Names: a reference to an unknown table or column is an error with a
*did you mean …?* suggestion. A table that disappears while a new one with
at least 80 % of its column names appears is a **rename** (so Pending DDL
says `RENAME`, not drop + create); a column that keeps its place and type
under a new name is a column rename.

## Mapping to SQL per dialect

| DBML | PostgreSQL | MySQL / MariaDB | SQLite |
|---|---|---|---|
| `[pk]` on one column | `PRIMARY KEY` | `PRIMARY KEY` | `PRIMARY KEY` |
| `(a, b) [pk]` in `indexes` | `PRIMARY KEY (a, b)` | same | same |
| `[increment]` | `serial` / identity (`nextval` default) | `AUTO_INCREMENT` | `INTEGER PRIMARY KEY` (rowid) |
| `[not null]` / `[null]` | `NOT NULL` / nullable | same | same |
| `[unique]` | `UNIQUE` | `UNIQUE` | `UNIQUE` |
| `[default: …]` | `DEFAULT …` | `DEFAULT …` | `DEFAULT …` |
| `[note: '…']`, table `Note` | `COMMENT ON …` | `COMMENT '…'` | not written (no comments) |
| `[check: \`…\`]`, `checks { }` | `CHECK (…)` | `CHECK (…)` (8.0.16+) | `CHECK (…)` |
| `(a, b) [unique, name: 'x']` | `CREATE UNIQUE INDEX x …` | same | same |
| `Ref … > …` | `FOREIGN KEY … REFERENCES …` | same | same (table rebuild note when altering) |
| `[delete: cascade]` etc. | `ON DELETE CASCADE` | same | same |
| `-` one-to-one | FK + `UNIQUE` on the child columns | same | same |
| `<>` many-to-many | a junction table with two FKs (`nm` in the design, printed back as one `<>` line) | same | same |
| `Enum status { … }` | `CREATE TYPE status AS ENUM (…)`; new values `ALTER TYPE … ADD VALUE` | inline `enum('a', 'b')` on the column | `text` + `CHECK (col IN ('a', 'b'))` |
| `headercolor`, `TableGroup`, sticky `Note`, positions | — (diagram only) | — | — |

Live enum types are read from the data source, so an `Enum` that already
exists in PostgreSQL is not created again.

## Mermaid

*Copy as Mermaid erDiagram* / *Save Mermaid .mmd…* write an `erDiagram`
with every table (columns with `PK` / `FK` / `UK` markers) and one
relationship per FK (`parent ||--o{ child : "fk_name"`: `||` / `|o` on
the parent side by whether the FK is required, `o{` / `|{` for 1:N and
`o|` / `||` for 1:1 on the child side). Groups, notes and enums are left out (Mermaid has no syntax
for them).

## Limits

- Orthogonal (right-angle) line routing is not done yet; lines are curves.
- Project settings, `records` and expression indexes are kept in the text
  but are not part of the design.
- A canvas edit made while the code has errors is not written into the code
  until you fix the errors or press *Replace code with the diagram*.
