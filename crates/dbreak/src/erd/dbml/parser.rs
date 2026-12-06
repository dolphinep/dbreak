//! X4: recursive-descent DBML parser with error recovery. A bad statement
//! yields one error and the parser skips to the next statement; inside a
//! table, a bad column line yields one error and the rest of the table
//! still loads. Grammar from the public DBML docs (dbml.dbdiagram.io).

use super::ast::*;
use super::lexer::{Tok, Token, lex, unquote};

/// Parse a whole file. Never fails: problems are in `Document::errors`.
pub fn parse(src: &str) -> Document {
    let mut p = Parser {
        src,
        toks: lex(src),
        pos: 0,
        last_end: 0,
        errors: Vec::new(),
    };
    let mut items = Vec::new();
    p.front_matter(&mut items);
    loop {
        p.skip_nl();
        let Some(t) = p.peek().cloned() else { break };
        let start_pos = p.pos;
        let start = t.span.start;
        let res = if t.kind == Tok::Ident {
            match p.text(&t).to_ascii_lowercase().as_str() {
                "project" => p.project().map(ItemKind::Project),
                "table" => p.table().map(ItemKind::Table),
                "tablepartial" => p.table().map(ItemKind::TablePartial),
                "ref" => p.reference().map(ItemKind::Ref),
                "enum" => p.enumeration().map(ItemKind::Enum),
                "tablegroup" => p.group().map(ItemKind::TableGroup),
                "note" => p.sticky().map(ItemKind::Note),
                "records" => p.records().map(ItemKind::Records),
                other => {
                    let word = other.to_owned();
                    p.skip_statement();
                    p.errors.push(Problem::warning(
                        t.span.clone(),
                        format!("`{}` is not supported; kept as text", p.text(&t)),
                    ));
                    Ok(ItemKind::Other(word))
                }
            }
        } else {
            Err(Problem::error(
                t.span.clone(),
                format!(
                    "expected a statement (Table, Ref, Enum, …), found {}",
                    p.describe(&t)
                ),
            ))
        };
        match res {
            Ok(kind) => items.push(Item {
                span: start..p.last_end,
                kind,
            }),
            Err(e) => {
                p.errors.push(e);
                p.recover_top(start_pos);
            }
        }
    }
    Document {
        items,
        errors: p.errors,
    }
}

type R<T> = Result<T, Problem>;

struct Parser<'a> {
    src: &'a str,
    toks: Vec<Token>,
    pos: usize,
    last_end: usize,
    errors: Vec<Problem>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.toks.get(self.pos)
    }

    fn peek_kind(&self) -> Option<Tok> {
        self.peek().map(|t| t.kind)
    }

    fn bump(&mut self) -> Option<Token> {
        let t = self.toks.get(self.pos).cloned()?;
        self.pos += 1;
        self.last_end = t.span.end;
        Some(t)
    }

    fn skip_nl(&mut self) {
        while self.peek_kind() == Some(Tok::Newline) {
            self.pos += 1;
        }
    }

    fn text(&self, t: &Token) -> &'a str {
        &self.src[t.span.clone()]
    }

    fn describe(&self, t: &Token) -> String {
        match t.kind {
            Tok::Newline => "end of line".into(),
            _ => format!("`{}`", self.text(t)),
        }
    }

    /// Where an error at the current token points (end of file: the last byte).
    fn here(&self) -> Span {
        match self.peek() {
            Some(t) if t.kind != Tok::Newline => t.span.clone(),
            _ => self.last_end..self.last_end,
        }
    }

    fn found(&self) -> String {
        match self.peek() {
            Some(t) => self.describe(t),
            None => "end of file".into(),
        }
    }

    fn expect(&mut self, kind: Tok, what: &str) -> R<Token> {
        if self.peek_kind() == Some(kind) {
            return Ok(self.bump().expect("peeked"));
        }
        Err(Problem::error(
            self.here(),
            format!("expected {what}, found {}", self.found()),
        ))
    }

    fn is_word(&self, word: &str) -> bool {
        self.peek()
            .is_some_and(|t| t.kind == Tok::Ident && self.text(t).eq_ignore_ascii_case(word))
    }

    /// `---` front matter at the very top (kept as text).
    fn front_matter(&mut self, items: &mut Vec<Item>) {
        if !self.src.starts_with("---") {
            return;
        }
        let end = self.src[3..]
            .find("\n---")
            .map(|i| 3 + i + 4)
            .unwrap_or(self.src.len());
        while self.peek().is_some_and(|t| t.span.start < end) {
            self.bump();
        }
        self.last_end = end;
        items.push(Item {
            span: 0..end,
            kind: ItemKind::Other("front matter".into()),
        });
    }

    /// A name token (bare or quoted), unquoted.
    fn name_tok(&mut self, what: &str) -> R<(String, Span)> {
        match self.peek_kind() {
            Some(Tok::Ident) => {
                let t = self.bump().expect("peeked");
                Ok((self.text(&t).to_owned(), t.span))
            }
            Some(Tok::QuotedIdent) => {
                let t = self.bump().expect("peeked");
                Ok((unquote(self.text(&t)), t.span))
            }
            _ => Err(Problem::error(
                self.here(),
                format!("expected {what}, found {}", self.found()),
            )),
        }
    }

    /// `name` or `schema.name`.
    fn qname(&mut self, what: &str) -> R<Name> {
        let (a, sa) = self.name_tok(what)?;
        if self.peek_kind() == Some(Tok::Dot) {
            self.bump();
            let (b, sb) = self.name_tok(what)?;
            return Ok(Name {
                schema: Some(a),
                name: b,
                span: sa.start..sb.end,
            });
        }
        Ok(Name {
            schema: None,
            name: a,
            span: sa,
        })
    }

    /// After a bad statement: skip to its end (closing brace at depth 0) or
    /// to the next line that starts with a statement keyword in column 0.
    fn recover_top(&mut self, start_pos: usize) {
        self.pos = (start_pos + 1).max(self.pos.min(self.toks.len()));
        let mut depth = 0usize;
        while let Some(t) = self.peek().cloned() {
            match t.kind {
                Tok::LBrace => depth += 1,
                Tok::RBrace => {
                    if depth <= 1 {
                        self.bump();
                        if depth == 1 {
                            return;
                        }
                        continue;
                    }
                    depth -= 1;
                }
                Tok::Newline => {
                    if let Some(n) = self.toks.get(self.pos + 1)
                        && self.starts_statement(n)
                    {
                        self.bump();
                        return;
                    }
                }
                _ => {}
            }
            self.bump();
        }
    }

    fn starts_statement(&self, t: &Token) -> bool {
        let col0 = t.span.start == 0 || self.src.as_bytes().get(t.span.start - 1) == Some(&b'\n');
        col0 && t.kind == Tok::Ident
            && matches!(
                self.text(t).to_ascii_lowercase().as_str(),
                "project"
                    | "table"
                    | "tablepartial"
                    | "ref"
                    | "enum"
                    | "tablegroup"
                    | "note"
                    | "records"
            )
    }

    /// Skip an unknown statement: a balanced `{ … }` on its first line, or the line.
    fn skip_statement(&mut self) {
        self.bump();
        while let Some(k) = self.peek_kind() {
            match k {
                Tok::Newline => return,
                Tok::LBrace => {
                    self.skip_block();
                    return;
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// At `{`: skip to the matching `}`.
    fn skip_block(&mut self) {
        let mut depth = 0usize;
        while let Some(t) = self.bump() {
            match t.kind {
                Tok::LBrace => depth += 1,
                Tok::RBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    /// Skip to the end of the line (stops before a `}`).
    fn skip_line(&mut self) {
        while let Some(k) = self.peek_kind() {
            if k == Tok::Newline || k == Tok::RBrace {
                return;
            }
            self.bump();
        }
    }

    /// A string value: `'…'` or `'''…'''`.
    fn string(&mut self, what: &str) -> R<(String, Span)> {
        match self.peek_kind() {
            Some(Tok::Str | Tok::TripleStr) => {
                let t = self.bump().expect("peeked");
                Ok((unquote(self.text(&t)), t.span))
            }
            _ => Err(Problem::error(
                self.here(),
                format!("expected {what} (a '…' string), found {}", self.found()),
            )),
        }
    }

    /// `Note: '…'` or `Note { '…' }` (keyword already peeked).
    fn note_body(&mut self) -> R<(String, Span)> {
        let start = self.bump().expect("keyword").span.start;
        let text = if self.peek_kind() == Some(Tok::Colon) {
            self.bump();
            self.string("the note")?.0
        } else {
            self.expect(Tok::LBrace, "`:` or `{`")?;
            self.skip_nl();
            let s = self.string("the note")?.0;
            self.skip_nl();
            self.expect(Tok::RBrace, "`}`")?;
            s
        };
        Ok((text, start..self.last_end))
    }

    fn at_note(&self) -> bool {
        self.is_word("note")
            && matches!(
                self.toks.get(self.pos + 1).map(|t| t.kind),
                Some(Tok::Colon | Tok::LBrace)
            )
    }

    /// End of a line-based entry: a newline (consumed) or `}` (left).
    fn end_of_line(&mut self) -> R<()> {
        match self.peek_kind() {
            None | Some(Tok::RBrace) => Ok(()),
            Some(Tok::Newline) => {
                self.bump();
                Ok(())
            }
            _ => Err(Problem::error(
                self.here(),
                format!("expected end of line, found {}", self.found()),
            )),
        }
    }

    // ------------------------------------------------------------ settings

    /// `[a, b: v, ref: > t.c]`. Inline refs only where `refs` is given.
    fn settings(&mut self, mut refs: Option<&mut Vec<InlineRef>>) -> R<Vec<Setting>> {
        let open = self.expect(Tok::LBracket, "`[`")?;
        let mut out = Vec::new();
        loop {
            self.skip_nl();
            match self.peek_kind() {
                Some(Tok::RBracket) => {
                    self.bump();
                    return Ok(out);
                }
                None => {
                    return Err(Problem::error(open.span, "`[` is never closed"));
                }
                _ => {}
            }
            let start = self.here().start;
            let mut words: Vec<String> = Vec::new();
            while self.peek_kind() == Some(Tok::Ident) {
                let t = self.bump().expect("peeked");
                words.push(self.text(&t).to_ascii_lowercase());
            }
            if words.is_empty() {
                return Err(Problem::error(
                    self.here(),
                    format!("expected a setting, found {}", self.found()),
                ));
            }
            let key = words.join(" ");
            let mut value = None;
            if self.peek_kind() == Some(Tok::Colon) {
                self.bump();
                if key == "ref" {
                    let r = self.inline_ref(start)?;
                    match refs.as_deref_mut() {
                        Some(v) => v.push(r),
                        None => {
                            return Err(Problem::error(r.span, "`ref:` only goes on a column"));
                        }
                    }
                    self.setting_end()?;
                    continue;
                }
                value = Some(self.value()?);
            }
            out.push(Setting {
                key,
                value,
                span: start..self.last_end,
            });
            self.setting_end()?;
        }
    }

    fn setting_end(&mut self) -> R<()> {
        self.skip_nl();
        match self.peek_kind() {
            Some(Tok::Comma) => {
                self.bump();
                Ok(())
            }
            Some(Tok::RBracket) => Ok(()),
            _ => Err(Problem::error(
                self.here(),
                format!("expected `,` or `]`, found {}", self.found()),
            )),
        }
    }

    fn value(&mut self) -> R<Value> {
        let Some(t) = self.peek().cloned() else {
            return Err(Problem::error(self.here(), "expected a value"));
        };
        let v = match t.kind {
            Tok::Str | Tok::TripleStr => Value::Str(unquote(self.text(&t))),
            Tok::Number => Value::Number(self.text(&t).to_owned()),
            Tok::Expr => {
                let s = self.text(&t);
                Value::Expr(s[1..s.len() - 1].to_owned())
            }
            Tok::Color => Value::Color(self.text(&t).to_owned()),
            Tok::Ident => {
                let mut words = Vec::new();
                while self.peek_kind() == Some(Tok::Ident) {
                    let w = self.bump().expect("peeked");
                    words.push(self.text(&w).to_owned());
                }
                return Ok(Value::Word(words.join(" ")));
            }
            _ => {
                return Err(Problem::error(
                    t.span.clone(),
                    format!("expected a value, found {}", self.describe(&t)),
                ));
            }
        };
        self.bump();
        Ok(v)
    }

    // ---------------------------------------------------------- relations

    /// `<`, `>`, `-`, `<>` with optional `?` on either side.
    fn rel_op(&mut self) -> R<(RelOp, bool, bool)> {
        let mut before = false;
        if self.peek_kind() == Some(Tok::Question) {
            self.bump();
            before = true;
        }
        let op = match self.peek_kind() {
            Some(Tok::Lt) => RelOp::Lt,
            Some(Tok::Gt) => RelOp::Gt,
            Some(Tok::Dash) => RelOp::OneToOne,
            Some(Tok::LtGt) => RelOp::ManyToMany,
            _ => {
                return Err(Problem::error(
                    self.here(),
                    format!(
                        "expected a relation (`<`, `>`, `-` or `<>`), found {}",
                        self.found()
                    ),
                ));
            }
        };
        self.bump();
        let mut after = false;
        if self.peek_kind() == Some(Tok::Question) {
            self.bump();
            after = true;
        }
        Ok((op, before, after))
    }

    fn inline_ref(&mut self, start: usize) -> R<InlineRef> {
        let (op, _, _) = self.rel_op()?;
        let target = self.colref()?;
        Ok(InlineRef {
            op,
            target,
            span: start..self.last_end,
        })
    }

    /// `table.col`, `schema.table.col`, `table.(a, b)`, `schema.table.(a, b)`.
    fn colref(&mut self) -> R<ColRef> {
        let start = self.here().start;
        let mut parts: Vec<(String, Span)> = vec![self.name_tok("a table name")?];
        let mut cols: Option<Vec<String>> = None;
        while self.peek_kind() == Some(Tok::Dot) {
            self.bump();
            if self.peek_kind() == Some(Tok::LParen) {
                self.bump();
                let mut v = Vec::new();
                loop {
                    v.push(self.name_tok("a column name")?.0);
                    if self.peek_kind() == Some(Tok::Comma) {
                        self.bump();
                        continue;
                    }
                    self.expect(Tok::RParen, "`,` or `)`")?;
                    break;
                }
                cols = Some(v);
                break;
            }
            parts.push(self.name_tok("a name")?);
        }
        let span = start..self.last_end;
        let mk = |schema: Option<&(String, Span)>, table: &(String, Span)| Name {
            schema: schema.map(|s| s.0.clone()),
            name: table.0.clone(),
            span: schema.map(|s| s.1.start).unwrap_or(table.1.start)..table.1.end,
        };
        let (table, columns) = match (cols, parts.as_slice()) {
            (Some(c), [t]) => (mk(None, t), c),
            (Some(c), [s, t]) => (mk(Some(s), t), c),
            (None, [t, c]) => (mk(None, t), vec![c.0.clone()]),
            (None, [s, t, c]) => (mk(Some(s), t), vec![c.0.clone()]),
            _ => {
                return Err(Problem::error(
                    span,
                    "expected table.column (or schema.table.column)",
                ));
            }
        };
        Ok(ColRef {
            table,
            columns,
            span,
        })
    }

    fn reference(&mut self) -> R<Ref> {
        self.bump();
        let mut name = None;
        if matches!(self.peek_kind(), Some(Tok::Ident | Tok::QuotedIdent)) {
            name = Some(self.name_tok("a name")?.0);
        }
        let long_form = match self.peek_kind() {
            Some(Tok::Colon) => false,
            Some(Tok::LBrace) => true,
            _ => {
                return Err(Problem::error(
                    self.here(),
                    format!("expected `:` or `{{` after Ref, found {}", self.found()),
                ));
            }
        };
        self.bump();
        if long_form {
            self.skip_nl();
        }
        let left = self.colref()?;
        let (op, lo, ro) = self.rel_op()?;
        let right = self.colref()?;
        let settings = if self.peek_kind() == Some(Tok::LBracket) {
            self.settings(None)?
        } else {
            Vec::new()
        };
        if long_form {
            self.skip_nl();
            self.expect(Tok::RBrace, "`}`")?;
        } else {
            match self.peek_kind() {
                None | Some(Tok::Newline) => {}
                _ => {
                    return Err(Problem::error(
                        self.here(),
                        format!("expected end of line, found {}", self.found()),
                    ));
                }
            }
        }
        Ok(Ref {
            name,
            left,
            op,
            right,
            optional: (lo, ro),
            settings,
            long_form,
        })
    }

    // -------------------------------------------------------------- table

    fn table(&mut self) -> R<Table> {
        let kw = self.bump().expect("keyword");
        let name = self.qname("a table name")?;
        let mut t = Table {
            name,
            ..Default::default()
        };
        if self.is_word("as") {
            self.bump();
            t.alias = Some(self.name_tok("an alias")?.0);
        }
        if self.peek_kind() == Some(Tok::LBracket) {
            t.settings = self.settings(None)?;
        }
        self.skip_nl();
        let brace = self.expect(Tok::LBrace, "`{`")?;
        t.header = kw.span.start..brace.span.end;
        loop {
            self.skip_nl();
            let Some(tok) = self.peek().cloned() else {
                self.errors
                    .push(Problem::error(t.header.clone(), "this `{` is never closed"));
                t.close = self.last_end..self.last_end;
                return Ok(t);
            };
            if tok.kind == Tok::RBrace {
                self.bump();
                t.close = tok.span;
                return Ok(t);
            }
            let next = self.toks.get(self.pos + 1).map(|x| x.kind);
            let r = if tok.kind == Tok::Tilde {
                self.bump();
                self.name_tok("a partial name").map(|(n, s)| {
                    t.partials.push((n, t.columns.len(), tok.span.start..s.end));
                })
            } else if self.is_word("indexes") && next == Some(Tok::LBrace) {
                self.indexes(&mut t)
            } else if self.is_word("checks") && next == Some(Tok::LBrace) {
                self.checks(&mut t)
            } else if self.at_note() {
                self.note_body().map(|n| t.note = Some(n))
            } else if self.is_word("records")
                && matches!(next, Some(Tok::LBrace | Tok::LParen | Tok::LBracket))
            {
                let start = tok.span.start;
                while !matches!(self.peek_kind(), None | Some(Tok::LBrace)) {
                    self.bump();
                }
                self.skip_block();
                t.records = Some(start..self.last_end);
                Ok(())
            } else {
                self.column().map(|c| t.columns.push(c))
            };
            if let Err(e) = r.and_then(|()| self.end_of_line()) {
                self.errors.push(e);
                self.skip_line();
            }
        }
    }

    fn column(&mut self) -> R<Column> {
        let (name, ns) = self.name_tok("a column name")?;
        let ty = self.col_type().map_err(|_| {
            Problem::error(
                ns.clone(),
                format!("column `{name}` needs a type (like `{name} integer`)"),
            )
        })?;
        let mut c = Column {
            name,
            ty,
            ..Default::default()
        };
        if self.peek_kind() == Some(Tok::LBracket) {
            let mut refs = Vec::new();
            c.settings = self.settings(Some(&mut refs))?;
            c.refs = refs;
        }
        c.span = ns.start..self.last_end;
        Ok(c)
    }

    /// `int`, `varchar(255)`, `"double precision"`, `v2.job_status`, `int[]`.
    fn col_type(&mut self) -> R<String> {
        let first = self
            .peek()
            .cloned()
            .ok_or_else(|| Problem::error(self.here(), ""))?;
        match first.kind {
            Tok::QuotedIdent => {
                self.bump();
                return Ok(unquote(self.text(&first)));
            }
            Tok::Ident => {
                self.bump();
            }
            _ => return Err(Problem::error(first.span, "")),
        }
        let start = first.span.start;
        if self.peek_kind() == Some(Tok::Dot)
            && self.toks.get(self.pos + 1).map(|t| t.kind) == Some(Tok::Ident)
        {
            self.bump();
            self.bump();
        }
        if self.peek_kind() == Some(Tok::LParen) {
            let mut depth = 0usize;
            while let Some(t) = self.peek().cloned() {
                if t.kind == Tok::Newline {
                    break;
                }
                self.bump();
                match t.kind {
                    Tok::LParen => depth += 1,
                    Tok::RParen => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        while self.peek_kind() == Some(Tok::LBracket)
            && self.toks.get(self.pos + 1).map(|t| t.kind) == Some(Tok::RBracket)
        {
            self.bump();
            self.bump();
        }
        Ok(self.src[start..self.last_end].to_owned())
    }

    fn indexes(&mut self, t: &mut Table) -> R<()> {
        let start = self.bump().expect("keyword").span.start;
        self.expect(Tok::LBrace, "`{`")?;
        loop {
            self.skip_nl();
            match self.peek_kind() {
                Some(Tok::RBrace) => {
                    self.bump();
                    break;
                }
                None => {
                    return Err(Problem::error(
                        start..start + 7,
                        "`indexes {` is never closed",
                    ));
                }
                _ => {}
            }
            match self.index().and_then(|i| {
                self.end_of_line()?;
                Ok(i)
            }) {
                Ok(i) => t.indexes.push(i),
                Err(e) => {
                    self.errors.push(e);
                    self.skip_line();
                }
            }
        }
        t.indexes_span = Some(start..self.last_end);
        Ok(())
    }

    fn index_part(&mut self) -> R<(IndexPart, bool)> {
        let part = match self.peek_kind() {
            Some(Tok::Expr) => {
                let t = self.bump().expect("peeked");
                let s = self.text(&t);
                IndexPart::Expr(s[1..s.len() - 1].to_owned())
            }
            _ => IndexPart::Column(self.name_tok("a column")?.0),
        };
        let mut desc = false;
        if self.peek_kind() == Some(Tok::LBracket) {
            let s = self.settings(None)?;
            desc = setting(&s, "desc").is_some();
        }
        Ok((part, desc))
    }

    fn index(&mut self) -> R<Index> {
        let start = self.here().start;
        let mut parts = Vec::new();
        if self.peek_kind() == Some(Tok::LParen) {
            self.bump();
            loop {
                parts.push(self.index_part()?);
                if self.peek_kind() == Some(Tok::Comma) {
                    self.bump();
                    continue;
                }
                self.expect(Tok::RParen, "`,` or `)`")?;
                break;
            }
        } else {
            let part = match self.peek_kind() {
                Some(Tok::Expr) => {
                    let t = self.bump().expect("peeked");
                    let s = self.text(&t);
                    IndexPart::Expr(s[1..s.len() - 1].to_owned())
                }
                _ => IndexPart::Column(self.name_tok("an index column")?.0),
            };
            parts.push((part, false));
        }
        let settings = if self.peek_kind() == Some(Tok::LBracket) {
            self.settings(None)?
        } else {
            Vec::new()
        };
        Ok(Index {
            parts,
            settings,
            span: start..self.last_end,
        })
    }

    fn checks(&mut self, t: &mut Table) -> R<()> {
        let start = self.bump().expect("keyword").span.start;
        self.expect(Tok::LBrace, "`{`")?;
        loop {
            self.skip_nl();
            match self.peek_kind() {
                Some(Tok::RBrace) => {
                    self.bump();
                    break;
                }
                None => {
                    return Err(Problem::error(
                        start..start + 6,
                        "`checks {` is never closed",
                    ));
                }
                _ => {}
            }
            let r = (|| {
                let e = self.expect(Tok::Expr, "a `expression`")?;
                let s = self.text(&e);
                let expr = s[1..s.len() - 1].to_owned();
                let settings = if self.peek_kind() == Some(Tok::LBracket) {
                    self.settings(None)?
                } else {
                    Vec::new()
                };
                let name = setting(&settings, "name")
                    .and_then(|s| s.value.as_ref())
                    .map(|v| v.text().to_owned());
                let span = e.span.start..self.last_end;
                self.end_of_line()?;
                Ok(Check { expr, name, span })
            })();
            match r {
                Ok(c) => t.checks.push(c),
                Err(e) => {
                    self.errors.push(e);
                    self.skip_line();
                }
            }
        }
        t.checks_span = Some(start..self.last_end);
        Ok(())
    }

    // --------------------------------------------------------------- rest

    fn enumeration(&mut self) -> R<Enum> {
        self.bump();
        let mut e = Enum {
            name: self.qname("an enum name")?,
            ..Default::default()
        };
        if self.is_word("as") {
            self.bump();
            e.alias = Some(self.name_tok("an alias")?.0);
        }
        self.skip_nl();
        self.expect(Tok::LBrace, "`{`")?;
        loop {
            self.skip_nl();
            match self.peek_kind() {
                Some(Tok::RBrace) => {
                    self.bump();
                    return Ok(e);
                }
                None => {
                    return Err(Problem::error(
                        e.name.span.clone(),
                        "enum `{` is never closed",
                    ));
                }
                _ => {}
            }
            let r = (|| {
                let (name, s) = self.name_tok("an enum value")?;
                let mut note = None;
                if self.peek_kind() == Some(Tok::LBracket) {
                    let st = self.settings(None)?;
                    note = setting(&st, "note")
                        .and_then(|s| s.value.as_ref())
                        .map(|v| v.text().to_owned());
                }
                Ok(EnumValue {
                    name,
                    note,
                    span: s.start..self.last_end,
                })
            })();
            match r {
                Ok(v) => e.values.push(v),
                Err(err) => {
                    self.errors.push(err);
                    self.skip_line();
                }
            }
        }
    }

    fn group(&mut self) -> R<TableGroup> {
        self.bump();
        let mut g = TableGroup {
            name: self.name_tok("a group name")?.0,
            ..Default::default()
        };
        if self.peek_kind() == Some(Tok::LBracket) {
            g.settings = self.settings(None)?;
        }
        self.skip_nl();
        let open = self.expect(Tok::LBrace, "`{`")?;
        loop {
            self.skip_nl();
            match self.peek_kind() {
                Some(Tok::RBrace) => {
                    self.bump();
                    return Ok(g);
                }
                None => return Err(Problem::error(open.span, "this `{` is never closed")),
                _ => {}
            }
            let r = if self.at_note() {
                self.note_body().map(|n| g.note = Some(n.0))
            } else {
                self.qname("a table name").map(|n| g.tables.push(n))
            };
            if let Err(e) = r.and_then(|()| self.end_of_line()) {
                self.errors.push(e);
                self.skip_line();
            }
        }
    }

    fn sticky(&mut self) -> R<Sticky> {
        let kw = self.bump().expect("keyword");
        if self.peek_kind() == Some(Tok::Colon) {
            return Err(Problem::error(
                kw.span,
                "a sticky note needs a name: Note my_note { '…' }",
            ));
        }
        let mut n = Sticky {
            name: self.name_tok("a note name")?.0,
            ..Default::default()
        };
        if self.peek_kind() == Some(Tok::LBracket) {
            n.settings = self.settings(None)?;
        }
        self.skip_nl();
        self.expect(Tok::LBrace, "`{`")?;
        self.skip_nl();
        n.text = self.string("the note text")?.0;
        self.skip_nl();
        self.expect(Tok::RBrace, "`}`")?;
        Ok(n)
    }

    fn project(&mut self) -> R<Project> {
        self.bump();
        let mut pr = Project::default();
        if matches!(self.peek_kind(), Some(Tok::Ident | Tok::QuotedIdent)) {
            pr.name = Some(self.name_tok("a name")?.0);
        }
        self.skip_nl();
        let open = self.expect(Tok::LBrace, "`{`")?;
        loop {
            self.skip_nl();
            match self.peek_kind() {
                Some(Tok::RBrace) => {
                    self.bump();
                    return Ok(pr);
                }
                None => return Err(Problem::error(open.span, "this `{` is never closed")),
                _ => {}
            }
            let r = if self.at_note() {
                self.note_body().map(|n| pr.note = Some(n.0))
            } else {
                (|| {
                    let (k, _) = self.name_tok("a property")?;
                    self.expect(Tok::Colon, "`:`")?;
                    let v = self.value()?;
                    pr.props.push((k.to_ascii_lowercase(), v));
                    Ok(())
                })()
            };
            if let Err(e) = r.and_then(|()| self.end_of_line()) {
                self.errors.push(e);
                self.skip_line();
            }
        }
    }

    fn records(&mut self) -> R<Records> {
        self.bump();
        let mut r = Records::default();
        if matches!(self.peek_kind(), Some(Tok::Ident | Tok::QuotedIdent)) {
            r.table = Some(self.qname("a table name")?);
        }
        if self.peek_kind() == Some(Tok::LParen) {
            self.bump();
            while !matches!(self.peek_kind(), None | Some(Tok::RParen)) {
                if let Ok((n, _)) = self.name_tok("a column") {
                    r.columns.push(n);
                } else {
                    self.bump();
                }
            }
            self.expect(Tok::RParen, "`)`")?;
        }
        if self.peek_kind() == Some(Tok::LBracket) {
            self.settings(None)?;
        }
        self.skip_nl();
        if self.peek_kind() != Some(Tok::LBrace) {
            return Err(Problem::error(self.here(), "expected `{`"));
        }
        self.skip_block();
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(src: &str) -> Document {
        let d = parse(src);
        let errs: Vec<_> = d.errors.iter().filter(|e| e.error).collect();
        assert!(errs.is_empty(), "{errs:#?}\n{src}");
        d
    }

    fn table(d: &Document, i: usize) -> &Table {
        match &d.items[i].kind {
            ItemKind::Table(t) => t,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn table_columns_settings_and_inline_refs() {
        let src = "Table shop.orders [headercolor: #3498DB, note: 'one row'] {\n  id serial [pk, increment]\n  customer_id int [not null, ref: > shop.customers.id]\n  status varchar(20) [default: 'new', note: 'x']\n  Note: 'checkout'\n}\n";
        let d = ok(src);
        let t = table(&d, 0);
        assert_eq!(t.name.text(), "shop.orders");
        assert_eq!(t.columns.len(), 3);
        assert_eq!(t.columns[2].ty, "varchar(20)");
        assert_eq!(t.columns[1].refs[0].op, RelOp::Gt);
        assert_eq!(t.columns[1].refs[0].target.table.text(), "shop.customers");
        assert_eq!(&src[t.columns[0].span.clone()], "id serial [pk, increment]");
        assert_eq!(t.note.as_ref().unwrap().0, "checkout");
        assert_eq!(
            setting(&t.settings, "headercolor").unwrap().value,
            Some(Value::Color("#3498DB".into()))
        );
        assert_eq!(&src[d.items[0].span.clone()], src.trim_end());
    }

    #[test]
    fn refs_in_all_forms() {
        let d = ok(
            "Ref name_optional {\n  a.b.c < d.e.f\n}\nRef n: a.b > c.d [delete: cascade, update: no action]\nRef: m.(x, y) > n.(x, y)\nRef: p.q <> r.s\n",
        );
        let ItemKind::Ref(r) = &d.items[1].kind else {
            panic!()
        };
        assert_eq!(r.name.as_deref(), Some("n"));
        assert_eq!(
            setting(&r.settings, "update").unwrap().value,
            Some(Value::Word("no action".into()))
        );
        let ItemKind::Ref(r) = &d.items[2].kind else {
            panic!()
        };
        assert_eq!(r.left.columns, vec!["x", "y"]);
        let ItemKind::Ref(r) = &d.items[0].kind else {
            panic!()
        };
        assert!(r.long_form);
        assert_eq!(r.left.table.schema.as_deref(), Some("a"));
    }

    #[test]
    fn an_invalid_line_is_one_error_and_the_rest_loads() {
        let src =
            "Table a {\n  id int [pk]\n  broken [pk\n  name text\n}\nTable b {\n  id int\n}\n";
        let d = parse(src);
        assert_eq!(d.errors.len(), 1, "{:#?}", d.errors);
        let e = &d.errors[0];
        assert!(e.error);
        let line3 = src.find("broken").unwrap();
        assert!(e.span.start >= line3 && e.span.end <= line3 + 12, "{e:?}");
        assert_eq!(table(&d, 0).columns.len(), 2, "id and name");
        assert_eq!(table(&d, 1).columns.len(), 1);
    }

    #[test]
    fn a_bad_statement_is_skipped_to_the_next() {
        let src = "Tabel x {\n  id int\n}\nRef: a.b >\nTable c {\n  id int\n}\n";
        let d = parse(src);
        assert_eq!(d.items.len(), 2, "{:#?}", d.items);
        assert_eq!(
            d.errors.iter().filter(|e| e.error).count(),
            1,
            "{:#?}",
            d.errors
        );
        assert!(matches!(&d.items[1].kind, ItemKind::Table(t) if t.name.name == "c"));
    }

    #[test]
    fn missing_type_names_the_column() {
        let d = parse("Table a {\n  id\n}\n");
        assert_eq!(d.errors.len(), 1);
        assert!(d.errors[0].message.contains("needs a type"));
        assert_eq!(d.errors[0].span, 12..14);
    }
}
