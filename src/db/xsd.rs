//! XML Schema (XSD) for exported tables, and checking rows against one.
//!
//! * **Export**: with XML, kernway can write `<table>.xsd` next to
//!   `<table>.xml`. It describes `<rows><row><COLUMN>…` with each column's
//!   XSD type (from its database type), whether it may be NULL (`nillable`),
//!   and the database type as an annotation. The XML points at it
//!   (`xsi:noNamespaceSchemaLocation`) and NULLs are `xsi:nil="true"`.
//! * **Import**: an XML file that names a schema (or has `<name>.xsd` beside
//!   it) is checked against it before anything is inserted: unknown or
//!   missing elements, NULL where not allowed, values that are not integers /
//!   decimals / booleans / dates, strings longer than `maxLength`. Every
//!   problem is reported with its row and column.
//!
//! Only the shape kernway needs is understood: one repeated row element with
//! a sequence of simple-typed elements (named or anonymous simple types with
//! `maxLength`, `pattern`-free restrictions on the built-in types).

/// A column of a schema.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    /// The XSD built-in type, without prefix: `integer`, `decimal`, `string`…
    pub ty: String,
    pub nillable: bool,
    /// `minOccurs="0"`: may be left out.
    pub optional: bool,
    pub max_length: Option<usize>,
    /// The database type it came from (annotation), when known.
    pub db_type: Option<String>,
}

/// The row element and its columns.
#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    pub root: String,
    pub row: String,
    pub fields: Vec<Field>,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The XSD type of a database type.
pub fn xsd_type(db_type: &str) -> &'static str {
    let t = db_type.to_ascii_lowercase();
    let base = t.split('(').next().unwrap_or("").trim();
    if t == "bool" || t == "boolean" || t == "bit" || t == "tinyint(1)" {
        return "boolean";
    }
    if base.contains("int") || base == "serial" || base == "bigserial" || base == "smallserial" {
        return "integer";
    }
    // NUMBER(p) / NUMBER(p,0): whole numbers; NUMBER, NUMBER(p,s), DECIMAL…: decimals.
    if base == "number" || base == "numeric" || base == "decimal" {
        let scale0 = t.split_once('(').and_then(|(_, r)| r.trim_end_matches(')').split(',').nth(1).map(|s| s.trim() == "0"));
        let only_p = t.contains('(') && !t.contains(',');
        return if scale0 == Some(true) || only_p { "integer" } else { "decimal" };
    }
    if ["float", "double", "real", "money", "binary_float", "binary_double"].iter().any(|k| base.contains(k)) {
        return "decimal";
    }
    if base == "date" {
        // Oracle's DATE has a time; others' DATE has not: both are accepted (see `check_value`).
        return "date";
    }
    if base.starts_with("timestamp") || base.starts_with("datetime") || base == "smalldatetime" {
        return "dateTime";
    }
    "string"
}

/// `varchar(40)` / `VARCHAR2(40 CHAR)` / `nvarchar(40)` / `char(3)` → 40 / 3.
fn max_length(db_type: &str) -> Option<usize> {
    let t = db_type.to_ascii_lowercase();
    let (base, rest) = t.split_once('(')?;
    if !(base.contains("char") || base.contains("varbinary")) {
        return None;
    }
    rest.trim_end_matches(')').split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// The schema of a table export: (column, database type, nullable).
pub fn generate(table: &str, columns: &[(String, String, bool)]) -> String {
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str(&format!("<!-- Schema of the rows of {} (exported by kernway studio). -->\n", esc(table)));
    s.push_str("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" elementFormDefault=\"qualified\">\n");
    s.push_str("  <xs:element name=\"rows\">\n    <xs:complexType>\n      <xs:sequence>\n");
    s.push_str("        <xs:element name=\"row\" minOccurs=\"0\" maxOccurs=\"unbounded\">\n          <xs:complexType>\n            <xs:sequence>\n");
    for (name, ty, nullable) in columns {
        let x = xsd_type(ty);
        let nil = if *nullable { " nillable=\"true\"" } else { "" };
        let doc = if ty.is_empty() { String::new() } else { format!("<xs:annotation><xs:documentation>{}</xs:documentation></xs:annotation>", esc(ty)) };
        match max_length(ty).filter(|_| x == "string") {
            Some(n) => s.push_str(&format!(
                "              <xs:element name=\"{}\"{nil}>{doc}<xs:simpleType><xs:restriction base=\"xs:string\"><xs:maxLength value=\"{n}\"/></xs:restriction></xs:simpleType></xs:element>\n",
                esc(name)
            )),
            None if doc.is_empty() => s.push_str(&format!("              <xs:element name=\"{}\" type=\"xs:{x}\"{nil}/>\n", esc(name))),
            None => s.push_str(&format!("              <xs:element name=\"{}\" type=\"xs:{x}\"{nil}>{doc}</xs:element>\n", esc(name))),
        }
    }
    s.push_str("            </xs:sequence>\n          </xs:complexType>\n        </xs:element>\n");
    s.push_str("      </xs:sequence>\n    </xs:complexType>\n  </xs:element>\n</xs:schema>\n");
    s
}

const XS: &str = "http://www.w3.org/2001/XMLSchema";

fn strip(t: &str) -> &str {
    t.rsplit(':').next().unwrap_or(t)
}

impl Schema {
    /// Read an XSD: the first element whose type holds a repeated element
    /// (`maxOccurs` > 1 / `unbounded`) of simple-typed elements.
    pub fn parse(text: &str) -> Result<Schema, String> {
        let doc = roxmltree::Document::parse(text).map_err(|e| format!("not an XML Schema: {e}"))?;
        fn is(n: &roxmltree::Node, name: &str) -> bool {
            n.is_element() && n.tag_name().name() == name && n.tag_name().namespace() == Some(XS)
        }
        let top = doc.root_element();
        if !is(&top, "schema") {
            return Err("not an XML Schema (no xs:schema)".into());
        }
        // The sequence of an element's type (inline, or a named complex type).
        fn sequence_of<'a, 'i>(top: roxmltree::Node<'a, 'i>, el: roxmltree::Node<'a, 'i>) -> Option<roxmltree::Node<'a, 'i>> {
            let named = |name: &str| top.children().find(|c| is(c, "complexType") && c.attribute("name") == Some(strip(name)));
            let ct = el.children().find(|c| is(c, "complexType")).or_else(|| el.attribute("type").and_then(named))?;
            ct.descendants().find(|c| is(c, "sequence") || is(c, "all"))
        }
        for root in top.children().filter(|c| is(c, "element")) {
            let Some(seq) = sequence_of(top, root) else { continue };
            for row in seq.children().filter(|c| is(c, "element")) {
                let repeated = row.attribute("maxOccurs").is_some_and(|m| m == "unbounded" || m.parse::<u64>().is_ok_and(|n| n > 1));
                if !repeated {
                    continue;
                }
                let Some(cols) = sequence_of(top, row) else { continue };
                let mut fields = vec![];
                for f in cols.children().filter(|c| is(c, "element")) {
                    let name = f.attribute("name").or_else(|| f.attribute("ref").map(strip)).ok_or("an element without a name")?.to_string();
                    let restriction = f.descendants().find(|c| is(c, "restriction"));
                    let ty = f.attribute("type").or_else(|| restriction.and_then(|r| r.attribute("base"))).map(strip).unwrap_or("string").to_string();
                    let max_length = restriction.and_then(|r| r.children().find(|c| is(c, "maxLength") || is(c, "length"))).and_then(|m| m.attribute("value")).and_then(|v| v.parse().ok());
                    let db_type = f.descendants().find(|c| is(c, "documentation")).and_then(|d| d.text()).map(|s| s.trim().to_string());
                    fields.push(Field { name, ty, nillable: f.attribute("nillable") == Some("true"), optional: f.attribute("minOccurs") == Some("0"), max_length, db_type });
                }
                return Ok(Schema { root: root.attribute("name").unwrap_or("").to_string(), row: row.attribute("name").unwrap_or("").to_string(), fields });
            }
        }
        Err("the schema has no repeated row element (rows/row) of simple columns".into())
    }

    /// Problems of rows read from XML (`columns` as found, `present[r][c]`:
    /// the element was there). Row numbers start at `first_row`.
    pub fn check(&self, columns: &[String], rows: &[Vec<Option<String>>], present: &[Vec<bool>], first_row: usize) -> Vec<String> {
        let mut out = vec![];
        for c in columns {
            if !self.fields.iter().any(|f| &f.name == c) {
                out.push(format!("<{c}> is not in the schema"));
            }
        }
        for (ri, r) in rows.iter().enumerate() {
            let n = first_row + ri;
            for f in &self.fields {
                let Some(ci) = columns.iter().position(|c| *c == f.name) else {
                    if !f.optional {
                        out.push(format!("row {n}: <{}> is missing", f.name));
                    }
                    continue;
                };
                let there = present.get(ri).and_then(|p| p.get(ci)).copied().unwrap_or(true);
                match (r.get(ci).cloned().flatten(), there) {
                    (_, false) if !f.optional => out.push(format!("row {n}: <{}> is missing", f.name)),
                    (_, false) => {}
                    (None, true) if !f.nillable => out.push(format!("row {n}: <{}> is NULL but the schema does not allow it (nillable)", f.name)),
                    (None, true) => {}
                    (Some(v), true) => {
                        if let Some(e) = check_value(&f.ty, &v) {
                            out.push(format!("row {n}: <{}> {e}", f.name));
                        }
                        if let Some(m) = f.max_length
                            && v.chars().count() > m
                        {
                            out.push(format!("row {n}: <{}> is {} characters, more than {m}", f.name, v.chars().count()));
                        }
                    }
                }
                if out.len() >= 50 {
                    out.push("…".into());
                    return out;
                }
            }
        }
        out
    }
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Why `v` is not a valid `ty` (an XSD built-in type), if it is not.
pub fn check_value(ty: &str, v: &str) -> Option<String> {
    let t = v.trim();
    let bad = |what: &str| Some(format!("'{}' is not {what}", v.chars().take(40).collect::<String>()));
    match ty {
        "integer" | "int" | "long" | "short" | "byte" | "nonNegativeInteger" | "positiveInteger" | "unsignedInt" | "unsignedLong" | "unsignedShort" | "nonPositiveInteger" | "negativeInteger" => {
            let d = t.strip_prefix(['-', '+']).unwrap_or(t);
            if !digits(d) {
                return bad("an integer");
            }
            if (ty.starts_with("unsigned") || ty == "nonNegativeInteger") && t.starts_with('-') && d.bytes().any(|b| b != b'0') {
                return bad("a non-negative integer");
            }
            None
        }
        "decimal" | "double" | "float" => {
            let d = t.strip_prefix(['-', '+']).unwrap_or(t);
            let (m, e) = match d.split_once(['e', 'E']) {
                Some((m, e)) if ty != "decimal" => (m, Some(e)),
                _ => (d, None),
            };
            let (i, f) = m.split_once('.').unwrap_or((m, ""));
            let ok = (digits(i) || (i.is_empty() && digits(f))) && (f.is_empty() || digits(f)) && e.is_none_or(|e| digits(e.strip_prefix(['-', '+']).unwrap_or(e)));
            let special = ty != "decimal" && matches!(t, "INF" | "-INF" | "NaN");
            if ok || special { None } else { bad(if ty == "decimal" { "a decimal number" } else { "a number" }) }
        }
        "boolean" => (!matches!(t, "true" | "false" | "1" | "0")).then(|| format!("'{v}' is not a boolean (true, false, 1, 0)")),
        // A date, optionally with a time (Oracle DATE) — `T` or a space.
        "date" => (!is_date_time(t, true)).then(|| format!("'{v}' is not a date (YYYY-MM-DD)")),
        "dateTime" => (!is_date_time(t, true)).then(|| format!("'{v}' is not a date-time (YYYY-MM-DDThh:mm:ss)")),
        _ => None,
    }
}

/// `YYYY-MM-DD`, then optionally `T`/space `hh:mm[:ss[.f…]]` and a zone.
fn is_date_time(s: &str, time_optional: bool) -> bool {
    let b = s.as_bytes();
    if b.len() < 10 || !(digits(&s[0..4]) && b[4] == b'-' && digits(&s[5..7]) && b[7] == b'-' && digits(&s[8..10])) {
        return false;
    }
    let (m, d): (u32, u32) = (s[5..7].parse().unwrap_or(0), s[8..10].parse().unwrap_or(0));
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return false;
    }
    let rest = &s[10..];
    if rest.is_empty() {
        return time_optional;
    }
    let Some(time) = rest.strip_prefix(['T', ' ']) else { return false };
    let time = time.trim_end_matches('Z');
    let time = match time.rfind(['+', '-']) {
        Some(i) if i >= 5 => &time[..i],
        _ => time,
    };
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let parts: Vec<&str> = hms.split(':').collect();
    (2..=3).contains(&parts.len()) && parts.iter().all(|p| p.len() == 2 && digits(p)) && (frac.is_empty() || digits(frac))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols() -> Vec<(String, String, bool)> {
        [("ID", "NUMBER(10)", false), ("NAME", "VARCHAR2(5)", true), ("PRICE", "NUMBER(12,2)", true), ("ACTIVE", "boolean", true), ("CREATED", "DATE", true), ("NOTE", "CLOB", true)]
            .iter()
            .map(|(a, b, c)| (a.to_string(), b.to_string(), *c))
            .collect()
    }

    #[test]
    fn a_generated_schema_reads_back() {
        let s = Schema::parse(&generate("ORDERS", &cols())).unwrap();
        assert_eq!((s.root.as_str(), s.row.as_str()), ("rows", "row"));
        let t: Vec<(&str, &str, bool, Option<usize>)> = s.fields.iter().map(|f| (f.name.as_str(), f.ty.as_str(), f.nillable, f.max_length)).collect();
        assert_eq!(t, [("ID", "integer", false, None), ("NAME", "string", true, Some(5)), ("PRICE", "decimal", true, None), ("ACTIVE", "boolean", true, None), ("CREATED", "date", true, None), ("NOTE", "string", true, None)]);
        assert_eq!(s.fields[1].db_type.as_deref(), Some("VARCHAR2(5)"));
    }

    #[test]
    fn rows_are_checked_with_row_and_column() {
        let s = Schema::parse(&generate("ORDERS", &cols())).unwrap();
        let columns: Vec<String> = ["ID", "NAME", "PRICE", "ACTIVE", "CREATED", "NOTE"].iter().map(|s| s.to_string()).collect();
        let ok = vec![Some("1".into()), Some("Ann".into()), Some("12.50".into()), Some("true".into()), Some("2026-11-27 10:00:00".into()), None];
        let bad = vec![None, Some("Too long".into()), Some("12,50".into()), Some("yes".into()), Some("27/11/2026".into()), Some("x".into())];
        let all = vec![vec![true; 6], vec![true; 6]];
        let p = s.check(&columns, &[ok, bad], &all, 1);
        assert_eq!(
            p,
            [
                "row 2: <ID> is NULL but the schema does not allow it (nillable)",
                "row 2: <NAME> is 8 characters, more than 5",
                "row 2: <PRICE> '12,50' is not a decimal number",
                "row 2: <ACTIVE> 'yes' is not a boolean (true, false, 1, 0)",
                "row 2: <CREATED> '27/11/2026' is not a date (YYYY-MM-DD)",
            ]
        );
        // Unknown and missing elements.
        let p = s.check(&["ID".into(), "EXTRA".into()], &[vec![Some("1".into()), Some("x".into())]], &[vec![true, true]], 1);
        assert_eq!(p[0], "<EXTRA> is not in the schema");
        assert!(p.contains(&"row 1: <NAME> is missing".to_string()));
    }

    #[test]
    fn hand_written_schemas_with_named_types() {
        let xsd = r#"<?xml version="1.0"?>
<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema">
  <xsd:complexType name="CustomerType">
    <xsd:sequence>
      <xsd:element name="id" type="xsd:int"/>
      <xsd:element name="email" minOccurs="0"><xsd:simpleType><xsd:restriction base="xsd:string"><xsd:maxLength value="20"/></xsd:restriction></xsd:simpleType></xsd:element>
      <xsd:element name="since" type="xsd:dateTime" nillable="true"/>
    </xsd:sequence>
  </xsd:complexType>
  <xsd:element name="customers">
    <xsd:complexType><xsd:sequence>
      <xsd:element name="customer" type="CustomerType" maxOccurs="unbounded"/>
    </xsd:sequence></xsd:complexType>
  </xsd:element>
</xsd:schema>"#;
        let s = Schema::parse(xsd).unwrap();
        assert_eq!((s.root.as_str(), s.row.as_str()), ("customers", "customer"));
        assert_eq!(s.fields.iter().map(|f| (f.name.as_str(), f.ty.as_str(), f.optional)).collect::<Vec<_>>(), [("id", "int", false), ("email", "string", true), ("since", "dateTime", false)]);
        assert!(check_value("dateTime", "2026-11-27T10:00:00+07:00").is_none());
        assert!(check_value("dateTime", "2026-13-27T10:00:00").is_some());
        assert!(check_value("int", "-12").is_none() && check_value("int", "1.5").is_some());
        assert!(check_value("double", "1.5e-3").is_none() && check_value("decimal", "1.5e-3").is_some());
        assert!(Schema::parse("<a/>").is_err());
    }

    #[test]
    fn database_types_map_to_xsd_types() {
        for (db, x) in [("int4", "integer"), ("bigint", "integer"), ("NUMBER", "decimal"), ("NUMBER(10)", "integer"), ("NUMBER(10,0)", "integer"), ("numeric(12,2)", "decimal"), ("double precision", "decimal"), ("bool", "boolean"), ("bit", "boolean"), ("timestamp with time zone", "dateTime"), ("datetime2", "dateTime"), ("DATE", "date"), ("varchar(20)", "string"), ("jsonb", "string")] {
            assert_eq!(xsd_type(db), x, "{db}");
        }
        assert_eq!(max_length("VARCHAR2(40 CHAR)"), Some(40));
        assert_eq!(max_length("numeric(12,2)"), None);
    }
}
