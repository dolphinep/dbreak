//! X4: the DBML syntax tree. Every node keeps the byte span it was parsed
//! from, so errors point at the text, the code pane can follow the caret,
//! and the printer can rewrite one statement (or one column line) while the
//! rest of the file stays byte-identical.

use std::ops::Range;

/// Byte range in the source text.
pub type Span = Range<usize>;

/// A parsed file: statements in source order + syntax errors.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    pub items: Vec<Item>,
    pub errors: Vec<Problem>,
}

/// A message tied to a span (syntax error, unknown name, ignored part).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub span: Span,
    pub message: String,
    /// `false` = a warning (ignored setting, unsupported construct).
    pub error: bool,
}

impl Problem {
    pub fn error(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
            error: true,
        }
    }

    pub fn warning(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
            error: false,
        }
    }
}

/// One top-level statement; `span` runs from its keyword to its closing
/// brace (or the end of a one-line `Ref`), leading comments excluded.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub span: Span,
    pub kind: ItemKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ItemKind {
    Project(Project),
    Table(Table),
    /// `TablePartial name [settings] { … }`: expanded into the tables that
    /// inject it with `~name`.
    TablePartial(Table),
    Ref(Ref),
    Enum(Enum),
    TableGroup(TableGroup),
    /// A sticky note: `Note name { '…' }`.
    Note(Sticky),
    /// `records t(a, b) { … }`: kept as text.
    Records(Records),
    /// A statement this build does not model (`DiagramView`, `Metadata`, …):
    /// kept as text, reported as a warning.
    Other(String),
}

/// `schema.name` (`schema` absent = the design's default schema).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Name {
    pub schema: Option<String>,
    pub name: String,
    pub span: Span,
}

impl Name {
    pub fn text(&self) -> String {
        match &self.schema {
            Some(s) => format!("{s}.{}", self.name),
            None => self.name.clone(),
        }
    }
}

/// A setting value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// `'text'` / `'''text'''`, unquoted.
    Str(String),
    Number(String),
    /// `` `expr` `` without the backticks.
    Expr(String),
    /// `#3498DB`.
    Color(String),
    /// Bare words: `true`, `null`, `cascade`, `set null`, `hash`.
    Word(String),
}

impl Value {
    /// The value as plain text (strings unquoted, words as written).
    pub fn text(&self) -> &str {
        match self {
            Value::Str(s)
            | Value::Number(s)
            | Value::Expr(s)
            | Value::Color(s)
            | Value::Word(s) => s,
        }
    }
}

/// `key` or `key: value` inside `[ … ]`; `key` is lower-case with single
/// spaces (`not null`, `primary key`). Inline refs are [`Column::refs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub key: String,
    pub value: Option<Value>,
    pub span: Span,
}

/// Find a setting by key.
pub fn setting<'a>(s: &'a [Setting], key: &str) -> Option<&'a Setting> {
    s.iter().find(|x| x.key == key)
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Project {
    pub name: Option<String>,
    /// `key: value` lines (`database_type`, custom properties).
    pub props: Vec<(String, Value)>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub name: Name,
    pub alias: Option<String>,
    /// `Table x [headercolor: #…, note: '…']`.
    pub settings: Vec<Setting>,
    /// `Table … {` up to and including the brace.
    pub header: Span,
    pub columns: Vec<Column>,
    /// `~partial` injections, in order, with the column count before each
    /// (where its columns go).
    pub partials: Vec<(String, usize, Span)>,
    pub indexes: Vec<Index>,
    /// The whole `indexes { … }` block.
    pub indexes_span: Option<Span>,
    pub checks: Vec<Check>,
    pub checks_span: Option<Span>,
    /// `Note: '…'` / `Note { '…' }` in the body.
    pub note: Option<(String, Span)>,
    pub records: Option<Span>,
    /// The closing `}`.
    pub close: Span,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Column {
    pub name: String,
    /// Type as written (`varchar(255)`, `"double precision"` unquoted).
    pub ty: String,
    pub settings: Vec<Setting>,
    pub refs: Vec<InlineRef>,
    /// `name` through the closing `]` (or the type).
    pub span: Span,
}

/// `[ref: > users.id]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineRef {
    pub op: RelOp,
    pub target: ColRef,
    pub span: Span,
}

/// Relationship operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelOp {
    /// `<` one-to-many.
    Lt,
    /// `>` many-to-one.
    Gt,
    /// `-` one-to-one.
    OneToOne,
    /// `<>` many-to-many.
    ManyToMany,
}

/// `table.col`, `schema.table.col`, `table.(a, b)`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ColRef {
    pub table: Name,
    pub columns: Vec<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ref {
    pub name: Option<String>,
    pub left: ColRef,
    pub op: RelOp,
    pub right: ColRef,
    /// `?` on the left / right side (optional relation end).
    pub optional: (bool, bool),
    pub settings: Vec<Setting>,
    /// `Ref { … }` instead of `Ref: …`.
    pub long_form: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexPart {
    Column(String),
    /// `` `lower(email)` ``
    Expr(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    /// With the sort order: `true` = `[desc]`.
    pub parts: Vec<(IndexPart, bool)>,
    pub settings: Vec<Setting>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub expr: String,
    pub name: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Enum {
    pub name: Name,
    pub alias: Option<String>,
    pub values: Vec<EnumValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumValue {
    pub name: String,
    pub note: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableGroup {
    pub name: String,
    pub settings: Vec<Setting>,
    pub tables: Vec<Name>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sticky {
    pub name: String,
    pub text: String,
    pub settings: Vec<Setting>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Records {
    pub table: Option<Name>,
    pub columns: Vec<String>,
}
