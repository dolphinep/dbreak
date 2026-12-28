// Copy and screenshots of the landing page. Every claim maps to a shipped
// line in README.md or docs/*.md (see site/README.md).
// Screenshots: src/shots/{light,dark}/<shot>.webp, shot by the demo modes
// (see src/shots/README.md).
const files = import.meta.glob<{ default: ImageMetadata }>("./shots/*/*.webp", { eager: true });
export const shot = (theme: "light" | "dark", name: string): ImageMetadata => {
  const f = files[`./shots/${theme}/${name}.webp`];
  if (!f) throw new Error(`missing screenshot src/shots/${theme}/${name}.webp`);
  return f.default;
};

export const REPO = "https://github.com/dolphinep/dbreak";
const DL = `${REPO}/releases/latest/download`;
export const downloads = {
  mac: `${DL}/DBreak-macos-universal.dmg`,
  linux: `${DL}/DBreak-linux-x86_64.AppImage`,
  linuxTar: `${DL}/DBreak-linux-x86_64.tar.gz`,
  windows: `${DL}/DBreak-windows-x64.zip`,
  sums: `${DL}/SHA256SUMS`,
  all: `${REPO}/releases/latest`,
};
export const blob = (p: string) => `${REPO}/blob/main/${p}`;
export const issues = `${REPO}/issues?q=is%3Aopen+label%3A%22good+first+issue%22`;
export const discussions = `${REPO}/discussions`;

export const PITCH = "An open-source database IDE with an MCP server you can trust with real databases.";
export const SUB = "Agents read what you allow and only propose changes. You click Apply.";
export const DISCLAIMER =
  "DBreak is not affiliated with or endorsed by JetBrains. DataGrip is a trademark of JetBrains s.r.o. No JetBrains code, assets or text are included.";

export const hero = { shot: "x9-proposal-preview", alt: "An agent's proposed UPDATE and CREATE INDEX waiting in DBreak's Proposed changes window" };

export const trust = [
  {
    h: "Read-only by construction",
    p: "Every MCP session opens read-only on the server. run_query takes one statement and refuses writes, DDL, multiple statements and file-reading functions.",
    shot: "x9-access-modes",
    alt: "Access modes per data source: read-only, read-write and full",
    doc: "docs/SAFETY.md",
  },
  {
    h: "Agents propose. You apply.",
    p: "propose_change queues DDL or DML in DBreak's Proposed changes window, with the agent's reason. Nothing runs until you review it and click Apply.",
    shot: "x9-proposal-preview",
    alt: "An agent's proposed UPDATE and CREATE INDEX waiting in DBreak's Proposed changes window",
    doc: "docs/MCP.md",
  },
  {
    h: "You choose what the model sees",
    p: "Per source: what agents see, what data they get and what they may propose. Prod starts at schema only. Every call lands in an audit log without row values, and each client gets its own token and scope.",
    shot: "x9-settings-privacy",
    alt: "Settings showing AI privacy per data source",
    doc: "docs/ASSISTANT.md",
  },
];

export const features = [
  {
    h: "Four engines, one app",
    p: "PostgreSQL, MySQL / MariaDB, SQLite and DuckDB. Open a CSV, Parquet or JSON file and join it in a console. SSH tunnels and TLS.",
    shot: "x9-duckdb-file",
    alt: "A CSV and a Parquet file opened as tables and joined in a console",
    doc: "docs/ENGINES.md",
  },
  {
    h: "A console that knows your schema",
    p: "Suggestions with aliases and CTEs, join conditions from foreign keys, real column values, snippets, a formatter, multi-caret and parse errors as you type.",
    shot: "w1-layout",
    alt: "Explorer, console and result grid side by side",
    doc: "README.md",
  },
  {
    h: "Plans you can read",
    p: "Explain and Explain analyze as a graph, boxes sized by cost or time, the hot path in red. Pin a plan and compare the next run node by node.",
    shot: "x6-explain",
    alt: "An Explain analyze plan as a graph with the hot path in red",
    doc: "README.md",
  },
  {
    h: "Edit data safely",
    p: "Staged edits submitted in one transaction with a preview of the SQL, a filter row, JSON tree, charts, export and import. Prod sources refuse writes until you allow them.",
    shot: "x6-structure",
    alt: "The Structure tab of a table with four pending changes",
    doc: "docs/SAFETY.md",
  },
  {
    h: "ERD as code",
    p: "A DBML pane beside the diagram, live both ways. Scrub a Flyway, sqlx or Prisma migration folder on a timeline and write the next migration from the design.",
    shot: "x4-code",
    alt: "The ERD Design canvas with its DBML code pane",
    doc: "docs/DBML.md",
  },
  {
    h: "Bring your own assistant",
    p: "Claude, local Ollama, any OpenAI-compatible server, or the agent CLI you already pay for (Claude Code, Codex, Copilot, Gemini), all behind the same read-only tools.",
    shot: "x10-assistant-cli",
    alt: "The Assistant answering through an agent CLI with tool cards",
    doc: "docs/ASSISTANT.md",
  },
];

// The MCP tool set as listed in docs/MCP.md → Tools.
export const mcpTools = [
  { name: "list_sources", ro: true, what: "your data sources, access mode and AI privacy" },
  { name: "list_tables", ro: true, what: "tables and views with row estimates" },
  { name: "describe_table", ro: true, what: "columns, keys, foreign keys, indexes" },
  { name: "run_query", ro: true, what: "one read-only statement, up to 1000 rows" },
  { name: "explain", ro: true, what: "the plan, without ANALYZE" },
  { name: "get_erd", ro: true, what: "tables and relations as JSON" },
  { name: "propose_change", ro: false, what: "queues DDL / DML for you to review" },
  { name: "get_proposal", ro: true, what: "whether you applied it" },
];

