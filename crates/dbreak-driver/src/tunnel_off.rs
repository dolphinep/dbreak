//! The SSH tunnel when DBreak is built without the `ssh` feature (no
//! russh): the same API as `tunnel.rs`. The built-in client fails to open;
//! the system `ssh` client (X9 (3)) still works, it needs no crate.

use crate::DbResult;
use crate::workspace::{SshMode, SshTunnel};

pub struct Tunnel {
    pub local_port: u16,
    pub mode: SshMode,
    _system: crate::ssh_system::SystemTunnel,
}

/// System mode: `ssh -N -L …`; built-in: always an error in this build.
pub async fn open(ssh: &SshTunnel, db_host: &str, db_port: u16) -> DbResult<Tunnel> {
    if ssh.mode != SshMode::System {
        bail!(
            "this build of DBreak has no built-in SSH client (cargo feature `ssh`); \
             switch the source's SSH client to system"
        );
    }
    let t = crate::ssh_system::open(ssh, db_host, db_port).await?;
    Ok(Tunnel {
        local_port: t.local_port,
        mode: SshMode::System,
        _system: t,
    })
}
