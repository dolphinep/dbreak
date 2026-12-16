//! X2: import a VS Code colour theme (`.json`, JSON with comments and
//! trailing commas; P3: an `include` of another theme file is followed one
//! level by [`import_file`], relative to the theme file and only inside its
//! folder) or a TextMate `.tmTheme` into a DBreak [`Theme`]. The mapping follows `planning/dbreak-v4/uxui.md`
//! §3.6: for every DBreak role a list of VS Code keys, the first present
//! wins; syntax roles come from `tokenColors` by longest scope prefix.
//! Missing roles keep the base theme's value (DBreak Dark / Light / High
//! Contrast by the theme's `type`); UI text roles that would miss 4.5:1 are
//! nudged toward the text colour and reported in the notes.

use crate::UiResult;
use std::collections::BTreeMap;

use egui::Color32;

use super::{Kind, Theme, builtin_by_id, contrast, parse_color};

/// The colours of a theme file, before mapping.
#[derive(Debug, Default)]
struct Source {
    name: String,
    /// `dark` / `light` / `hc` / `hcLight`, or a guess from the background.
    kind: Option<(Kind, bool)>,
    colors: BTreeMap<String, Color32>,
    /// `(scope, foreground)` in file order.
    rules: Vec<(String, Color32)>,
}

impl Source {
    fn first(&self, keys: &[&str]) -> Option<Color32> {
        keys.iter().find_map(|k| self.colors.get(*k).copied())
    }

    /// The colour a token with scope `probe` gets: the rule whose scope is
    /// the longest dotted prefix of `probe` (later rules win ties).
    fn token(&self, probe: &str) -> Option<Color32> {
        let mut best: Option<(usize, Color32)> = None;
        for (scope, c) in &self.rules {
            let hit = probe == scope
                || (probe.starts_with(scope.as_str())
                    && probe.as_bytes().get(scope.len()) == Some(&b'.'));
            if hit && best.is_none_or(|(n, _)| scope.len() >= n) {
                best = Some((scope.len(), *c));
            }
        }
        best.map(|(_, c)| c)
    }

    /// The first of `probes` any rule colours.
    fn tokens(&self, probes: &[&str]) -> Option<Color32> {
        probes.iter().find_map(|p| self.token(p))
    }
}

/// Linear mix of two opaque colours (`t` = 0 → `a`).
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// `c` with its alpha scaled by `f` (0..1), keeping the hue.
fn with_alpha(c: Color32, f: f32) -> Color32 {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(r, g, b, (f32::from(a) * f).round() as u8)
}

/// Remove `//` and `/* */` comments outside strings and commas before `}` / `]`.
pub fn strip_jsonc(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut in_str = false;
    let mut start = 0;
    while i < b.len() {
        let c = b[i];
        if in_str {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' => {
                in_str = true;
                i += 1;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                out.push_str(&text[start..i]);
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                start = i;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                out.push_str(&text[start..i]);
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(b.len());
                start = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&text[start..]);
    // Trailing commas: a comma followed only by whitespace and a closer.
    let ob = out.as_bytes();
    let mut res = String::with_capacity(out.len());
    let mut in_str = false;
    let mut k = 0;
    while k < ob.len() {
        let c = ob[k];
        if in_str {
            if c == b'\\' && k + 1 < ob.len() {
                // Copy the backslash and the whole next char (S5b #43: it may
                // be multi-byte, so `k + 2` is not always a char boundary).
                let n = out[k + 1..].chars().next().map_or(1, char::len_utf8);
                res.push_str(&out[k..k + 1 + n]);
                k += 1 + n;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
        } else if c == b'"' {
            in_str = true;
        } else if c == b',' {
            let mut j = k + 1;
            while j < ob.len() && ob[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < ob.len() && (ob[j] == b'}' || ob[j] == b']') {
                k += 1;
                continue;
            }
        }
        let ch_len = out[k..].chars().next().map(char::len_utf8).unwrap_or(1);
        res.push_str(&out[k..k + ch_len]);
        k += ch_len;
    }
    res
}

fn scopes_of(v: &serde_json::Value) -> Vec<String> {
    match v {
        serde_json::Value::String(s) => s
            .split(',')
            .map(|x| x.trim().to_owned())
            .filter(|x| !x.is_empty())
            .collect(),
        serde_json::Value::Array(a) => a
            .iter()
            .filter_map(|x| x.as_str())
            .map(|x| x.trim().to_owned())
            .collect(),
        _ => Vec::new(),
    }
}

/// Only the last scope of a space-separated selector counts
/// (`source.sql keyword` → `keyword`).
fn last_scope(s: &str) -> String {
    s.split_whitespace().last().unwrap_or("").to_owned()
}

fn from_json(text: &str) -> UiResult<Source> {
    from_json_with_include(text).map(|(s, _)| s)
}

/// The theme and its `include` (another theme file, relative to this one),
/// which [`import_file`] resolves.
fn from_json_with_include(text: &str) -> UiResult<(Source, Option<String>)> {
    let v: serde_json::Value = serde_json::from_str(&strip_jsonc(text))
        .map_err(|e| format!("not a VS Code theme: {e}"))?;
    let include = v
        .get("include")
        .and_then(|i| i.as_str())
        .map(str::trim)
        .filter(|i| !i.is_empty())
        .map(str::to_owned);
    let mut s = Source {
        name: v
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_owned(),
        ..Default::default()
    };
    s.kind = match v.get("type").and_then(|t| t.as_str()) {
        Some("light") => Some((Kind::Light, false)),
        Some("dark") => Some((Kind::Dark, false)),
        Some("hc" | "hcDark") => Some((Kind::Dark, true)),
        Some("hcLight") => Some((Kind::Light, true)),
        _ => None,
    };
    if let Some(obj) = v.get("colors").and_then(|c| c.as_object()) {
        for (k, c) in obj {
            if let Some(c) = c.as_str().and_then(parse_color) {
                s.colors.insert(k.clone(), c);
            }
        }
    }
    if let Some(arr) = v.get("tokenColors").and_then(|t| t.as_array()) {
        for rule in arr {
            let Some(fg) = rule
                .get("settings")
                .and_then(|x| x.get("foreground"))
                .and_then(|x| x.as_str())
                .and_then(parse_color)
            else {
                continue;
            };
            for sc in rule.get("scope").map(scopes_of).unwrap_or_default() {
                s.rules.push((last_scope(&sc), fg));
            }
        }
    }
    if s.colors.is_empty() && s.rules.is_empty() && include.is_none() {
        return Err("no colors or tokenColors in this file".into());
    }
    Ok((s, include))
}

/// `base` under `top`: the including file's colours and rules win (a rule
/// of the same scope later in the list wins ties in [`Source::token`]).
fn layer(base: Source, top: Source) -> Source {
    let mut colors = base.colors;
    colors.extend(top.colors);
    let mut rules = base.rules;
    rules.extend(top.rules);
    Source {
        name: if top.name.trim().is_empty() {
            base.name
        } else {
            top.name
        },
        kind: top.kind.or(base.kind),
        colors,
        rules,
    }
}

/// Where an `include` may point: the including file's folder or below,
/// never itself. `None` with the reason when it does not.
fn resolve_include(theme: &std::path::Path, include: &str) -> Result<std::path::PathBuf, String> {
    let dir = theme
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let dir = dir.canonicalize().map_err(|e| format!("{e}"))?;
    let target = dir
        .join(include)
        .canonicalize()
        .map_err(|e| format!("{e}"))?;
    if !target.starts_with(&dir) {
        return Err("outside the theme's folder".into());
    }
    if theme.canonicalize().ok().as_deref() == Some(target.as_path()) {
        return Err("the file includes itself".into());
    }
    Ok(target)
}

/// Read a theme file and import it (`.tmTheme` or VS Code JSON). P3: a
/// JSON theme's `include` is followed one level — the included file's own
/// `include` is not — and must stay inside the including file's folder; a
/// missing or unreadable include is noted and the import goes on without
/// it. Nothing is fetched from the network.
pub fn import_file(path: &std::path::Path) -> UiResult<(Theme, Vec<String>)> {
    use dbreak_core::limits;
    let text = limits::read_text_capped(path, "Theme file", limits::MAX_THEME_FILE_BYTES)?;
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "imported".into());
    if text.trim_start().starts_with('<') {
        return Ok(map(from_tmtheme(&text)?, &stem));
    }
    let (top, include) = from_json_with_include(&text)?;
    let mut pre = Vec::new();
    let src = match include {
        None => top,
        Some(inc) => match resolve_include(path, &inc)
            .and_then(|p| {
                limits::read_text_capped(&p, "Included theme", limits::MAX_THEME_FILE_BYTES)
            })
            .and_then(|t| from_json_with_include(&t).map_err(|e| e.to_string()))
        {
            Ok((base, nested)) => {
                pre.push(format!("include {inc}: merged under this file's colours"));
                if let Some(n) = nested {
                    pre.push(format!(
                        "include {inc}: its own include {n} is not followed (one level)"
                    ));
                }
                layer(base, top)
            }
            Err(e) => {
                pre.push(format!("include {inc}: {e}; continuing without it"));
                top
            }
        },
    };
    if src.colors.is_empty() && src.rules.is_empty() {
        return Err("no colors or tokenColors in this file".into());
    }
    let (t, mut notes) = map(src, &stem);
    pre.append(&mut notes);
    Ok((t, pre))
}

fn from_tmtheme(text: &str) -> UiResult<Source> {
    use super::plist::Value;
    let root = super::plist::parse(text)?;
    let mut s = Source {
        name: root
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        ..Default::default()
    };
    let settings = root
        .get("settings")
        .and_then(Value::as_array)
        .ok_or("no settings array in this .tmTheme")?;
    for item in settings {
        let Some(st) = item.get("settings") else {
            continue;
        };
        match item.get("scope").and_then(Value::as_str) {
            None => {
                // The global block: editor colours.
                for (tm, vs) in [
                    ("background", "editor.background"),
                    ("foreground", "editor.foreground"),
                    ("caret", "editorCursor.foreground"),
                    ("selection", "editor.selectionBackground"),
                    ("lineHighlight", "editor.lineHighlightBackground"),
                    ("gutterForeground", "editorLineNumber.foreground"),
                    ("gutter", "editorGutter.background"),
                ] {
                    if let Some(c) = st.get(tm).and_then(Value::as_str).and_then(parse_color) {
                        s.colors.insert(vs.into(), c);
                    }
                }
            }
            Some(scope) => {
                if let Some(fg) = st
                    .get("foreground")
                    .and_then(Value::as_str)
                    .and_then(parse_color)
                {
                    for sc in scope.split(',').map(str::trim).filter(|x| !x.is_empty()) {
                        s.rules.push((last_scope(sc), fg));
                    }
                }
            }
        }
    }
    Ok(s)
}

/// A file's content as a theme: `.tmTheme` when it looks like XML, else
/// VS Code JSON. `file_stem` names it when the file has no `name`.
pub fn import(text: &str, file_stem: &str) -> UiResult<(Theme, Vec<String>)> {
    let src = if text.trim_start().starts_with('<') {
        from_tmtheme(text)?
    } else {
        from_json(text)?
    };
    Ok(map(src, file_stem))
}

fn map(src: Source, file_stem: &str) -> (Theme, Vec<String>) {
    let mut notes = Vec::new();
    let bg_guess = src.first(&["editor.background"]);
    let (kind, hc) = src.kind.unwrap_or_else(|| {
        let dark = bg_guess.is_none_or(|c| super::luminance(c) < 0.4);
        (if dark { Kind::Dark } else { Kind::Light }, false)
    });
    let base_id = match (kind, hc) {
        (Kind::Dark, false) => "dbreak-dark",
        (Kind::Light, false) => "dbreak-light",
        (Kind::Dark, true) => "high-contrast-dark",
        (Kind::Light, true) => "high-contrast-light",
    };
    let mut t = builtin_by_id(base_id)
        .cloned()
        .unwrap_or_else(|| super::fallback(kind).clone());
    let name = if src.name.trim().is_empty() {
        file_stem.to_owned()
    } else {
        src.name.trim().to_owned()
    };
    t.meta.id = super::slug(&name);
    t.meta.name = name;
    t.meta.kind = kind;
    t.meta.high_contrast = hc;
    t.meta.author = "imported".into();
    t.meta.license = "as the original theme".into();
    t.meta.base = None;

    let ui_map: &[(&str, &[&str])] = &[
        ("bg", &["editor.background"]),
        (
            "surface",
            &[
                "sideBar.background",
                "panel.background",
                "editorGroupHeader.tabsBackground",
            ],
        ),
        (
            "surface2",
            &[
                "editorWidget.background",
                "dropdown.background",
                "input.background",
            ],
        ),
        ("surface3", &["list.hoverBackground"]),
        (
            "border",
            &[
                "panel.border",
                "editorGroup.border",
                "sideBar.border",
                "contrastBorder",
            ],
        ),
        ("border_strong", &["input.border", "dropdown.border"]),
        ("text", &["editor.foreground", "foreground"]),
        (
            "text_dim",
            &["descriptionForeground", "sideBarTitle.foreground"],
        ),
        (
            "text_faint",
            &["editorLineNumber.foreground", "disabledForeground"],
        ),
        ("accent", &["button.background", "focusBorder"]),
        ("on_accent", &["button.foreground"]),
        ("accent_text", &["textLink.foreground", "focusBorder"]),
        ("focus_ring", &["focusBorder"]),
        (
            "yolk",
            &["editorWarning.foreground", "list.warningForeground"],
        ),
        (
            "yolk_text",
            &["editorWarning.foreground", "list.warningForeground"],
        ),
        ("danger", &["errorForeground", "editorError.foreground"]),
        ("success", &["testing.iconPassed", "terminal.ansiGreen"]),
        ("info", &["editorInfo.foreground"]),
        (
            "row_selected",
            &[
                "list.activeSelectionBackground",
                "editor.selectionBackground",
            ],
        ),
        ("selection_inactive", &["list.inactiveSelectionBackground"]),
        ("text_selection", &["editor.selectionBackground"]),
        ("row_inserted", &["diffEditor.insertedTextBackground"]),
        ("row_deleted", &["diffEditor.removedTextBackground"]),
        ("danger_bg", &["inputValidation.errorBackground"]),
        ("overlay", &["widget.shadow"]),
    ];
    let mut mapped = 0;
    for (role, keys) in ui_map {
        if let (Some(c), Some(slot)) = (src.first(keys), t.ui.get_mut(role)) {
            *slot = c;
            mapped += 1;
        }
    }
    // Derived roles (uxui §3.6 notes).
    if src.first(&["input.border", "dropdown.border"]).is_none()
        && let Some(f) = src.first(&["focusBorder"])
    {
        t.ui.border_strong = with_alpha(f, 0.5);
    }
    if let Some(c) = src.first(&["editor.lineHighlightBackground"]) {
        t.ui.stripe = with_alpha(c, 0.5);
    }
    t.ui.cell_modified = match src.first(&["editorGutter.modifiedBackground"]) {
        Some(c) => with_alpha(c, 0.3),
        None => src
            .first(&["editorWarning.foreground"])
            .map(|c| with_alpha(c, 0.3))
            .unwrap_or(t.ui.cell_modified),
    };
    if src.first(&["diffEditor.insertedTextBackground"]).is_none()
        && let Some(c) = src.first(&["editorGutter.addedBackground"])
    {
        t.ui.row_inserted = with_alpha(c, 0.35);
    }
    if src.first(&["diffEditor.removedTextBackground"]).is_none()
        && let Some(c) = src.first(&["editorGutter.deletedBackground"])
    {
        t.ui.row_deleted = with_alpha(c, 0.35);
    }
    if src
        .first(&[
            "sideBar.background",
            "panel.background",
            "editorGroupHeader.tabsBackground",
        ])
        .is_none()
        && src.colors.contains_key("editor.background")
    {
        t.ui.surface = mix(t.ui.bg, t.ui.text, 0.03);
    }
    // VS Code has no "text on an error fill" key: follow the mapped red.
    t.ui.on_danger = super::on_fill(t.ui.danger, t.ui.bg, t.ui.text);
    if src.first(&["list.hoverBackground"]).is_none() {
        t.ui.surface3 = mix(t.ui.surface2, t.ui.text, 0.08);
    }
    if src
        .first(&["descriptionForeground", "sideBarTitle.foreground"])
        .is_none()
    {
        t.ui.text_dim = mix(t.ui.text, t.ui.bg, 0.3);
    }
    for (i, slot) in [
        &mut t.ui.chart_1,
        &mut t.ui.chart_2,
        &mut t.ui.chart_3,
        &mut t.ui.chart_4,
        &mut t.ui.chart_5,
        &mut t.ui.chart_6,
    ]
    .into_iter()
    .enumerate()
    {
        let key = [
            "terminal.ansiCyan",
            "terminal.ansiYellow",
            "terminal.ansiMagenta",
            "terminal.ansiGreen",
            "terminal.ansiRed",
            "terminal.ansiBlue",
        ][i];
        if let Some(c) = src.first(&[key]) {
            *slot = c;
        }
    }

    // Syntax: SQL-flavoured probes, most specific first.
    let syn: &[(&str, &[&str])] = &[
        (
            "keyword",
            &[
                "keyword.other.DML.sql",
                "keyword.other.sql",
                "keyword.other",
                "keyword.control",
                "keyword",
                "storage",
            ],
        ),
        ("string", &["string.quoted.single.sql", "string"]),
        ("number", &["constant.numeric.sql", "constant.numeric"]),
        ("comment", &["comment.line.double-dash.sql", "comment"]),
        (
            "operator",
            &["keyword.operator.comparison.sql", "keyword.operator"],
        ),
        (
            "function",
            &[
                "support.function.aggregate.sql",
                "support.function",
                "entity.name.function",
            ],
        ),
        (
            "type",
            &["storage.type.sql", "support.type", "storage.type"],
        ),
        ("parameter", &["variable.parameter", "variable"]),
    ];
    for (role, probes) in syn {
        if let (Some(c), Some(slot)) = (src.tokens(probes), t.syntax.get_mut(role)) {
            *slot = c;
            mapped += 1;
        }
    }
    t.syntax.identifier = t.ui.text;
    if let Some(c) = src.first(&["editorError.foreground", "errorForeground"]) {
        t.syntax.error = c;
    }

    // Grid: cell values read like literals in the editor.
    t.grid.number = t.ui.text;
    if let Some(c) = src.tokens(&["constant.language.null", "constant.language"]) {
        t.grid.null = c;
    } else {
        t.grid.null = t.ui.text_faint;
    }
    if let Some(c) = src.tokens(&["constant.language.boolean", "constant.language"]) {
        t.grid.bool_true = c;
    }
    t.grid.bool_false = t.ui.text_faint;
    t.grid.fk = t.ui.accent_text;
    t.grid.default = t.ui.accent_text;

    // Terminal.
    let ansi = [
        "Black",
        "Red",
        "Green",
        "Yellow",
        "Blue",
        "Magenta",
        "Cyan",
        "White",
        "BrightBlack",
        "BrightRed",
        "BrightGreen",
        "BrightYellow",
        "BrightBlue",
        "BrightMagenta",
        "BrightCyan",
        "BrightWhite",
    ];
    let mut term_hits = 0;
    for (i, n) in ansi.iter().enumerate() {
        if let Some(c) = src.first(&[&format!("terminal.ansi{n}")]) {
            t.terminal.ansi[i] = c;
            term_hits += 1;
        }
    }
    t.terminal.bg = src
        .first(&["terminal.background", "panel.background"])
        .unwrap_or(t.ui.bg);
    t.terminal.fg = src.first(&["terminal.foreground"]).unwrap_or(t.ui.text);
    t.terminal.cursor = src
        .first(&["terminalCursor.foreground", "editorCursor.foreground"])
        .unwrap_or(t.ui.accent_text);
    t.terminal.selection = src
        .first(&["terminal.selectionBackground", "editor.selectionBackground"])
        .unwrap_or(t.ui.text_selection);
    if term_hits == 0 {
        notes.push(format!(
            "no terminal colours: the 16 ANSI colours come from {base_id}"
        ));
    }

    // Guard: information text must stay readable (uxui §3.6 contrast guard).
    let target = if kind.is_dark() {
        Color32::WHITE
    } else {
        Color32::BLACK
    };
    for role in ["text_dim", "text_faint"] {
        let Some(orig) = t.ui.get(role) else { continue };
        let mut c = orig;
        let mut k = 0.0;
        while k < 1.0 && (contrast(c, t.ui.bg) < 4.5 || contrast(c, t.ui.surface) < 4.5) {
            k += 0.04;
            c = mix(orig, target, k);
        }
        if c != orig {
            notes.push(format!(
                "{role} lightened for 4.5:1 ({} → {})",
                super::color_hex(orig),
                super::color_hex(c)
            ));
            if let Some(slot) = t.ui.get_mut(role) {
                *slot = c;
            }
        }
    }
    // X14: VS Code's own placeholder colour when it reads and stands apart
    // from the text; else the derivation every theme file without one gets.
    let derived = super::derive_placeholder(&t.ui, hc);
    t.ui.placeholder = match src.first(&["input.placeholderForeground"]) {
        Some(c) if super::placeholder_ok(&t.ui, super::over(c, t.ui.bg), hc) => {
            super::over(c, t.ui.bg)
        }
        Some(c) => {
            notes.push(format!(
                "placeholder {} too faint or too close to the text: derived {}",
                super::color_hex(c),
                super::color_hex(derived)
            ));
            derived
        }
        None => derived,
    };
    for chk in super::contrast_warnings(&t) {
        notes.push(format!(
            "{} is {:.1}:1 (AA wants {})",
            chk.label(),
            chk.ratio,
            chk.min
        ));
    }
    notes.insert(0, format!("mapped {mapped} colours onto {base_id}"));
    (t, notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hand-written fixture shaped like One Dark Pro's file (colours,
    /// tokenColors with string / array scopes, comments, trailing commas).
    const FIXTURE: &str = include_str!("../../tests/fixtures/onedarkish-color-theme.json");

    fn c(s: &str) -> Color32 {
        parse_color(s).unwrap()
    }

    #[test]
    fn strip_jsonc_keeps_a_multibyte_char_after_a_backslash() {
        let s = strip_jsonc("{\"a\": \"x\\é\", \"b\": [1,],}");
        assert_eq!(s, "{\"a\": \"x\\é\", \"b\": [1]}");
        assert_eq!(strip_jsonc("\"\\é"), "\"\\é");
    }

    #[test]
    fn jsonc_comments_and_trailing_commas_go() {
        let s = strip_jsonc("{ // hi\n \"a\": \"//x\", /* b */ \"c\": [1,2,],\n}");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["a"], "//x");
        assert_eq!(v["c"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn vscode_fixture_maps_editor_grid_and_terminal() {
        let (t, notes) = import(FIXTURE, "fixture").unwrap();
        assert_eq!(t.meta.name, "One Darkish");
        assert_eq!(t.meta.id, "one-darkish");
        assert_eq!(t.meta.kind, Kind::Dark);
        // Editor.
        assert_eq!(t.ui.bg, c("#282C34"));
        assert_eq!(t.ui.text, c("#ABB2BF"));
        assert_eq!(t.syntax.keyword, c("#C678DD"));
        assert_eq!(t.syntax.string, c("#98C379"));
        assert_eq!(t.syntax.comment, c("#7F848E"));
        assert_eq!(t.syntax.number, c("#D19A66"));
        assert_eq!(t.syntax.function, c("#61AFEF"));
        // `keyword.operator` is more specific than `keyword`.
        assert_eq!(t.syntax.operator, c("#56B6C2"));
        // Grid.
        assert_eq!(t.grid.null, c("#D19A66"));
        assert_eq!(t.ui.row_selected, c("#2C313A"));
        assert_eq!(t.ui.surface, c("#21252B"));
        // Terminal.
        assert_eq!(t.terminal.ansi[1], c("#E06C75"));
        assert_eq!(t.terminal.ansi[2], c("#98C379"));
        assert_eq!(t.terminal.ansi[15], c("#FFFFFF"));
        assert_eq!(t.terminal.bg, c("#21252B"));
        assert_eq!(t.terminal.fg, c("#ABB2BF"));
        assert_eq!(t.terminal.cursor, c("#528BFF"));
        // The line-number grey misses AA and was lifted.
        assert!(contrast(t.ui.text_faint, t.ui.bg) >= 4.5);
        assert!(notes.iter().any(|n| n.contains("text_faint")), "{notes:?}");
        // X14: no `input.placeholderForeground` in the fixture → derived.
        assert_eq!(
            t.ui.placeholder,
            crate::theme::derive_placeholder(&t.ui, false)
        );
        assert!(crate::theme::placeholder_ok(&t.ui, t.ui.placeholder, false));
    }

    #[test]
    fn vscode_placeholder_is_used_when_it_reads() {
        let theme = |ph: &str| {
            format!(
                "{{\"name\": \"P\", \"type\": \"dark\", \"colors\": {{\
                 \"editor.background\": \"#1E1E1E\", \"editor.foreground\": \"#D4D4D4\", \
                 \"input.placeholderForeground\": \"{ph}\"}}}}"
            )
        };
        let (t, _) = import(&theme("#8A8A8A"), "p").unwrap();
        assert_eq!(t.ui.placeholder, c("#8A8A8A"));
        // Too close to the text: derived instead, with a note.
        let (t, notes) = import(&theme("#D0D0D0"), "p").unwrap();
        assert_ne!(t.ui.placeholder, c("#D0D0D0"));
        assert!(crate::theme::placeholder_ok(&t.ui, t.ui.placeholder, false));
        assert!(
            notes.iter().any(|n| n.starts_with("placeholder")),
            "{notes:?}"
        );
    }

    #[test]
    fn tmtheme_maps_global_and_scoped_colours() {
        let x = r#"<?xml version="1.0"?><plist version="1.0"><dict>
<key>name</key><string>Paper</string>
<key>settings</key><array>
 <dict><key>settings</key><dict>
   <key>background</key><string>#FAFAFA</string>
   <key>foreground</key><string>#202020</string>
   <key>caret</key><string>#0055AA</string></dict></dict>
 <dict><key>scope</key><string>keyword, storage</string><key>settings</key><dict><key>foreground</key><string>#7A1FA2</string></dict></dict>
 <dict><key>scope</key><string>string</string><key>settings</key><dict><key>foreground</key><string>#1B6E2A</string></dict></dict>
</array></dict></plist>"#;
        let (t, _) = import(x, "paper").unwrap();
        assert_eq!(t.meta.kind, Kind::Light);
        assert_eq!(t.ui.bg, c("#FAFAFA"));
        assert_eq!(t.syntax.keyword, c("#7A1FA2"));
        assert_eq!(t.syntax.string, c("#1B6E2A"));
        assert_eq!(t.terminal.cursor, c("#0055AA"));
    }

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    #[test]
    fn include_is_resolved_one_level_beside_the_file() {
        let (t, notes) = import_file(&fixture("include-top-color-theme.json")).unwrap();
        assert_eq!(t.meta.name, "Include Top");
        // From the included base, not overridden.
        assert_eq!(t.ui.bg, c("#1E1E2E"));
        assert_eq!(t.syntax.string, c("#A6E3A1"));
        // Overridden by the including file.
        assert_eq!(t.ui.text, c("#F0F0F0"));
        assert_eq!(t.syntax.keyword, c("#FF79C6"));
        assert!(
            notes
                .iter()
                .any(|n| n.starts_with("include ./include-base.json: merged")),
            "{notes:?}"
        );
        // The base's own include is not followed, and said so.
        assert!(notes.iter().any(|n| n.contains("one level")), "{notes:?}");
    }

    #[test]
    fn missing_include_is_noted_and_skipped() {
        let (t, notes) = import_file(&fixture("onedarkish-color-theme.json")).unwrap();
        assert_eq!(t.meta.name, "One Darkish");
        assert_eq!(t.ui.bg, c("#282C34"));
        assert!(
            notes
                .iter()
                .any(|n| n.starts_with("include ./base-theme.json:")
                    && n.ends_with("continuing without it")),
            "{notes:?}"
        );
    }

    #[test]
    fn include_outside_the_folder_is_refused() {
        let dir =
            std::env::temp_dir().join(format!("dbreak-vscode-include-{}", std::process::id()));
        let inner = dir.join("themes");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(
            dir.join("outside.json"),
            "{\"colors\": {\"editor.background\": \"#000000\"}}",
        )
        .unwrap();
        let top = inner.join("top-color-theme.json");
        std::fs::write(
            &top,
            "{\"name\": \"Top\", \"include\": \"../outside.json\", \"colors\": {\"editor.foreground\": \"#FFFFFF\"}}",
        )
        .unwrap();
        let (t, notes) = import_file(&top).unwrap();
        assert_ne!(t.ui.bg, c("#000000"));
        assert!(
            notes
                .iter()
                .any(|n| n.contains("outside the theme's folder")),
            "{notes:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn junk_is_an_error() {
        assert!(import("{\"name\": \"x\"}", "x").is_err());
        assert!(import("not json", "x").is_err());
    }
}
