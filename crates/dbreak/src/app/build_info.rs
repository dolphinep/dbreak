//! X16: what this binary is — version, commit, optional engines — for About
//! and Copy diagnostics. The commit comes from `build.rs`.

/// `0.1.0` (`DBREAK_VERSION` at build time when set, see `build.rs`)
pub(crate) const VERSION: &str = env!("DBREAK_VERSION");
/// Short commit (`unknown` when built without git).
pub(crate) const GIT_SHA: &str = env!("DBREAK_GIT_SHA");

/// `0.1.0 (1a2b3c4d5)`, the line About shows.
pub(crate) fn version_line() -> String {
    format!("{VERSION} ({GIT_SHA})")
}

/// Optional cargo features compiled in, for diagnostics (`duckdb`, `demo`).
pub(crate) fn features() -> Vec<&'static str> {
    let mut f = Vec::new();
    if cfg!(feature = "duckdb") {
        f.push("duckdb");
    }
    if cfg!(feature = "demo") {
        f.push("demo");
    }
    f
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_line_has_the_version_and_a_commit() {
        let v = super::version_line();
        assert!(v.starts_with(env!("CARGO_PKG_VERSION")), "{v}");
        assert!(v.ends_with(')') && v.contains(" ("), "{v}");
        assert!(!super::GIT_SHA.is_empty());
    }
}
