//! The SSH tunnel when DBreak is built without the `ssh` feature: the same
//! API as `tunnel.rs`, but opening one always fails.

use crate::workspace::SshTunnel;

pub struct Tunnel {
    pub local_port: u16,
}

/// Always an error: this build has no SSH support.
pub async fn open(_ssh: &SshTunnel, _db_host: &str, _db_port: u16) -> anyhow::Result<Tunnel> {
    anyhow::bail!("this build of DBreak has no SSH tunnel support (cargo feature `ssh`)")
}
