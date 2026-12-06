# Snippets and postfix completions

Snippets are short prefixes that expand into SQL (or DBML) with placeholders.
They show up in the normal suggestion popup with a `snippet` tag; pick one with
Enter / Tab, or type the whole prefix and press Tab. Tab then walks the
placeholders, Shift+Tab goes back, Esc leaves them.

## Where they come from

Three layers, merged in this order (a later layer wins when the prefix and the
scope are the same; new prefixes are added):

1. **Built-ins** (below).
2. **Your file** `~/.config/dbreak/snippets.toml`, shared by every workspace.
   DBreak writes a commented template there the first time it starts and the
   file is missing. Demo and screenshot runs never read or write it.
3. **The workspace file** `<workspace>/snippets.toml` (the older `abbr` /
   `text` format from V3). It still works and is read as `sql` snippets.

The files are read at start and when you switch workspaces.

## Format

```toml
[[snippet]]
prefix = "selw"
body = "select * from ${1:table} where ${2:condition}$0"
description = "select with a condition"
scope = "sql"          # "sql" (consoles, default) or "dbml" (ERD code pane)
```

Placeholders:

| Text | Meaning |
|---|---|
| `${1:table}` | stop 1, pre-filled with `table` (selected when you reach it) |
| `$1` | stop 1 with no default; the same number twice = typed once, filled in both places |
| `$0` | where the caret ends up after the last stop |

`\n` in the body is a new line; indentation is kept as written.

## Built-ins

| Prefix | Scope | Expands to |
|---|---|---|
| `sel` | sql | `select * from ${1:table}` |
| `selw` | sql | `select * from ${1:table} where ${2:condition}` |
| `cnt` | sql | `select count(*) from ${1:table}` |
| `ins` | sql | `insert into ${1:table} (${2:columns}) values (${3:values})` |
| `upd` | sql | `update ${1:table} set ${2:column} = ${3:value} where ${4:condition}` |
| `del` | sql | `delete from ${1:table} where ${2:condition}` |
| `cte` | sql | `with ${1:name} as (select … from ${3:table}) select * from ${1:name}` |
| `join` / `lj` | sql | `[left] join ${1:table} ${2:t} on ${2:t}.${3:id} = ` (alias typed once) |
| `grp` | sql | count per value of a column, most common first |
| `case` | sql | `case when … then … else … end` |
| `ex` | sql | `exists (select 1 from … where …)` |
| `lim` | sql | `limit ${1:100}` |
| `tbl` | dbml | `Table ${1:name} { id integer [pk, increment] … }` |
| `ref` | dbml | `Ref: ${1:child}.${2:parent_id} > ${3:parent}.id` |
| `enum` | dbml | `enum ${1:name} { … }` |
| `note` | dbml | `Note: '…'` |
| `grp` | dbml | `TableGroup ${1:name} { … }` |

## Postfix completions

After a table or column name, type `.` and one of these words; the suggestion
replaces the name and the word.

| On | Postfix | Becomes |
|---|---|---|
| table | `.count` | `select count(*) from orders` |
| table | `.ins` | `insert into orders (…) values (…)` with one placeholder per column (identity / generated / defaulted keys left out) |
| table | `.desc` | the engine's describe: PostgreSQL `information_schema.columns`, MySQL `describe`, SQLite `pragma table_info` |
| column | `.in` | `o.status in (${1})` |
| column | `.null` / `.notnull` | `o.status is null` / `is not null` |
| column | `.like` | `o.status like '%${1}%'` |

A column keeps its `alias.` qualifier.

## Parse check (related)

Consoles also parse every finished statement in the background (400 ms after the
last edit) with `sqlparser` for the console's dialect and underline the token
where parsing stopped. It is advice only: Run is never blocked. Statements the
parser does not cover (psql meta-commands, `COPY … FROM stdin` data, `PRAGMA`,
`ALTER SEQUENCE`, `ANALYZE TABLE a, b` …) get a faint "unsupported by parser"
note instead of an error.
