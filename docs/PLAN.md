<!-- copy of planning/datafastz-v2.md in the breakfastz repo (source of truth for the channel side); keep both in sync -->

# DBreak v2 — จาก "DataGrip clone" ไปเป็น IDE + data table ยุค AI

ร่าง 5 ธ.ค. 2026 (จากปิงลองใช้ R5 แล้วบอกว่า "พอใช้ได้ แต่ยังห่าง DataGrip" + รายการ 12 ข้อ) · เอกสารนี้ = research + แผนสำหรับ subagent (Opus) ไปทำต่อ · โค้ด = repo นี้ (MIT, ตัวตน dolphinep) · GitHub **private** `dolphinep/dbreak` (สร้าง 5 ธ.ค. 2026) — push ได้เฉพาะเมื่อปิงสั่ง

## 0. สิ่งที่เห็นจากคลิปปิงลอง (Screen Recording 4 ธ.ค. 23:29)
- รัน `select * from menu` จาก console → **คลิกหัวคอลัมน์ไม่ sort** เพราะ sort เปิดเฉพาะตารางที่เปิดจาก tree (`Source::Table { from_console: false }`) — ผลจาก console ต้อง sort ฝั่ง client ได้ด้วย (DataGrip ก็ sort ฝั่ง client เมื่อผลมาจาก query)
- กด `+ row` → แถวใหม่โผล่ล่างสุดของ 500 แถว ต้องเลื่อนลงไปหา → ปิงอยากให้อยู่บนสุด (หรือ "ตามที่กำลังดู")
- ลบแถว id=8 ติด FK → error ขึ้นใน Output ข้างล่าง ไม่มี toast/แผงใกล้กริด
- ตัวหนังสือทั้งแอปเป็น monospace/เทา ไม่มีไอคอน ไม่มี hierarchy → "UI เก่าเกิน"
- ปุ่มเยอะเรียงแถวเดียว (reload / Stats / Export / where / + row / - row / Submit / Revert / Preview) ไม่มี grouping

## 1. Research — ใครทำอะไรได้บ้าง (ธ.ค. 2026)

| เครื่องมือ | จุดเด่นที่ควรขโมยไอเดีย | ที่มา |
|---|---|---|
| **DataGrip 2026.2** | AI chat รัน Junie / Claude Agent / Codex ในตัว + **MCP server ในตัว** (ให้ agent ข้างนอกคุยกับ DB ผ่าน IDE), text-to-SQL ใช้ schema จริง, รัน query ให้เองเมื่ออนุญาต | [JetBrains AI with databases](https://www.jetbrains.com/help/ai-assistant/use-ai-with-databases.html), [jamsql roundup](https://jamsql.com/alternatives/best-sql-ide-ai/) |
| **TablePlus** | เปิดใน 1 วิ, native, ตาราง responsive กับข้อมูลใหญ่, filter bar แบบ chip, Cmd+K ทุกอย่าง, ซื้อขาด $99 | [DEV best clients 2026](https://dev.to/dory-nemo/best-database-clients-in-2026-top-sql-gui-tools-compared-42dm), [bytebase](https://www.bytebase.com/blog/top-mysql-gui-client/) |
| **Beekeeper Studio** | UI สะอาด, AI Shell (schema → OpenAI/Copilot/Gemini), open source community edition — แต่ Electron กิน RAM | [futurepicker](https://futurepicker.com/en/dbeaver-alternatives-database-tools-2026/) |
| **DBeaver** | ครอบ 80+ DB, ERD ในตัว, AI Chat ฟรีใน Community (ใช้ key ตัวเอง) — แต่ช้า/หนัก (JVM) | [jetadmin](https://www.jetadmin.io/blog/best-sql-gui-tools/) |
| **Liam ERD** (OSS, Apache-2) | ER diagram โต้ตอบได้: zoom/pan/filter, **ไฮไลต์ความสัมพันธ์**, คลิกตารางเปิด side pane (comment/index/ตารางที่เกี่ยว), รองรับ 100+ ตาราง, อ่าน schema จาก Postgres/Prisma/Rails | [liam-hq/liam](https://github.com/liam-hq/liam), [docs](https://liambx.com/docs), [HackerNoon](https://hackernoon.com/new-open-source-tool-lets-you-auto-generate-er-diagrams-for-database-visualization) |
| **DBFlux / Slick DataUI / tables / DBDelve / PGUI** (Rust + GPUI) | คลื่น Rust DB client ปีนี้ใช้ **GPUI ของ Zed** เป็นหลัก — keyboard-first, Postgres/MySQL/Mongo/Redis, sqlx+tokio · egui มี Ferox (Postgres, mpsc ไม่บล็อก UI) และ Rustable (egui + WASM demo) | [DBFlux](https://awesome.ecosyste.ms/projects/github.com%2F0xerwin1%2Fdbflux), [tables](https://github.com/wess/tables), [Ferox](https://dev.to/frkdrgt/i-built-a-postgresql-client-in-rust-because-dbeaver-was-eating-my-ram-1eg1), [Rustable HN](https://news.ycombinator.com/item?id=50347524) |
| **Vanna.ai / db-agent** | text-to-SQL แบบ self-host มี guardrail (read-only, row limit, schema-aware) | [db-agent](https://github.com/db-agent/db-agent), [bytebase text-to-SQL](https://www.bytebase.com/blog/top-text-to-sql-query-tools/) |

**สรุปเทรนด์:** (1) native + เร็ว ชนะ Electron/JVM (2) AI = agent ที่เห็น schema จริงและรันได้ ไม่ใช่แค่ chat (3) MCP server ในตัวกำลังเป็นมาตรฐาน (4) ERD แบบ Liam คือเรฟหน้าตาที่คนชอบ (5) Rust DB client ใหม่ๆ ทุกตัวยังเล็ก (<5k ดาว) — ช่องว่างยังมี

## 2. Stack — คง egui หรือย้าย GPUI?

| | egui 0.38 (ที่ใช้อยู่) | GPUI (Zed) |
|---|---|---|
| โค้ดเดิม ~3,000 บรรทัด | ใช้ต่อได้ทั้งหมด | ทิ้ง UI เขียนใหม่ (db/sql/plan/ddl/complete ใช้ต่อได้) |
| หน้าตา "ยุค AI" | ทำได้ แต่ต้องแต่ง Style เอง + ไอคอน (egui-phosphor) + font — ค่าเริ่มต้นดูเก่าจริง | สวยกว่าโดยกำเนิด (Zed look) |
| Docking / แท็บลากได้ | **egui_dock 0.23** (egui 0.38 พอดี) | ต้องเขียนเอง (gpui-component มี) |
| Terminal ในแอป | egui_term 0.1 ติด egui 0.31 (ต้อง fork/bump) หรือทำเองบน alacritty_terminal | Zed มี terminal อยู่แล้วแต่ไม่ใช่ crate แยกง่ายๆ |
| Graph/ERD | วาดเอง (egui painter ทำได้สบาย) หรือ egui_graphs (0.36 ไม่ตรง) | วาดเอง |
| Markdown (AI chat) | egui_commonmark 0.27 ✓ | ไม่มี |
| เสถียร/เอกสาร | ดีมาก | API เปลี่ยนบ่อย, เอกสารน้อย |

**ข้อเสนอ: คง egui + egui_dock ไปก่อน** แต่ทำ **design system ของเราเอง** เป็นชั้นเดียว (`src/ui/`: tokens สี/ระยะ/ฟอนต์, ปุ่ม/chip/toolbar/sidebar/statusbar/toast/command palette) ให้ทุกหน้าใช้ — ถ้าภายหลังอยากย้าย GPUI ก็ย้ายทีละ widget · เหตุผล: ซีรีส์คลิปต้องเดินเร็ว และ egui ให้เราทำ ERD / plan tree / kinetic บนจอได้ด้วย painter เอง

Crate ที่ตรง egui 0.38 แล้ว: `egui_dock 0.23`, `egui-phosphor 0.15` (ไอคอน), `egui_commonmark 0.27`, `egui_plot 0.39` · ยังไม่ตรง: `egui_code_editor 0.5` (0.37), `egui_graphs 0.32` (0.36), `egui_term 0.1` (0.31)

## 3. Feature list (จัดกลุ่ม + ลำดับความสำคัญ)

ลำดับ = **UX/UI ก่อน** ตามที่ปิงบอก ("most important is uxui — ide + data table") แล้วค่อยของใหญ่ (ERD, dialect, terminal, AI)

### A. Data table ให้เท่า DataGrip/TablePlus (เร็ว ได้ใช้ทุกวัน)
1. **Sort คลิกหัวคอลัมน์ทุกผลลัพธ์** — explorer table = ORDER BY ฝั่ง server (มีแล้ว) · console result = sort ฝั่ง client บนหน้า (ตัวเลข/วันที่/ข้อความ) + Shift-click หลายคอลัมน์ · ลูกศรที่หัว
2. **Pagination ชัดเจน** — แถบล่างแบบ "1–500 of 2,503 · ◀ ▶ · rows per page" + กระโดดหน้า + ช่อง "go to row" · ถ้า console ไม่มี total แสดง "500+" และปุ่ม "count" กดนับ
3. **แถวใหม่อยู่บนสุด** (หรือใต้แถวที่เลือก) + เลื่อนไปหาอัตโนมัติ + โฟกัสเซลล์แรกที่แก้ได้ · Cmd+N
4. **Transpose view** (แถวเดียวแนวตั้ง: คอลัมน์ | ค่า) สลับด้วยปุ่ม/Cmd+T · + **record view** แผงขวาแสดงแถวที่เลือก (แก้ได้ เหมาะกับ json/text ยาว)
5. **Cell viewer/editor** — ดับเบิลคลิกค่ายาว เปิด popup: text / JSON (pretty + fold) / hex (bytea) / image (photo) / datetime picker
6. **Filter bar แบบ chip** (TablePlus) — พิมพ์ `price > 50` หรือเลือกคอลัมน์+operator+ค่า → ต่อเป็น WHERE · ค้นหาในหน้า (Cmd+F) ไฮไลต์
7. **Copy เป็น** — TSV (วาง Excel), CSV, JSON, **INSERT statements**, Markdown table · เลือกช่วงเซลล์ (drag) + copy column name
8. **Export ทั้งผล** (ไม่ใช่แค่หน้า) — CSV / JSON / **SQL INSERT / SQL UPDATE** / Excel(xlsx) · stream ทีละหน้าเขียนไฟล์ มี progress
9. Error ใกล้ที่เกิด — toast มุมขวาล่าง + แถบแดงเหนือกริด (FK, unique) + ปุ่ม "show statement"
10. Column width จำได้, ซ่อน/จัดเรียงคอลัมน์, freeze คอลัมน์แรก, row height เลือก (compact/normal)

### B. IDE shell (ความรู้สึก "เป็น IDE")
11. **Workspace + หลาย connection พร้อมกัน** — ซ้าย: tree หลาย data source (สี/ไอคอน/กลุ่ม dev/staging/prod แบบ DataGrip, **prod = read-only + สีแดง**) · เก็บ `~/.config/dbreak/workspace.toml` (รหัสผ่านใน keychain ผ่าน `keyring` crate ไม่เก็บ plaintext) · console ผูก data source ที่สลับได้จาก dropdown · หลาย workspace = หลายหน้าต่าง (`Cmd+Shift+N`) หรือ tab แถวบนสุด
12. **egui_dock** — ทุกอย่างเป็นแท็บลากได้: console, result, ERD, terminal, AI, plan · split แนวตั้ง/นอน · จำ layout
13. **Command palette (Cmd+K)** — ทุกคำสั่ง + ไปตาราง/คอลัมน์/console เร็ว ("Go to table")
14. **Save console / snippets** — console = ไฟล์จริงใน `<workspace>/queries/*.sql` (DataGrip ทำแบบนี้ตั้งแต่ 2026.2) · auto-save · snippets (`sel` → `select * from`) · query ที่ bookmark ไว้
15. **Status bar** — connection, tx state, rows, ms, cursor line:col, encoding
16. **Editor ดีขึ้น** — เลขบรรทัด, จับคู่วงเล็บ, format SQL (crate `sqlformat`), comment line Cmd+/, multi-cursor (egui TextEdit ไม่มี → ถ้าต้องมีจริง ค่อยเขียน editor เอง/ใช้ `egui_code_editor` เมื่อ bump), ขีดเส้นใต้ error ที่ position จาก Postgres
17. **Theme** — dark/light + accent + density, ฟอนต์ UI = Inter/IBM Plex Sans (ไม่ใช่ monospace ทั้งแอป), monospace เฉพาะโค้ด/ค่า

### C. Schema & diagram
18. **ERD แบบ Liam** — canvas zoom/pan, การ์ดตารางมีคอลัมน์ + PK/FK ไอคอน, เส้น FK แบบ orthogonal/bezier มี crow's foot, **คลิกตารางไฮไลต์เส้นที่เกี่ยว + จางตัวอื่น**, side pane รายละเอียด, filter ตามชื่อ/schema, auto-layout (layered/Sugiyama หรือ force-directed ง่ายๆ แล้วให้ลากเอง จำตำแหน่ง), export PNG/SVG · ข้อมูลจาก `TableInfo` ที่มีอยู่แล้ว (constraints FK → edges)
19. **Relationship graph** (ข้อ 10 ของปิง) = มุมมองที่สองของ ERD: โหนด = ตาราง เส้น = FK ไม่โชว์คอลัมน์, ขนาดโหนดตามจำนวนแถว, hover โชว์ join path — ใช้ engine เดียวกับข้อ 18
20. Schema diff / DDL export ทั้ง schema เป็นไฟล์ · ตาราง "ใช้ที่ไหน" (FK เข้า/ออก)

### D. Dialects (หลาย DB)
21. แยก `trait Dialect` + `trait Driver` (connect, run text-mode, introspect, quote, explain, paging syntax, DML build) · Postgres ย้ายไปอยู่ใต้ trait ก่อน (ไม่เปลี่ยนพฤติกรรม) → **SQLite** (`rusqlite 0.43`, ง่ายสุด, ไม่ต้อง server) → **MySQL/MariaDB** (`mysql_async 0.37`, paging LIMIT/OFFSET, backtick, `EXPLAIN FORMAT=JSON`) → **MongoDB** (`mongodb 3.10`, ไม่ใช่ SQL: tree = collections, "console" = filter JSON/aggregation pipeline, กริดจาก document flatten) · DuckDB/ClickHouse ไว้ทีหลัง
22. ต่อ DB ผ่าน **SSH tunnel** (`russh`) และ URL paste (`postgres://…`)

### E. Terminal
23. แท็บ terminal ในแอป (PTY ผ่าน `portable-pty` + render เอง หรือ fork `egui_term` ให้ขึ้น 0.38) · มี preset: `cloud-sql-proxy …`, `docker compose up db`, `psql` เข้า connection ปัจจุบัน (ส่ง env PG* ให้), `claude`/`codex` CLI — ปุ่ม "เปิด terminal ที่ต่อ DB นี้"
24. Task runner เล็กๆ: จดคำสั่งที่ใช้บ่อยต่อ workspace กดรัน ดู log

### F. AI ("ยุค AI" จริงไม่ใช่แค่หน้าตา)
25. **AI panel** (แท็บ) — chat ที่เห็น schema จริง (ส่ง DDL ย่อของตารางที่เกี่ยว) → เขียน SQL ลง console / อธิบาย query / อธิบาย plan ว่าทำไมช้า + แนะ index / แก้ error จาก message · provider เลือกได้: Claude API (`claude-sonnet-5-5` default, `claude-opus-5-5`), OpenAI, Ollama local · key ใน keychain · **guardrail**: โหมด read-only, ขอยืนยันก่อน DML/DDL, LIMIT อัตโนมัติ, prod = ห้ามรันเอง
26. **MCP server ในตัว** (`rmcp` crate) — เปิดพอร์ต local ให้ Claude Code / Codex ข้างนอกใช้ tools: list_tables, describe, run_query (read-only), explain · DataGrip 2026.2 ก็มี เป็นจุดขายคลิปได้ ("เปิดให้ agent เข้ามาใช้ DB ผ่านแอปเรา")
27. Inline AI ใน editor: Cmd+I "เขียน query ให้…" แทรกตรง caret · "fix" บน error panel

### G. เล็กน้อยแต่ควรมี
28. Keymap ครบ + ตารางคีย์ในแอป (Cmd+/ ?) · 29. Session/history ต่อ data source + ค้นหา · 30. Auto-reconnect, keep-alive, cancel query (Request::Cancel → `client.cancel_token()`) · 31. ตั้งค่าใน UI (page size, tx mode, timezone, format ตัวเลข/วันที่) · 32. Update checker + build .app/.dmg (cargo-bundle) + Windows/Linux CI

## 4. Design direction — "IDE + data table ยุค AI"

ให้ subagent ทำ **mock ก่อนโค้ด** (ภาพนิ่ง 2–3 แบบใน Figma/HTML ให้ปิงเลือก) ตามโจทย์:
- โครง: แถบบน (workspace / connection chip / Cmd+K / AI) · ซ้าย activity bar แคบ (Explorer · Queries · ERD · Terminal · AI · Settings) + panel · กลาง = dock แท็บ · ล่าง status bar — แบบ VS Code/Zed ไม่ใช่ IntelliJ
- กริดเป็นพระเอก: หัวคอลัมน์มีชนิด + ไอคอน PK/FK, แถว striped บาง, เซลล์แก้ = ขอบ accent, NULL = italic จาง, ตัวเลขชิดขวา monospace, ข้อความ proportional
- สี: dark เป็นหลัก พื้น #0F1117 ชั้น #161922/#1E2230, accent หนึ่งสี (เขียวมิ้นต์ `#A6E6D9` ของโลโก้ หรือเหลือง yolk) + แดง prod, ขอบบาง 1px, radius 6, เงาเบา · light theme คู่กัน
- ฟอนต์: Inter (UI) + JetBrains Mono/IBM Plex Mono (โค้ด/ค่า) + IBM Plex Sans Thai Looped fallback ไทย (มีแล้ว)
- ไอคอน: Phosphor (egui-phosphor) ทั้งแอป ไม่ใช้ตัวหนังสือแทนไอคอน
- motion: น้อยและเร็ว (hover 80ms, แท็บเลื่อน 120ms) ไม่มีเด้ง
- AI อยู่เป็น "เพื่อนร่วมงาน" ด้านขวา ไม่ใช่ chatbot ลอย: ทุกคำตอบมีปุ่ม "Insert to console" / "Run (read-only)" / "Explain"

## 5. แผนทำ (เฟส ≈ 1 ตอนคลิป เหมือนเดิม)

| เฟส | ชื่อ | ทำอะไร | เกณฑ์ผ่าน |
|---|---|---|---|
| **V1** | Shell + design system | `src/ui/` tokens/widgets, egui-phosphor, egui_dock, activity bar, status bar, Cmd+K, theme dark/light, ย้ายหน้าจอเดิมเข้า dock · mock ให้ปิงเลือกก่อน | ปิงดูแล้วบอก "ไม่เก่าแล้ว" · ทุกฟีเจอร์ R1–R5 ยังใช้ได้ |
| **V2** | Data table v2 | A1–A10 ทั้งหมด (sort ทุกผล, pagination bar, แถวใหม่บน, transpose/record view, cell viewer, filter chips, copy/export ทั้งผล, error ใกล้กริด, column prefs) | ทำ 4 อย่างในคลิปปิง (sort / แก้ / ลบ / เพิ่ม) ไม่ต้องเลื่อนหา ไม่ต้องอ่าน Output |
| **V3** | Workspace + หลาย connection | B11, B14, B15, keychain, prod guard, SSH tunnel, console เป็นไฟล์, snippets | เปิด 2 DB พร้อมกัน สลับ console ระหว่างกันได้ ปิดเปิดแอปแล้ว layout+ไฟล์กลับมา |
| **V4** ✅ | ERD + graph | C18–C20 บน painter ของ egui, auto-layout, export PNG/SVG | demo DB 3 ตาราง + DB จริงของปิง 50+ ตาราง ยังลื่น (60 fps) — **เสร็จ 5 ธ.ค. 2026** (schema `shop` 12 ตาราง + เทส layout 200 ตาราง; DB จริงของปิงยังไม่ได้ลอง) |
| **V5** ✅ | Dialects | D21 trait + SQLite + MySQL (Mongo ตัดแล้ว), D22 | สลับ DB แล้ว tree/กริด/DDL/explain ทำงาน · เทสต่อ dialect — **เสร็จ 5 ธ.ค. 2026** (`Driver` + `Dialect` traits, PG ย้ายเข้า `src/driver/` ไม่เปลี่ยนพฤติกรรม, SQLite + MySQL 8, เทส live แบบ opt-in) |
| **V6** ✅ | Terminal + AI + MCP | E23–24, F25–27 | เปิด cloud-sql-proxy ในแอป → ต่อ DB → ถาม AI ให้เขียน query → รัน read-only · Claude Code ต่อ MCP ของแอปได้ — **เสร็จ 5 ธ.ค. 2026** (ปุ่มเปิด terminal ข้างนอก + pre-connect command, Assistant: Claude API / Ollama, MCP: `--mcp` stdio + HTTP ในแอป, read-only ทั้งหมด; terminal ในแอปเลื่อนไป) |
| **v3 / W1** | ใช้ทุกวัน (แผน v3) | แผนเต็มที่ `planning/datafastz-v3.md` ใน repo ช่อง (ข้อ 1–11 ของปิง + linter) · **W1a ✅ 6 ธ.ค. 2026**: rename DataFastz → DBreak + โลโก้แพนเค้ก, double-click ไม่เปิดแท็บซ้ำ, highlight statement ที่ Cmd+Enter จะรัน, confirmation dialog + linter, Export window (CSV/TSV/JSON/SQL/Markdown/xlsx) · **W1b ✅ 6 ธ.ค. 2026**: dock 2 โซน (editor area บน: console + แท็บตาราง + ERD + Assistant · tool window ล่าง: Results ของ console ที่ active / Output / Problems / Terminal placeholder, ⌘J พับ) + setting `results_placement` bottom/inline, transpose ทั้งหน้าเป็นกริด + Record view แยก, ERD ชื่อแท็บ `ERD · source / schema` + ป้ายสี + dropdown สลับ source/schema · **W1 ✅** | ดูเกณฑ์ W1 ในไฟล์แผน v3 |
| **v3 / W2a** | terminal ในแอป | **✅ 6 ธ.ค. 2026** (ข้อ 2 (a)): แท็บ Terminal ใน tool window — `portable-pty` + `vt100` วาด grid เองด้วย Plex Mono, สี 16/256/truecolor, bold/italic/underline/inverse, cursor, scrollback 5 000 บรรทัด, เลือก + ⌘C / ⌘V / ⌘K, ปรับขนาดตาม panel, หลายแท็บ · *Open terminal here* เปิดแท็บในแอปพร้อม env ของ source (ไม่มีรหัสผ่าน) + พิมพ์ pre-connect ให้ · ของเดิมเป็น *Open in external terminal* · **W2b ต่อ**: resize edge cases, alt-screen scroll region, mouse reporting, titlebar, เมนูขวาครบ, Import CSV | `psql` ในแท็บต่อ DB จาก env ได้ (`w2-terminal.png`) · vim ผ่าน (เทส live) · htop พอใช้ (ยังไม่ได้ลองบนเครื่องนี้) |
| **v3 / W2b** | titlebar + เมนูขวา | **✅ 6 ธ.ค. 2026** (ข้อ 3 + 5): macOS ปุ่มไฟจราจรอยู่ในแถบบนของเรา (`with_titlebar_shown(false)` + `with_fullsize_content_view`), ลากพื้นว่าง = ย้ายหน้าต่าง, double-click = maximise · Linux/Windows ไม่มี decoration + ปุ่ม min/max/close เอง · fallback setting `native_title_bar` (มีผลรอบหน้า) + `DBREAK_TITLEBAR=native\|custom` · เมนูขวา 4 ระดับ (source / schema / table / column) ตามแผน, Rename/Truncate/Drop/Delete source ผ่าน confirmation + prod guard แล้ว refresh explorer · Import CSV = W2c ✅ | `w2-titlebar.png`, `w2-menu-table.png`, `w2-menu-source.png` · fullscreen / Mission Control / ลากหน้าต่าง ยังไม่ได้ลองด้วยมือ |
| **v3 / W2c** | Import CSV + Go to anything + Find in files | **✅ 6 ธ.ค. 2026** (§2 ของแผน v3): Import from CSV (เมนูขวาตาราง/schema, palette, ลากไฟล์ใส่ explorer) — sniff delimiter/quote/header, UTF-8 + BOM, เดา type จาก 1 000 แถว, ตารางใหม่หรือของเดิม (+ truncate), map คอลัมน์, preview 10 แถว, transaction เดียว + progress + Cancel (rollback), PG ใช้ `COPY FROM STDIN` อื่นๆ INSERT ทีละ 500 · ผ่าน prod guard + confirmation ของ staging · ⌘K ค้นคอลัมน์ (`table.column`) / view / function / ไฟล์ query มี badge, เลือกคอลัมน์แล้วเลื่อนไปที่คอลัมน์ + กะพริบหัวคอลัมน์ · Find in files ⌘⇧F (แท็บ Find ใน tool window: console + `queries/` + snippets + ชื่อ/นิยาม object, case / whole word / regex, thread + Stop) + Find usages จากเมนูขวา | `w2-import.png`, `w2-find.png`, `w2-goto.png`, `w2-goto-col.png` · import จริงผ่านเทส (SQLite) + live COPY 12 001 แถว ~80 ms · ยังไม่ได้ลองลากไฟล์ / import ไฟล์ใหญ่ด้วยมือ |
| **v3 / W3a** | ERD Design mode | **✅ 6 ธ.ค. 2026** (ข้อ 11 (ข)): ปุ่ม Design ในแถบ ERD · เริ่มจากว่าง (ตั้งชื่อ) หรือจาก schema จริง · `+ Table` แล้วคลิกวาง, ลากจุดขอบคอลัมน์ไปคอลัมน์อื่น = FK (popup on delete/update), คลิกเส้น = แก้/ลบ FK · side pane แก้ชื่อ/คอมเมนต์/คอลัมน์ (type ข้อความ + เมนู type กลาง, null, PK, default, เรียงลำดับ, ลบ)/unique/index · rename ในที่ = `RENAME COLUMN` · undo/redo ⌘Z ⇧⌘Z · แผง Pending DDL ตาม dialect (PG/MySQL ALTER จริง, SQLite ADD/RENAME/DROP COLUMN + บล็อกคอมเมนต์ "table rebuild needed") เรียงตาม dependency · Apply ผ่าน prod guard + confirmation, PG/SQLite transaction เดียว · Copy DDL / Save as .sql · `erd/<name>.design.json` autosave | `w3-design.png`, `w3-design-alter.png` · acceptance: SQLite ไฟล์ชั่วคราว + PG schema `w3_live` (apply → อ่านกลับ → ไม่มี diff → rename + add → ALTER) · schema compare dev vs prod = W3b · ยังไม่ได้ลองลาก FK / Apply ด้วยมือ |
| **v3 / W3b** | Schema compare + migration script | **✅ 6 ธ.ค. 2026** (§2 ของแผน v3) — **W3 ครบ**: palette *Compare schemas…* / เมนูขวา source-schema *Compare with…* / ERD Design *Compare…* (design เป็นฝั่ง A) · หน้าต่างเลือก source + schema 2 ฝั่ง (ต่อให้เองถ้ายังไม่ต่อ), ทิศ A → B / B → A, include drops (ปิดไว้), ignore comments / index names / column order · แท็บ `Compare · A ↔ B`: ต้นไม้ความต่าง (● เพิ่ม / ● ลบ / ● เปลี่ยน กางถึงคอลัมน์, คลิกดูนิยามสองฝั่งคู่กัน) + migration script ตาม dialect ฝั่งปลายทาง (header, เรียงตาม dependency) + Open in console (ผ่าน confirmation + linter + prod guard) / Copy / Save as .sql / Re-compare · ข้าม engine: `int4` = `integer` = `INT`, PG serial = MySQL auto_increment = SQLite integer pk | `w3-compare.png` · live: copy `shop` → `w3_cmp_live` ด้วย script แล้ว compare ว่างเปล่า, เพิ่มคอลัมน์ 1 ตัว → ADD COLUMN 1 statement · ยังไม่ได้คลิกหน้าต่าง / Open in console ด้วยมือ |
| **v3 / W4a** | Editor: format, editing commands, multi-caret, history, keymap | **✅ 6 ธ.ค. 2026** (W4 ส่วน editor, §2 ของแผน v3): Format SQL ⌥⌘L (selection / statement) ⇧⌥⌘L (ทั้งไฟล์) idempotent, keyword case ใน Settings · เมนู Edit + palette: comment ⌘/ ⌥⌘/, duplicate ⌘D, move line ⌥⇧↑↓, delete line ⇧⌘K, join ⌃⇧J, extend/shrink ⌥↑↓, rename ⇧F6 · multi-caret ⌘-click / ⌥⌘↓↑ / ⌘G, Esc กลับ caret เดียว · console บน source read-only มีพื้นสี + ขอบซ้าย + กุญแจในแท็บ · History: ค้น substring/regex, กรอง source / OK-error / Today-7 days-All, ดาว = Favorites (`favorites.toml` ใน workspace), Rerun / Open in console / Copy, ⌘E recent ของ console · Keymap page (Settings / palette): ทุก shortcut จาก `src/keymap.rs` ค้นได้ เปลี่ยนได้ เห็น conflict, `keymap.toml`, Reset to defaults · ⌥F12 terminal | `w4-format.png`, `w4-multicursor.png`, `w4-readonly.png`, `w4-history.png`, `w4-keymap.png` · ส่วน data ของ W4 ยังไม่ทำ · ยังไม่ได้ลอง multi-caret / rebinding ด้วยมือ |

| **v3 / W4b** | Data: FK navigation, cell editors, charts | **✅ 6 ธ.ค. 2026** (W4 ส่วน data, §2/§3 ของแผน v3) — **W4 ครบ · v3 ครบ ยกเว้น terminal (b) polish**: ⌘-click / ⌘↓ ที่ FK เปิดตารางปลายทางกรองที่ key + แถวกะพริบ (ใช้แท็บเดิมถ้าเปิดอยู่) · ⌘⇧↓ Related rows (ตารางที่อ้างถึงแถวนี้ + นับให้) · tooltip ตารางใน explorer: row estimate / size / last analyze / vacuum · column statistics ทั้งตาราง (distinct, NULL, min/max, top 5, sample เกินล้านแถว, Cancel) · editor ตาม type: ปฏิทิน + เวลา (คง tz), boolean true/false/NULL, enum dropdown (PG enum / MySQL enum), JSON tree ใน cell viewer (แก้ค่า เพิ่ม/ลบ/เปลี่ยนชื่อ key, validate ก่อน stage), bytea Upload (PG `\x`) / Download / ขนาด + hex · ปักหมุดผลลัพธ์ (run ใหม่แทนผลที่ไม่ปักหมุด) · Chart (egui_plot: bar/line/scatter, X/Y, sum/count/avg, legend, PNG) · Ask about this result (คอลัมน์ + type + SQL, แถวตัวอย่างตาม privacy toggle) + Apply chart จากคำตอบ · ERD Open with sample · ไทยในกริด: ไม่ตัดสระ/วรรณยุกต์ออกจากพยัญชนะ, compact +2 px | `w4-fk-nav.png`, `w4-related.png`, `w4-colstats.png`, `w4-editors.png`, `w4-json-tree.png`, `w4-pinned.png`, `w4-chart.png`, `w4-ask-result.png` · 294 tests · ยังไม่ได้ลอง Upload ไฟล์ / export PNG / ERD sample ด้วยมือ |
| **v4 / X0** | Tooling + workspace shell | **✅ 6 ธ.ค. 2026** (แผน v4 `planning/dbreak-v4.md` §2, `code-structure.md` §4 ขั้น 0–2): `rust-toolchain.toml` 1.99.1 · `rustfmt.toml` · `clippy.toml` · `[workspace.lints]` · `deny.toml` (`cargo deny check` ผ่าน) · `tracing` แทน `log`/`env_logger` + `LogErr` แทน `let _ =` ที่กลืน error 39 จุด · `#[expect]` แทน `#[allow]` · MIT OR Apache-2.0 · CHANGELOG / ARCHITECTURE / CONTRIBUTING / SECURITY · README 922 → ~135 บรรทัด · CI 3 OS + release draft · virtual workspace `crates/dbreak` + `crates/dbreak-term` + `xtask` (`cargo xtask check` / `shots`) | `w1-layout` ถ่ายซ้ำเทียบด้วยตา ไม่เปลี่ยน · CI ยังไม่เคยรันจริง (Windows ยอมให้พัง) |
| **v4 / X1** | ใช้ทุกวัน รอบ 2 | **✅ 6 ธ.ค. 2026** (แผน v4 `planning/dbreak-v4.md`): UX quick wins (contrast WCAG AA + `border_strong`, dialog มาตรฐานเดียว `ui/dialog.rs`, toolbar ผลลัพธ์แถวเดียว + เมนู `⋯`, filter bar ซ่อนจนมี filter, error inline ไม่ซ้ำ toast) · suggestion engine `suggest.rs` (clause ที่ caret, scope + CTE + subquery, join condition จาก FK, operator/ค่าตาม type, SET/INSERT/VALUES, fuzzy ranking, postfix `.sel` `.cnt` `.join`) bench 500×30 ≤ 0.5 ms · popup เดียว `ui/suggest_popup.rs` ใช้กับ console / WHERE bar / filter row + snippet `${1:x}` `$0` Tab + multi-caret · filter row ⌥⌘F (mini-language `abc` `=5` `>10` `1..9` `a,b,c` `null` `!null` `!x` `~re`, server-side debounce 350 ms / page-only สำหรับผล console, value picker นับค่าทั้งตาราง) · aggregate ใน status bar (คลิก = copy), ⌘V / ⌘⇧V paste จาก spreadsheet เป็น staged edits, Pin column จำต่อตาราง | `x1-suggest-join.png`, `x1-suggest-where.png`, `x1-filter-row.png`, `x1-filter-values.png`, `x1-aggregate.png`, `x1-paste.png` · 318 + 16 tests · regex ไม่มีบน SQLite · ค่าใน IN ที่มี comma พิมพ์ใน filter row ไม่ได้ (ใช้ value picker) · ยังไม่ได้ลอง paste จาก Numbers/Excel จริงด้วยมือ |
| **v4 / X2** | theme engine + shell | **✅ 6 ธ.ค. 2026** (แผน v4 `planning/dbreak-v4.md`, `uxui.md` §3): theme เป็นข้อมูล TOML (`crate::theme` pure + tested, ui / syntax / grid / terminal) · 11 preset ฝังในไบนารี (DBreak Dark/Light, High Contrast ×2, Catppuccin ×4, Dracula, Solarized ×2 — สีของบุคคลที่สามเป็น MIT คัดลอกเป็นข้อมูล ปรับให้ผ่าน WCAG AA และจดไว้หัวไฟล์) · user theme `~/.config/dbreak/themes/*.toml` เขียนแค่คีย์ที่เปลี่ยน hot reload ใน 1 วิ ไม่ต้อง restart · import VS Code `.json` / `.tmTheme` (map ตาม uxui §3.6, syntax จาก scope prefix) · Settings เป็นแท็บ ⌘, (Appearance / Editor / Keymap / AI / MCP) แกลเลอรีวาดจากสีจริง, Follow OS, density, ขนาดฟอนต์ · theme editor แก้สำเนา preview ทั้งแอปสด + badge contrast ทุกคีย์ · top bar `slim` (Run / Explain / Auto-Manual ย้ายไป toolbar ของ console) / `classic` · focus ring 2 px เฉพาะหลัง Tab/ลูกศร · Welcome tab ตอนยังไม่มี source + cheat sheet ⌘? | `x2-settings.png`, `x2-theme-editor.png`, `x2-welcome.png`, `x2-cheat-sheet.png`, `x2-catppuccin.png`, `x2-dracula.png`, `v1-shell-light.png` · 351 + 16 tests · ขีด accent บน tab strip ของ panel ที่ active (§4.2) ยังไม่ทำ · palette ถูก intern แบบ leak ครั้งละหนึ่งชุดสี (ลาก colour picker นานๆ = หลายชุด) · Settings tab ไม่ถูก restore จาก layout.json |
| **v4 / X3** | ERD: แก้ relation บนเส้น | **✅ 6 ธ.ค. 2026** (แผน v4 `planning/dbreak-v4.md`, `erd.md` E1): ป้าย `1:N` / `1:1` / `N:M` กลางทุกเส้น (คลิกได้ทุก zoom ≥ 22×15 px, hit test เส้น 8 px) · Design mode คลิกเส้น/ป้าย = popover ติดเส้น: cardinality, "ทุก order ต้องมี customer" (NOT NULL), "ทุก customer มี order อย่างน้อยหนึ่ง" (doc only), on delete/update, ชื่อ, คอลัมน์ทั้งสองฝั่ง, Flip, Delete · ลากปลายเส้นไปคอลัมน์อื่น = retarget · ช่อง Add relation `customer_id > customers.id` · N:M สร้าง junction ในขั้นเดียว + toggle ยุบ junction เป็นเส้นเดียว · crow's foot แก้ให้ถูก IE notation · เส้นจับคู่ FK ด้วย `fk_id` ไม่ใช่ชื่อ · ERD polish: semantic zoom (ชื่อ ≥ 11 px), จาง 35 %, toolbar `⋯` (Export ไม่โดนตัดที่ 1280), side pane แท็บ Table / Relation / Pending DDL, F = fit selection, find path + Copy JOIN, design lint ใน Problems, present mode ⌘⌥P | `x3-relation.png`, `x3-nm.png`, `x3-path.png`, `x3-present.png` · 338 + 16 tests · present ไม่ซ่อน explorer ของแอป · find path ยังไม่มีใน Design mode · ไม่มีปุ่ม D/U focus |
| **v4 / X4** | ERD E2: ERD as code (DBML) | **✅ 6 ธ.ค. 2026** (แผน v4 `planning/dbreak-v4.md`, `erd.md` E2): parser DBML ของเราเอง (`logos` lexer + recursive descent + recovery ทีละ statement/บรรทัด, span ทุก node) เขียนจากเอกสารสาธารณะ ไม่ใช้โค้ด JS ของ dbml · map DBML ⇄ design (id คงที่, rename ≥ 80 % คอลัมน์ = RENAME) · printer แบบ span-patching (แก้บน canvas = แก้เฉพาะบรรทัดที่เปลี่ยน comment ไม่หาย) · `.design.json` v2 (enum, group, note, headercolor, checks, `nm`) · code pane `</> Code` ⌥⌘E ข้าง canvas: พิมพ์ → parse 150 ms → diagram, squiggle + gutter + Problems คลิกไปบรรทัด, cursor sync สองทาง, suggestion ของ X1, `<ws>/erd/<name>.dbml` คู่ `.design.json`, Import / Export .dbml, ลากไฟล์ .dbml วาง · TableGroup = กรอบมีป้ายลากย้ายทั้งกลุ่ม, sticky Note, Enum node + เส้นประไปคอลัมน์, headercolor, แก้ทั้งหมดใน side pane, อยู่ใน SVG/PNG export · Mermaid `erDiagram` Copy / Save · enum DDL ต่อ dialect (PG `CREATE TYPE` / MySQL `enum(…)` / SQLite CHECK) · `docs/DBML.md` | `x4-code.png`, `x4-groups.png` · 382 + 16 tests (+ live PG ignored) · 500 ตาราง: print 1.75 ms, parse+map 36.6 ms, patch 2.05 ms · **ยังไม่ทำ: เส้น orthogonal (ข้อ 3 ด้านล่าง)** · แก้บน canvas ตอนโค้ดมี error ยังไม่เขียนลงโค้ด (มีปุ่ม Replace) · `records` / Project เก็บเป็นข้อความ ไม่เข้า design |
| **v4 / X5** | ERD E3: import SQL / migration folders + schema timeline | **✅ 6 ธ.ค. 2026** (แผน v4 `planning/dbreak-v4.md`, ปิงขอ 6 ธ.ค.: "ERD design: support import by SQL file (migration file)"): `erd/sqlimport/` (pure + tested, ไม่แตะ DB เลย) — `sqlparser` 0.64 (Apache-2.0, pin) parse ทีละ statement ด้วย dialect PG / MySQL / SQLite แล้ว apply ลง design (CREATE / ALTER / DROP / INDEX / enum / COMMENT, FK อ้างไปข้างหน้า, ชื่อ constraint default ต่อ engine), warning มีเลขบรรทัด · ตรวจเครื่องมือจากโครงโฟลเดอร์: Flyway, golang-migrate, sqlx, dbmate, diesel, Liquibase (formatted SQL), Prisma, plain · apply ในหน่วยความจำทีละไฟล์ เก็บ snapshot ทุกขั้น + เช็ก down (golang-migrate / diesel / dbmate) · หน้าต่าง Import migrations (เลือก/ลากโฟลเดอร์, tool + dialect, สถานะรายไฟล์, Skip) · timeline ใต้ toolbar ERD (⌥← / ⌥→ / ⌥P เล่น 0.8 วิ/ขั้น, ไฮไลต์ตาราง/คอลัมน์ที่เพิ่ม-เปลี่ยน, ผีตารางที่ถูก drop, ขั้นก่อน HEAD อ่านอย่างเดียว) · From SQL file · Export migration (up = diff กับ HEAD, down = diff ย้อนผ่าน id, `-- TODO` ถ้าย้อนไม่ได้, เลข version ตามเครื่องมือ) · Snapshot + Compare with snapshot (แท็บ W3b) · `docs/MIGRATIONS.md` | `x5-migrations.png`, `x5-timeline.png`, `x5-export.png` · 407 + 16 tests (+ live PG / MySQL ignored, ผ่าน) · 200 migrations / 50 ตาราง: ~0.3–0.6 วิ (debug) · **ยังไม่ทำ: อ่าน `schema.prisma` (ไม่ใช่ SQL)**, Liquibase XML/YAML, migration แบบโค้ด (Rails / Django / Alembic) |

**ต่อจากนี้ (หลัง V6):**
1. Terminal ในแอป (PTY + render เอง หรือ crate ที่เข้ากับ egui) — แทนปุ่มเปิด terminal ข้างนอก
2. ตอนแยก MongoDB (ไม่ใช่ SQL: tree ของ document, aggregation pipeline)
3. ERD: เส้นแบบ orthogonal (หักมุม) + ลากจัดแล้วเส้นหลบการ์ด
4. Assistant: ให้ AI เรียก tool เอง (describe_table / explain) ผ่าน tool use แทนการยัด schema ทั้งก้อน, cache context ที่ไม่เปลี่ยน
5. MCP: เลือก source ที่จะเปิดให้ MCP เห็น (ตอนนี้ทุก source), token สำหรับ HTTP, รีสตาร์ทเองเมื่อ source เปลี่ยน
6. แจกจริง: code signing / notarize บน macOS, build Linux / Windows ใน CI

แต่ละเฟส: PR แยก, screenshot ใน `docs/screenshots/vN-*.png` ผ่าน `DBREAK_DEMO`, README section, บันทึกสิ่งที่เรียนรู้ใน `docs/devlog.md` (ไฟล์ใหม่), เทส `cargo test` + `clippy -D warnings`, **ห้าม render/ทดสอบขนาน** (เครื่องปิงค้าง)

## 6. ความเสี่ยง / คำถามที่ต้องให้ปิงตัดสิน

**คำตอบปิง 5 ธ.ค. 2026:** 3 = ตัด Mongo ไว้ตอนแยก · 4 = both (Claude API + Ollama เลือกได้) · 5 = terminal ในแอปทำทีหลัง เริ่มจากปุ่มเปิด terminal ข้างนอกพร้อม env · 1 = **egui ต่อ** + design system ของเราเอง (ไม่ย้าย GPUI) · 2 = **ERD (V4) ก่อน dialect (V5)** — ปิงเอาตามที่แนะนำ 5 ธ.ค. 2026 · **แผนนี้ final แล้ว เริ่ม V1 ได้**

1. **egui ต่อ หรือย้าย GPUI** — ข้อเสนอคือ egui ต่อ (ข้อ 2) แต่ถ้าปิงอยาก "Zed look" จริงๆ ต้องตัดสินก่อน V1 เพราะ V1 คือ shell ทั้งหมด
2. ลำดับ V4 (ERD) กับ V5 (dialect) สลับได้ — ERD โชว์ในคลิปสวยกว่า, dialect ขยายคนใช้
3. Mongo = งานใหญ่ (ไม่ใช่ SQL ทั้งสาย) — เสนอตัด ไว้เป็นตอนแยก
4. AI provider default: Claude API ของปิงเอง (ค่าใช้จ่าย) หรือ Ollama local ฟรี — แนะ Claude เป็น default + Ollama เป็นตัวเลือก
5. ชื่อ/ไลเซนส์ยัง MIT · ถ้าจะแจกจริง (dmg) ต้องมี code signing ของ Apple ($99/ปี) — ทีมตัดสินทีหลัง
6. Terminal ในแอปบน egui = งานหนักสุดในลิสต์ (render PTY เอง) — ทางลัด: ปุ่ม "เปิดใน Terminal.app / iTerm / Warp ด้วย env ที่ต่อ DB นี้" ก่อน แล้วค่อยทำในแอป

## 7. Brief สำหรับ subagent (ก๊อปไปใช้ได้)
> อ่าน `docs/PLAN.md` ทั้งไฟล์ + `README.md` + `CLAUDE.md` + `src/app.rs` (โครงปัจจุบัน) ก่อน · ทำ **V1** เท่านั้น: เริ่มจาก mock 2–3 แบบ (HTML static หรือ Figma) ส่งปิงเลือก → แล้ว implement `src/ui/` design system + egui_dock shell + Cmd+K + theme โดยย้ายหน้าจอ R1–R5 เข้า dock ทั้งหมด ห้ามหายสักฟีเจอร์ · ใช้ crate ที่ตรง egui 0.38 เท่านั้น (egui_dock 0.23, egui-phosphor 0.15, egui_commonmark 0.27) · clean-room: ห้ามเปิด/ก๊อปโค้ดถอดของ DataGrip, ห้ามใช้ไอคอน/ชื่อ JetBrains · commit ตัวตน dolphinep ใน code repo, ห้าม push, ห้ามรัน build/เทสขนาน · ส่งงานเป็น screenshot ผ่าน `DBREAK_SCREENSHOT` + สรุปภาษาไทย
