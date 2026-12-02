//! Entity classes from tables (navigator or ER diagram): one file per table,
//! for Java (JPA / Jakarta Persistence), C# (EF Core data annotations),
//! Python (SQLAlchemy 2.0), Go (structs with `db` / `gorm` tags) and Rust
//! (structs for sqlx).
//!
//! * **Types:** mapped from the database's type names. NUMBER(p,0) / INT become
//!   integers, NUMBER(p,s) / DECIMAL become exact decimals, Oracle DATE becomes
//!   a date-time (it has a time), and a nullable column becomes an optional type.
//! * **Keys and relations:** the primary key is marked (a composite key too). A
//!   foreign key becomes a relation to the referenced class when that table is
//!   generated as well, and stays a plain column otherwise.

use super::ForeignKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Java,
    CSharp,
    Python,
    Go,
    Rust,
}

impl Lang {
    pub const ALL: [Lang; 5] = [Lang::Java, Lang::CSharp, Lang::Python, Lang::Go, Lang::Rust];

    pub fn label(self) -> &'static str {
        match self {
            Lang::Java => "Java (JPA)",
            Lang::CSharp => "C# (EF Core)",
            Lang::Python => "Python (SQLAlchemy)",
            Lang::Go => "Go (struct tags)",
            Lang::Rust => "Rust (sqlx)",
        }
    }

    pub fn parse(s: &str) -> Option<Lang> {
        Some(match s.to_ascii_lowercase().as_str() {
            "java" | "jpa" => Lang::Java,
            "c#" | "csharp" | "cs" | "efcore" => Lang::CSharp,
            "python" | "py" | "sqlalchemy" => Lang::Python,
            "go" | "golang" => Lang::Go,
            "rust" | "rs" | "sqlx" => Lang::Rust,
            _ => return None,
        })
    }

    pub fn extension(self) -> &'static str {
        match self {
            Lang::Java => "java",
            Lang::CSharp => "cs",
            Lang::Python => "py",
            Lang::Go => "go",
            Lang::Rust => "rs",
        }
    }

    /// The default package / namespace / module name.
    pub fn default_package(self) -> &'static str {
        match self {
            Lang::Java => "com.example.entity",
            Lang::CSharp => "Example.Entities",
            Lang::Python => "models",
            Lang::Go => "model",
            Lang::Rust => "entity",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Col {
    pub name: String,
    pub type_name: String,
    pub nullable: bool,
    pub pk: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub name: String,
    pub cols: Vec<Col>,
    /// Foreign keys of this table (`table` = this one).
    pub fks: Vec<ForeignKey>,
}

/// What a column holds, independent of the language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Int,
    Long,
    Decimal,
    Double,
    Bool,
    Text,
    Date,
    DateTime,
    Time,
    Bytes,
    Uuid,
    Json,
}

fn kind(ty: &str, oracle: bool) -> Kind {
    let t = ty.to_ascii_lowercase();
    let base = t.split(['(', ' ']).next().unwrap_or("");
    // NUMBER(p,s): scale decides integer or decimal.
    let args: Vec<i64> = t.split_once('(').map(|(_, r)| r.trim_end_matches(')').split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default();
    match base {
        "tinyint" if args.first() == Some(&1) => Kind::Bool,
        "bool" | "boolean" | "bit" => Kind::Bool,
        "number" | "numeric" | "decimal" | "dec" => match (args.first(), args.get(1)) {
            (Some(1), None | Some(0)) if oracle => Kind::Bool,
            (Some(p), None | Some(0)) if *p <= 9 => Kind::Int,
            (Some(_), None | Some(0)) => Kind::Long,
            // NUMBER without precision: any number — Oracle ids are usually such.
            (None, _) if oracle => Kind::Long,
            _ => Kind::Decimal,
        },
        "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "int2" | "int4" | "serial" | "year" => Kind::Int,
        "bigint" | "int8" | "bigserial" => Kind::Long,
        "float" | "double" | "real" | "float4" | "float8" | "binary_float" | "binary_double" => Kind::Double,
        "money" => Kind::Decimal,
        "date" if oracle => Kind::DateTime,
        "date" => Kind::Date,
        "datetime" | "timestamp" | "timestamptz" | "smalldatetime" | "datetime2" | "datetimeoffset" => Kind::DateTime,
        "time" | "timetz" => Kind::Time,
        "blob" | "longblob" | "mediumblob" | "tinyblob" | "raw" | "long raw" | "binary" | "varbinary" | "bytea" | "image" => Kind::Bytes,
        "uuid" | "uniqueidentifier" => Kind::Uuid,
        "json" | "jsonb" => Kind::Json,
        _ => Kind::Text,
    }
}

// ---------------------------------------------------------------- names

fn words(name: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        // camelCase boundary (a lower letter then an upper one).
        if c.is_uppercase() && i > 0 && chars[i - 1].is_lowercase() && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out.into_iter().map(|w| w.to_lowercase()).collect()
}

fn pascal(name: &str) -> String {
    words(name).iter().map(|w| {
        let mut c = w.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    }).collect()
}

fn camel(name: &str) -> String {
    let p = pascal(name);
    let mut c = p.chars();
    c.next().map(|f| f.to_lowercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn snake(name: &str) -> String {
    words(name).join("_")
}

/// `ORDER_LINES` → `OrderLine`, `CATEGORIES` → `Category`, `ADDRESS` stays.
pub fn class_name(table: &str) -> String {
    let p = pascal(table);
    let singular = if let Some(s) = p.strip_suffix("ies") {
        format!("{s}y")
    } else if p.ends_with("sses") || p.ends_with("xes") || p.ends_with("ches") || p.ends_with("shes") {
        p[..p.len() - 2].to_string()
    } else if p.ends_with('s') && !p.ends_with("ss") && !p.ends_with("us") && !p.ends_with("is") && p.len() > 3 {
        p[..p.len() - 1].to_string()
    } else {
        p
    };
    // A name that starts with a digit is not an identifier.
    if singular.chars().next().is_some_and(|c| c.is_ascii_digit()) { format!("T{singular}") } else { singular }
}

/// A relation's field: `CUSTOMER_ID` → `customer`; otherwise the class name.
fn relation_field(fk: &ForeignKey) -> String {
    let col = fk.columns.first().map(String::as_str).unwrap_or("");
    let lower = col.to_ascii_lowercase();
    for suffix in ["_id", "id"] {
        if lower.len() > suffix.len() && lower.ends_with(suffix) {
            return col[..col.len() - suffix.len()].trim_end_matches('_').to_string();
        }
    }
    class_name(&fk.ref_table)
}

const RESERVED: &[&str] = &[
    "abstract", "as", "async", "await", "base", "bool", "break", "byte", "case", "catch", "char", "class", "const", "continue", "crate", "def", "default", "delete", "do", "double", "dyn", "else", "enum", "event",
    "extends", "false", "final", "finally", "float", "fn", "for", "from", "func", "global", "go", "goto", "if", "impl", "import", "in", "int", "interface", "is", "lambda", "let", "long", "loop", "map", "match", "mod", "move",
    "namespace", "new", "none", "null", "object", "operator", "package", "pass", "private", "protected", "pub", "public", "range", "ref", "return", "select", "self", "short", "static", "string", "struct", "super", "switch",
    "this", "throw", "trait", "true", "try", "type", "typeof", "unsafe", "use", "using", "var", "virtual", "void", "where", "while", "with", "yield",
];

fn safe(id: String, lang: Lang) -> String {
    if !RESERVED.contains(&id.to_ascii_lowercase().as_str()) {
        return id;
    }
    match lang {
        Lang::Rust => format!("r#{id}"),
        Lang::CSharp => format!("@{id}"),
        _ => format!("{id}_"),
    }
}

// ---------------------------------------------------------------- generation

/// One generated file: name and text.
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub name: String,
    pub text: String,
}

/// Entity files for `tables` (relations between them become references).
pub fn generate(tables: &[Table], lang: Lang, package: &str, oracle: bool) -> Vec<File> {
    let known = |t: &str| tables.iter().any(|x| x.name.eq_ignore_ascii_case(t));
    let mut files: Vec<File> = tables
        .iter()
        .map(|t| {
            let text = match lang {
                Lang::Java => java(t, package, oracle, &known),
                Lang::CSharp => csharp(t, package, oracle, &known),
                Lang::Python => python(t, oracle, &known),
                Lang::Go => go(t, package, oracle),
                Lang::Rust => rust(t, oracle),
            };
            let name = match lang {
                Lang::Python | Lang::Go | Lang::Rust => format!("{}.{}", snake(&class_name(&t.name)), lang.extension()),
                _ => format!("{}.{}", class_name(&t.name), lang.extension()),
            };
            File { name, text }
        })
        .collect();
    // Python: one module (relations need every class); a shared Base.
    if lang == Lang::Python {
        let body: Vec<String> = files.iter().map(|f| f.text.clone()).collect();
        let text = format!(
            "\"\"\"Entities of {} table(s) — generated by kernway studio.\"\"\"\nfrom __future__ import annotations\n\nimport datetime\nimport decimal\nimport uuid\nfrom typing import Any, Optional\n\nfrom sqlalchemy import ForeignKey, Numeric, String\nfrom sqlalchemy.orm import DeclarativeBase, Mapped, mapped_column, relationship\n\n\nclass Base(DeclarativeBase):\n    pass\n\n{}",
            tables.len(),
            body.join("\n")
        );
        files = vec![File { name: format!("{}.py", if package.is_empty() { "models" } else { package.rsplit('.').next().unwrap_or(package) }), text }];
    }
    // Rust: a mod.rs listing the modules.
    if lang == Lang::Rust && files.len() > 1 {
        let mods: String = files.iter().map(|f| format!("pub mod {};\n", f.name.trim_end_matches(".rs"))).collect();
        files.push(File { name: "mod.rs".into(), text: format!("//! Entities — generated by kernway studio.\n\n{mods}") });
    }
    files
}

fn fk_of<'a>(t: &'a Table, col: &str) -> Option<&'a ForeignKey> {
    t.fks.iter().find(|f| f.columns.len() == 1 && f.columns[0].eq_ignore_ascii_case(col))
}

fn java_type(k: Kind, boxed: bool) -> &'static str {
    match (k, boxed) {
        (Kind::Int, false) => "int",
        (Kind::Long, false) => "long",
        (Kind::Double, false) => "double",
        (Kind::Bool, false) => "boolean",
        (Kind::Int, true) => "Integer",
        (Kind::Long, true) => "Long",
        (Kind::Double, true) => "Double",
        (Kind::Bool, true) => "Boolean",
        (Kind::Decimal, _) => "BigDecimal",
        (Kind::Text | Kind::Json, _) => "String",
        (Kind::Date, _) => "LocalDate",
        (Kind::DateTime, _) => "LocalDateTime",
        (Kind::Time, _) => "LocalTime",
        (Kind::Bytes, _) => "byte[]",
        (Kind::Uuid, _) => "UUID",
    }
}

fn java(t: &Table, package: &str, oracle: bool, known: &dyn Fn(&str) -> bool) -> String {
    let class = class_name(&t.name);
    let pks: Vec<&Col> = t.cols.iter().filter(|c| c.pk).collect();
    let composite = pks.len() > 1;
    let mut imports = vec!["jakarta.persistence.*".to_string()];
    let mut fields = String::new();
    let mut accessors = String::new();
    for c in &t.cols {
        let k = kind(&c.type_name, oracle);
        let fk = fk_of(t, &c.name).filter(|f| known(&f.ref_table) && !c.pk);
        let (ty, field) = match fk {
            Some(f) => (class_name(&f.ref_table), safe(camel(&relation_field(f)), Lang::Java)),
            None => (java_type(k, c.nullable || c.pk).to_string(), safe(camel(&c.name), Lang::Java)),
        };
        match k {
            Kind::Decimal => imports.push("java.math.BigDecimal".into()),
            Kind::Date => imports.push("java.time.LocalDate".into()),
            Kind::DateTime => imports.push("java.time.LocalDateTime".into()),
            Kind::Time => imports.push("java.time.LocalTime".into()),
            Kind::Uuid => imports.push("java.util.UUID".into()),
            _ => {}
        }
        if c.pk {
            fields.push_str("    @Id\n");
        }
        match fk {
            Some(_) => fields.push_str(&format!("    @ManyToOne(fetch = FetchType.LAZY)\n    @JoinColumn(name = \"{}\"{})\n", c.name, if c.nullable { "" } else { ", nullable = false" })),
            None => {
                let mut attrs = vec![format!("name = \"{}\"", c.name)];
                if !c.nullable && !c.pk {
                    attrs.push("nullable = false".into());
                }
                if let Some(len) = length(&c.type_name).filter(|_| k == Kind::Text) {
                    attrs.push(format!("length = {len}"));
                }
                if let (Kind::Decimal, Some((p, s))) = (k, precision(&c.type_name)) {
                    attrs.push(format!("precision = {p}, scale = {s}"));
                }
                if k == Kind::Bytes {
                    fields.push_str("    @Lob\n");
                }
                fields.push_str(&format!("    @Column({})\n", attrs.join(", ")));
            }
        }
        fields.push_str(&format!("    private {ty} {field};\n\n"));
        let cap = pascal_field(&field);
        accessors.push_str(&format!("    public {ty} get{cap}() {{ return {field}; }}\n    public void set{cap}({ty} {field}) {{ this.{field} = {field}; }}\n\n"));
    }
    imports.sort();
    imports.dedup();
    let mut out = String::new();
    if !package.is_empty() {
        out.push_str(&format!("package {package};\n\n"));
    }
    for i in &imports {
        out.push_str(&format!("import {i};\n"));
    }
    if composite {
        out.push_str("import java.io.Serializable;\nimport java.util.Objects;\n");
    }
    out.push_str(&format!("\n/** Table {} — generated by kernway studio. */\n@Entity\n@Table(name = \"{}\")\n", t.name, t.name));
    if composite {
        out.push_str(&format!("@IdClass({class}.Key.class)\n"));
    }
    out.push_str(&format!("public class {class} {{\n\n{fields}{}", accessors.trim_end()));
    if composite {
        // The composite key class JPA needs (same field names and types).
        let keys: Vec<(String, String)> = pks.iter().map(|c| (java_type(kind(&c.type_name, oracle), true).to_string(), safe(camel(&c.name), Lang::Java))).collect();
        let decl: String = keys.iter().map(|(ty, f)| format!("        private {ty} {f};\n")).collect();
        let eq: Vec<String> = keys.iter().map(|(_, f)| format!("Objects.equals({f}, k.{f})")).collect();
        let hash: Vec<String> = keys.iter().map(|(_, f)| f.clone()).collect();
        out.push_str(&format!(
            "\n\n    /** The composite primary key. */\n    public static class Key implements Serializable {{\n{decl}\n        @Override public boolean equals(Object o) {{\n            if (!(o instanceof Key k)) return false;\n            return {};\n        }}\n\n        @Override public int hashCode() {{ return Objects.hash({}); }}\n    }}",
            eq.join(" && "),
            hash.join(", ")
        ));
    }
    out.push_str("\n}\n");
    out
}

/// Accessor suffix: `customerId` → `CustomerId`. An escaped name keeps its
/// `_` (`class_` → `Class_`: `getClass()` is final in `Object`).
fn pascal_field(f: &str) -> String {
    let mut c = f.chars();
    c.next().map(|x| x.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn length(ty: &str) -> Option<u32> {
    let (_, r) = ty.split_once('(')?;
    let n = r.trim_end_matches(')').split([',', ' ']).next()?.trim();
    n.parse().ok()
}

fn precision(ty: &str) -> Option<(u32, u32)> {
    let (_, r) = ty.split_once('(')?;
    let mut it = r.trim_end_matches(')').split(',').map(|x| x.trim().parse::<u32>());
    Some((it.next()?.ok()?, it.next().and_then(Result::ok).unwrap_or(0)))
}

fn cs_type(k: Kind) -> (&'static str, bool) {
    // (type, value type → `?` when nullable)
    match k {
        Kind::Int => ("int", true),
        Kind::Long => ("long", true),
        Kind::Decimal => ("decimal", true),
        Kind::Double => ("double", true),
        Kind::Bool => ("bool", true),
        Kind::Text | Kind::Json => ("string", false),
        Kind::Date => ("DateOnly", true),
        Kind::DateTime => ("DateTime", true),
        Kind::Time => ("TimeOnly", true),
        Kind::Bytes => ("byte[]", false),
        Kind::Uuid => ("Guid", true),
    }
}

fn csharp(t: &Table, ns: &str, oracle: bool, known: &dyn Fn(&str) -> bool) -> String {
    let class = class_name(&t.name);
    let pks: Vec<&Col> = t.cols.iter().filter(|c| c.pk).collect();
    let mut props = String::new();
    for c in &t.cols {
        let k = kind(&c.type_name, oracle);
        let (ty, value) = cs_type(k);
        let ty = match (c.nullable && !c.pk, value) {
            (true, _) => format!("{ty}?"),
            (false, _) => ty.to_string(),
        };
        let prop = safe(pascal(&c.name), Lang::CSharp);
        if c.pk && pks.len() == 1 {
            props.push_str("    [Key]\n");
        }
        props.push_str(&format!("    [Column(\"{}\")]\n", c.name));
        if !c.nullable && !value {
            props.push_str("    [Required]\n");
        }
        if let Some(len) = length(&c.type_name).filter(|_| k == Kind::Text) {
            props.push_str(&format!("    [MaxLength({len})]\n"));
        }
        let init = if !c.nullable && !value { " = null!;" } else { "" };
        props.push_str(&format!("    public {ty} {prop} {{ get; set; }}{init}\n\n"));
        if let Some(f) = fk_of(t, &c.name).filter(|f| known(&f.ref_table)) {
            let nav = safe(pascal(&relation_field(f)), Lang::CSharp);
            let nav = if nav == prop { format!("{nav}Ref") } else { nav };
            props.push_str(&format!("    [ForeignKey(nameof({prop}))]\n    public {}? {nav} {{ get; set; }}\n\n", class_name(&f.ref_table)));
        }
    }
    let key_note = if pks.len() > 1 {
        format!("/// Composite key: in OnModelCreating, <c>modelBuilder.Entity&lt;{class}&gt;().HasKey(e =&gt; new {{ {} }});</c>\n", pks.iter().map(|c| format!("e.{}", pascal(&c.name))).collect::<Vec<_>>().join(", "))
    } else {
        String::new()
    };
    let ns = if ns.is_empty() { "Entities" } else { ns };
    format!(
        "// Generated by kernway studio.\nusing System;\nusing System.ComponentModel.DataAnnotations;\nusing System.ComponentModel.DataAnnotations.Schema;\n\nnamespace {ns};\n\n/// <summary>Table {}.</summary>\n{key_note}[Table(\"{}\")]\npublic class {class}\n{{\n{}}}\n",
        t.name,
        t.name,
        props.trim_end().to_string() + "\n"
    )
}

fn py_type(k: Kind) -> (&'static str, &'static str) {
    // (Python type, SQLAlchemy hint for mapped_column — empty = inferred)
    match k {
        Kind::Int | Kind::Long => ("int", ""),
        Kind::Decimal => ("decimal.Decimal", ""),
        Kind::Double => ("float", ""),
        Kind::Bool => ("bool", ""),
        Kind::Text => ("str", ""),
        Kind::Json => ("Any", ""),
        Kind::Date => ("datetime.date", ""),
        Kind::DateTime => ("datetime.datetime", ""),
        Kind::Time => ("datetime.time", ""),
        Kind::Bytes => ("bytes", ""),
        Kind::Uuid => ("uuid.UUID", ""),
    }
}

/// SQLAlchemy's type with the column's size: `NUMERIC(10, 2)` →
/// `Numeric(10, 2)`, `VARCHAR(20)` → `String(20)`; None when the Python
/// type says it all (INT, DATE…).
fn sa_type(type_name: &str) -> Option<String> {
    let t = type_name.trim().to_ascii_lowercase();
    let (base, args) = t.split_once('(').map(|(b, a)| (b.trim(), a.trim_end_matches(')').trim())).unwrap_or((t.as_str(), ""));
    let nums: Vec<u32> = args.split(',').filter_map(|x| x.split_whitespace().next()?.parse().ok()).collect();
    match base {
        "numeric" | "decimal" | "number" if !nums.is_empty() => Some(match nums.as_slice() {
            [p] => format!("Numeric({p})"),
            [p, s, ..] => format!("Numeric({p}, {s})"),
            _ => unreachable!(),
        }),
        "varchar" | "varchar2" | "nvarchar" | "nvarchar2" | "character varying" | "char" | "character" | "nchar" if !nums.is_empty() => Some(format!("String({})", nums[0])),
        _ => None,
    }
}

fn python(t: &Table, oracle: bool, known: &dyn Fn(&str) -> bool) -> String {
    let class = class_name(&t.name);
    let mut lines = vec![format!("class {class}(Base):"), format!("    \"\"\"Table {}.\"\"\"", t.name), format!("    __tablename__ = \"{}\"", t.name), String::new()];
    let mut rels = vec![];
    for c in &t.cols {
        let (ty, _) = py_type(kind(&c.type_name, oracle));
        let attr = safe(snake(&c.name), Lang::Python);
        let ty = if c.nullable && !c.pk { format!("Optional[{ty}]") } else { ty.to_string() };
        let mut args = vec![format!("\"{}\"", c.name)];
        // The column's size, so create_all() makes the same table.
        if let Some(sa) = sa_type(&c.type_name) {
            args.push(sa);
        }
        if let Some(f) = fk_of(t, &c.name) {
            args.push(format!("ForeignKey(\"{}.{}\")", f.ref_table, f.ref_columns.first().map(String::as_str).unwrap_or("id")));
            if known(&f.ref_table) {
                let rel = safe(snake(&relation_field(f)), Lang::Python);
                let rel = if rel == attr { format!("{rel}_ref") } else { rel };
                let target = class_name(&f.ref_table);
                let fq = if f.ref_table.eq_ignore_ascii_case(&t.name) { format!(", remote_side=[{attr}]") } else { String::new() };
                rels.push(format!("    {rel}: Mapped[{}\"{target}\"{}] = relationship(foreign_keys=[{attr}]{fq})", if c.nullable { "Optional[" } else { "" }, if c.nullable { "]" } else { "" }));
            }
        }
        if c.pk {
            args.push("primary_key=True".into());
        }
        lines.push(format!("    {attr}: Mapped[{ty}] = mapped_column({})", args.join(", ")));
    }
    if !rels.is_empty() {
        lines.push(String::new());
        lines.extend(rels);
    }
    lines.join("\n") + "\n\n"
}

fn go_type(k: Kind, nullable: bool) -> String {
    let base = match k {
        Kind::Int => "int32",
        Kind::Long => "int64",
        Kind::Decimal => "string", // exact: parse with a decimal library when needed
        Kind::Double => "float64",
        Kind::Bool => "bool",
        Kind::Text | Kind::Json => "string",
        Kind::Date | Kind::DateTime | Kind::Time => "time.Time",
        Kind::Bytes => return "[]byte".into(),
        Kind::Uuid => "string",
    };
    if nullable { format!("*{base}") } else { base.into() }
}

fn go(t: &Table, package: &str, oracle: bool) -> String {
    let class = class_name(&t.name);
    let mut fields = vec![];
    let mut time = false;
    for c in &t.cols {
        let k = kind(&c.type_name, oracle);
        time |= matches!(k, Kind::Date | Kind::DateTime | Kind::Time);
        let mut gorm = format!("column:{}", c.name);
        if c.pk {
            gorm.push_str(";primaryKey");
        }
        if !c.nullable && !c.pk {
            gorm.push_str(";not null");
        }
        let note = match (k, fk_of(t, &c.name)) {
            (Kind::Decimal, _) => format!(" // {} — kept as text: exact", c.type_name),
            (_, Some(f)) => format!(" // → {}.{}", f.ref_table, f.ref_columns.join(", ")),
            _ => String::new(),
        };
        fields.push((pascal(&c.name), go_type(k, c.nullable && !c.pk), format!("`db:\"{}\" json:\"{}\" gorm:\"{gorm}\"`", c.name, snake(&c.name)), note));
    }
    let w1 = fields.iter().map(|f| f.0.len()).max().unwrap_or(0);
    let w2 = fields.iter().map(|f| f.1.len()).max().unwrap_or(0);
    let body: String = fields.iter().map(|(n, ty, tag, note)| format!("\t{n:w1$} {ty:w2$} {tag}{note}\n")).collect();
    let pkg = if package.is_empty() { "model" } else { package.rsplit(['.', '/']).next().unwrap_or(package) };
    format!(
        "// Code generated by kernway studio.\n\npackage {pkg}\n\n{}// {class} is table {}.\ntype {class} struct {{\n{body}}}\n\n// TableName tells GORM the table's name.\nfunc ({class}) TableName() string {{ return \"{}\" }}\n",
        if time { "import \"time\"\n\n" } else { "" },
        t.name,
        t.name
    )
}

fn rust_type(k: Kind) -> &'static str {
    match k {
        Kind::Int => "i32",
        Kind::Long => "i64",
        Kind::Decimal => "rust_decimal::Decimal",
        Kind::Double => "f64",
        Kind::Bool => "bool",
        Kind::Text | Kind::Json => "String",
        Kind::Date => "chrono::NaiveDate",
        Kind::DateTime => "chrono::NaiveDateTime",
        Kind::Time => "chrono::NaiveTime",
        Kind::Bytes => "Vec<u8>",
        Kind::Uuid => "uuid::Uuid",
    }
}

fn rust(t: &Table, oracle: bool) -> String {
    let class = class_name(&t.name);
    let mut body = String::new();
    for c in &t.cols {
        let ty = rust_type(kind(&c.type_name, oracle));
        let ty = if c.nullable && !c.pk { format!("Option<{ty}>") } else { ty.to_string() };
        let field = safe(snake(&c.name), Lang::Rust);
        let mut doc = format!("    /// `{}` {}", c.name, c.type_name);
        if c.pk {
            doc.push_str(", primary key");
        }
        if let Some(f) = fk_of(t, &c.name) {
            doc.push_str(&format!(", → `{}.{}`", f.ref_table, f.ref_columns.join(", ")));
        }
        body.push_str(&format!("{doc}\n    #[cfg_attr(feature = \"sqlx\", sqlx(rename = \"{}\"))]\n    pub {field}: {ty},\n", c.name));
    }
    format!(
        "//! Table `{}` — generated by kernway studio.\n\n/// A row of `{}`.\n#[derive(Debug, Clone, PartialEq)]\n#[cfg_attr(feature = \"sqlx\", derive(sqlx::FromRow))]\npub struct {class} {{\n{body}}}\n\nimpl {class} {{\n    pub const TABLE: &'static str = \"{}\";\n}}\n",
        t.name, t.name, t.name
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop() -> Vec<Table> {
        let c = |n: &str, t: &str, null: bool, pk: bool| Col { name: n.into(), type_name: t.into(), nullable: null, pk };
        let fk = |t: &str, col: &str, r: &str| ForeignKey { name: format!("FK_{t}_{col}"), table: t.into(), columns: vec![col.into()], ref_table: r.into(), ref_columns: vec!["ID".into()] };
        vec![
            Table { name: "CUSTOMERS".into(), cols: vec![c("ID", "NUMBER", false, true), c("NAME", "VARCHAR2(100)", false, false), c("TIER", "VARCHAR2(10)", true, false)], fks: vec![] },
            Table {
                name: "ORDERS".into(),
                cols: vec![c("ID", "NUMBER", false, true), c("CUSTOMER_ID", "NUMBER", false, false), c("STATUS", "VARCHAR2(20)", false, false), c("TOTAL", "NUMBER(12,2)", true, false), c("CREATED", "DATE", true, false), c("CLASS", "VARCHAR2(5)", true, false)],
                fks: vec![fk("ORDERS", "CUSTOMER_ID", "CUSTOMERS")],
            },
            Table { name: "ORDER_LINES".into(), cols: vec![c("ORDER_ID", "NUMBER", false, true), c("PRODUCT_ID", "NUMBER", false, true), c("QTY", "NUMBER(5)", false, false)], fks: vec![fk("ORDER_LINES", "ORDER_ID", "ORDERS")] },
        ]
    }

    #[test]
    fn names_and_types() {
        assert_eq!(class_name("ORDER_LINES"), "OrderLine");
        assert_eq!(class_name("categories"), "Category");
        assert_eq!(class_name("ADDRESS"), "Address");
        assert_eq!(class_name("boxes"), "Box");
        assert_eq!(camel("CUSTOMER_ID"), "customerId");
        assert_eq!(snake("OrderLines"), "order_lines");
        assert_eq!(kind("NUMBER(12,2)", true), Kind::Decimal);
        assert_eq!(kind("NUMBER(5)", true), Kind::Int);
        assert_eq!(kind("NUMBER", true), Kind::Long);
        assert_eq!(kind("NUMBER(1)", true), Kind::Bool);
        assert_eq!(kind("DATE", true), Kind::DateTime, "Oracle DATE has a time");
        assert_eq!(kind("date", false), Kind::Date);
        assert_eq!(kind("tinyint(1)", false), Kind::Bool);
        assert_eq!(kind("bigint unsigned", false), Kind::Long);
        assert_eq!(safe("class".into(), Lang::Rust), "r#class");
    }

    #[test]
    fn every_language_has_keys_types_and_relations() {
        let t = shop();
        let java = generate(&t, Lang::Java, "com.shop", true);
        let order = &java.iter().find(|f| f.name == "Order.java").unwrap().text;
        assert!(order.contains("@Table(name = \"ORDERS\")") && order.contains("@Id\n    @Column(name = \"ID\")\n    private Long id;"), "{order}");
        assert!(order.contains("@ManyToOne(fetch = FetchType.LAZY)\n    @JoinColumn(name = \"CUSTOMER_ID\", nullable = false)\n    private Customer customer;"), "{order}");
        assert!(order.contains("precision = 12, scale = 2") && order.contains("private LocalDateTime created;") && order.contains("private String class_;"), "{order}");
        let lines = &java.iter().find(|f| f.name == "OrderLine.java").unwrap().text;
        assert!(lines.contains("@IdClass(OrderLine.Key.class)") && lines.contains("public static class Key implements Serializable"), "{lines}");
        let cs = generate(&t, Lang::CSharp, "Shop", true);
        let o = &cs.iter().find(|f| f.name == "Order.cs").unwrap().text;
        assert!(o.contains("[Key]\n    [Column(\"ID\")]\n    public long Id { get; set; }") && o.contains("public Customer? Customer { get; set; }") && o.contains("public decimal? Total"), "{o}");
        let py = generate(&t, Lang::Python, "shop.models", true);
        assert_eq!(py.len(), 1, "one module");
        assert!(py[0].text.contains("customer_id: Mapped[int] = mapped_column(\"CUSTOMER_ID\", ForeignKey(\"CUSTOMERS.ID\"))") && py[0].text.contains("customer: Mapped[\"Customer\"] = relationship("), "{}", py[0].text);
        let go = generate(&t, Lang::Go, "shop", true);
        assert!(go.iter().any(|f| f.text.contains("CustomerID") || f.text.contains("CustomerId")));
        let rs = generate(&t, Lang::Rust, "", true);
        assert!(rs.iter().any(|f| f.name == "mod.rs"));
        let o = &rs.iter().find(|f| f.name == "order.rs").unwrap().text;
        assert!(o.contains("pub total: Option<rust_decimal::Decimal>,") && o.contains("pub r#class: Option<String>,"), "{o}");
    }

    /// The generated code compiles (with stand-ins for the libraries it names).
    #[test]
    fn generated_code_compiles_where_a_compiler_is_installed() {
        let dir = std::env::temp_dir().join(format!("kw-codegen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let t = shop();
        let have = |c: &str| studio_sys::process::command(c).arg("--version").output().is_ok_and(|o| o.status.success());
        // Python: syntax.
        if have("python3") {
            let f = &generate(&t, Lang::Python, "models", true)[0];
            let p = dir.join(&f.name);
            std::fs::write(&p, &f.text).unwrap();
            let o = studio_sys::process::command("python3").args(["-m", "py_compile"]).arg(&p).output().unwrap();
            assert!(o.status.success(), "{}\n{}", String::from_utf8_lossy(&o.stderr), f.text);
        }
        // Rust: rustc with stand-in crates.
        if have("rustc") {
            let mut src = String::from("#![allow(dead_code)]\nmod chrono { #[derive(Debug, Clone, PartialEq)] pub struct NaiveDateTime; #[derive(Debug, Clone, PartialEq)] pub struct NaiveDate; #[derive(Debug, Clone, PartialEq)] pub struct NaiveTime; }\nmod rust_decimal { #[derive(Debug, Clone, PartialEq)] pub struct Decimal; }\n");
            for f in generate(&t, Lang::Rust, "", true).iter().filter(|f| f.name != "mod.rs") {
                src.push_str(&format!("mod {} {{\n{}\n}}\n", f.name.trim_end_matches(".rs"), f.text.replace("//!", "//").replace("chrono::", "crate::chrono::").replace("rust_decimal::", "crate::rust_decimal::")));
            }
            src.push_str("fn main() {}\n");
            let p = dir.join("main.rs");
            std::fs::write(&p, &src).unwrap();
            let o = studio_sys::process::command("rustc").args(["--edition", "2021", "-o"]).arg(dir.join("m")).arg(&p).output().unwrap();
            assert!(o.status.success(), "{}\n{src}", String::from_utf8_lossy(&o.stderr));
        }
        // Java: javac with stand-in jakarta.persistence annotations.
        if have("javac") {
            let jp = dir.join("java/jakarta/persistence");
            std::fs::create_dir_all(&jp).unwrap();
            for (a, body) in [("Entity", ""), ("Id", ""), ("Lob", ""), ("Table", "String name();"), ("IdClass", "Class<?> value();"), ("Column", "String name() default \"\"; boolean nullable() default true; int length() default 255; int precision() default 0; int scale() default 0;"), ("JoinColumn", "String name() default \"\"; boolean nullable() default true;"), ("ManyToOne", "FetchType fetch() default FetchType.EAGER;")] {
                std::fs::write(jp.join(format!("{a}.java")), format!("package jakarta.persistence;\npublic @interface {a} {{ {body} }}\n")).unwrap();
            }
            std::fs::write(jp.join("FetchType.java"), "package jakarta.persistence;\npublic enum FetchType { LAZY, EAGER }\n").unwrap();
            let src = dir.join("java/com/shop");
            std::fs::create_dir_all(&src).unwrap();
            let mut files = vec![];
            for f in generate(&t, Lang::Java, "com.shop", true) {
                std::fs::write(src.join(&f.name), &f.text).unwrap();
                files.push(src.join(&f.name));
            }
            let mut cmd = studio_sys::process::command("javac");
            cmd.arg("-d").arg(dir.join("classes")).arg("-sourcepath").arg(dir.join("java")).args(&files);
            let o = cmd.output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        }
        // C#: a class library (the attributes are in .NET itself).
        if have("dotnet") {
            let cs = dir.join("cs");
            std::fs::create_dir_all(&cs).unwrap();
            std::fs::write(cs.join("Gen.csproj"), "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net7.0</TargetFramework><Nullable>enable</Nullable><TreatWarningsAsErrors>true</TreatWarningsAsErrors></PropertyGroup></Project>").unwrap();
            for f in generate(&t, Lang::CSharp, "Shop", true) {
                std::fs::write(cs.join(&f.name), &f.text).unwrap();
            }
            let o = studio_sys::process::command("dotnet").args(["build", "--nologo", "-v", "q"]).current_dir(&cs).output().unwrap();
            let out = String::from_utf8_lossy(&o.stdout);
            assert!(o.status.success(), "{out}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
