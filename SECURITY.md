# Security

## Reporting a vulnerability

Please report security problems privately through GitHub: **Security →
Report a vulnerability** on this repository (a private security advisory).
Do not open a public issue. We aim to answer within a week.

## Threat notes

* **No telemetry.** DBreak only talks to your databases (directly or
  through the SSH tunnel you set up) and the AI provider you configure.
  It sends no usage data or crash reports anywhere, and never checks for
  updates by itself: **About → Check for updates…** (or `dbreak --update`)
  makes one request to GitHub for the latest release, only when you ask.

* **Software update** (macOS, from `DBreak.app`): the `.dmg` is downloaded
  over HTTPS from the GitHub release and must match that release's
  `SHA256SUMS`, or nothing is installed. The new `DBreak.app` is copied
  next to the running one and swapped in with two renames; any failure
  leaves the old app in place. The checksum catches a broken download,
  not a compromised release (releases are not signed by Apple yet). Other
  systems get the release page.

* **Passwords** are stored in the OS keychain (service `dbreak`) or, when
  the keychain is unavailable or you choose it, in `~/.config/dbreak/secrets.enc`
  (Argon2id + XChaCha20-Poly1305 under a master password that is never
  saved); never in `workspace.toml` or any other file. Nothing is read at
  start. A source can instead ask every time, keep the password for the
  session, or run a password command (the output is never stored; the
  command gets a minimal environment and its placeholders cannot inject
  shell syntax). Connection import never reads other apps' passwords or
  keychain items. Tests and demo runs never touch the keychain or the
  file. Details: `docs/SECRETS.md`. The assistant never sends host, user or
  password. Row values reach its model (any provider, agent CLIs included)
  only when *share sample rows* is on and the source's AI privacy is
  `schema_and_samples`; with the switch off the agent's `run_query` gets
  column names and the row count, and the rows stay in DBreak. MCP
  clients you connect yourself follow the source's AI privacy only
  (`docs/ASSISTANT.md`).
* **Agent CLIs** (X10) run with a minimal environment and are pointed at
  a per-run DBreak MCP server. Claude Code, Codex and Gemini load no MCP
  server of the user's; GitHub Copilot may start the user's own servers
  but allows none of their tools (`docs/ASSISTANT.md`). Claude Code reads
  your own user settings (a login helper or proxy may be set there), so
  hooks in them run too; project settings are not read.
* **AI over plain HTTP.** Settings → AI says so when an Ollama or
  OpenAI-compatible URL is `http://` to another machine: questions, schema
  and the key could be read on the way.
* **Prod guard.** Sources marked prod or read-only refuse write statements
  until you allow them for the session; explorer writes always ask for
  confirmation. The read / write classifier works on SQL text and is a
  safety net, not a permission system: use a read-only database role for
  real protection.
* **MCP server.** `--mcp` speaks on stdio only. The in-app HTTP transport is
  off by default; when on it listens on `127.0.0.1` only, checks the `Host`
  header and refuses browser `Origin`s, but has **no token**: any local
  process can call it while it runs — unless you make named clients
  (Settings → MCP → Clients, X17): the first one turns on "Refuse HTTP
  requests without a client token", and then each app needs its own bearer
  token, scoped to the sources you picked; a session cannot be reused with
  another token. Only token hashes are written
  (`<workspace>/mcp-clients.toml`, 0600). Every MCP session is opened
  read-only and statements must pass a read-only check.
* **What `schema_only` does not stop.** Rows, row counts and values in error
  texts are withheld from the model, but whether a statement fails, and how
  long it takes, still tells it something: an agent that means to can ask
  yes / no questions (`1 / case when … then 0 end`) one bit at a time. Set
  `see = "hidden"` for a source no agent should learn anything about.
* **SSH tunnels** check host keys against `~/.ssh/known_hosts` (or
  `DBREAK_KNOWN_HOSTS`).
* **Logs** stay on this machine: `~/.config/dbreak/logs/` (0700), the last
  5 runs, 2 MB each, `info` from DBreak (connection errors may name a host
  or file). **Copy diagnostics** puts a summary on the clipboard with no
  host, user, database, path or SQL; log lines are added only when you tick
  the box, with source names, hosts, users, databases, files and the home
  folder replaced. Demo and screenshot runs write no log file.
* **Session grants.** "Allow more" in Settings → MCP raises what agents
  may do on one source for 15–60 minutes (never past 8 hours), written to
  `<workspace>/mcp-grants.toml` (0600) and the audit log. Agents still
  only propose; Apply checks the access mode again.
* **MCP audit log.** Every MCP tool call is appended to
  `<workspace>/mcp-audit.jsonl` (0600, rotated at 10 MB, 5 files): the
  statement with passwords redacted, the outcome and a row count, never a
  row value (`docs/MCP.md`). It can be switched off in Settings → MCP.
* **Terminal.** The built-in terminal runs your shell with the source's
  environment (never the password).

## Releases

Release files are built by GitHub Actions from a `v*` tag
(`.github/workflows/release.yml`) and listed with their SHA-256 in
`SHA256SUMS` next to them; check a download with
`shasum -a 256 -c SHA256SUMS --ignore-missing` (Linux: `sha256sum`).
They are **not signed** with an Apple Developer ID or a Windows code
signing certificate yet: the macOS app carries only an ad-hoc signature,
so macOS and Windows warn on first launch (`README.md` → Install). The
workflow pins every action and download (appimagetool, the AppImage
runtime) by hash.

## Supported versions

The latest release and the latest commit on `main`.
