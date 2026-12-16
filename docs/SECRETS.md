# Secrets in DBreak

Where DBreak keeps database passwords, how a password command works, what
the connection importer reads, and the format of the encrypted
master-password file. The short version: a password is never written to
any file in plain text or with a key stored next to it, and nothing is
touched at start.

## Password modes

Each data source has a `password_mode` (Settings → Data sources → edit, or
the connection editor):

| Mode | Where the password lives | When it is read |
|---|---|---|
| **Save** (`keychain`) | The OS keychain (service `dbreak`, account = source id). When the keychain is not available or Settings → Security forces it: the master-password file `~/.config/dbreak/secrets.enc`. | On the first connect of the session, once; then kept in memory until quit. |
| **Ask** (`ask`, new sources) | Nowhere. | Asked in a dialog on every connect. |
| **Session** (`session`) | In memory only. | Asked on the first connect, forgotten on quit. |
| **Command** (`command`) | Nowhere: a shell command prints it. | The command runs on every connect and Test connection. |

A source you add in DBreak starts as **Ask** (as does every imported
one); pick **Save** ("Save in keychain") to keep it. `keychain` is only
the value a `workspace.toml` without a `password_mode` line gets: every
source saved before X6b, so old files keep reading their saved
passwords.

`workspace.toml` stores only the mode (and the command text), never a
password:

```toml
[[source]]
id = "orders-prod"
password_mode = { command = { cmd = "aws rds generate-db-auth-token --hostname %HOSTNAME% --port %PORT% --username %USERNAME% --region ap-southeast-1" } }
```

Nothing reads the keychain or the master-password file when the app
starts; only when a source in **Save** mode connects. Tests, demo and
screenshot runs (and `DBREAK_NO_KEYCHAIN=1`) keep passwords in memory and
never open either store.

### Which store "Save" uses

Settings → Security shows the active backend:

* **OS keychain** — the default on macOS, Windows and Linux (Secret
  Service).
* **Master-password file** — used when the keychain is unavailable (for
  example a Linux box without a Secret Service, or the keychain refuses), or
  when *Always use the master-password file* is ticked (saved in
  `~/.config/dbreak/security.toml`). The master password is asked once per
  session, the first time a saved password is needed; *Lock now* forgets it.
* **Memory only** — demo / screenshot / test runs.

Two DBreak windows (or a second instance) can save passwords into the
same file: every write takes an exclusive lock on `secrets.enc.lock`
(an empty file next to it), reads the file again and applies only its own
change, so one instance never drops what the other saved. A file that was
re-created elsewhere under another master password is not overwritten;
unlock it again. A write that fails while the file is unlocked keeps the
waiting writes for the next unlock.

Switching to the file does not move entries that are already in the
keychain (see the follow-ups in `docs/PLAN.md`); type those passwords once
more and they go to the file.

## Password command

For short-lived credentials (RDS / Aurora IAM tokens, Vault, `op read`,
`pass`, a company SSO helper) pick **Command** and type a shell command.

* It runs with `sh -c` in a process group of its own (Windows: `cmd /C`
  with the line passed as typed), at most **30 s**, then the whole group is
  killed (Windows: the process tree, `taskkill /T`), so a helper it started
  (`aws sso login`, `op`) does not keep running.
* The **first line of stdout**, trimmed, is the password. It is never
  stored, logged or shown; the **Test** button next to the field only says
  `ok (n chars)` or the error.
* A non-zero exit, a timeout or empty output is a connect error; the last
  lines of stderr appear with it and in the Problems panel.
* The child gets a minimal environment: `PATH`, `HOME`, `USER`, `LOGNAME`,
  `LANG`, `TMPDIR`, the agent variables `SSH_AUTH_SOCK`, `GNUPGHOME`,
  `XDG_RUNTIME_DIR`, `PASSWORD_STORE_DIR` (so `pass` / `gpg` / an ssh
  agent work; Windows: the variables `cmd` needs) and the four
  `DBREAK_*` values below — no `PG*`, no API keys, nothing else from
  DBreak's own environment. On macOS `/opt/homebrew/bin` and
  `/usr/local/bin` are added to `PATH`, because apps started from the Dock
  do not get the shell's `PATH`. Anything else goes into the command:
  `env AWS_PROFILE=prod aws rds …`.

Placeholders:

| Placeholder | Value | Also in the env as |
|---|---|---|
| `%HOSTNAME%` | host of the source | `DBREAK_HOSTNAME` |
| `%PORT%` | port | `DBREAK_PORT` |
| `%USERNAME%` | user | `DBREAK_USERNAME` |
| `%DATABASE%` | database | `DBREAK_DATABASE` |

On Unix a placeholder becomes a quoted reference to its variable
(`"$DBREAK_HOSTNAME"`), so a host name can never inject shell syntax. Use
it bare or in **double** quotes: inside single quotes the shell expands
nothing, so `'%HOSTNAME%'` is refused with that hint (`'op://x/%DATABASE%'`
→ write `"op://x/%DATABASE%"`). On Windows the value is pasted in and
refused if it contains `& | < > ^ " %`.

### Example: Amazon RDS / Aurora with IAM authentication

The database user needs `rds_iam` (PostgreSQL) or the
`AWSAuthenticationPlugin` (MySQL), and the AWS CLI needs credentials that
allow `rds-db:connect`.

```sh
aws rds generate-db-auth-token --hostname %HOSTNAME% --port %PORT% --username %USERNAME% --region ap-southeast-1
```

Set SSL to `require` or `verify-full`: RDS refuses IAM tokens without TLS.
A token lives 15 minutes; DBreak runs the command again on each connect,
so a reconnect after that just works. With a named profile add
`--profile name` (DBreak's environment is not passed through, so
`AWS_PROFILE` set in your shell does not reach the command).

## Importing connections

Settings → Data sources → **Import from…** reads another tool's
connection list and shows a preview: pick the rows with checkboxes; rows
that already exist (same engine, host, port, database and user) are marked
and unticked.

| App | File read | Found at |
|---|---|---|
| DataGrip | `dataSources.xml` (+ `dataSources.local.xml` and `sshConfigs.xml` next to it or in `options/`) | `<project>/.idea/` or the IDE config folder |
| DBeaver | `data-sources.json` only | `<workspace>/General/.dbeaver/` |
| TablePlus | `Connections.plist` (XML plist) or an exported `.json` | `~/Library/Application Support/com.tinyapp.TablePlus/Data/` |

Rules:

* **Never passwords.** The importer reads connection details only: name,
  engine, host, port, database, user, SQLite path, SSL mode, SSH jump host
  (and key path), colour, folder. Every imported source gets **Ask** as its
  password mode; choose **Save** or **Command** afterwards.
* It **does not decrypt** DBeaver's `credentials-config.json` and never
  opens it (there is a decoy file in the tests to prove it): the default
  paths do not point at it, and a file with that name (any case) picked
  by hand is refused before it is read, whichever app was chosen. It
  never reads another app's keychain items.
* Engines DBreak does not support (Oracle, SQL Server …) are listed as
  skipped.
* A binary TablePlus plist is refused with a hint: convert a copy with
  `plutil -convert xml1 -o copy.plist Connections.plist`.
* The parsers are pure functions written from the files' visible structure
  (`crates/dbreak-config/src/connimport/`); no code from those apps.

## The master-password file

`~/.config/dbreak/secrets.enc`, mode `0600`, written to a temp file and
renamed. Format version 1:

| Offset | Size | Field |
|---|---|---|
| 0 | 8 | magic `DBRKSEC\0` |
| 8 | 1 | format version `1` |
| 9 | 1 | KDF id `1` = Argon2id v19 |
| 10 | 4 | memory cost in KiB (u32 LE, default 19,456) |
| 14 | 4 | iterations (u32 LE, default 2) |
| 18 | 4 | parallelism (u32 LE, default 1) |
| 22 | 16 | random salt |
| 38 | 24 | random XChaCha20 nonce (new on every write) |
| 62 | n + 16 | XChaCha20-Poly1305 ciphertext + tag |

The 62-byte header is the AEAD's associated data, so changing any KDF
parameter, the salt or the version makes decryption fail. The plaintext is
JSON `{"entries": {"<source id>": "<password>"}}`. The key is
`Argon2id(master password, salt)` and exists only in memory (zeroized when
dropped); it is never written anywhere.

* The master password must be at least 8 characters and is typed twice when
  the file is created. **There is no recovery**: forget it and the file is
  useless (delete it and save the passwords again).
* A wrong master password and a tampered file give the same error.
* A test writes several passwords and then greps every file in the config
  folder for each of them (and for the master password).

## Statements that carry a password

The query history (`history.jsonl`) keeps what you ran, but never a password
in it: before a line is written, a string literal after a password / secret
keyword (`PASSWORD '…'`, `IDENTIFIED BY '…'`, `MASTER_PASSWORD = '…'`, DuckDB
`SECRET '…'`) becomes `'***'`, and so do the password in a connection string
(`password=…`, `pwd=…`) or URL (`user:…@`) inside any literal
(`dbreak_core::sql::redact_secrets`). The History panel of the running app
still shows the text as you typed it. The file is owner-only (0600 on Unix;
older files are tightened when read).

## Compared with other tools

How some database tools keep passwords, as their public documentation
describes it (December 2026); "Not checked" means we did not verify it. Check the vendor's docs for the version you
use.

| | DBreak | DataGrip | DBeaver (Community) | DBDelve |
|---|---|---|---|---|
| Default password store | OS keychain | OS credential store (or a KeePass file it manages) | `credentials-config.json`, encrypted with a key built into the app | OS keychain |
| Encrypted file with a master password | Yes (`secrets.enc`, Argon2id + XChaCha20-Poly1305) | KeePass database with a master password | Secure storage with a master password in the paid editions | Not checked |
| Ask every time / this session only | Yes / yes | Yes (save: never / until restart / forever) | Yes ("save password" off) | Not checked |
| Password command | Yes | No generic command; per-driver auth options | Not checked | Yes |
| Import connections from other tools | DataGrip, DBeaver, TablePlus (no passwords) | Not checked | Several tools | DBeaver, TablePlus |
| Store touched at start | Never | Not checked | Not checked | Not checked |
