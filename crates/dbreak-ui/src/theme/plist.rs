//! A minimal XML property-list reader, enough for TextMate `.tmTheme`
//! files: `dict`, `array`, `key`, `string` (other scalars kept as text).

use crate::UiResult;

/// A property-list value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Str(String),
    Dict(Vec<(String, Value)>),
    Array(Vec<Value>),
    /// `true` / `false` / numbers / dates, as written.
    Other(String),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Dict(v) => v.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(v) => Some(v),
            _ => None,
        }
    }
}

struct Parser<'a> {
    s: &'a str,
    at: usize,
    /// Open `dict` / `array` levels (S5b #42: capped at `MAX_NESTING`).
    depth: usize,
}

/// One markup token.
enum Tok<'a> {
    Open(&'a str),
    Close(&'a str),
    Empty(&'a str),
    Text(&'a str),
    End,
}

impl<'a> Parser<'a> {
    fn next(&mut self) -> UiResult<Tok<'a>> {
        loop {
            let rest = &self.s[self.at..];
            if rest.is_empty() {
                return Ok(Tok::End);
            }
            if let Some(r) = rest.strip_prefix("<!--") {
                let end = r.find("-->").ok_or("unterminated comment")?;
                self.at += 4 + end + 3;
                continue;
            }
            if rest.starts_with("<?") || rest.starts_with("<!") {
                let end = rest.find('>').ok_or("unterminated declaration")?;
                // A DOCTYPE with an internal subset or an ENTITY declaration
                // is refused: entities are never expanded here.
                if rest.starts_with("<!")
                    && (rest[..end].contains('[') || rest.starts_with("<!ENTITY"))
                {
                    return Err(
                        "property list with a DTD internal subset or ENTITY is not supported"
                            .into(),
                    );
                }
                self.at += end + 1;
                continue;
            }
            if rest.starts_with('<') {
                let end = rest.find('>').ok_or("unterminated tag")?;
                let inner = &rest[1..end];
                self.at += end + 1;
                let name = |t: &'a str| t.split_whitespace().next().unwrap_or("");
                return Ok(if let Some(n) = inner.strip_prefix('/') {
                    Tok::Close(n.trim())
                } else if let Some(n) = inner.strip_suffix('/') {
                    Tok::Empty(name(n))
                } else {
                    Tok::Open(name(inner))
                });
            }
            let end = rest.find('<').unwrap_or(rest.len());
            self.at += end;
            let text = &rest[..end];
            if text.trim().is_empty() {
                continue;
            }
            return Ok(Tok::Text(text));
        }
    }

    /// Raw text up to `</name>`.
    fn text_until(&mut self, name: &str) -> UiResult<String> {
        let close = format!("</{name}>");
        let rest = &self.s[self.at..];
        let end = rest
            .find(&close)
            .ok_or_else(|| format!("missing {close}"))?;
        self.at += end + close.len();
        Ok(unescape(&rest[..end]))
    }

    fn value(&mut self, tok: Tok<'a>) -> UiResult<Value> {
        if matches!(tok, Tok::Open("dict" | "array")) {
            if self.depth >= dbreak_core::limits::MAX_NESTING {
                return Err("property list nested too deep".into());
            }
            self.depth += 1;
            let v = self.nested(tok);
            self.depth -= 1;
            return v;
        }
        self.nested(tok)
    }

    fn nested(&mut self, tok: Tok<'a>) -> UiResult<Value> {
        match tok {
            Tok::Open("dict") => {
                let mut v = Vec::new();
                loop {
                    match self.next()? {
                        Tok::Close("dict") => return Ok(Value::Dict(v)),
                        Tok::Open("key") => {
                            let k = self.text_until("key")?;
                            let t = self.next()?;
                            v.push((k, self.value(t)?));
                        }
                        Tok::End => return Err("unterminated dict".into()),
                        _ => return Err("expected <key> in dict".into()),
                    }
                }
            }
            Tok::Open("array") => {
                let mut v = Vec::new();
                loop {
                    match self.next()? {
                        Tok::Close("array") => return Ok(Value::Array(v)),
                        Tok::End => return Err("unterminated array".into()),
                        t => v.push(self.value(t)?),
                    }
                }
            }
            Tok::Open("string") => Ok(Value::Str(self.text_until("string")?)),
            Tok::Open(n) => {
                let n = n.to_owned();
                Ok(Value::Other(self.text_until(&n)?))
            }
            Tok::Empty("dict") => Ok(Value::Dict(Vec::new())),
            Tok::Empty("array") => Ok(Value::Array(Vec::new())),
            Tok::Empty("string") => Ok(Value::Str(String::new())),
            Tok::Empty(n) => Ok(Value::Other(n.to_owned())),
            Tok::Text(t) => Err(format!("unexpected text {:?}", t.trim()).into()),
            Tok::Close(n) => Err(format!("unexpected </{n}>").into()),
            Tok::End => Err("unexpected end".into()),
        }
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(end) = tail.find(';') else {
            out.push_str(tail);
            return out;
        };
        let ent = &tail[1..end];
        let ch = match ent {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") => u32::from_str_radix(&e[2..], 16)
                .ok()
                .and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => out.push(c),
            None => out.push_str(&tail[..=end]),
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Parse a property list; returns the root value (inside `<plist>`).
pub fn parse(text: &str) -> UiResult<Value> {
    let mut p = Parser {
        s: text,
        at: 0,
        depth: 0,
    };
    loop {
        match p.next()? {
            Tok::Open("plist") => continue,
            Tok::End => return Err("empty property list".into()),
            t => return p.value(t),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_nesting_is_an_error_not_a_stack_overflow() {
        let x = format!("<plist>{}", "<array>".repeat(200_000));
        let e = parse(&x).unwrap_err().to_string();
        assert!(e.contains("too deep"), "{e}");
        let ok = format!("{}{}", "<array>".repeat(10), "</array>".repeat(10));
        assert!(parse(&ok).is_ok());
    }

    #[test]
    fn dtd_internal_subset_and_entities_are_refused() {
        let x = r#"<!DOCTYPE plist [<!ENTITY a "aaaa">]><plist><string>&a;</string></plist>"#;
        assert!(parse(x).is_err());
    }

    #[test]
    fn reads_nested_dicts_and_arrays() {
        let x = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "x">
<plist version="1.0"><dict>
  <key>name</key><string>Tiny &amp; Co</string>
  <!-- a comment -->
  <key>settings</key><array>
    <dict><key>settings</key><dict><key>background</key><string>#101010</string></dict></dict>
    <dict><key>scope</key><string>comment</string><key>flag</key><true/></dict>
  </array>
</dict></plist>"#;
        let v = parse(x).unwrap();
        assert_eq!(v.get("name").and_then(Value::as_str), Some("Tiny & Co"));
        let s = v.get("settings").and_then(Value::as_array).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(
            s[0].get("settings")
                .and_then(|d| d.get("background"))
                .and_then(Value::as_str),
            Some("#101010")
        );
        assert_eq!(s[1].get("flag"), Some(&Value::Other("true".into())));
        assert!(parse("<plist><dict><key>a</key>").is_err());
    }
}
