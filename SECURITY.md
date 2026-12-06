# Security

## Reporting a vulnerability

Please report security problems privately through GitHub: **Security →
Report a vulnerability** on this repository (a private security advisory).
Do not open a public issue. We aim to answer within a week.

## Threat notes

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
  password; sample rows go only when *share sample rows* is on.
* **Prod guard.** Sources marked prod or read-only refuse write statements
  until you allow them for the session; explorer writes always ask for
  confirmation. The read / write classifier works on SQL text and is a
  safety net, not a permission system: use a read-only database role for
  real protection.
* **MCP server.** `--mcp` speaks on stdio only. The in-app HTTP transport is
  off by default; when on it listens on `127.0.0.1` only, checks the `Host`
  header and refuses browser `Origin`s, but has **no token**: any local
  process can call it while it runs. Every MCP session is opened read-only
  and statements must pass a read-only check.
* **SSH tunnels** check host keys against `~/.ssh/known_hosts` (or
  `DBREAK_KNOWN_HOSTS`).
* **Terminal.** The built-in terminal runs your shell with the source's
  environment (never the password).

## Supported versions

Only the latest commit on `main` is supported until there are releases.
