//! SSH tunnel for a data source: a local port forward through `russh`.
//!
//! `open` logs in to the SSH server, listens on `127.0.0.1:<random>` and, for
//! every connection to that port, opens a `direct-tcpip` channel to the
//! database host/port as seen from the SSH server. The Postgres client then
//! connects to the local port. Dropping the [`Tunnel`] stops the listener and
//! closes the SSH session.
//!
//! Host keys are checked against `~/.ssh/known_hosts` (or the file in
//! `DBREAK_KNOWN_HOSTS`); an unknown or changed key is refused — ssh to
//! the host once from a terminal to trust it. Auth: a private key file
//! without passphrase, or every key the ssh-agent offers.
//!
//! X9 (3): a source in `SshMode::System` gets the forward from the system
//! `ssh` program instead (`ssh_system.rs`); the engines see the same
//! [`Tunnel`] either way.

use std::sync::Arc;

use anyhow::{Context, anyhow, bail};
use russh::client;
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate};

use crate::logging::LogErr;
use crate::workspace::{SshMode, SshTunnel};

pub struct Tunnel {
    pub local_port: u16,
    /// Which client holds the forward (X9 (3)).
    pub mode: SshMode,
    accept: Option<tokio::task::JoinHandle<()>>,
    /// System mode: the `ssh` child (killed when this drops).
    _system: Option<crate::ssh_system::SystemTunnel>,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        if let Some(a) = &self.accept {
            a.abort();
        }
    }
}

struct Checker {
    host: String,
    port: u16,
}

impl client::Handler for Checker {
    type Error = anyhow::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            bail!("SSH host certificates are not supported");
        };
        let known = match crate::env::var_os("KNOWN_HOSTS") {
            Some(p) => russh::keys::check_known_hosts_path(&self.host, self.port, key, p),
            None => russh::keys::check_known_hosts(&self.host, self.port, key),
        };
        match known {
            Ok(true) => Ok(true),
            Ok(false) => bail!(
                "SSH host {}:{} is not in known_hosts; run `ssh -p {} {}` once in a terminal to trust it",
                self.host,
                self.port,
                self.port,
                self.host
            ),
            Err(e) => bail!("SSH host key check failed: {e}"),
        }
    }
}

fn expand_home(path: &str) -> std::path::PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => std::path::PathBuf::from(home).join(rest),
        _ => std::path::PathBuf::from(path),
    }
}

/// Log in and start forwarding a local port to `db_host:db_port`, with the
/// client the source chose ([`SshMode`]).
pub async fn open(ssh: &SshTunnel, db_host: &str, db_port: u16) -> anyhow::Result<Tunnel> {
    if ssh.mode == SshMode::System {
        let t = crate::ssh_system::open(ssh, db_host, db_port).await?;
        return Ok(Tunnel {
            local_port: t.local_port,
            mode: SshMode::System,
            accept: None,
            _system: Some(t),
        });
    }
    open_builtin(ssh, db_host, db_port).await
}

async fn open_builtin(ssh: &SshTunnel, db_host: &str, db_port: u16) -> anyhow::Result<Tunnel> {
    if ssh.host.trim().is_empty() || ssh.user.trim().is_empty() {
        bail!("SSH tunnel needs a host and a user");
    }
    let config = Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: Some(std::time::Duration::from_secs(30)),
        ..Default::default()
    });
    let checker = Checker {
        host: ssh.host.clone(),
        port: ssh.port,
    };
    let mut handle = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        client::connect(config, (ssh.host.as_str(), ssh.port), checker),
    )
    .await
    .map_err(|_| anyhow!("SSH connect to {}:{} timed out", ssh.host, ssh.port))??;

    let ok = if ssh.key_path.trim().is_empty() {
        auth_agent(&mut handle, &ssh.user).await?
    } else {
        let path = expand_home(ssh.key_path.trim());
        let key = russh::keys::load_secret_key(&path, None).with_context(|| {
            format!(
                "cannot load SSH key {} (passphrase keys: use the agent)",
                path.display()
            )
        })?;
        let hash = handle.best_supported_rsa_hash().await?.flatten();
        handle
            .authenticate_publickey(
                ssh.user.clone(),
                PrivateKeyWithHashAlg::new(Arc::new(key), hash),
            )
            .await?
            .success()
    };
    if !ok {
        bail!("SSH login as {} was refused", ssh.user);
    }

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let local_port = listener.local_addr()?.port();
    let handle = Arc::new(handle);
    let target = db_host.to_owned();
    let accept = tokio::spawn(async move {
        loop {
            let Ok((mut tcp, peer)) = listener.accept().await else {
                break;
            };
            let handle = handle.clone();
            let target = target.clone();
            tokio::spawn(async move {
                match handle
                    .channel_open_direct_tcpip(
                        target,
                        db_port as u32,
                        peer.ip().to_string(),
                        peer.port() as u32,
                    )
                    .await
                {
                    Ok(ch) => {
                        let mut stream = ch.into_stream();
                        tokio::io::copy_bidirectional(&mut tcp, &mut stream)
                            .await
                            .log_debug("SSH tunnel stream closed");
                    }
                    Err(e) => tracing::warn!("SSH channel failed: {e}"),
                }
            });
        }
    });
    Ok(Tunnel {
        local_port,
        mode: SshMode::Builtin,
        accept: Some(accept),
        _system: None,
    })
}

async fn auth_agent(handle: &mut client::Handle<Checker>, user: &str) -> anyhow::Result<bool> {
    #[cfg(unix)]
    {
        let mut agent = russh::keys::agent::client::AgentClient::connect_env()
            .await
            .context("no ssh-agent (SSH_AUTH_SOCK); set a key file instead")?;
        let ids = agent.request_identities().await?;
        if ids.is_empty() {
            bail!("the ssh-agent holds no keys");
        }
        let hash = handle.best_supported_rsa_hash().await?.flatten();
        for id in ids {
            let russh::keys::agent::AgentIdentity::PublicKey { key, .. } = id else {
                continue;
            };
            match handle
                .authenticate_publickey_with(user.to_owned(), key, hash, &mut agent)
                .await
            {
                Ok(r) if r.success() => return Ok(true),
                Ok(_) => {}
                Err(e) => tracing::warn!("agent key refused: {e}"),
            }
        }
        Ok(false)
    }
    #[cfg(not(unix))]
    {
        let _ = (handle, user);
        bail!("ssh-agent is only supported on Unix; set a key file")
    }
}
