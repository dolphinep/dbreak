# DBreak devlog (DataFastz until 5 Dec 2026)

## X7 — workspace crates (Dec 2026)

The single `dbreak` crate became nine crates plus xtask. The import cycles
all went through `driver/`. Shared types (Engine, Column, Page, TableInfo …)
lived in `driver/mod.rs`, and the pure modules (view, export, plan, ddl,
suggest, the ERD) imported them, while the driver imported those modules
back. Moving the types to `model.rs` and the SQL dialects to `dialect/`
broke every cycle. After that, each crate was cut with `git mv` alone, and a
root `pub use` in each new `lib.rs` kept the old `crate::x` paths working, so
the move commits stayed pure renames. Most of the visibility churn landed in
the `app/mod.rs` split (6,495 → 1,328 lines). A script cut it into
`state/`, `views/` and `demo/`, and every item that crossed a file became
`pub(super)`. `#[path]` keeps the moved files direct children of `app`, so
none of them needed `pub(crate)`. The global keymap became an `Arc<Keymap>`
in the egui context, which touched about 110 call sites. One trap: calling
`keymap::of(ctx)` inside an `ctx.input(..)` closure deadlocks, so fetch the
keymap first. Compile times improved:
- clean `-p dbreak` + build: 20.5 → 7.2 s
- editing a view file: 1.9 s
- editing `core/sql.rs`: 5.0 s (was 3.4 s, because more crates rebuild below
  the bin)

Binaries grew a little:
- dist (fat LTO): 32.5 → 34.2 MB
- release (thin LTO): 51.4 → 59.5 MB

The likely cause is lost inlining or generic deduplication across crates,
which needs cargo-bloat to confirm. The pixel diff of all 83 demo shots
before and after showed only timing text changes.

## X6b — the owner's hand test (Dec 2026)

The owner used X6 for an afternoon and came back with six things, with a
screenshot of an explorer table tab (`menu`) and the console's Results pane
under it.

### What the owner saw, and what changed

1. **"Does Data | Structure deserve a whole row?"** No. It is now a compact
   icon + label toggle at the left of the grid toolbar row, before Reload;
   the Structure side draws the same toggle at the same spot in its own
   toolbar row, so it does not jump. Moving it in made the toolbar too wide
   at 1280 px (the `⋯` menu was cut off): the Grid / Record / Transposed /
   Chart labels now drop to icons when the labelled group does not fit next
   to the left group (measured, two widths remembered so it cannot flicker).
   ERD, Compare and Settings have no such extra row (checked).
2. **"The pager looks like it overlaps the panel below."** The body frame had
   no bottom margin and the dock split was a 1 px line, so the pager sat on
   the tool window's tab strip with no edge. The pager is now a fixed 34 px
   strip (surface fill, border above and below), 4 px above a visible 5 px
   split handle. At 1280 px `1–500 of 500+ ≈ 2,502 est.` and the `# count`
   chip ran into each other: the parts now give up space in a fixed order
   (estimate, page n of m, count label, chip labels, captions, Fetch more's
   label) computed from measured text widths (`pager_fit`, pure + tested),
   and the left and right sides are clipped to their own rects. Checked at
   1180 px with the new `DBREAK_WINDOW` switch.
3. **"Is there a better font? This one looks tall and squashed."** Inter has
   a big x-height and a tight 1.21 em line box; the grid mixes it with Plex
   Mono (1.3 em) and Thai from Plex Sans Thai Looped. egui 0.38 already puts
   fallback glyphs on the primary face's baseline, and the Thai ink fits
   every density (measured: about 0.15 em above and below the box), so the
   metric fix is small: grid rows are sized from the taller of the mono and
   UI line boxes, so text and number cells share one baseline, and a test
   lays out `ปั้นสิบนึ่ง ญู ปู่ กุ้ง` for every face × size 12–14 × density.
   The real fix is the face. Settings → Appearance → UI font: **IBM Plex
   Sans** (new default), Inter, Source Sans 3. Comparison on the same `menu`
   table (`x6b-font-inter.png`, `x6b-font-plex.png`, `x6b-font-source.png`):
   Plex Sans is drawn by the same hands as the Thai fallback and the mono
   face, so `เมนู 1100` reads as one word in one voice and the grid's text
   and number columns match; Inter looks taller and tighter next to Plex
   Mono; Source Sans 3 is lighter and smaller (scaled 1.06 to match) and reads
   well, but it is a different design from the Thai and mono faces. IBM Plex and Source Sans 3
   carry Reserved Font Names, so they ship as the upstream files, unmodified
   (no subsetting like Inter). Plex Sans maps four private-use codepoints;
   one is Phosphor's `DOT_OUTLINE`, which would have drawn Plex's glyph: the
   two status dots moved to `CIRCLE_DASHED` and a test scans the sources for
   icons on those codepoints. Inter stays last in each family because the
   other faces have no ⌘ ⌥ ⇧ ↵.
4. **"The SQL icon looks short and odd."** Phosphor's `FILE_SQL` writes
   "SQL" in small letters inside a page, so it reads shorter than the
   others. Queries is now `FILE_CODE`, and every activity bar icon goes
   through one helper that draws 20 px from a Phosphor-only family, centred
   by its ink rather than by the line box.
5. **"After choosing a theme, switching light/dark loses it."** Picks set
   `theme_dark` / `theme_light` only with Follow OS on, so the toggle went
   to the default pair. Every pick now sets the slot of its kind; the
   toggle flips between the two, and with Follow OS on it overrides the OS
   until the OS switches again (toast both ways). Pure transitions
   (`toggle_target`, `os_step`) are unit-tested.
6. **"The app asks for the keychain right at startup."** Sources
   auto-connect at start and `conn_info` read every password from the
   keychain; macOS asks again for every rebuilt binary. Now nothing reads the
   keychain at start. Each source has `Save in keychain | Ask each time |
   This session only`; older sources keep the keychain but it is read only
   when that source connects, once per session (a miss is not retried). Ask
   and session sources get a prompt on connect with "Remember for this
   session"; a rejected password is dropped. The keychain is written only on
   Save with "Save in keychain". The in-app MCP server used to read every
   password when it started (with the app): it now starts from memory and
   restarts when a source it lacked connects.

### Decisions

- The font is an Appearance setting, not part of a theme file: themes are
  colours, and a theme from VS Code has no say in our Thai fallback.
- `password_mode` missing = keychain, so no existing workspace changes
  behaviour, only timing; new sources default to Ask.
- The Follow OS override is not saved: after a restart the OS wins again.

## X6 — editor + data, round 2 (Dec 2026)

Goal: the daily-use gaps left after X1 — see a typo before running it,
type less, read a plan without squinting at a table, and fill a fresh
schema with believable rows.

Commits (code repo):
- parse errors + snippets: `1a76a72`
- Structure tab, explorer extras, Copy as: `cc7be39`
- explain graph + compare plans: `847c7fc`
- fetch more, distinct values, data generator: `659081f`
- docs: this one

### Parse check: advisory, never a gate

`sqlparser` 0.64 (already in the tree since X5) parses every *finished*
statement: one followed by `;`, or one the caret is not in. The statement
being typed is skipped, otherwise the line you are writing is red all the
time. The pass runs 400 ms after the last edit on a `logging::spawn`
thread; a result whose key (text + dialect + caret line) is stale is
dropped. Errors map sqlparser's `Line / Column` (1-based, in chars) back to
byte offsets, which matters for Thai string literals.

`:name` parameters are masked as `0` padded to the same length before
parsing, so offsets stay put.

**Dialect gaps seen on the demo SQL** (all 7 seed files run through the
checker; every gap shows as a faint "unsupported by parser" note, none as
an error):
- `seed.sql` (a `pg_dump`): psql meta-commands `\restrict` / `\unrestrict`,
  `ALTER SEQUENCE … OWNED BY` ("expected one of VIEW or … TABLE"), and the
  data lines of `COPY … FROM stdin` (the splitter hands them over as
  statements). 7 notes in 30 statements.
- `seed-mysql.sql`: `analyze table a, b, c` — the MySQL dialect takes one
  table only.
- `seed-sqlite.sql`: `pragma foreign_keys = on` ("expected a concrete
  value, found: on").
- `seed-erd.sql`, `seed-w2c.sql`, `seed-w4b.sql`, `seed-x6.sql`: clean
  (the plpgsql function body in `seed-x6.sql` parses as a dollar string).
- Not a gap but a surprise: `select * fro` is valid SQL (`fro` is an
  alias), so the tests use `select * from where`.

Hence the rule: only select / with / insert / update / delete / values /
truncate and create / drop / alter of table / index / view / schema can be
*errors*; a failure anywhere else is the parser's problem, not yours.

### Snippets

Built-ins + `~/.config/dbreak/snippets.toml` + the old workspace file,
merged by prefix and scope (`sql` / `dbml`). They ride the X1 popup
(`Kind::Snippet`, weight 840, exact prefix +2000) instead of a second
popup, and reuse the X1 placeholder engine (`${1:x}`, `$0`, Tab stops).
Postfix words (`orders.count`, `o.status.in`) are suggestions too, so they
need no new key handling. Format: `docs/SNIPPETS.md`.

### Plan graph

First try was top-down (like most plan viewers). In the result pane —
wide and about 450 px tall — a 6-node plan fitted at 44 % zoom and every
label was too small to draw. Left-to-right (depth = column) fits the same
plan at 62 % with readable text, so the layout turned 90°: leaves stack
down, a parent is centred on its children, box *height* grows with
`sqrt(share)` where share = the node's own time (ANALYZE) or own cost.

The camera is the ERD canvas's (`zoom_by`, `fit`, `world_to_screen`); the
only change there is `Canvas::set_view(rect)`, so the camera works without
the ERD painter. MySQL's ANALYZE tree reports time per loop: the hot path
multiplies by `loops` (400 loops × 0.002 ms beats one 0.4 ms scan, which
a test pins). SQLite's `EXPLAIN QUERY PLAN` has no costs, so Graph is
disabled there with a tooltip instead of drawing equal boxes.

Compare matches nodes by child position, not by label: a Seq Scan that
became an Index Scan is one "changed" row, which is the thing you want to
see. The first table overflowed the pane (11 columns); deltas now sit in
the same cell as the value.

### Data generator design

- **Pure core, design as input.** `datagen.rs` takes a W3a `Design`, so
  "from a real table" (live schema → `Design::from_schema` + live CHECKs)
  and "from an ERD design" are the same code. Nothing in it touches a
  database.
- **Generators chosen by rules**, in order: identity / serial / `nextval`
  default → skip; single-column FK → FK pick; enum type, MySQL `enum(…)`,
  or a CHECK list (`in (…)`, PostgreSQL's rewritten `= any (array[…])`) →
  enum pick; then type (uuid, bool, date, timestamp, json); then name
  (`email`, `phone`, `first_name`, `city`, `price`, `qty`, `postcode` …);
  then lorem. Number ranges are clamped to CHECK bounds (`between`, `>=`,
  `<=`, `>`).
- **FK picks are subqueries**, `(select id from shop.customers order by
  random() limit 1)`, not values we remember. Parents inserted earlier in
  the same transaction count, and serial keys need no guessing. Cost:
  one sort of the parent per row — fine for test data sizes, slow on a
  million-row parent (noted, not solved).
- **Collisions** (junction tables, unique FKs) use the engine's
  skip-conflicts form instead of retry logic.
- **Determinism:** SplitMix64 seeded from the window (default 42), so a
  script can be regenerated exactly. Unique text columns get the row number
  appended; e-mails always carry it.
- **AI is optional and passive:** the prompt lists columns, types, FKs and
  the allowed generator names; the reply's `{"generators": {…}}` block is
  parsed and offered as "Apply generators". Unknown names and FK picks on
  non-FK columns are dropped. Demo runs answer from `FakeProvider`.
- **Apply** = prod guard → linter findings in the confirmation →
  `Request::ApplyDdl` with `transactional: true` (also on MySQL: these are
  INSERTs, not DDL), so a failure rolls everything back.

### Timings (debug build, M-series Mac)

- Parse check of the 14,700-line `pg_dump` seed: ~0.15 s (off the UI
  thread); a normal console is a few ms.
- Script for the whole demo `shop` schema, 12 tables × 10,000 rows:
  ~0.36 s, 13.6 MB of SQL. The window therefore previews from 3 rows per
  table and counts the rest arithmetically; the full script is built only
  for Open in console / Save / Apply.
- The 12-table × 20-row script, run inside `BEGIN … ROLLBACK` on the demo
  PostgreSQL: all statements pass (420 orders, 270 reviews, 79 of 80
  product_categories rows after conflicts).

### What broke

- `gen` is a reserved word in edition 2024: the column field is `how`.
- The first CHECK-list match used `contains("paid")` on the expression, so
  a boolean column `paid` became an enum pick of the status values. The
  column must now appear as a word outside the quoted literals.
- The live run failed twice before passing: `orders_status_known`
  (the test design had no CHECKs until `seed-x6.sql` was added) and
  `reviews.stars between 1 and 5` (fixed by clamping ranges to CHECKs).
- A number generated for a text column (`postcode`) was written bare; the
  database cast it, but the script read wrong. Textual columns now get
  quoted numbers.
- The Structure tab's columns ran under the Pending DDL pane until the
  pane moved into a right side panel.
- `ai_send_as` was private to the assistant module; the generator needed
  it, so it is `pub(super)` now.

### Not done

- PlantUML export (Mermaid exists since X4).
- Triggers are read-only (Show DDL); SQLite CHECK changes need a table
  rebuild and are shown, not run.
- Fetch more re-runs the paged query (`offset`) rather than keeping a
  server cursor open between clicks; a cursor would hold a transaction
  open on the console session.
- Generator: no per-row correlation (an order's `placed_at` after its
  customer's `created_at`), no composite FKs (left to lorem / ranges).

## X5 — ERD E3: migration folders + schema timeline (Dec 2026)

Goal (owner, 6 Dec: "ERD design: support import by SQL file (migration
file)"): read any SQL into a design without ever running it. That covers a
dump, a script or a whole migration folder.

Four commits:
- SQL → design: `8ed7f5a`
- folders + timeline: `2cd1d66`
- export + snapshots: `29b7882`
- docs: this one

### Parser choice

We use `sqlparser` 0.64 (Apache-2.0) with the PostgreSQL, MySQL and SQLite
dialects. It is pinned to `=0.64.0` because its AST changes between minor
versions.

Statements are split with our own `sql::split` first, which already
understands `$$` and `DELIMITER`. Each statement is then parsed on its own,
so one that sqlparser cannot read costs one warning with a line number, not
the whole file. psql `\` lines and `COPY … FROM stdin` data are blanked out
rather than removed, so byte offsets and line numbers stay the file's.

### sqlparser gaps we hit

| Input | What sqlparser does | What we do |
|---|---|---|
| `DO $$ … $$` blocks | does not parse | skip with "DO block skipped (procedural code)" |
| `ALTER SEQUENCE … OWNED BY` | does not parse | count it as data |
| pg_dump's `ALTER TABLE … ADD GENERATED … AS IDENTITY (SEQUENCE NAME …)` | does not parse | retry with the options cut off, which is all the design needs |
| SQLite `PRAGMA x = on` | does not parse | ignore it |
| `serial` | arrives as `DataType::Custom` | set the design's `auto` flag |
| MySQL `AUTO_INCREMENT`, SQLite `AUTOINCREMENT` | arrive as `ColumnOption::DialectSpecific` tokens | set the design's `auto` flag |

Normalising all three auto-id forms to `auto` means compare treats them the
same way as the live schema.

### Same answer as the database

The acceptance test for step 1 used the demo seeds. We imported
`seed-erd.sql` (PG), `seed-mysql.sql` and `seed-sqlite.sql`, and compared
each with its live demo database through the W3b compare. There were zero
differences.

- The SQLite test runs in every test run, against a temp file.
- The PG and MySQL tests are `#[ignore]` live tests. They passed first time
  against 55439 / 33069.

### Stable ids make the timeline

Every step's snapshot is a clone of the previous design with that step
applied. So a table keeps its id from the migration that created it all the
way to HEAD. That gives us two things for free:

- **Highlights:** diff by id finds added and changed tables and columns.
  Dropped tables become ghosts at their last position.
- **Export downs:** we derive the down by mapping HEAD's names through the
  ids.

Cards are laid out once, over the union of all tables, so nothing jumps
while scrubbing.

### Read-only snapshots without a second editor

A step before HEAD is a normal `DesignState` with `read_only = true`.
`design_body` draws it, then puts the document back as it was before the
frame. So no edit, undo step or autosave can happen. HEAD waits in the
timeline and comes back on ⌥→ or the slider.

### Down check

For golang-migrate, diesel and dbmate, each down is applied after its up,
and the result is compared by name with the design before the up.

The demo folder's step 4 forgets to drop `orders.note` on purpose. The
window reports "down does not revert: column orders.note remains".

### Timings

Debug build on Apple silicon:

- 200 generated migrations over 50 tables: 300–600 ms over two runs. This
  covers parse, apply, snapshot, down checks and layout.
- The 6-step demo folder: about 10 ms.

Snapshots are whole design clones. At 200 steps × 50 tables that is a few
MB of memory, so they do not share structure yet.

### What broke

- **Disk full.** The disk filled up during a release test build, with
  223 MiB left. We removed stale `datafastz-*` artefacts from before the
  rename, plus old incremental folders in `target/`. Timings since then are
  from debug builds.
- **Hung shot run.** The first shot run hung for 120 s because the debug
  binary was stale: the new demo modes were added after the build.
- **Export test passed too easily.** The first export test passed straight
  away. That was suspicious enough that we read the generated files by eye
  in the `export-migration` shot.

### Not done

- Prisma's `schema.prisma`. It is not SQL; only Prisma's SQL migrations
  are read.
- Liquibase XML and YAML changelogs.
- Code-based migrations (Rails, Django, Alembic).
- Views, functions and triggers are reported and skipped, because the
  design has no place for them yet.

## X4 — ERD as code: DBML (Dec 2026)

Goal from the v4 plan (owner, 6 Dec: "ERD design — I want ERD as code"): a
DBML pane beside the Design canvas, live both ways, without vendoring the
JavaScript DBML packages. Four commits: parser + printer + design v2
`8befb81`, code pane `c06f2dc`, groups / notes / enums on the canvas
`0d02d77`, docs (this one).

- **Parser design.** A `logos` lexer (spans on every token; comments are
  skipped by callbacks so the parser never sees them) feeds a hand-written
  recursive-descent parser. Recovery is per statement at the top level
  (skip to the matching `}` or the next column-0 keyword) and per line
  inside blocks (table columns, `indexes`, `checks`, enum values, group
  members), so one typo costs one error and the rest of the file still
  loads — which is what keeps the diagram useful while you type. The tree
  keeps byte spans for every table, column, ref, index, setting and note.
  Mapping to the design is a second pass with its own *name* problems
  (unknown table / column, with a did-you-mean by edit distance).
- **Identity across parses.** Every re-parse builds a new design, but the
  canvas, undo history and Pending DDL need stable ids. The mapper
  reconciles against the previous design: tables by qualified name, columns
  by name then by (same place, same type), FKs by (columns, target),
  indexes by name then by columns. A table whose name vanished while a new
  one with ≥ 80 % of its column names appeared is a rename, so typing a new
  table name gives `ALTER TABLE … RENAME`, not a drop + create.
- **Span patching instead of pretty-printing.** Printing the whole design
  after every canvas edit would throw away comments and the user's layout.
  `print::patch(src, map, old, new)` compares the canonical rendering of
  each component (table header, each column line, indexes block, each
  `Ref`, enum, group, note) in the old and new design; only components that
  differ become edits (replace / delete / insert after the last surviving
  sibling), applied back to front so earlier spans stay valid. New objects
  are appended at the end. The pane re-parses its own patched text to get
  a fresh source map, so the next edit patches the right bytes.
- **Two writers, one document.** The pane keeps a `base` design (what its
  text describes). Typing marks it dirty; 150 ms later a clean parse
  replaces the design (one undo step) and becomes the base. Anything else
  that changes the design — canvas, side pane, undo — makes it differ from
  the base, and `follow` patches the text. With errors in the text the
  design is not replaced and canvas edits only raise a "stale" banner;
  guessing how to patch a broken file was not worth the surprises.
- **Design v2.** `.design.json` gained enums, groups, notes, header colour,
  checks and the `nm` flag on junction tables; v1 files load with them
  empty. Enum DDL is per dialect: PostgreSQL `CREATE TYPE … AS ENUM` /
  `ADD VALUE` diffed against the live types, MySQL inline `enum(…)`,
  SQLite `text` + `CHECK`.
- **Canvas extras.** `erd/extras.rs` turns groups, notes and enums into
  world rects each frame (group = bounds of its cards + padding + a label
  strip that is the drag handle). The canvas registers group handles before
  the cards and nodes after them, so hit-testing matches what is on top.
  The SVG export draws the same rects, so PNG gets them for free.

Timings (release build on the owner's Mac,
`dbml_500_tables_parse_and_print_timing`, `#[ignore]`): 500 tables of 8
columns in an FK chain = 78 KB of DBML; print 1.75 ms, parse + map
36.6 ms, patch after adding one column 2.05 ms. The
150 ms debounce hides the parse; patching runs every frame a drag moves a
card and stays well under a frame.

### What broke, and the fix

- `logos` rejected the greedy `//[^\n]*` skip regex; line and block comments
  became callbacks that bump to the end and return `Skip`.
- Composite primary keys came back as two column-level `[pk]`s and a
  duplicate index: column `pk` is printed only for a single-column key, and
  indexes are matched by name first, then by columns among the unmatched.
- The fuzzy matcher of the X1 suggestion engine expects a lower-case
  pattern; DBML statement words (`Table`) did not complete until lowered.
- The code pane's jump to a block did nothing in the demo shot: the scroll
  was animated and the screenshot came first. Jumps now scroll without
  animation for a few frames (the first frame of a new pane has no content
  height yet).
- Renaming a table in the code also has to rename it in standalone `Ref`
  lines, or the old name is an unknown table — that is the error you see,
  by design, until the refs are fixed.

### Left out (and why)

- Orthogonal (right-angle) routing: needs obstacle-aware routing to look
  better than the curves; stays open in `docs/PLAN.md`.
- `records` and `Project` settings are parsed and kept in the text but not
  mapped: sample data and project metadata are not schema.

## X2 — theme engine + shell (Dec 2026)

Goal from the v4 plan: themes as data (presets + your own files + VS Code
import), a Settings tab with a theme editor, and a slimmer shell. Five
commits: theme engine `4680dd8`, VS Code import `1f6bd69`, Settings tab +
theme editor `241ac27`, slim top bar + Welcome `aed0ae9`, docs (this one).

- **`&'static Palette` everywhere.** Until X2 the two palettes were
  `const`s and ~70 call sites held `&'static Palette`. Rather than thread a
  lifetime through all of them, the active palette is *interned*: each
  distinct palette is leaked once into a `HashMap<Palette, &'static
  Palette>` behind a lock, and `pal(ui)` returns the current one. Cheap for
  switching presets (11 entries at most), but the theme editor makes a new
  palette per colour-picker drag step, so a long editing session leaks a
  few hundred small structs. Acceptable for now; a generation-counted
  `Arc` swap is the clean fix if it ever matters.
- **Hot reload without a watcher crate.** `themes_tick` runs every frame
  but only scans `~/.config/dbreak/themes` (paths + mtimes, no reads) once
  a second, and only asks egui for a repaint every second while a user
  theme is active or Settings is open — an idle app with a preset stays
  idle. A changed fingerprint reloads every user file; the active theme is
  replaced in place, or falls back to DBreak Dark / Light if its file went
  away. Saving from the theme editor rescans first, so the next poll does
  not see its own write as a change. While the editor previews a working
  copy, reloads never overwrite it.
- **Third-party palettes fail our own contrast test.** Copied straight,
  many original colours miss AA on DBreak's backgrounds, so the generator
  nudges them; even then the first run of `every_preset_passes_contrast`
  failed Solarized Dark (body text on `surface2`, 4.11:1), a pair the
  generator did not check yet. It now nudges lightness
  until each pair passes (4.52 / 3.02 targets so rounding to hex cannot
  undo it) and writes every change into the file header. So "Solarized
  Light" is Solarized-shaped, not pixel-identical — 28 colours moved.
- **Round trips.** egui stores colours premultiplied, so a naive
  `#RRGGBBAA` → `Color32` → hex can come back a unit off for low alphas,
  and "save a copy, load it back" would give a different theme.
  `color_hex` searches for the straight colour that premultiplies to the
  exact stored value; the round-trip test is exact for every preset.
- **One test that lied.** The TOML round trip passed a resolver that knew
  no base themes, so partial files failed with "unknown base theme"; the
  test now uses the built-in resolver, the same one the app uses.
- **Dead code vs. one commit per deliverable.** The import functions were
  written with the engine, but clippy's dead-code lint (with `-D
  warnings`) failed D1 until they had callers — they were held back to D2.
- **Screenshots.** The first Settings shots had a squashed hex field (a
  singleline `TextEdit` takes the remaining width in a horizontal layout;
  `add_sized` fixed it) and the page cramped above an empty tool window
  (the demo now folds it). The Welcome shot first showed the New data
  source dialog on top: a source-less start used to open it by itself, and
  now shows Welcome instead.
- **Slim bar.** Run / Explain / Auto-Manual moved into the console
  toolbar via one shared `run_controls`; the source picker was already
  there, so the top bar lost its source chip and centres the ⌘K box
  (width measured when drawn, kept a frame). `classic` keeps the old bar.
- **Timings.** The whole workspace test suite runs in ~0.4 s (351 + 16
  tests; the 14 theme tests parse all 11 presets several times). Switching
  themes is a palette swap plus `ctx.set_style` on both egui theme slots —
  no visible delay; the terminal reads its colours every frame, so a
  running shell recolours at once. Each screenshot run (release build
  cached) takes a few seconds, one at a time.
- Not done from §4.2: the 2 px accent line on the active panel's tab
  strip; the focus ring skips large widgets (editor, grid) because arrows
  inside them are not navigation.

## X3 — ERD relation editing on the line (Dec 2026)

Owner's feedback (6 Dec): "in ERD design I can't find where to change a
relation; when I click a relationship line I want to pick 1-to-many / null
or not null right there". Four commits: relation model + crow's feet
`44bdea7`, relation editing UI `3a4e6a6`, ERD polish `54ec151`, live
acceptance + docs (this one).

- **Lines matched FKs by name, which was wrong.** Clicking a line looked up
  the design FK whose constraint name equalled the relation's name. Two FKs
  with the same name (SQLite FKs are unnamed; a fresh design FK has an empty
  name until saved; two tables can both have `fk_customer`) selected the
  first one, so the wrong FK got edited. Relations now carry the design's
  stable `fk_id`; `two_fks_with_the_same_name_map_to_their_own_lines` pins it.
- **Crow's feet were half wrong.** Information-engineering notation puts
  each side's *minimum* next to the *other* table. The parent end was right
  (`|○` for a nullable FK, `||` for NOT NULL), but the child end always drew
  a bar as its minimum: "every customer has at least one order", which SQL
  never enforces and was almost never true. The child end is now the crow's
  foot (1:N) or a bar (1:1) plus `○` (zero or more) by default, or `|` (one
  or more) only when `child_required` is ticked (documentation only).
  "Nullable" now means any FK column is nullable (MATCH SIMPLE skips the
  check then), not all of them. Collapsed N:M lines get feet and circles at
  both ends. Six `marks_*` tests cover every combination.
- **Hit testing, measured.** The old line hit area was 6 px and a line is
  1.3 px wide at 100 %, so at Fit (≈ 0.45 zoom on `shop`) clicking a line
  took several tries. Lines now hover within 8 px (screen) at any zoom, and
  every line has a chip at its middle that stays a target of at least
  22 × 15 px (30 × 17 at 100 %), drawn above cards. The chip is the
  discoverable handle; the line is the shortcut.
- **Cardinality is the columns, not a flag.** `DFk.cardinality` and
  `parent_required` are stored, but `sync_fks` re-derives them from the
  columns (unique FK columns or a unique index = 1:1, NOT NULL = required)
  after every edit, undo and load, so the DDL can never disagree with the
  picture. 1:N → 1:1 is one `add constraint … unique`; a composite FK gets a
  unique index; 1:1 back drops it; SQLite gets the table-rebuild note.
- **N:M is one edit.** Picking N:M on a line asks for a name, creates the
  junction (composite PK, two cascade FKs) and drops the original FK in one
  undo step. Diff output is CREATE TABLE with both FKs inline + one DROP
  FK, not separate ADD FKs. Junction detection (exactly two FKs, PK = their
  columns, extra columns only timestamps, not referenced) lets the `N:M`
  toggle draw them as one line; collapsing flags tables `hidden` instead of
  removing them so every index into the model stays valid.
- **Popover, not a modal.** `ui::dialog::popover` is the dialog frame
  without the scrim, pinned beside the chip and kept inside the canvas;
  Esc, × or a click outside closes it, and the opening click does not count.
  The first screenshot caught it half transparent: egui `Area` fades in, so
  it uses `fade_in(false)` like the other windows.
- **Timings** (release, 500 tables chained by 499 FKs): design lint 1.0 ms,
  find path (BFS) 0.30 ms, JOIN text 0.26 ms. The Problems tab counts lint
  findings every frame; 12 tables cost microseconds, 500 would cost about
  1 ms, so a cache keyed on the design generation is the next step if
  someone opens a huge design.
- **Keys** go through `keymap.rs` (area ERD): `R`, `Enter`, `1` `2` `3`,
  `N`, `⇧F`, `Tab` / `⇧Tab`, `⌘⌥P`, `←` `→`. Flip is `⇧F` because `F` is
  fit; present mode is `⌘⌥P` because `⌘⇧P` already opens the palette and
  the keymap's conflict check refuses a second owner.
- **Acceptance:** the SQLite (always) and PG (`#[ignore]`, scratch schema
  `w3_live`) round trips now also add a 1:1 relation (unique, NOT NULL) and
  a junction table made with the relation editor, apply them, read the
  schema back, check the inferred 1:1 / required / junction and that
  nothing is left to diff.

### Left out
- Present mode hides the ERD's own chrome (toolbar, side pane, minimap,
  badge) but not the app's explorer and top bar.
- Find path and the read-only popover work on the schema diagram; Design
  mode has the popover editor but not find path yet.
- `D` / `U` focus jumps to the on delete / on update dropdowns (erd.md §3.7)
  were not added; the dropdowns are one click away in the popover.

## X1 — daily use, round 2 (Dec 2026)

Second phase of v4: the things that slow down a normal day — finding the
right column, filtering, reading numbers off a selection, pasting a sheet.
Five commits: UX quick wins `4f84e79`, suggestion engine `9354c8f`, one
popup `92429f5`, filter row `f92fb0b`, grid extras `aa01a27`.

- **Suggestion engine, timed.** The first cut scored and cloned every
  candidate before sorting: 3.8 ms worst case on a 500-table × 30-column
  catalog (release). Scoring first and keeping the best 50 with
  `select_nth_unstable_by_key` brought it to 0.48 ms; the bench is an
  ignored test (`suggest_bench_500_tables_by_30_columns`).
- **Clause detection** walks the tokens back from the caret at the same
  paren depth, so `where x in (select | from t)` sees the inner SELECT list
  and the outer WHERE does not leak in. Scope is built per query block; the
  inner block ranks above the outer one, CTE and derived-table columns
  included.
- **Common values are a side query, carefully.** `select v, count(*) … from
  (select col as v from t limit 10000)` top 5, cached per column. It is
  skipped while the console runs something, inside a transaction and in
  Manual mode, so a suggestion can never wait on — or join — the user's
  transaction.
- **Focus gotcha.** The WHERE-bar popup never showed in the demo shot:
  `Response::has_focus()` is false while the OS window is in the background
  (as it is during `cargo xtask shots`). Popups now check
  `ctx.memory(|m| m.has_focus(id))`.
- **Dialogs caught mid fade-in** by the screenshot: `Modal` areas and the
  popup use `fade_in(false)`, like the palette and toasts already did.
- **Filter row.** Each cell is parsed by `view::parse_cell` into chips that
  the cell owns (`row_chips`), so the chip bar, the WHERE bar and the filter
  row never fight over the same filter. Explorer tables re-query 350 ms after
  the last key (Enter applies at once); console results filter the loaded
  page only, and say "filtering this page".
- **Mini-language limits.** `a,b,c` is an IN list, so a value that itself
  contains a comma cannot be typed — the value picker can still choose it
  (it writes a quoted single value, or a list). `~re` needs a regex operator:
  PostgreSQL `~`, MySQL `regexp`; SQLite has none built in, so the cell shows
  an error there instead of a filter that matches nothing.
- **Value picker** counts over the whole table under the other filters
  (`group by … limit 200`, no sampling — slow on very large tables) and
  leaves out the column's own filter, so ticking more values works. Console
  results count the page.
- **Paste.** egui-winit turns ⌘V into an `Event::Paste` but only for ⌘
  alone; ⌘⇧V arrives as a plain key. It sends
  `ViewportCommand::RequestPaste` and marks the next Paste event as "new
  rows" — no clipboard crate needed. The parser follows Excel's TSV quoting
  (and DBreak's own copy: an empty cell is NULL), so copy → paste round
  trips. Everything is a staged edit; nothing reaches the database until
  Submit.
- **Freeze bug found by Pin column.** With a frozen first column, the
  scrolling half drew its rows to the right of its header: the horizontal
  ScrollArea inherits the `horizontal_top` layout it sits in, so the table's
  header and body were laid out side by side. One `ui.vertical` fixes both
  freeze and pinned columns.
- **Status bar room.** The aggregates (COUNT / SUM / AVG / MIN / MAX /
  MEDIAN) overlapped the editor's Ln/Col; while a selection has aggregates,
  the caret position and console name step aside. Stats are cached on a
  hash of the selection, the visible rows / columns and the staged edits.
- **Tests.** 279 + 16 at X0 → 318 + 16 (8 + 2 ignored).

## X0 — tooling + workspace shell (Dec 2026)

First phase of v4 (`planning/dbreak-v4.md`, steps 0–2 of the code-structure
report): no feature changes, only the scaffolding a public repo needs.
Tag `pre-workspace` marks the commit before it.

- **Lints.** Before: 6 clippy warnings with `--all-targets` (test code only).
  Turning on the new `[workspace.lints]` + `clippy.toml` surfaced 89 more
  (83 `unused_qualifications`, 5 bare `std::thread::spawn`, 1 `println!`
  for `--help`). After: 0, under `-D warnings`. `unwrap_used` found nothing
  outside tests. 12 `#[allow(clippy::too_many_arguments)]` became
  `#[expect(…, reason)]`; the stale `dead_code` allow on
  `sql::looks_like_query` and on `Writer::finish` went away (both used),
  `Writer::start` keeps a `cfg_attr(not(test), expect(dead_code))`.
- **Swallowed errors.** 104 `let _ =` before, 65 after: 39 file / IO /
  ROLLBACK / keychain results now go through `logging::LogErr`
  (`tracing::warn!`, debug for normal hang-ups); closing a console whose file
  cannot be written also says so in Output. What is left is channel sends to a
  closed UI, `write!` into a `String`, test clean-up, unused-binding markers
  and egui_dock `set_active_tab`.
- **Logging.** `tracing` + `tracing-subscriber` (env filter, stderr only)
  replace `log` + `env_logger`; `DBREAK_LOG` / `RUST_LOG`, default
  `error,dbreak=warn,dbreak_term=warn`. A screenshot run printed nothing.
- **cargo-deny.** Needed two scoped licence exceptions (epaint's bundled
  fonts: OFL-1.1 + Ubuntu-font-1.0; webpki-roots: CDLA-Permissive-2.0) and one
  advisory ignore (RUSTSEC-2026-0543, chrono unmaintained — a jiff move is its
  own task). 33 duplicate-version warnings stay warnings.
- **Workspace.** `git mv src crates/dbreak/src`, then `term/` →
  `crates/dbreak-term` (its 16 tests + 2 ignored moved with it), each move in
  its own commit. Only the `include_bytes!` paths needed fixing; test fixture
  paths are plain strings and demo paths are relative to the repo root, where
  `cargo run` still starts the app. `cargo test --workspace`: 279 + 16 passed,
  9 ignored (= 295 / 9 before).
- **Build + size.** `cargo build --release --timings` after the move, deps
  cached: 40.5 s (only the two workspace crates and the new logging deps
  rebuilt; a clean build was not measured). Binary 39,761,968 → 40,194,656
  bytes (+0.4 MB, tracing-subscriber with env-filter instead of env_logger).
- **Check.** `DBREAK_DEMO=layout` shot after the move, compared by eye with
  `w1-layout.png`: same layout and data; the differences (two more demo
  schemas, the W4b result-toolbar buttons, the W2b stand-in traffic lights,
  the retina size) come from later phases, not the move.

## W4b — data: FK navigation, cell editors, charts (Dec 2026)

The data half of W4 (plan §2/§3). Three code commits: FK navigation +
related rows + table info + whole-table column statistics; special cell
editors + pinned results + the Thai check; charts + "Ask about this result"
+ ERD sample. Release build 33–39 s incremental, each demo run ~12 s,
`cargo test` 294 passed / 9 ignored (269 after W4a).

### Navigation

- One-off requests (related counts, statistics) ride the console's own
  session with ids in `Console.aux`, intercepted before the result-tab
  path; table info and enum labels use the source's introspection session
  so the console stays free.
- "Go to referenced row" reuses an open tab of the target table and swaps
  its filter chips; a tab with pending edits refuses (a toast) instead of
  silently dropping them.
- Statistics run as two statements (aggregates, then top 5) and sample past
  `SAMPLE_ROWS` = 1 000 000 estimated rows (`TABLESAMPLE SYSTEM` on PG,
  `LIMIT` elsewhere); the pane says when numbers are sampled.

### Editor by column type (`celledit::editor_for`)

| column | editor |
|---|---|
| `date` | calendar (Monday first, today underlined), typable `YYYY-MM-DD` |
| `timestamp` / `timestamptz` / `datetime` | calendar + h:m:s drag fields; the tz suffix (`+00`, `+07:00`) is kept as text, never converted |
| `bool` / `boolean` / `tinyint(1)` | true / false / NULL buttons, Space cycles, Enter commits |
| PG enum type (catalog `pg_enum`, declared order), MySQL `enum('a','b')` | dropdown + NULL, ↑ ↓ Enter |
| JSON / JSONB | text in the cell; the viewer's Tree tab edits the document |
| bytea / blob | viewer: size + hex head, Upload (PG only: `\x` hex literal), Download |
| everything else | free text (unchanged) |

Enum labels are keyed both `typname` and `schema.typname`; result columns
carry the bare name, the catalog `format_type` may carry quotes or a
schema, so lookups strip quotes and try both.

### Pinned results

Before W4b every run pushed a new result tab. Now a new run (not a
statement added to a running chain) closes the console's *replaceable*
results first — idle, unpinned, nothing staged, no export, no count in
flight — which is what DataGrip does; pinned ones stay and the new tab opens
beside them. `close_result` now fixes the `counts` map too (it only fixed
`pending`).

### Charts

- Data is the loaded page only (≤ `MAX_ROWS` 10 000), categories ≤ 60; NULL
  or non-numeric Y values and rows over the limit are counted and shown as
  "left out". Bars always use categorical X (first-seen order, grouped
  side by side per series); line / scatter use a numeric X when every value
  parses, sorted for lines.
- PNG export grabs the next frame with `request_screenshot` and crops to the
  plot rect, so it is exactly what is on screen (legend included, controls
  not). Screenshot runs skip it (two grabs would race).
- The Assistant proposes a chart with a fenced JSON block; the first block
  that parses as an object with `chart` wins; unknown Y names are dropped,
  a missing X column is an error toast.

### Thai in the grid (Plex Thai Looped)

egui does no shaping: Thai above / below marks are separate glyphs with
zero advance, placed by the font. Measured with the app's fonts
(`grid::thai_tests`):

- width("ปั้น") = width("ปน") ± 0.5 px, so column widths need no
  correction for combining marks;
- ink of stacked upper marks reaches 2 px above the 16 px line box, below
  vowels 2 px under it, ฎ / ฐ tails 3–4 px. Normal rows (line + 9) fit;
  compact rows (line + 3) clipped about half a pixel above and 2.5 px
  below. Compact is now line + 5. ฎ / ฏ with a below vowel (ฎุ) still lose
  ~1 px in compact mode only.
- Truncating long cells by characters could cut a mark off its consonant
  (a dotted circle on some fonts): `clip_chars` extends the cut over
  trailing Thai marks (and U+0300 combining marks).

### Bugs on the way

- `clip_chars` first version added each mark's offset to the already moved
  end, so "ปั้น" clipped at 1 kept the next consonant too; caught by its test.
- `serde_json` without `preserve_order` re-sorted keys on every JSON edit
  (MySQL JSON / PG `json` keep order); turned the feature on and removal
  uses `shift_remove`.
- egui `Context::run_ui` in a unit test panics on drop unless the returned
  textures delta is cleared.
- The JSON viewer demo first opened a two-key document; it now opens the
  nested one with a value being edited.

## W4a — editor: format, editing commands, multi-caret, history, keymap (Dec 2026)

The editor half of W4 (plan §2 "Format SQL", "Query history", "Read-only
สีพื้น", "Keymap page"). Three code commits: the pure formatter + editing
commands, the console wiring (menu, keys, multi-caret, read-only tint), then
history + keymap page. Release build ~32 s incremental, each demo run ~10 s,
`cargo test` 269 passed / 9 ignored (255 before W4a's keymap tests).

### Formatter rules (`src/format.rs`, pure)

1. Token-driven, not a parser: a small tokenizer per flavour (MySQL adds
   backticks, `#` comments and backslash escapes in strings) gives words, strings, quoted names, numbers, punctuation and comments;
   only whitespace between tokens and keyword case change, never a token.
2. Clause words start lines at the block's indent. Each clause has a kind
   (list / condition / from / with / insert / plain…) that decides what
   follows: lists of more than one item break one per line four spaces in;
   **one item without comments stays on the clause line** (`WHERE id IN (`…);
   `AND` / `OR` lead their lines in a condition.
3. A `(` followed by `SELECT` / `WITH` opens a block one indent deeper, the
   `)` goes back to the opener's line indent; other parentheses stay inline
   except the column list of `CREATE TABLE`.
4. Comments remember if they were on their own line: own-line comments stay
   on their own line at the current indent, end-of-line comments stay at the
   end of the line they followed (the output keeps a pending line break so a
   trailing `--` never swallows the next token).
5. Idempotent by test: every fixture formats to itself the second time.
   `format_range` formats one statement and keeps the text around it,
   padding continuation lines with the first line's indent.

Bug found by fixtures: `… ORDER BY 1 FOR UPDATE` put `UPDATE` on its own line
(it is a clause word); `FOR` is now a keyword that keeps `UPDATE` with it.

### Editing commands and multi-caret (`src/editing.rs`, pure)

Every command is `fn(text, Sel) -> Edit { text, sel }` on byte offsets, so
tests need no UI. Comments toggle per line (all commented → uncomment), the
caret moves to the next line like the JetBrains habit. Extend selection
walks word → string / parenthesised group → statement → all, shrink pops a
stack. Rename finds the alias / identifier under the caret within the
statement (outside strings and comments) and edits every range at once.

Multi-caret is owned by the app, not egui: `Console.carets` holds the extra
selections, the primary one stays egui's `TextEditState`. Before the
`TextEdit` runs, the console consumes text / paste / Backspace / Delete /
Enter / Tab / arrows / Home / End events and applies them to all carets in
one pass (`insert_all`, `backspace_all`, `move_all` with a `Changes` map that
shifts later carets), then writes the primary back. Extra carets are painted
over the galley (`pos_from_cursor`), 2 px, no blink in demo shots. Limits:
no column (box) selection by mouse drag, no per-caret clipboard (paste puts
the same text at every caret), word-wise motions (⌥←) and double-click
collapse to one caret, undo is egui's and groups a multi-caret edit as one
text change (not checked by hand), and the completion popup is off while
there is more than one caret.

### Keymap migration

egui's `consume_key` matches *logically*: extra Shift / Alt are ignored, so
⌘K also fired on ⌘⇧K and ⌥⇧↑ fired "extend selection". The registry matches
exactly (`Chord::matches`; Shift is ignored only for keys typed with Shift
on most layouts: `+ ? : ! |`). Every handler that used a literal chord —
global shortcuts, ⌘⇧F, console run / complete, grid find / new row / delete
/ submit / select all, ERD fit / zoom / undo / redo / delete — now asks
`keymap::consume` or `keymap::pressed`, and tooltips, key hints and palette
entries ask `keymap::label` / `hint`, so a rebinding shows everywhere.
Widget-owned keys (grid arrows and Enter, terminal keys) are listed as fixed
rows. Recording a chord happens at the very start of the frame and swallows
every key and text event, so nothing else reacts to the keys being bound.
Global and same-area duplicates count as conflicts; Console vs Grid share
⌘↵ on purpose (focus decides).

### History and favorites

`HistoryEntry` gained `ok` (saved when known) and an in-memory `seq`; the
request id of each chained statement maps to its seq, `chain_done` fills in
OK / error. Old `history.jsonl` lines load as "unknown" and only show under
*Any result*. Favorites are per workspace (`<ws>/favorites.toml`,
`[[favorite]]` name / sql / source); history stays global. Rerun never runs
on a different source than the one the statement ran on: it opens a console
bound to that source instead.

### Bugs and fixes along the way

- Formatter fixtures: `WITH recent AS (` and `/* second */ UPDATE` expected
  the wrong breaks; a width rule that flattened short lists made `IN (`
  jump lines — removed in favour of the one-item rule.
- `move_lines` down at the last line indexed past the end; `add_caret_vertical`
  took the column from the last caret instead of the origin.
- The primary caret did not show in the multi-caret shot — we paint it too
  while extra carets exist (2 px, like the others) and the status bar counts
  them.
- The Keymap page drew key glyphs in the mono font, which has no ⌘ ⌥ ⇧ ⌃
  (tofu boxes); chips use Inter like `key_hint`.
- History rows: long first lines pushed the row buttons over the text in the
  narrow panel — the actions moved to the meta line with a reserved width.

## W3b — schema compare + migration script (Dec 2026)

The second half of W3 (plan §2 "schema compare + migration script (dev →
prod)"). Three commits; release build ~31 s incremental, the `compare` demo
run ~10 s, `cargo test` 228 passed / 9 ignored, the live PG test ~0.25 s
(copy 12 tables, compare, alter, compare). Each compare logs its time in
Output.

### How it works

Compare reuses W3a instead of a second diff engine: both sides become
`Design`s (`Design::from_schema`, or the ERD design as is), the source side
moves into the target's schema with its `origin`s cleared (so tables and
columns match by name), `tracked` = every target table (so tables only on the
target can be dropped), and `design::diff(target, source)` + `ddl_for` make
the script. The tree is computed separately (by name, both directions) so it
can show things the script does not change, and the side-by-side texts.

### Normalisation rules

1. A `nextval(…)` default, an identity, MySQL `auto_increment` or SQLite's
   rowid key on an integer column = `serial` (`bigserial` for bigint), default
   dropped. Without it PG `serial` vs MySQL `int auto_increment` vs SQLite
   `integer primary key` were three different columns.
2. Different engines: the source is *ported* — engine types parsed into the
   W3a portable `PType` (MySQL `tinyint(1)` / `bit(1)` = boolean), raw text
   cleared so the target dialect spells them; defaults lose `::casts` and
   outer parentheses (case kept, unlike the comparison form), and `now()` /
   `current_timestamp()` / `localtimestamp` become `CURRENT_TIMESTAMP`.
3. Columns are compared on a key: within one engine the W3a normalised type;
   across engines a family (`timestamptz` = `timestamp` = `datetime`, `jsonb`
   = `json`, with SQLite involved every integer / float type is one family);
   defaults by `norm_default`, plus `true` = `1`, `false` = `0` across engines.
4. **Reconcile:** where the keys match, the source column takes the target's
   type / default text. That is what stops the W3a diff (which compares exact
   normalised text) from emitting no-op ALTERs.

### Cross-engine limits

- Types outside the portable set (PG `inet`, arrays, enums, MySQL `int
  unsigned`, `mediumtext`) keep their text and will often not run on the other
  engine; within one engine they compare exactly.
- Unconstrained PG `numeric` / `varchar` become `numeric(10,0)` / `varchar(255)`
  when ported. `timestamptz` → MySQL is `timestamp`, `timestamp` is `datetime`.
- MySQL text columns with a literal default and SQLite rebuild-only changes
  come out as the target engine allows (W3a notes for SQLite).
- Renames are not detected (drop + add); CHECKs, views, sequences, enums,
  triggers and routines are not compared.

### What broke, and the fix

- **`tinyint(1)` vs `boolean` still differed.** The target keeps its own type
  text, so its key was `tinyint(1)` while the ported source said `boolean`;
  the key now reads both sides through the portable parser across engines.
- **The copy shared PG's sequence.** Copying `shop` into a scratch schema with
  the script first wrote `default nextval('shop.customers_id_seq')`, tying the
  copy to `shop`'s sequence; rule 1 (sequence default = serial) fixed it and
  the copy now creates its own.
- **"A changed FK" vs "drops off".** Dropping every `DROP` with drops off also
  removed the drop half of a changed FK, so the `ADD CONSTRAINT` failed on the
  existing name; a drop now only counts when nothing with the same columns is
  added back.
- **Dialog table count** showed the whole source, not the picked schema.

### Demo

`DBREAK_DEMO=compare` needs the demo PostgreSQL: it opens its own session,
creates `w3_compare` as a copy of `shop` *with the compare script itself*,
drifts it (drop `customers.created_at`, `orders.status` → `varchar(20)`, drop
an index, change an FK rule, drop `reviews`, add `legacy_notes`), reloads,
opens the tab, then drops `w3_compare` again before the screenshot (the
explorer still lists the schema from the earlier load). `compare-window`
just opens the window.

### Left out

- Comparing whole databases (several schemas at once) and data compare.
- A "sync" button that applies straight from the tab: Open in console keeps
  the one write path (confirmation + linter + prod guard).
- The window, the tree clicks and Open in console were seen in screenshots
  only, not driven by hand.

## W3a — ERD Design mode (Dec 2026)

Item 11 (ข) of the v3 plan, the first half of W3 (schema compare is W3b). The
owner chose "start from blank, then ALTER on top". Three commits (release
build ~30 s incremental, a screenshot run ~12 s, `cargo test` 216 passed /
8 ignored; the live PG acceptance test runs in ~0.2 s).

### Model decisions

- **One document, stable ids.** A `Design` holds tables → columns / indexes /
  FKs, each with a numeric id; indexes and FKs point at column and table ids,
  so a rename never breaks them. Tables and columns seeded from (or applied
  to) the database remember their database name in `origin`. The diff
  matches by `origin` first, then by name: a rename in place is a `RENAME`,
  a new column with an old name is still an add.
- **The live schema is a Design too.** `Design::from_schema` turns the
  introspected `TableInfo`s of one schema into the same shape (views left out,
  FKs to other schemas left out), so the diff compares like with like. Fields
  only the live side knows (PK constraint name, the constraint behind a
  unique flag, "this index is a UNIQUE constraint") are `#[serde(skip)]`.
- **FKs and indexes match by meaning**, not by name (columns, target, rules /
  columns, unique). SQLite invents FK names (`fk_orders_0`), so name matching
  would have shown every SQLite FK as drop + add after the first Apply.
- **Types: portable enum + raw text.** `PType` (integer, serial, numeric(p,s),
  varchar(n), timestamptz, uuid, json, bytes…) renders per engine; a column's
  `raw` text wins when set. Seeded columns keep the engine's own spelling in
  `raw`, so an untouched column can never look changed. W2c's `import::Guess`
  did not fit (no serial / varchar(n) / uuid / json / numeric precision).
- **Comparing types and defaults.** `norm_type` folds spellings
  (`character varying(20)` = `varchar(20)`, `int4` = `integer`); `serial`
  equals an integer whose default is `nextval(…)`; `'new'::text` equals
  `'new'`. Without these an applied design still showed ALTERs — the PG
  acceptance test caught it.
- **Drops are opt-in.** `tracked` lists the database tables the design owns
  (seeded or applied). A table missing from the design is dropped only if it
  is tracked, so a blank design over `public` never drops `menu`.
- **Ordering.** FK drops, index drops, table drops (children first),
  renames, column changes, creates (parents first, Kahn; a cycle is broken at
  its first table and the back edge becomes a later `ADD CONSTRAINT`), new
  indexes, new FKs. The 3-table chain test lists the design child-first and
  expects `a, b, c`.

### SQLite limits

SQLite has `ADD COLUMN`, `RENAME COLUMN`, `DROP COLUMN` (3.35+, the bundled
library is newer) and `CREATE/DROP INDEX`; nothing else changes a table in
place. Type / null / default changes, a new PK, adding or dropping an FK on an
existing table and dropping a UNIQUE constraint come out as a commented
`-- table rebuild needed: …` block with the four steps, marked not runnable;
Apply skips them and the dialog says how many. A `NOT NULL` column without a
default cannot be added either (same note). FKs of tables created in the same
batch are folded into their `CREATE TABLE` (SQLite checks FKs at run time, so
a cycle is fine). The brief said DROP COLUMN should be a rebuild note too; we
emit the real statement because the engine supports it (it fails cleanly, in
the transaction, on an indexed / key column).

### Apply

`Request::ApplyDdl` runs on the source's console session (like Import):
`BEGIN`, each statement, `COMMIT`, or `ROLLBACK` on the first error when
`Dialect::transactional_ddl` (PostgreSQL, SQLite); one by one on MySQL, whose
DDL commits implicitly — the confirmation says so and a failure reports how
many statements ran. It refuses while the user's own transaction is open. The
prod guard refuses closed sources before the dialog. On success the document
is marked applied (`origin` = current names, `tracked` = all tables) and the
schema reloads; the Pending pane is then empty.

### What broke, and the fix

- **Grid text fields one character wide.** `TextEdit::desired_width` is
  capped by the cell's available width, which an egui `Grid` takes from the
  previous frame's column width — so the name and default columns never grew.
  `ui.add_sized` fixes the size.
- **Cycle ordering.** The first Kahn version appended a whole cycle at the end
  in design order, deferring two FKs instead of one; breaking the cycle at one
  table and continuing gives a single `ADD CONSTRAINT`.
- **SQLite test could not connect.** The SQLite driver never creates a file;
  the acceptance test writes an empty one first (an empty file is a valid
  database).
- **Keys in the wrong tab.** Delete / ⌘Z are only taken when the pointer is
  over the ERD tab and no text field has focus, so Backspace in another split
  never deletes a table.

### Left out (and why)

- Schema compare dev vs prod → migration script (W3b, needs two live schemas).
- CHECK constraints, generated columns, views, sequences and enums are not
  modelled; the diff leaves them alone (CHECKs survive ALTERs).
- Moving a table to another schema; MySQL `AUTO_INCREMENT` changes on an
  existing column; SQLite rebuilds done for you.
- The drag-to-FK gesture, the FK popup and Apply were not tried by hand (no
  pointer automation here); the diff + DDL + Apply path is covered by the
  SQLite and PG acceptance tests.

## W2c — Import from CSV, Go to anything, Find in files (Dec 2026)

The §2 extras of the v3 plan that belong to W2. Three commits (release build ~30 s
incremental, a screenshot run ~10 s, `cargo test` 189 passed / 7 ignored).

### Import: sniffing rules

- **Text.** Read 1 MiB for the dialog (cut at the last full line), the whole
  file in the worker. UTF-8 only: a BOM is dropped, invalid bytes are decoded
  lossily and the window says so (no legacy code pages; TIS-620 files need
  converting first).
- **Parser.** A small state machine instead of a crate: quoted fields may
  hold the delimiter, doubled quotes and line breaks; `\r\n` and `\n` both end
  a record; a blank line is skipped, but a lone `""` is a record with one
  empty field (a test caught the first version dropping it).
- **Delimiter.** For each of `,` `;` Tab `|`: parse the first 30 records (of
  the first 50 lines) and
  count how many have the same field count (> 1) as the first one; the
  highest count wins, ties go to more fields, then to that order. `1;2,5;x`
  is `;` (European decimals), not `,`.
- **Quote.** `'` only when fields open with it more often than with `"`.
- **Header.** The first record is a header when every cell is non-empty,
  distinct and not a number / date / bool, *and* there is no data below it,
  or some column below it is not text, or every header cell looks like an
  identifier.
- **Types** (first 1 000 data rows; empty cells and the null text are NULL and
  make the column nullable): integers without leading zeros (`007` is a code,
  stays text) → int, or bigint past i32; anything `f64` parses with digits,
  `.` and exponent only → float (`inf`, `1,234` stay text); `true/false/t/f/
  yes/no/y/n` → bool (`0/1` stay int: ambiguous); `YYYY-MM-DD` with a real
  month/day → date; `date[ T]HH:MM[:SS[.fff]][Z|±HH[:MM]]` → timestamp.
  Mixed columns widen int → bigint → float and date → timestamp; anything
  else mixed is text. Per engine: PG `integer/bigint/numeric/boolean/date/
  timestamp/text`, MySQL `int/bigint/double/boolean/date/datetime(6)/
  varchar(255)` (or `text` past 255 chars), SQLite `INTEGER/REAL/DATE/
  TIMESTAMP/TEXT`. Booleans go to MySQL / SQLite as `1` / `0`.
- **Bug:** the timestamp check sliced `v[..10]` on byte offsets; Thai menu
  names longer than 16 bytes panicked the first demo run ("not a char
  boundary"). Now non-ASCII values skip that check; a test keeps it.

### COPY vs INSERT

- One transaction per import, on the source's console session (the
  introspection session is read-only): `BEGIN` → CREATE / TRUNCATE → rows →
  `COMMIT`; any error or Cancel → `ROLLBACK`, so a failed import leaves
  nothing behind — except on MySQL, where `CREATE TABLE` / `TRUNCATE` commit
  implicitly (said in the window's footer). An open manual transaction in
  that console refuses the import instead of mixing with it.
- PostgreSQL: `Driver::copy_in` streams `COPY t (cols) FROM STDIN WITH
  (FORMAT csv, NULL '\N')` through tokio-postgres' `CopyInSink` in 5 000-row
  chunks (progress per chunk; dropping the sink without `finish` aborts it).
  We re-emit the CSV ourselves — every value quoted, NULL as unquoted `\N` —
  so a cell holding the text `\N` stays text and the user's delimiter /
  quote / null text never reach the server. Live test: 12 001 rows
  (Thai text, booleans, numerics, one `\N` text cell) in **~80 ms**.
- Others: multi-row `INSERT … VALUES (…), (…)` with bind parameters, 500 rows
  per statement, capped at 65 000 parameters (PG / MySQL wire limit) or
  32 000 (SQLite) divided by the column count. PostgreSQL's INSERT path (an
  engine without COPY would use it; also the fallback) casts each placeholder
  `$n::<column type>` because DML parameters are sent as text. SQLite test:
  1 203 rows in 3 batches, progress 0 / 500 / 1 000 / 1 203, then a
  cancelled second run that rolls back.
- Guard: a closed guarded source refuses (log + toast + message in the
  window); staging (unless "don't ask again") and prod with writes open go
  through the W1a dialog with the CREATE / COPY preview (`ConfirmWhat::Import`
  restarts the import, the window stays open for progress).

### Go to anything / Find in files

- `Driver::load_routines`: PG from `pg_proc` (skips extension members, prints
  `pg_get_functiondef`), MySQL from `information_schema.routines` +
  `parameters` with a definition rebuilt from the catalog (no `SHOW CREATE`,
  which needs more privileges); SQLite has none. Sources ask for them after
  every schema load (the MCP server's sessions never ask).
- Palette: one more row per column, view, routine and query file; the fuzzy
  scorer copes on the demo DB without caching. Column hits open the table and set
  `goto_col`; the grid consumes it once the page has that column, scrolls
  the header into view and fades an accent fill over 1.2 s.
- Find: one regex (escape unless regex, `\b…\b` for whole words, `(?i)`
  unless match case), line by line over (open consoles, unopened
  `queries/*.sql` read on the thread, snippets, objects). Objects are
  searched as text: `schema.name`, one `name.column type` line per column,
  then the view / routine definition — line numbers then say what a click
  opens (table / column / DDL). Capped at 2 000 hits; on the demo
  workspace a search returns before the next frame.
- Find usages builds `(?:qualifier\.)?name` as a whole-word regex: it finds
  `menu.price`, `m.price` and bare `price`, which also means
  `products.price` shows up for "usages of menu.price" — without a SQL
  resolver we cannot tell aliases apart. Good enough for "where is this
  used"; a real resolver is W4 material.
- egui 0.38: `DroppedFile` is a trait now (`path()`), not the old struct;
  ⌘⇧F is consumed at the top of the frame because the result grid's ⌘F
  handler would otherwise match it first (egui ignores the extra Shift).

### Left out

- Encodings other than UTF-8; Excel / JSON import; a column-type editor for
  existing tables; per-row error reports (the whole import rolls back).
- Find: replace, file masks, search in result grids or history.
- Drag-and-drop was built, but only checked in code: the screenshot runs
  cannot drag a file onto the window.

## W2b — custom title bar, right-click menus (Dec 2026)

Items 3 and 5 of the owner's v3 list. Three commits, ~45 min of agent time
including shots (each release build ~30 s incremental, each screenshot run
~10 s).

### Title bar: what eframe 0.38 allowed

- Everything the plan asked for exists in egui's `ViewportBuilder`:
  `with_titlebar_shown(false)` maps to winit's `with_titlebar_transparent`,
  `with_fullsize_content_view(true)` lets our GL view fill the title-bar
  strip, `with_title_shown(false)` hides the text. The traffic lights stay
  native (hover, full-screen green button, ⌥ zoom all come from macOS), so
  there was no need to fall back to native decorations.
- The macOS buttons keep the standard 28 px title-bar position; our top bar
  is 40 px, so they sit ~6 px above its centre line. egui has no way to move
  them (that needs `NSWindow` button frames via objc); left as is.
- Drag: a `Sense::click_and_drag` surface for the whole bar is registered
  *before* its widgets, so buttons and the source chip stay on top;
  `drag_started` → `ViewportCommand::StartDrag`, double-click →
  `Maximized(!maximized)` (macOS: zoom). This follows the drag rule only on
  empty space, as asked.
- Full screen: `viewport().fullscreen` drops the 78 px inset, because macOS
  hides the buttons there. **Not tried by hand yet:** the green button,
  ⌃⌘F, Mission Control, drag-to-other-display, and whether the transparent
  title-bar strip still drags natively in addition to our StartDrag.
- Linux / Windows: `with_decorations(false)` + our min / max / close. Not run
  on those OSes here (no Linux desktop / Windows box in this session);
  compiled only via `cfg!` branches that also build on macOS.
- The setting has to be known *before* eframe builds the window, so
  `main.rs` reads `settings.json` itself (`app::titlebar_mode`); demo and
  screenshot runs skip the saved settings as always.
- Quirk: `ctx.request_screenshot` captures our framebuffer only, and macOS
  draws the traffic lights outside it; `screencapture` needs the Screen
  Recording permission, which the agent's shell does not have. So screenshot
  runs paint labelled stand-ins at the standard spot. README says so under
  the shot.

### Menus

- Four levels as in the plan, all in `src/app/menus.rs`; the existing
  `ExplorerAct` queue was kept (menus draw with `&self`, actions run after the
  tree), with new acts for copy, console-with-select, schema console, ERD of
  a table, export table / schema, rename, filter-by-column, external
  terminal, properties.
- Rename: `alter table s.t rename to n` for Postgres and SQLite (both reject
  a qualified target); MySQL gets `s.n` because an unqualified target moves
  the table to the session's default database. Tables only (SQLite cannot
  rename views).
- Explorer writes now share `run_explorer_write`: the source's console, the
  prod guard, the dialog with `Check::Always`, and a schema refresh once the
  console is idle again (there was no refresh after Truncate / Drop before).
- Delete source moved from its own small window to the W1a dialog
  (`ConfirmWhat::DeleteSource`, button "Delete", no "don't ask again").
- Export data… opens (or reuses) the table tab and the Export window with
  "Whole result" chosen; the preview fills in when the page arrives.
- Export all tables… sends one `Request::Export` per table (CSV, the Export
  window's defaults) through the source's console session; each file gets
  the usual "Saved … rows" toast. Folder picker via `rfd::pick_folder`.
- Filter by this column puts the filter-bar *draft* chip on that column with
  an empty value focused (a chip with no value would filter `= ''`).
- Copy URL builds `postgresql://user@host:port/db?sslmode=…` /
  `mysql://…` / `sqlite://path`, percent-escaped, never the password; a test
  reads it back with `parse_url`.
- Demo menus are held open with `Popup::menu(..).open(true).at_position`
  and shot 0.6 s later: the first try caught the popup mid fade-in.

## W2a — built-in terminal (Dec 2026)

Item 2 (a) of the owner's v3 list: a terminal inside the tool window, the
biggest single item of the plan. The owner accepted that full-screen TUIs will
be "good enough", not iTerm-perfect. Four commits, ~1 h of agent time
including shots.

### Crates and why

- **`portable-pty` 0.9 (MIT)** — the PTY + child process on macOS / Linux /
  Windows (ConPTY), the one wezterm uses. Compiled with the existing set first
  try.
- **`vt100` 0.18 (MIT)** — a VT state machine only (no renderer, no event
  loop), with a screen we can read cell by cell, scrollback, alt screen,
  input modes and a `Callbacks` trait. `alacritty_terminal` was the fallback;
  not needed. `egui_term` is stuck on egui 0.31, so drawing is ours.

### What was built

- `src/term/state.rs` (pure): `Hooks` answer what the parser leaves to the
  host — window title, the bell, and **replies to queries** (DSR 6 cursor
  position, DSR 5, DA1 / DA2; some prompts and TUIs hang without them). The
  reader thread writes the replies back to the PTY. `snapshot(offset)` copies
  the visible cells (scrolled `offset` lines into the history) into a
  `TermState` and puts the parser back at the live view; `text_range` reads a
  selection across history (absolute line numbers, wrapped lines joined).
- `src/term/input.rs` (pure): xterm key encoding (normal / application cursor
  mode, `CSI 1;m x` with modifiers, tilde keys, F-keys), Ctrl bytes, paste
  with CR newlines and bracketed-paste markers (cheap, so it is in W2a).
- `src/term/pty.rs`: `Terminal::spawn` → login shell (`-l` for zsh / bash /
  fish), `TERM=xterm-256color`, `COLORTERM=truecolor`, the secret variables
  removed; a generation counter so the UI re-snapshots only after output.
- `src/app/termview.rs`: the grid is one `allocate_exact_size`; the cell is
  `glyph_width('M') × row_height` of Plex Mono at `FS_MONO`. Backgrounds are
  merged into runs; text is laid out in runs of ASCII cells of one style (one
  galley each) and every other glyph (Thai, CJK, box drawing) cell by cell so
  a proportional fallback font cannot push the grid out of line. Bold = drawn
  twice 0.5 px apart (only Plex Mono Regular is bundled); italic / underline
  come from `TextFormat`.
- **Keys and focus.** While the grid has focus the view takes the events it
  uses out of `input.events` (so a ⌃W reaches the shell, not the app), and
  sets egui's focus-lock filter so Tab / arrows / Esc do not move focus. On
  macOS only ⌘K is taken (clear); every other ⌘ shortcut stays global — the
  keymap runs after the dock, so it still sees them. egui-winit turns ⌘C / ⌘V
  into `Event::Copy` / `Paste` (on Linux Ctrl+C is `Copy` too: with no
  selection it is sent as ^C).
- **Resize** is debounced 80 ms; the demo waits for the PTY to match the
  pane before typing, or the shot shows a half-width `\dt`.

### Bugs on the way

- The `terminal` demo never fired its screenshot: it waited for psql's `=>`
  prompt, but the demo user is a superuser and gets `=#`.
- `alternate_screen_round_trip` failed on its own fixture: "full screen" is
  11 characters on a 10-column test screen.
- The first demo shot was taken at the 100×24 spawn size; demo typing now
  waits for the resize.

### Full-screen programs (how good is "good enough")

`vim -u NONE` works through the engine (ignored live test
`live_vim_uses_the_alternate_screen`: alt screen, `~` lines, insert mode, `:q!`
back to the shell). htop is not installed on the build machine and the agent
cannot type into the window, so htop / vim were not tried by hand in the GUI —
the owner should (see the W2a report). Known gaps for W2b: vt100 truncates rows
on width change instead of re-flowing, no mouse reporting (the wheel sends
arrows on the alt screen instead), no cursor blink, no OSC 52 clipboard.

### Timings

`cargo build --release` after adding the two crates ~31 s incremental;
`cargo test` 154 passed, 6 ignored (0.4 s); each demo shot ~6–10 s.

## W1b — editor area + tool window, transpose grid, ERD target (Dec 2026)

The rest of v3 / W1: items 10, 6 and 11a of the owner's list, with his answer
to question 2 (results at the bottom by default, a setting to put them back
under the editor). Four commits, ~1 h 15 min of agent time including shots.

### What was built

- **Two dock zones** (`shell.rs`, new `toolwin.rs`). Rows still live in
  `consoles[i].tabs`; what changed is where a tab is drawn.
  `ResultTab::in_editor_area()` (explorer table = `Source::Table { from_console:
  false }`, or a DDL tab) → a new `Tab::Table(uid)` placed in the console's leaf.
  Everything else shows in the single `Tab::Results` of the tool window, which
  draws a strip of the *active* console's results and the one in front
  (`Console::results_uid`). `TOOL_TABS` = Results, Output, Problems, Terminal,
  inserted in that order wherever they are re-added.
- **Problems** = `lint::check` per statement of the active console (line,
  message, first line of SQL); click puts the caret there. **Terminal** = the
  V6 *Open terminal here* / *Copy connection command* buttons until W2.
- **Collapse** uses egui_dock's own leaf collapse (arrow on every tab bar),
  plus ⌘J / palette for the tool window. egui_dock's `node_update_collapsed`
  is `pub(crate)`, so `set_leaf_collapsed` repeats its parent bookkeeping
  (collapsed leaf counts, fully-collapsed flags) with the public `Node`
  setters. The split fraction is never touched, so expand restores the height
  and `layout.json` keeps both.
- **Placement** `results_placement = bottom | inline` in `settings.json`
  (Settings → Results, palette, `DBREAK_RESULTS`). Inline draws the same
  Results panel under the editor inside the console tab and gives the editor
  area 74 % of the height (bottom: 52 %). The notebook previews (V1) are a
  separate checkbox and win when both are on.
- **Layout migration**: `parse_layout` (tested) drops result / table / ERD
  tabs as before; a tree without Problems and Terminal is pre-W1b → the
  default layout once and a line in Output. Old `Tab::Result(u64)` stays in
  the enum only so old files still deserialize.
- **Transposed grid** (`grid.rs`): a `GridOpts::transposed` branch, not a new
  widget. It reuses the grid's `Cells` (cell drawing, inline editor, context
  menu, selection, find) and `header_cell` (sort click, column menu) and only
  changes geometry: sticky name column, sticky `#n` header, a `ScrollArea::
  both().show_viewport` with `transposed_window` (tested) so only the cells in
  view are laid out. Every cell is addressed by the real (row, column), so
  edits, Set NULL / DEFAULT, "Filter by this value" and copy need no mapping.
- **Record view** = the old one-row form, its own toggle (`record_view`); it
  and transpose switch each other off. The Record panel dock tab stays.
- **ERD** (`erd.rs`): `Scope::tab_title` → `ERD · <source> / <schema>`;
  `source_badge` paints a pill in the source colour with the group and schema
  in the canvas corner; source / schema combos at the start of the toolbar
  push `ErdAct::Source` / `Schema`, handled by `retarget_erd` (same view,
  positions re-read from `<ws>/erd/<source>.json` for that scope key, the
  source connects if needed).

### What broke, and the fix

- **Layout round-trip test failed on `null`.** A never-drawn tree has
  infinite rects, which serde_json writes as `null` and cannot read back; the
  app never saves before the first frame, so the tests replace the `x` / `y`
  nulls with 0. (A blanket `null → 0.0` also hit an integer field.)
- Caught while writing, before the first run: W1a's `activate_table_tab`
  focused the *console* (tables lived in the bottom area then), which would
  hide the reused table tab behind it — it now asks the dock for the table tab
  (`focus_table`); and a first `tool_leaf` split the editor leaf with an
  empty tab list, which egui_dock may prune — it became `place_tool_tab`,
  which splits with the tab it is placing.
- **Transpose demo edit landed on the wrong row**: staging the edit before
  the reload that applies the server sort + chip moved it to another row
  (pending edits are by page position). The demo now stages after the reload.
- Clippy: two collapsible `if let`s and a lazy doc continuation (a line
  starting with `+`).

### Decisions

- **One Results tab, not one dock tab per result.** "Switching consoles
  switches the results" is natural with a single tab that follows the active
  console; per-result dock tabs (V1) cannot hide when their console is in the
  background. Clicking a table tab makes its console the active one, so the
  bottom pane follows it too.
- **New results bring Results to the front and expand it** (only for the
  active console), like a query run does in DataGrip; Output stays one click
  away.
- **Problems and Terminal cannot be closed** (they also mark a W1b layout);
  Output can, as before.
- **Transposed columns are a fixed 170 px** and not resizable (the normal
  grid's per-column widths are about columns, which are rows here). Arrow keys
  still move in data order (↓ = next row, which is the next *column* on
  screen) — kept for W4's keymap work.
- **Demo shots fold the tool window** when it would only show "No results
  yet" (`transpose`, `record`, `erd`), so the grid / diagram gets the height.
- The ERD toolbar lost its second "100 %" button (the zoom label already
  resets); at 1280 px with the side pane open the Export button is still cut
  off on the right — the toolbar does not wrap yet.
- The new `layout` demo is a fourth W1b shot (`w1-layout.png`) because the
  layout is the main change and none of the three asked-for shots shows it.

## W1a — rename to DBreak, confirmations, export window (Dec 2026)

First phase of the v3 plan (`planning/datafastz-v3.md` in the channel repo):
the owner renamed the product **DBreak** ("ดีเบรก", DB + breakfast) and picked
the pancake-stack logo, then the everyday UX items 1, 7, 8 and 9 of the v3
list.

### What was built

- **Rename** in one commit: crate/binary, window title, MCP server name,
  `application_name`, MySQL `program_name`, docs, demo scripts. `src/env.rs`
  reads every switch as `DBREAK_<X>`, else `DATAFASTZ_<X>` with a queued note
  that the app prints to Output on the first frame (stderr for `--mcp`).
- **Config move** `~/.config/datafastz` → `~/.config/dbreak`: one `rename` when
  the old exists and the new does not; "both exist" leaves both alone and says
  so; unattended runs never do it. **Keychain**: entries move lazily — a
  missing password under `dbreak` is read once under `datafastz`, saved under
  the new service and the old entry deleted.
- **Logo**: tiled SVG + 1024 px PNG = window icon; the tile-less mark at 20 px
  in the top bar (reads better small) and in a new **About** window (logo
  click or palette). The cylinder logo stays as `docs/logo-old.svg`.
- **Tab reuse**: `find_table_tab` (tested) looks through every console's
  tabs for an explorer-opened tab of the same source + schema + table.
- **Run-statement highlight**: a painter slot reserved before the TextEdit is
  filled after layout, so the tint sits *under* the glyphs; `RunHint` caches
  `select_to_run` by (text hash, cursor).
- **Confirmation + linter**: `src/lint.rs` (pure, tested) and
  `src/app/confirm.rs`. `run_bound` became `run_checked(statements, Check)`
  (prod guard first, then the dialog); submit became `submit_checked`. DML run
  in a manual transaction is collected per console so Commit can show it.
- **Export window**: `export::Format` grew TSV / Markdown / Xlsx and an
  `Options` struct (defaults byte-for-byte the old CSV, tested). Whole-result
  exports pass the options to the db worker; Excel and transposed output are
  buffered and written by `Writer::finish_bytes`.

### What broke, and the fix

- **zsh does not split `$FILES`.** The first bulk rename ran `perl -pi` on one
  "file" named after the whole list; nothing changed. `xargs` fixed it.
- **`std::env::var` call sites differ** (`Result` vs `Option`, `.ok()`
  chains). A blanket regex left `.ok_or(())` noise; each site was cleaned by
  hand so the helper returns a plain `Option`.
- **A demo shot created `~/.config/dbreak`.** Query history was saved even in
  demo runs (an old leak), so the first screenshot made the new folder — and
  the owner's real migration would then have hit "both exist". History now
  loads and saves only when the run persists; the stray folder was removed.
- **CTE + DELETE.** `with x as (select 1) delete from t` looked like a SELECT
  to the linter; the write verb now wins over the SELECTs inside CTEs.
- **TSV quoting**: with the shared delimited writer, TSV now also quotes a
  field that contains `"` (CSV rules); copy-as TSV from the grid is unchanged.

### Decisions

- **Dialog wording**: why it asks comes first, then red linter lines, then the
  exact SQL (first 20 lines), then rows. Run is red when something is flagged
  or the source is prod, mint otherwise. Esc = Cancel.
- **"Don't ask again" is per source** and lives in `workspace.toml`
  (`no_confirm`), so it travels with the workspace; it is never offered for
  prod and never silences a WHERE-less UPDATE / DELETE. The connection editor
  has the matching toggle.
- **Truncate / Drop always ask**, even with "don't ask again" — they are rare
  and one click from the explorer. SQLite has no TRUNCATE: it gets `delete
  from`.
- **Submit asks for deletes or more than one updated row**: a single-cell edit
  stays one click.
- **The `confirm` demo** uses a console `delete from orders;` (WHERE-less, so
  the red warning shows) and never runs it; the old `submit` / `fk` demos
  bypass the dialog so their shots did not change.
- **Excel via `rust_xlsxwriter`** (no default features): ~20 s more on a cold
  build, nothing on incremental ones, so it shipped in the same commit.
- **Selected rows** = the page rows between the selection's first and last row
  (page order), all columns except the hidden row id.

## V6 — assistant, terminal, MCP (Dec 2026)

The last phase of the v2 plan. Owner's calls: both Claude API and Ollama; an
external-terminal button now, the in-app terminal later; the MCP server inside
the app (plus a headless `--mcp`).

### What was built

- **UI fix first:** the console header's key hints overlapped the data-source
  dropdown in narrow panes. They are measured each frame and fold into a `?`
  tooltip button when there is no room (`v5-sqlite.png` re-shot).
- **Open terminal here** (`src/app/terminal.rs`): writes a small script to the
  temp dir (mode 700) that exports the source's `PG*` / `MYSQL_*` /
  `DATAFASTZ_SQLITE`, unsets every password variable, runs the source's
  *pre-connect command* (cloud-sql-proxy …) and `exec`s the user's shell. macOS
  `open -a <app>`, Linux `$TERMINAL` / x-terminal-emulator, Windows wt / cmd.
  A test checks the script and the copied command never contain the password.
- **Assistant** (`src/ai/`, `src/app/assistant.rs`): an `AiProvider` trait with
  a streaming callback; each request runs on its own thread with a
  current-thread tokio runtime and sends `AiEvent`s over a channel the UI polls
  every frame. Claude = raw HTTP Messages API (there is no official Rust SDK),
  Ollama = `/api/chat` NDJSON + `/api/tags`. `FakeProvider` answers demo runs.
- **Context builder** (`src/ai/context.rs`): dialect, source name, one line per
  table (`schema.table (col type PK, fk_col → schema.table.col, …)`), console or
  selection, last error, optional 5 sample rows. Over budget (~6k tokens) it
  drops to key columns only, then lists as many tables as fit and counts the rest.
- **MCP** (`src/mcp/`): a pure tool layer over a `Db` trait (tested with a fake),
  a backend with one read-only session per source, and an rmcp 3.12 handler
  served on stdio (`datafastz --mcp`) or Streamable HTTP on 127.0.0.1 (hyper).

### Decisions

- **`anthropic-version: 2026-10-21`**, the current API version, rather than the
  old `2023-06-01`; no sampling parameters (current models reject them). For the
  models that accept it the request sets `fallbacks: "default"` with the
  `server-side-fallback-2026-07-01` beta header, so a refused turn is retried on
  a fallback model server-side instead of failing.
- **reqwest 0.12 with `rustls-tls` only, no `stream` feature:** `Response::chunk()`
  in a loop is enough for SSE / NDJSON and keeps `futures-util` out. 0.13 renamed
  the TLS features and pulls aws-lc-rs.
- **The key lives in the keychain** (account `ai-anthropic-api-key`, same
  service as DB passwords), `ANTHROPIC_API_KEY` as fallback. `Claude`'s `Debug`
  hides it; errors are built from the response body, never from headers.
- **Run from the assistant = insert at the end of the console, then the normal
  run path.** That way the result tab, history, `:name` prompt and prod guard all
  behave as if the user typed it. On a guarded source with writes closed, Run is
  disabled for any write statement (tested); Insert still works.
- **Quick asks show a short bubble** ("Fix it: [42703] column …") while the
  full prompt (statement + error) is what gets sent.
- **MCP read-only, three layers:** (1) one statement, first word in
  `select/with/values/table/show/explain/describe`; (2) no write or session word
  anywhere outside strings/comments (`insert`, `into`, `update` — also blocks
  `for update` —, `set`, `begin`, `pragma`, `analyze`, …); (3) the dialect's
  classifier. And the session itself is opened read-only
  (`default_transaction_read_only`, read-only SQLite, MySQL read-only
  transactions), so a `select` with side effects still cannot write.
- **HTTP MCP is off by default, loopback only.** rmcp's default `Host` allowlist
  (localhost / 127.0.0.1 / ::1) stops DNS rebinding; `enforce_origin_validation`
  with an empty list refuses any browser `Origin` (CLI clients send none). No
  auth token yet — anything on the machine can connect while it is on.
- **Served with hyper directly** (`TowerToHyperService`), not axum: reqwest
  already brings hyper 1, so the HTTP server adds little. Stopping = a oneshot
  that ends the accept loop, then the server's own runtime is shut down.
- **Headless `--mcp` writes only protocol to stdout**; the source list and every
  call go to stderr. `DATAFASTZ_NO_KEYCHAIN=1` skips the keychain for tests.

### Bugs met

- `"\n\` line continuations in a Rust string literal eat the next line's
  leading spaces — the canned demo SQL lost its indentation; now `concat!`.
- The assistant's code blocks widened the whole chat (a `LayoutJob` does not
  wrap unless `wrap.max_width` is set), pushing right-aligned bubbles off-screen.
- User bubbles drew text right-aligned (they inherit the right-to-left layout
  that places the bubble); the inside is now top-down / left-aligned.

### Left out

- In-app terminal (PTY + renderer) — next phase.
- The assistant does not use tool calling yet: it gets a schema summary every
  turn instead of asking for `describe_table` itself.
- MCP exposes every source of the workspace; per-source opt-out and an HTTP
  token are on the list. Pre-connect commands are not run by MCP.

## V5 — dialects: SQLite + MySQL (Dec 2026)

**Goal.** PLAN D21–D22: the same tree / grid / DDL / explain / ERD on more
than one engine. PostgreSQL moves behind a trait with zero behaviour change,
then SQLite and MySQL / MariaDB plug in. MongoDB is cut.

### Trait design

Two traits, split by whether they do I/O:

- **`Dialect`** (`&'static dyn`, `Sync`, pure, unit-tested): `quote_ident`,
  `literal`, `placeholder(n)` + `placeholders(sql)` (`:name` → `$n` / `?n` /
  `?`), `param_cast`, `paging(offset, limit)`, `kind_of(type) → TypeKind`,
  `keywords`, `is_read` (the prod guard), `explain(sql, analyze) → Option`,
  `row_id` (`ctid` / `rowid` / none), `error_aborts_tx`, `default_keyword`,
  `distinct_from`, `text_like`, `comparable`, `binds_parameters`, `ddl_note`.
  Everything the app used to hard-code as PostgreSQL text (`$1::int4`, `ctid`,
  `is distinct from`, `::text ilike`) now asks the source's dialect.
- **`Driver`** (one session): `load_schema`, `run` (one page), `batch`,
  `execute_dml`, `set_read_only`, `export`, `canceller`. Methods return
  `Pin<Box<dyn Future + 'a>>` *without* `Send`: the worker thread owns the
  session and `block_on`s one request at a time, so the futures never move
  threads and the trait stays object-safe without `async_trait`.

What stayed generic in the worker: the request/response protocol, transaction
bookkeeping (`in_tx`), the submit loop (BEGIN → each DML compared with its
expected row count → COMMIT / ROLLBACK) and `PageBuilder` (console = stream and
count all; table = 501-row look-ahead → "500+"; last page = ring buffer), so
the 501 boundary behaves identically on every engine and is tested once per
engine. `Column` now carries a `TypeKind` (Number / Text / Date / Json / Bool /
Bytes) from the dialect, and the grid, sort, stats, viewer and export use the
kind instead of matching PostgreSQL type names.

Refactor check: `stage`, `sort`, `fk`, `plan`, `export` and `erd` re-shot and
compared by pixel diff against the V1–V4 shots: ERD identical, the rest differ
only in timings. Two deliberate changes came later: views no longer get a
row id appended (a PostgreSQL view without a key used to fail on `ctid`), and
explorer roots show an engine badge.

### What differed per engine

| | PostgreSQL | SQLite | MySQL |
|---|---|---|---|
| client | tokio-postgres (async) | rusqlite bundled (blocking) | mysql_async (async) |
| parameters | values inlined as literals | `?1` bound | `?` bound (binary protocol) |
| row identity | `ctid` | `rowid` | none → no-PK grids read-only |
| a failed statement | aborts the transaction (auto rollback) | does not | does not |
| `DEFAULT` in VALUES | yes | no (`default values` / omit the column) | yes |
| UPDATE row count | rows matched | rows matched | rows *changed* unless `CLIENT_FOUND_ROWS` — we set it |
| cancel | cancel request on a new socket | `interrupt()` handle | `KILL QUERY <id>` on a new connection |

- **PostgreSQL keeps inlining** `:name` values: binding them as text breaks
  `int = text` comparisons, and the old behaviour is what V1–V4 shipped.
- **SQLite**: a `:memory:` source is a shared-cache URI named after the source
  id, so the introspection session and every console see the same tables.
  Read-only = reopen the file with `SQLITE_OPEN_READ_ONLY`; a memory database
  uses `pragma query_only`. `foreign_keys = on` and a 5 s busy timeout on
  every open. Expression columns have no declared type, so the type comes from
  the first value's storage class. Blobs print as `\x…` like bytea. A foreign
  key that names no columns points at the parent's primary key — resolved
  after all tables are read. Row counts are a real `count(*)` capped at 1M.
  `sqlite_master` upper-cases the leading `CREATE INDEX` of stored SQL
  (a test caught us expecting the text as typed).
- **MySQL**: `prefer_socket(false)` or `127.0.0.1` quietly goes to a unix
  socket; TLS `prefer` tries TLS (MySQL 8 ships a self-signed cert) and falls
  back. Plain statements use the text protocol so the server's own formatting
  reaches the grid; bound parameters come back typed and are formatted the
  same way. Wire type + flags give the column type (`enum`/`set` arrive as
  `STRING` with a flag; binary charset 63 splits `varchar`/`varbinary` and
  `text`/`blob`). Literals double backslashes (default `sql_mode`).
  `information_schema` gives keys in five queries; the DDL view is the
  server's `SHOW CREATE`, one round trip per object (capped at 300 objects).
  The SSH tunnel needed no change: it was already a plain local port forward.

### Blocking vs async

rusqlite is blocking. Each call runs on `tokio::task::spawn_blocking` with the
connection behind `Arc<Mutex<_>>`; the worker's shape (one session, one request
at a time, `block_on`) did not change. The interrupt handle is cloned out
beforehand so the UI thread can stop a long query while the mutex is held.
Export runs the whole pass on the blocking pool and sends progress back over a
tokio channel that the worker `select!`s on.

### Plan parsing

- PostgreSQL: unchanged (`EXPLAIN (FORMAT JSON)`).
- SQLite: `EXPLAIN QUERY PLAN` rows `(id, parent, notused, detail)` → a tree by
  parent id; no costs, so the plan tab hides the cost/rows columns and says so.
  `SCAN t` without `USING` is flagged as a full scan.
- MySQL: `EXPLAIN FORMAT=JSON` walks `query_block` → `ordering_operation` /
  `grouping_operation` / `nested_loop` / `table` / `union_result` / subqueries.
  Cost per table = `read_cost + eval_cost` (`prefix_cost` is cumulative along
  the join and double-counted); `access_type` becomes words ("Full table scan",
  "Unique key lookup"), `ALL` is the highlighted full scan. ANALYZE returns the
  indented `->` tree; it is parsed by indentation with `cost= rows=` and
  `actual time=a..b rows= loops=`. A plain `explain` stays a normal result tab.
  `plan::from_page` recognises all three by their column names.

### Build times (incremental, touch `src/main.rs`, M-series Mac)

| | before V5 | after V5 |
|---|---|---|
| `cargo build` (debug) | ~2.1 s | ~2.4–4.5 s |
| `cargo build --release` | ~16.7 s | ~21.2 s |

Kept small on purpose: rusqlite with `bundled` + `column_decltype` only (no
default features), mysql_async with `minimal-rust` + `native-tls-tls` (no
`derive`, no `binlog`, no zlib C library, reuses the native-tls we already
link for PostgreSQL). The one-off clean build grows by bundled SQLite's C
compile and mysql_common.

### Tests

- Dialect unit tests for all three (quoting, literals, paging, read
  classifier, type kinds, placeholder conversion, explain text).
- SQLite on `:memory:` through the real worker: introspection (composite PK,
  FK to an implicit PK, on delete cascade, indexes, views, ERD model), the 501
  boundary, submit by `rowid` + rollback on a wrong row count, read-only
  refusal (file + memory) and the write window, bound parameters, plan tree.
- MySQL and PostgreSQL live tests are `#[ignore]` and opt in with
  `DATAFASTZ_TEST_MYSQL` / `DATAFASTZ_TEST_PG` (both green against the demo
  containers: introspection, paging, binary-protocol parameters, submit +
  rollback, `ERROR 1792` / `25006` read-only refusal, plan tree).

### Left out

- MongoDB (cut in the plan).
- SQLite `ATTACH`ed databases (only `main` is introspected) and EXPLAIN costs
  (SQLite has none).
- MySQL grids without a primary key are read-only (no row id to aim at);
  binary columns are shown as hex but edits would write the hex text.
- More than 300 MySQL objects: the DDL view falls back to the generated
  (PostgreSQL-flavoured) text.

## V4 — ERD + relationship graph (Dec 2026)

**Goal.** PLAN §3-C items 18–19: a Liam-style ER diagram (zoom / pan, key
icons, crow's feet, click a table to highlight what it touches, side pane,
auto-layout, export) and a relationship graph as a second view of the same
engine, drawn on egui's painter.

### What we built

- `src/db.rs`: the constraint query now also returns `conkey` / `confrelid` /
  `confkey` / `confdeltype` / `confupdtype`, the index query `indkey`, the table
  query `reltuples`. Attribute numbers are turned into names after the column
  query, so it is still one query per kind, cached in the source's schema model.
- `src/erd/model.rs`: tables with flagged columns (pk, fk target, unique,
  indexed) and relations (columns both ends, 1:1 vs 1:N, optional, on delete /
  on update), `focus(table, hops)` by BFS.
- `src/erd/layout.rs`, `geom.rs`, `graph.rs`, `svg.rs`, `png.rs`: pure and tested;
  `canvas.rs`: the egui part; `src/app/erd.rs`: the dock tab, toolbar, side
  pane, persistence, export, demos.
- `demo/seed-erd.sql`: a 12-table `shop` schema (1:N, a 1:1 payment, a
  self-referencing category tree, a many-to-many join, composite keys, every
  common ON DELETE action, a little data, `analyze` for the row badges).

### Decisions

- **Layout: layered, not force-directed, for the diagram.** Cards with columns
  need straight columns of cards to read; FK direction gives a natural left →
  right order (referenced tables left). Steps: connected components; cycle
  breaking by an iterative DFS that ignores edges back onto the stack;
  longest-path layering; 8 alternating barycentre sweeps; cards stacked per
  layer and centred; components stacked biggest first; tables without
  relations in a √n-wide grid below. Tables are visited in name order, so the
  output does not depend on catalog order (a test shuffles the input). 200
  tables lay out in a few milliseconds; the result is cached and only redone on
  a schema reload, the keys-only toggle or Re-layout.
- **Card sizes come from a character-width estimate**, not measured text, so
  the layout and the SVG writer need no font and stay pure. The canvas clips
  text to the card in case the estimate is short.
- **Edges: cubic beziers between column rows**, leaving the side that faces
  the other card; cards in the same layer (or a self-reference) leave and enter
  on the right and bulge out. Orthogonal routing would need obstacle avoidance
  to look better than this; curves read fine at 12 tables and degrade
  gracefully at 200. Markers are information engineering: crow's foot for
  many, two bars for one, a circle for a nullable FK.
- **One geometry, three renderers.** `geom.rs` produces card rects, row rects,
  curves and marker segments; the canvas, the SVG writer and (through the SVG)
  the PNG all draw the same numbers.
- **PNG = our SVG rasterised by resvg** (tiny-skia underneath, text through
  usvg with the app's bundled fonts) at 2×, on a background thread. An
  offscreen egui pass in eframe would need our own GL framebuffer and a second
  frame of the whole UI; writing a text rasteriser for tiny-skia by hand would
  duplicate what usvg already does. Cost: about 1 MB of crates.
- **Graph: Fruchterman–Reingold** with a cooling temperature, extra push
  when circles would touch and a weak pull to the centre so components stay in
  view. 300 steps, 5 per frame ≈ 1 s, then frozen; the view refits while it
  moves. Circle radius grows with log(rows).
- **`Tab::Erd(u64)`, not `Tab::Erd { source, scope }`**: dock tabs must be
  `Copy + Hash` (the dock layout is serialised), so the tab holds a uid and the
  view (source, scope, model, layout, camera, selection) lives in `app.erds`.
  ERD tabs are not restored with the layout; they rebuild in milliseconds.
- **Positions per data source and scope** in `<workspace>/erd/<source>.json`
  (`"schema:shop" → table → [x, y]`), because a focused view's auto-layout is
  different from the schema's, and mixing them scatters the cards.
- Cross-schema FKs are dropped in a schema diagram and kept in a focus view.

### What was hard in the egui painter

- **The first fit was wrong.** The side pane settles its width a frame after
  the canvas is first allocated, so a fit done on frame one left cards under
  the pane. The canvas now remembers that the view is an untouched fit and
  refits when its size changes, until the user pans or zooms.
- **Context menus on painted items**: `Response::context_menu` has to be called
  every frame while the menu is open, but the canvas only knew about the
  right-click on its frame. The canvas now hands the item's response back
  whenever its menu is open.
- **Hit-testing**: cards use `ui.interact` per card (on top of the canvas's own
  click-and-drag), edges are sampled into 24 segments for hover distance.
- **Translucent tints over lines**: the selected circle's tint let edges show
  through; draw an opaque base first.
- ctrl+scroll already arrives as `zoom_delta`, so plain scroll pans and zoom
  never fights it.

### Left out (and why)

- **Orthogonal edge routing** with obstacle avoidance: the curves are good
  enough at this size; worth doing if real 50+ table schemas look tangled.
- **Not checked on a real 50+ table database yet** (PLAN's V4 criterion): the
  layout test covers 200 synthetic tables; frame time on the owner's DB still
  needs a look.
- Graph positions are not saved (the force layout is deterministic, it comes
  back the same).
- Filter by table name inside the ERD, comments on cards, and an "add a
  relation" editor.

## V3 — workspace + many connections (Dec 2026)

**Goal.** PLAN §3-B items 11, 14, 15, §3-D item 22 and §3-G: open two databases
at once, move consoles between them, close and reopen the app and get the
layout and the console files back. Guard prod.

### What we built

- `src/workspace.rs` (pure, tested): `DataSource` (group, colour, SSL mode,
  read-only, SSH), `WorkspaceFile` ↔ TOML, `postgres://` URL parser
  (percent-decoding, IPv6 hosts, `sslmode` / `host` / `port` / … query params),
  workspace paths and the one-time migration, snippets and Tab expansion.
- `src/sql.rs`: `classify` → `Access::{Read, Write}` by the first keyword, with
  strings, comments and dollar quotes skipped; `select … into`, a `with` that
  contains a write, and `explain analyze` of DML are writes; transaction and
  session commands are reads.
- `src/secrets.rs`: keychain through `keyring`, session memory first and as the
  fallback; nothing ever logs a password.
- `src/tunnel.rs`: SSH local port forward through `russh`.
- `src/db.rs`: `ConnectionInfo::from_source`, TLS, tunnel per session,
  read-only sessions, `Request::SetReadOnly`, `test_connection` (version,
  connect ms, round trip ms). Its `Debug` hides the password.
- `src/app/sources.rs`: source state (one introspection worker per source),
  explorer roots and their context menu, console ↔ source binding, the guard
  (refusal panel, confirm window, 10-minute write window), the connection
  editor window.
- `src/app/files.rs`: consoles as `.sql` files with a 1 s debounced autosave,
  the Queries panel, snippets, workspace switching / creation.
- Shell: the top-bar chip is a source switcher, the status bar shows the source
  and READ-ONLY, palette actions for sources, writes and workspaces,
  `--workspace <name>` on the command line.
- Demo modes `sources`, `readonly`, `readonly-allow`, `editor` and the
  `v3-*.png` shots.

### Decisions

- **Keychain: `keyring` 4 with its default backends** (macOS Keychain, Windows
  Credential Manager, Secret Service over zbus). A password read once is kept
  in memory for the session, so the keychain asks at most once. If the keychain
  errors, passwords stay in memory and the editor shows why. Demo, screenshot
  and test runs never touch the keychain (`DATAFASTZ_DEMO` / `SCREENSHOT` set →
  memory only), so nothing prompts during unattended runs.
- **TLS: `postgres-native-tls` + `native-tls`.** It uses the platform's TLS
  and trust store (Security.framework, SChannel, OpenSSL on Linux), so company
  CAs installed in the system just work, and it needs no extra C toolchain on
  macOS / Windows. `prefer` and `require` encrypt without verifying (what libpq
  does); `verify-full` checks the chain and the host name. `verify-ca` is not a
  separate mode: use `verify-full`. Through an SSH tunnel the TLS peer is
  `127.0.0.1`, so `verify-full` checks the chain but not the host name there.
- **SSH: `russh` with the `ring` backend** (`default-features = false`), which
  avoids building aws-lc. Host keys must already be in known_hosts — an unknown
  or changed key is refused with the `ssh` command to run, never trusted on
  first use. Auth: key file without passphrase, or every key the agent offers.
  One tunnel per session (each console and the introspection worker has its
  own); simple, and a dropped tunnel only affects one session.
- **Defence in depth for prod.** The client-side classifier refuses writes
  before sending, and guarded sessions also start with
  `-c default_transaction_read_only=on`. "Allow writes for 10 minutes" flips it
  with `Request::SetReadOnly(false)` on that source's sessions and back when the
  window ends, so a statement the classifier misses still fails on the server.
- **Everything per workspace**: `~/.config/datafastz/workspaces/<ws>/` holds
  `workspace.toml`, `layout.json`, `settings.json`, `snippets.toml` and
  `queries/*.sql`. The old root `layout.json` / `settings.json` move into
  `default/` once. Query history stays global (`history.jsonl`) and records the
  source name.
- **Switching workspace starts a new process** (`current_exe --workspace x`)
  and closes this window, instead of tearing down and rebuilding every worker
  in place. Simpler, and nothing leaks between workspaces.
- **Console tabs keep their uid in `workspace.toml`**, so the saved dock layout
  still matches after a restart; unknown uids fall back to the first console.
- **Saved sources connect lazily** (on expand, on run, on picking them in a
  console); only the unsaved `env` source connects at start.

### What broke

- `workspace.toml` was not written on the first start: the "last saved" copy
  was initialised to the current state, so nothing looked changed. It now
  starts empty.
- Screenshot runs never fired when the app was idle: egui stops repainting.
  The screenshot driver now asks for a repaint every 250 ms until it is ready.
- A restored workspace made a different console active than the one in front
  of the dock. The active console now comes from the dock's front tab.
- Borrow-checker fights when grid editing (insert row, build DML) needed the
  source's columns while a result tab was borrowed: the source index is
  computed first and the columns are read through a free function.
- Testing the agent login added a throwaway key to the developer's own agent
  (a too-long `ssh-agent -a` socket path made `ssh-add` fall back to the
  default agent); it was removed with `ssh-add -d`. Use a short socket path.

### Left out

- No password prompt dialog: a source without a stored password connects
  without one (fine for trust / peer auth); set it in the editor.
- SSH keys with a passphrase: load them into the ssh-agent instead.
- `verify-ca` (same as `verify-full`), client certificates, host-name
  checking through an SSH tunnel.
- No shared tunnel across sessions.
- Query files closed in the Queries panel do not remember their source when
  reopened; they bind to the active source.

## V2 — data table (Dec 2026)

**Goal.** PLAN §3-A items 1–10: do the four things from the owner's clip (sort,
edit, delete, add) without scrolling to find the row and without reading the
Output tab, plus the grid tools a daily driver needs.

### What we built

- `src/view.rs` (pure, tested): column kinds, a typed comparator (money-aware
  numbers, timestamps with offsets / time-of-day / ±infinity as epoch seconds,
  case-folded text, NULLs last both ways), multi-key stable sort, header-click
  rules, filter chips (`=`, `is distinct from`, `>`…, contains / starts with as
  `::text ilike` with escaped wildcards, `in`, null tests) → SQL and → client
  matcher, `where_clause` joining the free text and the chips.
- `src/export.rs`: TSV / CSV / JSON / INSERT / UPDATE (by key) / Markdown
  formatters and a streaming `Writer` used by the worker.
- `src/db.rs`: `Request::Export` with progress, cancel flag and elapsed time;
  `Response::Error` carries the failing statement for the banner.
- `src/app/grid.rs`: the grid rewritten around a display order (sort, page
  filter, inserted rows), range selection, find highlights, cell and header
  context menus, frozen first column, width capture.
- `src/app/table.rs`: filter bar, find bar, error banner, export strip, pager,
  cell viewer window, record form; `shell.rs`: Record dock tab, palette actions
  (transpose, record, find, density, freeze), grid prefs in `settings.json`.
- Demo modes `sort`, `newrow`, `transpose`, `record`, `viewer`, `viewer-image`,
  `filter`, `export`, `fk` and the `v2-*.png` screenshots.

### Decisions

- **Display permutation, not moving rows.** Staged edits are keyed by the row's
  index in the loaded page (inserts at `n_db + k`). Sorting or page-filtering
  only builds a `Vec<usize>` of display positions each frame, so an edit, a
  pending delete or the selection can never jump to another row. New rows carry
  an "after row r" anchor so they show under the row they were added from.
- **Explorer tables sort and filter on the server, console results on the
  client.** A console result is whatever the user's SQL returned; rewriting it
  with `ORDER BY` would change its meaning. The pager says "sorted on this page"
  / "filtered on this page" so nobody mistakes it for the whole result.
- **Console totals are already exact** (the console streams every row), so the
  `500+` / `count` button only appears for explorer tables, which page with a
  look-ahead row.
- **Export through a cursor instead of an OFFSET/LIMIT loop.** `BEGIN READ
  ONLY` → `DECLARE … NO SCROLL CURSOR` → `FETCH 1000` until empty → `CLOSE`
  → `ROLLBACK`. One scan, one snapshot (no rows skipped or doubled by
  concurrent writes), no O(n²) offsets. Inside a user transaction it reuses it.
  Cancel is an `AtomicBool` checked between fetches.
- **Pager under the grid**, not in the toolbar: the toolbar keeps actions, the
  bar keeps position, and the toolbar stopped wrapping on narrow docks.
- **Frozen first column = two tables** side by side sharing one vertical
  offset; egui_extras has no sticky columns.
- **Prefs keys:** `schema.table` for explorer tables (saved), `result:<uid>`
  for console results (kept for the session only, never written).
- **Grid shortcuts go to the focused result** (`focus_result`), so Cmd+C in the
  console editor still copies editor text.
- Transpose is a toolbar toggle and a palette command: Cmd+T is already "new
  console".

### What broke, and the fix

- **Sort arrows were unreadable.** The Phosphor "sort ascending" glyphs look
  alike at 12 px and the key index was clipped in narrow int columns. Fix:
  plain arrow up / down, int columns 104 px wide.
- **Timestamp order.** `…50.7103` vs `…50.71` compared as text puts the longer
  one first; parsing fractions as numbers fixed it (a test pins it).
- **TSV quoting** first quoted any cell containing `"`, which turned every JSON
  value into `"{""n"": 1}"` on paste. Now only tabs, newlines or a leading quote
  trigger quoting (the test caught it).
- **`scroll_to_row` with `Align::Center`** cut the first row of a new insert
  under the header; `None` (just make it visible) is right.
- **Find did not jump** to a match on another screen; the find state now has a
  one-shot `jump` the grid consumes.
- **Filter bar overflow.** `available_width()` inside `horizontal_wrapped`
  does not know the frame sizes of the next widgets, so the draft group ran
  off the edge. We measure the room left on the row and break it ourselves.
- **The image viewer hid its buttons**: `centered_and_justified` took all the
  remaining height. `vertical_centered` plus a capped image size keeps the
  footer on screen.
- egui 0.38 API drift: `Id::new` → `Id::unique` for windows, `size_vec2` →
  `resolution_vec2`, `ScrollArea` offset via `clamped_offset()`.

### Left out (and why)

- **xlsx export** — needs another crate and nobody asked; CSV opens in every
  sheet app.
- **Full date-time picker** — the helper shows UTC / local / epoch and "now";
  a calendar widget is a lot of UI for little gain.
- **Column reordering by drag** — egui_extras tables have no column drag;
  hide / show covers the common case.
- **Free SQL `where` for console results** — it would mean evaluating SQL on
  the client; chips cover page filtering, and the console can just edit its SQL.
- **Narrow result docks**: with the Record tab open the pager's right side and
  the filter "+" can clip; the bar does not wrap yet.

## V1 — new shell (Dec 2026)

**Goal.** The owner's verdict on R5: "too old — monospace grey everywhere, no
icons, nine buttons in one row". V1 keeps every R1–R5 feature and rebuilds the
look as a modern IDE (VS Code / Zed style) on egui, with our own small design
system. No GPUI, no HTML mock.

### What we built

- `src/ui/`: tokens (dark + light palettes, spacing 4/8/12/16, radius 6, font
  sizes), fonts, widgets (icon button, toolbar group, chip, badge, panel header,
  key hint, empty state, callout, primary button), toasts, command palette with
  a small fuzzy scorer (tested).
- `src/app/shell.rs`: top bar, activity bar, side panel (Explorer / Queries /
  Settings), status bar, egui_dock centre, palette actions, layout + settings
  persistence.
- `src/app/grid.rs`: the grid, plan view and stats moved out of the 2,500-line
  `app.rs` and restyled (type under name, PK/FK icons, NULL italic, numbers
  right-aligned mono, yolk border on staged cells, selected-row tint).
- Result toolbar regrouped into nav · data · edit (Submit + "N changes") · view.
- Every screenshot in `docs/screenshots/` retaken from the demo modes, plus
  `v1-shell.png`, `v1-light.png`, `v1-palette.png`.

### What broke, and the fix

- **Icons drew as the wrong glyphs.** Inter ships 745 private-use glyphs and
  307 of them sit on the same codepoints as Phosphor. Inter comes first in the
  font list, so it won. Fix: subset Inter with fontTools to drop U+E000–F8FF
  (allowed by the OFL; Inter declares no Reserved Font Name). Phosphor cannot go
  first either: it maps a–z to blank ligature glyphs.
- **⌘ ↵ ⇧ ⌃ showed as boxes** in key hints: IBM Plex Mono has no such glyphs,
  Inter does. Key hints use the proportional font.
- **Line-number gutter was invisible.** `TextEdit::margin` is ignored when the
  frame is `Frame::NONE`, so the numbers were painted under the text. Fix: a
  fixed spacer left of the editor; same fix later for the DDL tab, whose text
  sat flush against the panel edge.
- **Completion demo screenshot had no popup.** A focus request lands a frame
  late and the popup closes when the editor is not focused. The demo now keeps
  its "forced" flag on for the whole run.
- **Parameters window and toasts were caught half transparent** by the
  screenshot: windows, the palette and toasts use `fade_in(false)`.
- **Notebook mode squeezed the inline results.** The editor now fits its text
  in notebook mode and the dock split moves to 0.7.
- **Status bar said "1 rows" for a plan** — it now says plan / DDL / error.
- **Column stats never ran for numbers (R5 bug).** `stats_panel` called the
  value parser on the *type name*; it now checks the type (`int4`, `numeric`, …).
- **Layout never saved.** The save was throttled to once a second, but egui
  does not repaint when idle, so the frame after the throttle never came. It now
  compares first and, when something changed inside the window, asks for one
  repaint after the throttle.
- **`submit` demo failed with an FK error.** The seed's heap order puts a
  referenced row last on page 1, and the demo deletes the last row. The shot now
  uses `select * from menu where id > 2490 order by id` (the last row has no
  orders); `demo/up.sh` resets the DB afterwards.
- The `table:<t>` demo hard-codes a calories/price filter and sort, so it only
  fits `menu`; the no-PK shot uses `select * from notes` + `stage` instead.

### Decisions

- **IBM Plex Mono, not JetBrains Mono.** The README promises no JetBrains
  assets; Plex Mono matches the Thai fallback we already ship.
- **Dock tabs refer to stable uids**, not vector indices: consoles get a uid
  (the first is always 1) and results get one from a counter starting at 100.
  `sync_dock()` adds missing tabs and drops dead ones every frame, so the
  existing code that pushes/removes results did not change.
- **A "Results" placeholder tab** holds the results area (with an empty state)
  until the first result arrives, so the split does not collapse.
- **egui_dock workaround — "active console".** The old code reads
  `self.active` everywhere. While a dock tab draws, the app sets `active` to
  that tab's console and restores it afterwards unless the user interacted
  there (focus or a click inside), so clicking a console tab or its result makes
  it active, as before.
- **Layout normalised on load:** the saved first console is renamed to uid 1,
  saved result tabs fold into the placeholder, duplicates are dropped. Floating
  windows are off (`allowed_in_windows = false`) to keep restore simple.
- **Demo and screenshot runs never read or write saved state**, so README
  shots look the same on every machine.
- **No "Connected" toast:** the connection chip already shows it; toasts are for
  things you might miss (errors, submits, copies, exports).
