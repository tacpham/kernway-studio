//! XML tools on libxml2 / libxslt — the reference engines, as the
//! `xsltproc` and `xmllint` programs (shipped with macOS and most Linux
//! systems):
//!
//! * **Transform** an XML file with an XSLT 1.0 stylesheet (EXSLT included),
//!   with `xsl:param` values; the stylesheet's messages and errors come back
//!   with their lines.
//! * **Validate** an XML file: well-formedness, and against an XSD — the one
//!   given, or the one the file names (`xsi:noNamespaceSchemaLocation` /
//!   `xsi:schemaLocation`). Every error has its line, for the editor.
//!
//! The pure parts (reading a stylesheet's parameters and output method,
//! reading the tools' messages) are separate and tested on their own.

use std::path::{Path, PathBuf};

/// A message of xsltproc / xmllint about a file.
#[derive(Clone, Debug, PartialEq)]
pub struct XmlProblem {
    pub file: PathBuf,
    /// 1-based; 0 when the tool gave none.
    pub line: usize,
    pub message: String,
    /// A warning (`xsl:message`, "warning :") rather than an error.
    pub warning: bool,
}

/// The result of a transformation.
#[derive(Clone, Debug, PartialEq)]
pub struct Transformed {
    pub output: PathBuf,
    /// `xsl:message` output and warnings.
    pub messages: Vec<XmlProblem>,
}

/// A program of libxml2 / libxslt on this computer.
pub fn tool(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.extend(["/usr/bin", "/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs.into_iter().map(|d| d.join(&exe)).find(|p| p.is_file())
}

fn missing(name: &str) -> String {
    if cfg!(windows) {
        format!("{name} was not found: install libxml2 / libxslt (for example `choco install xsltproc`) and put it on PATH")
    } else {
        format!("{name} was not found: install libxslt (`apt install xsltproc libxml2-utils`, `dnf install libxslt libxml2`)")
    }
}

/// The top-level `xsl:param`s of a stylesheet: (name, default as written).
pub fn stylesheet_params(xsl: &str) -> Vec<(String, String)> {
    let Ok(doc) = roxmltree::Document::parse(xsl) else { return vec![] };
    doc.root_element()
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "param" && n.tag_name().namespace() == Some(XSLT))
        .filter_map(|n| {
            let name = n.attribute("name")?.to_string();
            let default = n.attribute("select").map(str::to_string).or_else(|| n.text().map(|t| t.trim().to_string())).unwrap_or_default();
            Some((name, default))
        })
        .collect()
}

const XSLT: &str = "http://www.w3.org/1999/XSL/Transform";

/// The extension of a stylesheet's output: `xsl:output method` (html, text,
/// xml) — XML by default, HTML when the result's root is `<html>`.
pub fn output_extension(xsl: &str) -> &'static str {
    let Ok(doc) = roxmltree::Document::parse(xsl) else { return "xml" };
    let root = doc.root_element();
    let method = root.children().find(|n| n.is_element() && n.tag_name().name() == "output" && n.tag_name().namespace() == Some(XSLT)).and_then(|n| n.attribute("method"));
    match method {
        Some("html") | Some("xhtml") => "html",
        Some("text") => {
            // A CSV / JSON maker often says so in its name or media type.
            let media = root.children().find(|n| n.tag_name().name() == "output").and_then(|n| n.attribute("media-type")).unwrap_or("");
            if media.contains("csv") {
                "csv"
            } else if media.contains("json") {
                "json"
            } else {
                "txt"
            }
        }
        Some(_) => "xml",
        None => {
            let html = root.descendants().any(|n| n.is_element() && n.tag_name().namespace() != Some(XSLT) && n.tag_name().name().eq_ignore_ascii_case("html"));
            if html { "html" } else { "xml" }
        }
    }
}

/// The schema an XML file names, resolved next to it.
pub fn named_schema(xml_path: &Path, text: &str) -> Option<PathBuf> {
    let doc = roxmltree::Document::parse_with_options(text, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }).ok()?;
    const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";
    let root = doc.root_element();
    let loc = root.attribute((XSI, "noNamespaceSchemaLocation")).map(str::to_string).or_else(|| root.attribute((XSI, "schemaLocation")).and_then(|v| v.split_whitespace().nth(1)).map(str::to_string))?;
    if loc.contains("://") {
        return None; // not fetched from the network
    }
    let p = xml_path.parent().unwrap_or(Path::new(".")).join(loc);
    p.exists().then_some(p)
}

/// Read the messages of xmllint / xsltproc (`file:LINE: …`, `… line N …`).
pub fn parse_messages(stderr: &str, default_file: &Path) -> Vec<XmlProblem> {
    let mut out: Vec<XmlProblem> = vec![];
    for l in stderr.lines() {
        let t = l.trim_end();
        if t.is_empty() || t.ends_with(" validates") || t.ends_with(" fails to validate") || t.starts_with('^') || t.chars().all(|c| c == ' ' || c == '^') {
            continue;
        }
        // xmllint: `/path/a.xml:12: element x: Schemas validity error : …`
        //          `/path/a.xml:3: parser error : Opening and ending tag mismatch…`
        let parsed = t.split_once(": ").and_then(|(head, rest)| {
            let (file, line) = head.rsplit_once(':')?;
            let line: usize = line.parse().ok()?;
            Some((PathBuf::from(file), line, rest.to_string()))
        });
        if let Some((file, line, rest)) = parsed {
            let warning = rest.contains("warning");
            out.push(XmlProblem { file, line, message: clean(&rest), warning });
            continue;
        }
        // xsltproc: `compilation error: file x.xsl line 7 element template` /
        // `runtime error: file x.xsl line 12 element value-of` + the reason
        // on the next line(s).
        if let Some(i) = t.find(" file ")
            && let Some(rest) = t[i + 6..].split_once(" line ")
        {
            let line = rest.1.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0);
            out.push(XmlProblem { file: PathBuf::from(rest.0), line, message: t.to_string(), warning: false });
            continue;
        }
        // The reason of an xsltproc error (on the next line); the source line
        // and caret xmllint prints under a parser error are not messages.
        match out.last_mut() {
            Some(p) if p.message.contains("error: file") && !p.message.contains(" — ") => p.message = format!("{} — {}", p.message, t.trim()),
            // Under an xmllint message: its source line and caret.
            Some(p) if p.line > 0 && !t.contains(": ") => {}
            _ => out.push(XmlProblem { file: default_file.to_path_buf(), line: 0, message: t.to_string(), warning: !t.contains("error") }),
        }
    }
    out
}

fn clean(s: &str) -> String {
    s.replace("Schemas validity error : ", "").replace("parser error : ", "").trim().to_string()
}

/// Transform `xml` with `xsl` into `out`.
pub fn transform(xml: &Path, xsl: &Path, params: &[(String, String)], out: &Path) -> Result<Transformed, (String, Vec<XmlProblem>)> {
    let exe = tool("xsltproc").ok_or_else(|| (missing("xsltproc"), vec![]))?;
    if let Some(d) = out.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let mut c = studio_sys::process::command(exe);
    c.arg("--nonet").arg("-o").arg(out);
    for (k, v) in params {
        c.arg("--stringparam").arg(k).arg(v);
    }
    let o = c.arg(xsl).arg(xml).env("LC_ALL", "C").output().map_err(|e| (format!("xsltproc: {e}"), vec![]))?;
    let messages = parse_messages(&String::from_utf8_lossy(&o.stderr), xsl);
    if !o.status.success() {
        let first = messages.iter().find(|m| !m.warning).map(|m| m.message.clone()).unwrap_or_else(|| format!("xsltproc failed ({})", o.status));
        return Err((first, messages));
    }
    Ok(Transformed { output: out.to_path_buf(), messages })
}

/// Check `xml`: well-formed, and valid against `xsd` (or the schema it names).
/// Returns the problems (empty: valid) and the schema used.
pub fn validate(xml: &Path, xsd: Option<&Path>) -> Result<(Vec<XmlProblem>, Option<PathBuf>), String> {
    let exe = tool("xmllint").ok_or_else(|| missing("xmllint"))?;
    let schema = xsd.map(Path::to_path_buf).or_else(|| std::fs::read_to_string(xml).ok().and_then(|t| named_schema(xml, &t)));
    let mut c = studio_sys::process::command(exe);
    c.arg("--noout").arg("--nonet");
    if let Some(s) = &schema {
        c.arg("--schema").arg(s);
    }
    let o = c.arg(xml).env("LC_ALL", "C").output().map_err(|e| format!("xmllint: {e}"))?;
    let all = parse_messages(&String::from_utf8_lossy(&o.stderr), xml);
    // Messages about the schema itself stay (a broken XSD); "fails to validate" is the summary.
    let problems: Vec<XmlProblem> = all.into_iter().filter(|p| !p.message.ends_with("fails to validate") && !p.message.contains("WXS schema") || p.line > 0).collect();
    Ok((problems, schema))
}

#[cfg(test)]
mod tests {
    use super::*;

    const XSL: &str = r#"<?xml version="1.0"?>
<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="html" indent="yes"/>
  <xsl:param name="title" select="'Orders'"/>
  <xsl:param name="currency">VND</xsl:param>
  <xsl:template match="/rows">
    <html><body><h1><xsl:value-of select="$title"/></h1>
      <xsl:for-each select="row"><p><xsl:value-of select="NAME"/>: <xsl:value-of select="TOTAL"/><xsl:text> </xsl:text><xsl:value-of select="$currency"/></p></xsl:for-each>
    </body></html>
  </xsl:template>
</xsl:stylesheet>"#;

    #[test]
    fn a_stylesheet_tells_its_parameters_and_output() {
        assert_eq!(stylesheet_params(XSL), [("title".to_string(), "'Orders'".to_string()), ("currency".to_string(), "VND".to_string())]);
        assert_eq!(output_extension(XSL), "html");
        assert_eq!(output_extension(r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="text" media-type="text/csv"/></xsl:stylesheet>"#), "csv");
        assert_eq!(output_extension(r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"/>"#), "xml");
    }

    #[test]
    fn tool_messages_are_read_with_their_lines() {
        let x = Path::new("/w/a.xml");
        let m = parse_messages("/w/a.xml:4: element PRICE: Schemas validity error : Element 'PRICE': '9,50' is not a valid value of the atomic type 'xs:decimal'.\n/w/a.xml fails to validate\n", x);
        assert_eq!(m[0].line, 4);
        assert_eq!(m[0].message, "element PRICE: Element 'PRICE': '9,50' is not a valid value of the atomic type 'xs:decimal'.");
        let m = parse_messages("/w/a.xml:3: parser error : Opening and ending tag mismatch: A line 3 and B\n<rows><A>1</B>\n            ^\n", x);
        assert_eq!((m.len(), m[0].line), (1, 3), "{m:?}");
        let m = parse_messages("compilation error: file /w/t.xsl line 7 element value-of\nxsl:value-of : could not compile select expression 'NAME['\n", x);
        assert_eq!((m.len(), m[0].line, m[0].file.clone()), (1, 7, PathBuf::from("/w/t.xsl")), "{m:?}");
        assert!(m[0].message.contains("could not compile select expression"), "{m:?}");
    }

    /// The real engines (skipped where they are not installed).
    #[test]
    fn transform_and_validate_with_libxslt_and_libxml2() {
        if tool("xsltproc").is_none() || tool("xmllint").is_none() {
            return eprintln!("libxslt / libxml2 tools not installed — skipping");
        }
        let dir = std::env::temp_dir().join(format!("kw-xml-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (xml, xsl) = (dir.join("orders.xml"), dir.join("report.xsl"));
        std::fs::write(&xml, "<rows><row><NAME>Ánh &amp; Co</NAME><TOTAL>12.50</TOTAL></row><row><NAME>B</NAME><TOTAL>3</TOTAL></row></rows>").unwrap();
        std::fs::write(&xsl, XSL).unwrap();
        let out = dir.join("orders.html");
        let t = transform(&xml, &xsl, &[("title".into(), "Đơn hàng".into())], &out).unwrap();
        let html = std::fs::read_to_string(&t.output).unwrap();
        assert!(html.contains("<h1>Đơn hàng</h1>") && html.contains("Ánh &amp; Co: 12.50 VND"), "{html}");
        // A broken stylesheet: the error and its line.
        std::fs::write(&xsl, XSL.replace("select=\"NAME\"", "select=\"NAME[\"")).unwrap();
        let (e, msgs) = transform(&xml, &xsl, &[], &out).unwrap_err();
        assert!(msgs.iter().any(|m| m.line == 8 && m.file == xsl), "{e} {msgs:?}");
        // Validation against the schema the file names.
        let cols = vec![("NAME".to_string(), "varchar(10)".to_string(), false), ("TOTAL".to_string(), "numeric(10,2)".to_string(), false)];
        std::fs::write(dir.join("orders.xsd"), crate::db::xsd::generate("orders", &cols)).unwrap();
        let named = |body: &str| format!("<rows xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"orders.xsd\">\n{body}\n</rows>\n");
        std::fs::write(&xml, named("<row><NAME>A</NAME><TOTAL>1.5</TOTAL></row>")).unwrap();
        let (p, schema) = validate(&xml, None).unwrap();
        assert_eq!((p.len(), schema), (0, Some(dir.join("orders.xsd"))), "{p:?}");
        std::fs::write(&xml, named("<row><NAME>A</NAME><TOTAL>9,50</TOTAL></row>\n<row><NAME>far too long a name</NAME><TOTAL>1</TOTAL></row>")).unwrap();
        let (p, _) = validate(&xml, None).unwrap();
        assert_eq!(p.iter().map(|x| x.line).collect::<Vec<_>>(), [2, 3], "{p:?}");
        assert!(p[0].message.contains("'9,50'") && p[1].message.contains("length"), "{p:?}");
        // Not well-formed.
        std::fs::write(&xml, "<rows>\n<row><A>1</B></row>\n</rows>").unwrap();
        let (p, _) = validate(&xml, None).unwrap();
        assert_eq!(p.first().map(|x| x.line), Some(2), "{p:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
