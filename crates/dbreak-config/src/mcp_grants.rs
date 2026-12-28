//! X17 (P4): session grants, `<ws>/mcp-grants.toml`.
//!
//! A grant lets agents do more on one data source for a while ("propose
//! DML on prod for 30 minutes"), then lapses by itself. It is made only by
//! a click in the app and lifts the source's agent limit, above its access
//! mode too: agents still only propose, and Apply checks the access mode
//! again (a read-only source still needs Allow writes). It never lowers
//! anything, never unhides a source and never lifts a client's own limit.
//!
//! The file is read by every MCP server of the workspace (the app's HTTP
//! server, `dbreak --mcp`, the Assistant), so `until` is wall-clock time
//! (Unix seconds), not an `Instant`. 0600, written whole.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::workspace::AgentAct;

/// The file in the workspace folder.
pub const FILE: &str = "mcp-grants.toml";
/// The lengths the app offers, in minutes.
pub const MINUTES: [u32; 3] = [15, 30, 60];
/// A grant never lasts longer than this, whatever the file says.
pub const MAX_SECS: i64 = 8 * 3600;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct McpGrant {
    /// The data source's id; a server source's grant covers its databases.
    pub source: String,
    /// What agents may do until `until`.
    pub act: AgentAct,
    /// Unix seconds.
    pub until: i64,
    /// Unix seconds.
    pub granted: i64,
}

impl McpGrant {
    /// Live at `now` (Unix seconds): not run out, and not set further ahead
    /// than [`MAX_SECS`] from when it was made.
    pub fn live(&self, now: i64) -> bool {
        self.granted >= 0
            && self.granted <= now
            && now < self.until
            // Review G-9: a hand-edited file must not overflow into "live".
            && self
                .until
                .checked_sub(self.granted)
                .is_some_and(|secs| secs <= MAX_SECS)
    }

    /// `until` as local `HH:MM`.
    pub fn until_label(&self) -> String {
        use chrono::TimeZone as _;
        chrono::Local
            .timestamp_opt(self.until, 0)
            .single()
            .map_or_else(|| self.until.to_string(), |t| t.format("%H:%M").to_string())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpGrants {
    #[serde(default, rename = "grant")]
    pub grants: Vec<McpGrant>,
}

/// Unix seconds now.
pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

impl McpGrants {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join(FILE)
    }

    /// The grants in `dir`; none when the file is missing or unreadable
    /// (logged): a broken file grants nothing.
    pub fn load(dir: &Path) -> Self {
        let path = Self::path(dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("{}: {e}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let body = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        crate::files::write_private(&Self::path(dir), body)
    }

    /// The live grant of source `id` at `now`: its own, else (a database
    /// `<server id>/<db>`) its server's. Exact ids only.
    pub fn active(&self, id: &str, now: i64) -> Option<&McpGrant> {
        let server = crate::workspace::split_child_id(id).map(|(p, _)| p);
        self.active_in(id, server, now)
    }

    /// Like [`McpGrants::active`], with the server named by the caller
    /// (`None` = a top-level source, even when its id has a `/`).
    pub fn active_in(&self, id: &str, server: Option<&str>, now: i64) -> Option<&McpGrant> {
        let pick = |want: &str| self.grants.iter().find(|g| g.source == want && g.live(now));
        pick(id).or_else(|| server.and_then(pick))
    }

    /// Grant `act` on source `id` for `minutes` from `now` (replacing a
    /// grant it had). Returns the new grant.
    pub fn grant(&mut self, id: &str, act: AgentAct, minutes: u32, now: i64) -> McpGrant {
        self.grants.retain(|g| g.source != id);
        let secs = (i64::from(minutes) * 60).clamp(60, MAX_SECS);
        let g = McpGrant {
            source: id.to_owned(),
            act,
            until: now + secs,
            granted: now,
        };
        self.grants.push(g.clone());
        g
    }

    /// End source `id`'s grant; the one removed, if it was live.
    pub fn revoke(&mut self, id: &str, now: i64) -> Option<McpGrant> {
        let live = self.active_own(id, now).cloned();
        self.grants.retain(|g| g.source != id);
        live
    }

    /// Drop the grants that ran out by `now`; the ones dropped.
    pub fn prune(&mut self, now: i64) -> Vec<McpGrant> {
        let (live, gone): (Vec<_>, Vec<_>) = self.grants.drain(..).partition(|g| g.live(now));
        self.grants = live;
        gone
    }

    fn active_own(&self, id: &str, now: i64) -> Option<&McpGrant> {
        self.grants.iter().find(|g| g.source == id && g.live(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review G-9: a hand-edited grant cannot overflow into one for ever.
    #[test]
    fn a_grant_with_absurd_times_is_not_live() {
        let g = |granted, until| McpGrant {
            source: "s".into(),
            act: AgentAct::ProposeDml,
            until,
            granted,
        };
        assert!(!g(-1, i64::MAX).live(100));
        assert!(!g(i64::MIN, i64::MAX).live(100));
        assert!(!g(-5, 200).live(100));
        assert!(g(50, 200).live(100));
    }

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dbreak-grants-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn grants_lapse_cover_databases_and_round_trip() {
        let dir = temp("rt");
        let t = 1_800_000_000;
        let mut g = McpGrants::default();
        g.grant("prod", AgentAct::ProposeDml, 30, t);
        assert_eq!(
            g.active("prod", t + 60).map(|g| g.act),
            Some(AgentAct::ProposeDml)
        );
        // A database of the server comes with it; another source does not.
        assert!(g.active("prod/shop", t + 60).is_some());
        assert!(g.active("prod2", t + 60).is_none());
        assert!(g.active("dev", t + 60).is_none());
        // Runs out at 30 minutes sharp.
        assert!(g.active("prod", t + 30 * 60 - 1).is_some());
        assert!(g.active("prod", t + 30 * 60).is_none());
        g.save(&dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(McpGrants::path(&dir))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(McpGrants::load(&dir), g);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_grant_replaces_and_revoke_or_prune_ends_it() {
        let t = 1_800_000_000;
        let mut g = McpGrants::default();
        g.grant("prod", AgentAct::ProposeDdl, 60, t);
        g.grant("prod", AgentAct::ProposeDml, 30, t + 10);
        assert_eq!(g.grants.len(), 1);
        assert_eq!(
            g.active("prod", t + 20).map(|g| g.act),
            Some(AgentAct::ProposeDml)
        );
        g.grant("stage", AgentAct::ProposeDml, 15, t);
        let gone = g.prune(t + 16 * 60);
        assert_eq!(gone.len(), 1, "stage ran out");
        assert!(g.active("prod", t + 16 * 60).is_some());
        assert!(g.revoke("prod", t + 17 * 60).is_some());
        assert!(g.revoke("prod", t + 17 * 60).is_none());
        assert!(g.grants.is_empty());
    }

    #[test]
    fn a_hand_edited_file_cannot_grant_for_long_or_from_the_future() {
        let t = 1_800_000_000;
        let g = McpGrants {
            grants: vec![
                McpGrant {
                    source: "a".into(),
                    act: AgentAct::ProposeDdl,
                    until: t + 365 * 86_400,
                    granted: t,
                },
                McpGrant {
                    source: "b".into(),
                    act: AgentAct::ProposeDdl,
                    until: t + 600,
                    granted: t + 300,
                },
            ],
        };
        assert!(g.active("a", t + 60).is_none(), "longer than MAX_SECS");
        assert!(g.active("b", t + 60).is_none(), "granted in the future");
        assert!(g.active("b", t + 400).is_some());
        // A broken file grants nothing.
        let dir = temp("bad");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(McpGrants::path(&dir), "grant = 3").unwrap();
        assert!(McpGrants::load(&dir).grants.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
        // The app never makes one past the cap either.
        let mut h = McpGrants::default();
        let made = h.grant("c", AgentAct::ProposeDml, 100_000, t);
        assert_eq!(made.until - made.granted, MAX_SECS);
    }
}
