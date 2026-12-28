//! X16 diagnostics: **Copy diagnostics** and **Open logs folder** (About
//! window, palette). The text is for a bug report: what the binary is, the
//! machine and display, settings that change behaviour, and how many data
//! sources of each engine — never a host, user, database, file path, SQL
//! text or the name of anything the user made. The tail of the log file is
//! added only when asked, with every such word replaced
//! ([`redact_line`]). Nothing is sent anywhere; it goes to the clipboard.

use std::fmt::Write as _;

use super::*;

/// Log lines added when the checkbox is on.
pub(super) const LOG_LINES: usize = 50;
/// What a redacted word becomes.
const HIDDEN: &str = "<hidden>";

impl DBreakApp {
    /// The diagnostics text (see the module docs).
    pub(super) fn diagnostics(&self, ctx: &egui::Context, with_log: bool) -> String {
        let mut o = String::new();
        let features = build_info::features();
        let _ = writeln!(
            o,
            "DBreak {} · {} {} · features: {}",
            build_info::version_line(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            if features.is_empty() {
                "none".to_owned()
            } else {
                features.join(", ")
            }
        );
        let screen = ctx.content_rect().size();
        let _ = writeln!(
            o,
            "window: {:.0}×{:.0} pt at {:.2}× · max texture side {}",
            screen.x,
            screen.y,
            ctx.pixels_per_point(),
            ctx.input(|i| i.max_texture_side)
        );
        let _ = writeln!(
            o,
            "theme: {} · results: {} · title bar: {}",
            self.themes.selected,
            match self.results_placement {
                ResultsPlacement::Inline => "inline",
                ResultsPlacement::Bottom => "bottom",
            },
            if self.native_title_bar {
                "system"
            } else {
                "custom"
            }
        );
        let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
        for s in self
            .sources
            .iter()
            .filter(|s| wsp::split_child_id(&s.ds.id).is_none())
        {
            *kinds.entry(s.ds.kind.label()).or_default() += 1;
        }
        let count = |f: &dyn Fn(&SourceState) -> bool| self.sources.iter().filter(|s| f(s)).count();
        let _ = writeln!(
            o,
            "sources: {} · connected {} · over SSH {} · prod {} · read-only {}",
            if kinds.is_empty() {
                "none".to_owned()
            } else {
                kinds
                    .iter()
                    .map(|(k, n)| format!("{k} {n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            },
            count(&|s| s.connected.is_some()),
            count(&|s| s.ds.ssh.is_some()),
            count(&|s| s.ds.group == Group::Prod),
            count(&|s| s.ds.read_only),
        );
        let _ = writeln!(
            o,
            "assistant: {:?} · MCP over HTTP: {} · workspace: {}",
            self.ai.provider,
            if self.mcp.http.is_some() { "on" } else { "off" },
            if self.ws_name == wsp::DEFAULT_WORKSPACE {
                "default"
            } else {
                "named"
            }
        );
        let _ = writeln!(
            o,
            "log file: {}",
            if crate::logging::log_dir().is_some() {
                "yes (Open logs folder in About DBreak)"
            } else {
                "none (stderr only)"
            }
        );
        if with_log {
            let words = self.private_words();
            let home = std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .ok();
            let lines = crate::logging::tail(LOG_LINES);
            let _ = writeln!(o, "\nlast {} log lines (redacted):", lines.len());
            for l in lines {
                let _ = writeln!(o, "{}", redact_line(&l, &words, home.as_deref()));
            }
        }
        o
    }

    /// Every word diagnostics must not show: names, hosts, users,
    /// databases, files and SSH settings of the sources, and a named
    /// workspace.
    fn private_words(&self) -> Vec<String> {
        let mut w: Vec<String> = Vec::new();
        for s in &self.sources {
            let d = &s.ds;
            w.extend([
                d.name.clone(),
                d.host.clone(),
                d.user.clone(),
                d.database.clone(),
                d.path.clone(),
            ]);
            w.extend(d.data_files.iter().cloned());
            if let Some(ssh) = &d.ssh {
                w.extend([ssh.host.clone(), ssh.user.clone(), ssh.key_path.clone()]);
            }
        }
        if self.ws_name != wsp::DEFAULT_WORKSPACE {
            w.push(self.ws_name.clone());
        }
        w
    }

    /// Palette / About: the text to the clipboard, with a toast.
    pub(super) fn copy_diagnostics(&mut self, ctx: &egui::Context, with_log: bool) {
        let text = self.diagnostics(ctx, with_log);
        ctx.copy_text(text);
        self.toasts.push(
            ToastKind::Success,
            "Diagnostics copied. Paste them into the issue.",
        );
    }

    /// Palette / About: the logs folder in the file manager.
    pub(super) fn open_logs_folder(&mut self) {
        match crate::logging::log_dir() {
            Some(dir) => {
                if let Err(e) = workspaces::open_folder(dir) {
                    self.log(format!("open the logs folder: {e}"), true);
                }
            }
            None => self.log(
                "this run has no log file (demo or screenshot run, or the folder could not be written)"
                    .to_owned(),
                true,
            ),
        }
    }
}

/// `line` with every private word (3+ characters, longest first) replaced
/// by `<hidden>` and the home folder by `~`.
pub(super) fn redact_line(line: &str, words: &[String], home: Option<&str>) -> String {
    let home = home.filter(|h| h.len() > 1);
    let mut out = line.to_owned();
    let mut all: Vec<String> = Vec::new();
    for w in words
        .iter()
        .map(|w| w.trim())
        .filter(|w| w.chars().count() >= 3 && *w != HIDDEN)
    {
        all.push(w.to_owned());
        // Review G-12: a path is written with the home folder or `~`, and
        // its file name alone names the database.
        if let Some(h) = home {
            if let Some(rest) = w.strip_prefix(h) {
                all.push(format!("~{rest}"));
            } else if let Some(rest) = w.strip_prefix('~') {
                all.push(format!("{h}{rest}"));
            }
        }
        if let Some((_, file)) = w.rsplit_once(['/', '\\'])
            && file.chars().count() >= 3
        {
            all.push(file.to_owned());
        }
    }
    all.sort_by_key(|w| std::cmp::Reverse(w.len()));
    all.dedup();
    // The words first: a path under the home folder no longer matches once
    // that is `~`.
    for w in &all {
        out = out.replace(w, HIDDEN);
    }
    if let Some(h) = home {
        out = out.replace(h, "~");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_hides_hosts_users_and_the_home_folder() {
        let words = vec![
            "db.internal".to_owned(),
            "alice".to_owned(),
            "db".to_owned(),
        ];
        let line = "WARN connect alice@db.internal:5432 failed; key /Users/alice/.ssh/id (db)";
        let r = redact_line(line, &words, Some("/Users/alice"));
        assert!(!r.contains("db.internal") && !r.contains("alice"), "{r}");
        assert!(r.contains("/.ssh/id"), "{r}");
        assert!(r.contains("(db)"), "two-letter words stay: {r}");
        // Review G-12: files under the home folder, however written.
        let words = vec!["/home/bob/corp-payroll.sqlite".to_owned()];
        for line in [
            "open /home/bob/corp-payroll.sqlite failed",
            "open ~/corp-payroll.sqlite failed",
            "corp-payroll.sqlite is locked",
        ] {
            let r = redact_line(line, &words, Some("/home/bob"));
            assert!(!r.contains("payroll") && !r.contains("bob"), "{r}");
        }
    }

    #[test]
    fn diagnostics_never_show_source_details() {
        let ctx = egui::Context::default();
        let mut a = DBreakApp::new_with(&ctx, "test".into(), true, false);
        let ds = DataSource {
            id: "s1".into(),
            name: "billing-prod".into(),
            host: "db.internal".into(),
            user: "alice".into(),
            database: "ledger".into(),
            group: Group::Prod,
            ssh: Some(wsp::SshTunnel {
                host: "bastion.corp".into(),
                user: "deploy".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        a.sources.push(SourceState::new(ds, true, &ctx));
        let words = a.private_words();
        let text = a.diagnostics(&ctx, false);
        for w in [
            "billing-prod",
            "db.internal",
            "alice",
            "ledger",
            "bastion.corp",
            "deploy",
        ] {
            assert!(words.iter().any(|x| x == w), "{w} is not a private word");
            assert!(!text.contains(w), "{w} leaked:\n{text}");
        }
        assert!(text.contains(build_info::VERSION), "{text}");
        assert!(text.contains("PostgreSQL 1"), "{text}");
        assert!(text.contains("prod 1"), "{text}");
        assert!(text.contains("over SSH 1"), "{text}");
    }
}
