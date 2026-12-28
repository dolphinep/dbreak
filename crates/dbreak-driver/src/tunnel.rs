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
use std::time::Duration;

use crate::{DbResult, DriverError};
use russh::client;
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate};

use crate::logging::LogErr;
use crate::workspace::{SshMode, SshTunnel};

pub struct Tunnel {
    pub local_port: u16,
    /// Which client holds the forward (X9 (3)).
    pub mode: SshMode,
    /// Built-in mode: dropping it ends the forwarding task, which closes
    /// its connections and the SSH session.
    _stop: Option<tokio::sync::oneshot::Sender<()>>,
    /// System mode: the `ssh` child (killed when this drops).
    _system: Option<crate::ssh_system::SystemTunnel>,
}

/// How long the login may take: a key in the agent may wait for a touch.
const AUTH_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the SSH server may take to reach the database.
const CHANNEL_TIMEOUT: Duration = Duration::from_secs(30);

struct Checker {
    host: String,
    port: u16,
}

impl client::Handler for Checker {
    type Error = DriverError;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            bail!("SSH host certificates are not supported");
        };
        let (host, port, key) = (self.host.clone(), self.port, key.clone());
        let known = tokio::task::spawn_blocking(move || match crate::env::var_os("KNOWN_HOSTS") {
            Some(p) => russh::keys::check_known_hosts_path(&host, port, &key, p),
            None => russh::keys::check_known_hosts(&host, port, &key),
        })
        .await?;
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

/// Log in and start forwarding a local port to `db_host:db_port`, with the
/// client the source chose ([`SshMode`]).
pub async fn open(ssh: &SshTunnel, db_host: &str, db_port: u16) -> DbResult<Tunnel> {
    if ssh.mode == SshMode::System {
        let t = crate::ssh_system::open(ssh, db_host, db_port).await?;
        return Ok(Tunnel {
            local_port: t.local_port,
            mode: SshMode::System,
            _stop: None,
            _system: Some(t),
        });
    }
    open_builtin(ssh, db_host, db_port).await
}

async fn open_builtin(ssh: &SshTunnel, db_host: &str, db_port: u16) -> DbResult<Tunnel> {
    if ssh.host.trim().is_empty() || ssh.user.trim().is_empty() {
        bail!("SSH tunnel needs a host and a user");
    }
    let mut config = client::Config::default();
    config.inactivity_timeout = None;
    config.keepalive_interval = Some(Duration::from_secs(30));
    let config = Arc::new(config);
    let checker = Checker {
        host: ssh.host.clone(),
        port: ssh.port,
    };
    let mut handle = tokio::time::timeout(
        Duration::from_secs(10),
        client::connect(config, (ssh.host.as_str(), ssh.port), checker),
    )
    .await
    .map_err(|_| err!("SSH connect to {}:{} timed out", ssh.host, ssh.port))??;

    let login = async {
        if ssh.key_path.trim().is_empty() {
            return auth_agent(&mut handle, &ssh.user).await;
        }
        let path = crate::env::expand_home(ssh.key_path.trim());
        let file = path.clone();
        let key = tokio::task::spawn_blocking(move || russh::keys::load_secret_key(&file, None))
            .await?
            .map_err(|e| {
                err!(
                    "cannot load SSH key {} (passphrase keys: use the agent): {e}",
                    path.display()
                )
            })?;
        let hash = handle.best_supported_rsa_hash().await?.flatten();
        let r = handle
            .authenticate_publickey(
                ssh.user.clone(),
                PrivateKeyWithHashAlg::new(Arc::new(key), hash),
            )
            .await?;
        Ok::<_, DriverError>(r.success())
    };
    let ok = tokio::time::timeout(AUTH_TIMEOUT, login)
        .await
        .map_err(|_| err!("SSH login as {} timed out", ssh.user))??;
    if !ok {
        bail!("SSH login as {} was refused", ssh.user);
    }

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let local_port = listener.local_addr()?.port();
    let handle = Arc::new(handle);
    let target = db_host.to_owned();
    let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        // Every forwarded connection belongs to this task: none outlives
        // the tunnel.
        let mut streams = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                // The sender is only ever dropped.
                _ = &mut stopped => break,
                Some(_) = streams.join_next() => {}
                got = listener.accept() => match got {
                    Ok((tcp, peer)) => {
                        streams.spawn(forward(handle.clone(), target.clone(), db_port, tcp, peer));
                    }
                    Err(e) => {
                        tracing::warn!("SSH tunnel: accept failed: {e}");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                },
            }
        }
        drop(listener);
        streams.shutdown().await;
        handle
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await
            .log_debug("SSH disconnect");
    });
    Ok(Tunnel {
        local_port,
        mode: SshMode::Builtin,
        _stop: Some(stop),
        _system: None,
    })
}

/// One connection to the local port, carried to the database.
async fn forward(
    handle: Arc<client::Handle<Checker>>,
    target: String,
    db_port: u16,
    mut tcp: tokio::net::TcpStream,
    peer: std::net::SocketAddr,
) {
    let open = handle.channel_open_direct_tcpip(
        target,
        u32::from(db_port),
        peer.ip().to_string(),
        u32::from(peer.port()),
    );
    match tokio::time::timeout(CHANNEL_TIMEOUT, open).await {
        Ok(Ok(ch)) => {
            tokio::io::copy_bidirectional(&mut tcp, &mut ch.into_stream())
                .await
                .log_debug("SSH tunnel stream closed");
        }
        Ok(Err(e)) => tracing::warn!("SSH channel failed: {e}"),
        Err(_) => tracing::warn!("SSH channel to the database timed out"),
    }
}

async fn auth_agent(handle: &mut client::Handle<Checker>, user: &str) -> DbResult<bool> {
    #[cfg(unix)]
    {
        let mut agent = russh::keys::agent::client::AgentClient::connect_env()
            .await
            .map_err(|e| err!("no ssh-agent (SSH_AUTH_SOCK); set a key file instead: {e}"))?;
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
