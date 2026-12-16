//! X8: TablePlus connections on macOS: `Connections.plist` (an XML
//! property list: an array of dicts) in its application-support folder, or
//! the same records as a JSON array. Passwords are not in this file
//! (TablePlus keeps them in the macOS keychain, which DBreak does not read).
//! A binary plist is refused with a hint (`plutil -convert xml1`).

use std::collections::BTreeMap;

use super::{ImportError, Imported, group_from, hex_color, kind_from};
use crate::workspace::{Kind, SshTunnel, SslMode};

/// One plist / JSON value, reduced to what the importer needs.
#[derive(Debug, Clone, PartialEq)]
enum V {
    S(String),
    I(i64),
    B(bool),
    Other,
}

impl V {
    fn text(&self) -> Option<String> {
        match self {
            V::S(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
            V::I(i) => Some(i.to_string()),
            _ => None,
        }
    }

    fn truthy(&self) -> bool {
        match self {
            V::B(b) => *b,
            V::I(i) => *i != 0,
            V::S(s) => matches!(s.as_str(), "1" | "true" | "YES" | "yes"),
            V::Other => false,
        }
    }
}

type Rec = BTreeMap<String, V>;

/// True when a `<!DOCTYPE …>` declaration carries `[ … ]` or the text holds
/// an `<!ENTITY`.
fn has_internal_subset(text: &str) -> bool {
    if text.contains("<!ENTITY") {
        return true;
    }
    let Some(at) = text.find("<!DOCTYPE") else {
        return false;
    };
    let decl = &text[at..];
    let end = decl.find('>').unwrap_or(decl.len());
    decl[..end].contains('[')
}

fn from_plist(text: &str) -> Result<Vec<Rec>, ImportError> {
    // Property lists carry Apple's DOCTYPE, so the DTD is allowed, but only
    // without an internal subset: no ENTITY can be declared, so roxmltree
    // has nothing to expand (S5b #55). The node count is capped as well.
    if has_internal_subset(text) {
        return Err(ImportError::Parse(
            "plist: a DOCTYPE with an internal subset (ENTITY declarations) is not accepted".into(),
        ));
    }
    let opt = roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: 1_000_000,
        ..Default::default()
    };
    let d = roxmltree::Document::parse_with_options(text, opt)
        .map_err(|e| ImportError::Parse(format!("plist: {e}")))?;
    let Some(arr) = d
        .root_element()
        .children()
        .find(|n| n.has_tag_name("array"))
    else {
        return Err(ImportError::Parse(
            "plist: expected an array of connections".into(),
        ));
    };
    let mut out = Vec::new();
    for dict in arr.children().filter(|n| n.has_tag_name("dict")) {
        let mut rec = Rec::new();
        let mut key: Option<String> = None;
        for n in dict.children().filter(|n| n.is_element()) {
            if n.has_tag_name("key") {
                key = n.text().map(str::to_owned);
                continue;
            }
            let Some(k) = key.take() else {
                continue;
            };
            let v = match n.tag_name().name() {
                "string" => V::S(n.text().unwrap_or("").to_owned()),
                "integer" => n
                    .text()
                    .and_then(|t| t.trim().parse().ok())
                    .map_or(V::Other, V::I),
                "true" => V::B(true),
                "false" => V::B(false),
                _ => V::Other,
            };
            rec.insert(k, v);
        }
        out.push(rec);
    }
    Ok(out)
}

fn from_json(text: &str) -> Result<Vec<Rec>, ImportError> {
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|e| ImportError::Parse(format!("JSON: {e}")))?;
    let arr = v
        .as_array()
        .ok_or_else(|| ImportError::Parse("JSON: expected an array of connections".into()))?;
    Ok(arr
        .iter()
        .filter_map(|o| o.as_object())
        .map(|o| {
            o.iter()
                .map(|(k, v)| {
                    let v = match v {
                        serde_json::Value::String(s) => V::S(s.clone()),
                        serde_json::Value::Number(n) => n.as_i64().map_or(V::Other, V::I),
                        serde_json::Value::Bool(b) => V::B(*b),
                        _ => V::Other,
                    };
                    (k.clone(), v)
                })
                .collect()
        })
        .collect())
}

fn get(r: &Rec, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| r.get(*k).and_then(V::text))
}

fn ssl_from(v: Option<&V>) -> SslMode {
    match v {
        Some(V::I(0)) => SslMode::Disable,
        Some(V::I(2)) => SslMode::Require,
        Some(V::I(3 | 4)) => SslMode::VerifyFull,
        Some(V::S(s)) => SslMode::parse(&s.to_lowercase()).unwrap_or(SslMode::Prefer),
        _ => SslMode::Prefer,
    }
}

/// Parse an XML plist or a JSON array of TablePlus connection records. Pure.
pub fn parse(text: &str) -> Result<Vec<Imported>, ImportError> {
    let t = text.trim_start();
    if t.starts_with("bplist") {
        return Err(ImportError::Parse(
            "binary plist: convert a copy first with `plutil -convert xml1 -o copy.plist Connections.plist`".into(),
        ));
    }
    let recs = if t.starts_with('[') {
        from_json(t)?
    } else {
        from_plist(t)?
    };
    let mut out = Vec::new();
    for r in recs {
        let name = get(&r, &["ConnectionName", "name"]).unwrap_or_default();
        let driver = get(&r, &["Driver", "driver"]).unwrap_or_default();
        let Some(kind) = kind_from(&driver) else {
            out.push(Imported {
                name,
                note: format!("skipped: {driver} is not supported"),
                ..Default::default()
            });
            continue;
        };
        let mut row = Imported {
            name,
            kind,
            host: get(&r, &["DatabaseHost"]).unwrap_or_default(),
            port: get(&r, &["DatabasePort"])
                .and_then(|p| p.parse().ok())
                .unwrap_or(0),
            user: get(&r, &["DatabaseUser"]).unwrap_or_default(),
            database: get(&r, &["DatabaseName"]).unwrap_or_default(),
            ssl: ssl_from(r.get("tLSMode").or_else(|| r.get("TLSMode"))),
            color: get(&r, &["statusColor"])
                .map(|c| hex_color(&c))
                .unwrap_or_default(),
            group: group_from(&get(&r, &["Enviroment", "Environment"]).unwrap_or_default()),
            ..Default::default()
        };
        if kind == Kind::Sqlite {
            row.path = get(&r, &["DatabasePath", "DatabaseName"]).unwrap_or_default();
            row.database.clear();
        }
        if r.get("isOverSSH").is_some_and(V::truthy) {
            row.ssh = Some(SshTunnel {
                host: get(&r, &["ServerAddress"]).unwrap_or_default(),
                port: get(&r, &["ServerPort"])
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(22),
                user: get(&r, &["ServerUser"]).unwrap_or_default(),
                key_path: if r.get("isUsePrivateKey").is_some_and(V::truthy) {
                    get(&r, &["ServerPrivateKeyName", "PrivateKeyPath"]).unwrap_or_default()
                } else {
                    String::new()
                },
                ..Default::default()
            });
        }
        out.push(row);
    }
    if out.is_empty() {
        return Err(ImportError::Parse("no connections in this file".into()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::Group;

    const PLIST: &str = include_str!("../../tests/fixtures/tableplus/Connections.plist");
    const JSON: &str = include_str!("../../tests/fixtures/tableplus/connections.json");

    #[test]
    fn plist_with_entity_declarations_is_refused() {
        let x = r#"<?xml version="1.0"?>
<!DOCTYPE plist [<!ENTITY a "aaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;">]>
<plist version="1.0"><array><dict><key>ConnectionName</key><string>&b;</string></dict></array></plist>"#;
        let e = parse(x).unwrap_err().to_string();
        assert!(e.contains("internal subset"), "{e}");
        // Apple's plain DOCTYPE still parses.
        assert!(parse(PLIST).is_ok());
    }

    #[test]
    fn reads_the_xml_plist() {
        let rows = parse(PLIST).expect("parse");
        assert_eq!(rows.len(), 3, "{rows:#?}");
        let a = &rows[0];
        assert_eq!((a.name.as_str(), a.kind), ("shop dev", Kind::Postgres));
        assert_eq!(
            (
                a.host.as_str(),
                a.port,
                a.user.as_str(),
                a.database.as_str()
            ),
            ("127.0.0.1", 55439, "breakfast", "shop")
        );
        assert_eq!(a.group, Group::Dev);
        assert_eq!(a.color, "#5FD49A");
        let b = &rows[1];
        assert_eq!(b.kind, Kind::Mysql);
        assert_eq!(b.group, Group::Prod);
        assert_eq!(b.ssl, SslMode::Require);
        let t = b.ssh.as_ref().expect("ssh");
        assert_eq!(
            (t.host.as_str(), t.port, t.user.as_str()),
            ("bastion.example.com", 22, "ec2-user")
        );
        assert!(rows[2].note.starts_with("skipped"));
    }

    #[test]
    fn reads_the_json_form_and_refuses_binary() {
        let rows = parse(JSON).expect("parse");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, Kind::Sqlite);
        assert_eq!(rows[0].path, "/data/notes.sqlite");
        assert!(parse("bplist00\u{0}\u{1}").is_err());
    }
}
