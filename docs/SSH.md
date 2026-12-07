# SSH tunnels

A PostgreSQL or MySQL source can connect through an SSH server: New / Edit
data source → **SSH** → "connect through an SSH tunnel". The DB host and
port are the ones the SSH server sees (often `127.0.0.1` or a private
address). DBreak forwards a free local port on `127.0.0.1` to them and gives
that port to the engine. Each session (introspection and each console) has
its own tunnel, which closes with the session.

The **SSH client** control has two choices.

![The SSH group of the source editor with system ssh and a ~/.ssh/config alias](screenshots/x9-source-ssh.png)

## System ssh (default for new sources when `ssh` is on PATH)

DBreak runs the `ssh` program of the OS:

```text
ssh -N -L 127.0.0.1:<free port>:<db host>:<db port>
    -o ExitOnForwardFailure=yes -o BatchMode=yes
    -o ConnectTimeout=10 -o ServerAliveInterval=30
    [-p <port, when not 22>] [-i <key file>] -- <user@host | host alias>
```

It waits up to 20 s until the local port accepts a connection, then connects
the engine to it. The child process lives as long as the session. DBreak kills
it when the session disconnects, when the session's worker ends or unwinds from
a panic, and when the app exits. DBreak kills only the ssh processes it started.

What you get from the system client:

* **`~/.ssh/config`:** type an alias (`bastion`) as the SSH host and leave
  user / key empty. `HostName`, `User`, `Port`, `IdentityFile`,
  `ProxyJump` / `ProxyCommand`, `ControlMaster` and the rest apply as in your
  terminal.
* **ssh-agent:** keys with a passphrase work once they are in the agent
  (`ssh-add`). With 1Password / Secretive / gpg-agent as `IdentityAgent`, the
  agent prompts as usual.
* **Hardware keys:** FIDO2 (`sk-ed25519`) and smart-card keys work through
  the agent. A touch prompt comes from the agent, not from DBreak.
* **ProxyJump / bastions:** several hops in one alias, nothing to set in DBreak.
* **Your `known_hosts`:** host keys are checked by ssh, with your settings.
* **Same behaviour as your terminal:** if `ssh bastion` works there, it works
  here.

DBreak sets `BatchMode=yes`, so ssh never asks anything: no password prompt,
no passphrase prompt, no "accept this host key?" question. DBreak never sees a
passphrase. It keeps up to 8 KB of ssh's stderr only to explain a failure, in
the Test connection result and in Problems.

`DBREAK_SSH_PROGRAM=/path/to/ssh` picks another binary, for example a wrapper
with its own `-F` config. On Windows, `ssh.exe` (OpenSSH) must be on PATH.

## Built-in

The `russh` client inside DBreak (cargo feature `ssh`). Saved sources from
before X9 keep it: `ssh.mode` is missing in `workspace.toml` = built-in.

* Needs the SSH user. With the key file empty it signs with the agent
  (`SSH_AUTH_SOCK`); a key file with a passphrase cannot be loaded, so put that
  key in the agent.
* Host keys: `~/.ssh/known_hosts`, or `DBREAK_KNOWN_HOSTS=file`.
* No `~/.ssh/config`, no ProxyJump, no hardware keys beyond what the agent
  signs.
* Use it when there is no `ssh` binary, or when you want the tunnel
  independent of your ssh configuration.

## workspace.toml

```toml
[[source]]
name = "orders-prod"
kind = "postgres"
host = "10.0.4.12"        # as seen from the SSH server
port = 5432

[source.ssh]
mode = "system"           # or "builtin" (the default when missing)
host = "bastion"          # an alias from ~/.ssh/config, or a host name
port = 22
user = ""                 # empty: from ~/.ssh/config
key_path = ""             # empty: ~/.ssh/config and the agent
```

## Test connection

Test connection reports each stage with its time:

| Stage | What it checks |
|---|---|
| password | the password command ran (only with `password_mode = { command = … }`) |
| tunnel | ssh logged in and the local forward is listening (`system ssh → 127.0.0.1:<port>`) |
| tcp | the database port answers through the tunnel |
| auth | TLS + login + `select version()` (opens its own tunnel again) |
| read-only session | a session as the app opens one, read-only, runs `select 1` |

The first failure stops the test, and the table shows where it failed.

## Troubleshooting

| Message (system ssh) | Cause | Fix |
|---|---|---|
| "system ssh: login refused …" + `Permission denied (publickey…)` | No usable key was offered. The usual cases: a passphrase key that is not in the agent (BatchMode cannot prompt), the wrong user, or a key the server does not know | `ssh-add ~/.ssh/<key>` (macOS: `ssh-add --apple-use-keychain`), or set the key file. Check with `ssh -o BatchMode=yes <host> true` in a terminal |
| "the host key is not trusted yet: run `ssh <host>` once …" | The host is not in `known_hosts`, and BatchMode never accepts a new key | Run `ssh <host>` once in a terminal and accept the key |
| `REMOTE HOST IDENTIFICATION HAS CHANGED` | The server's key changed | Check with the server's owner, then `ssh-keygen -R <host>` |
| "cannot resolve <host>: check the host name or the ~/.ssh/config alias" | Unknown host or alias | Fix the alias in `~/.ssh/config` |
| "… refused the SSH connection (wrong port, or sshd not running)" | The SSH port is closed | Check host / port |
| "… did not answer in time (network, firewall or VPN)" | The port is filtered (`ConnectTimeout` is 10 s) | Network / VPN |
| "the SSH server does not allow port forwarding (AllowTcpForwarding)" | Forwarding is forbidden on the server | Ask for forwarding |
| "could not bind a local port for the forward after 3 attempts" | Another process grabbed each chosen port between DBreak's probe and ssh's bind. DBreak picks a new free port and retries up to 3 times; only a bind failure is retried | Find what is opening ports in a loop, then run the test again |
| Fails at **tcp** after tunnel ok | The forward works but nothing listens at DB host:port as seen from the SSH server | Use the address the server sees (`127.0.0.1` when the DB runs on the bastion) |
| "no ssh program found on PATH: install OpenSSH or use built-in" | No `ssh` binary | Install OpenSSH, or choose built-in |

Built-in mode reports the `russh` error. When the user field is empty, the
editor says "the built-in SSH client needs a user". The system client can
take the user from `~/.ssh/config`.

## Tests

`cargo test` covers the argument builder (`-p`, `-i` with `~`, IPv6
brackets, refusing hosts that would read as options). `ssh_system_tunnel_live`
and `ssh_tunnel_live` in `crates/dbreak-driver/tests/live_pg.rs` are
`#[ignore]`d. They run only with `DBREAK_TEST_SSH=user@host[:port]` or
`DBREAK_TEST_SSH=<alias>`, plus `PG*` for the database as seen from the SSH
server, and never touch your keys unless you point them there. The X9 run used
a throwaway sshd container, a temp key and `DBREAK_SSH_PROGRAM` set to a
wrapper with `-F <temp config> -o IdentityAgent=none`.
