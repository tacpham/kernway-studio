//! MongoDB through kernway framework's own driver (`kernway-orm-mongodb`),
//! in the same windows as the SQL databases.
//!
//! **Console:** mongosh syntax. Unquoted keys, `'single quotes'`,
//! `ObjectId("…")`, `ISODate("…")`, `NumberLong(…)` and `NumberDecimal("…")`
//! are accepted.
//!   * `db.orders.find({status: 'NEW'}, {total: 1}).sort({total: -1}).skip(10).limit(20)`
//!   * `db.orders.findOne(…)`, `countDocuments(…)`, `distinct('field', …)`, `aggregate([…])`
//!   * `insertOne`, `insertMany`, `updateOne`, `updateMany`, `deleteOne`, `deleteMany`
//!   * `db.orders.getIndexes()`, `show collections`, `show dbs`
//!   * `db.runCommand({…})`, or a bare `{…}` command document.
//!
//! Every call goes through the server's commands (`find`, `aggregate`,
//! `insert`…): the replies are exactly what mongosh gets. Documents show as a
//! grid: one column per top-level field, nested values as relaxed Extended JSON.
//!
//! **Navigator:** the database's collections and views. Double-clicking one
//! runs `find().limit(100)`.

use super::{ColumnInfo, ConnConfig, Driver, ObjectInfo, ResultSet, TableInfo, block_on};
use kernway_orm_mongodb::{Bson, Client, Document};
use serde_json::Value as J;

pub struct Mongo {
    /// Always Some until dropped (see `Drop`).
    client: Option<Client>,
    db: String,
}

/// Closing a session: the client goes first, then this thread's executor
/// runs a moment so the driver's server monitor sees it gone and closes its
/// socket while the runtime is still there. Otherwise that socket is dropped
/// during the thread's TLS teardown, where kernway's runtime (rt-core
/// `try_with_reactor`) panicked and aborted the whole app — reported to the
/// framework; this keeps kernway safe until the fix lands.
impl Mongo {
    fn client(&self) -> &Client {
        self.client.as_ref().expect("the client lives until the session is dropped")
    }
}

impl Drop for Mongo {
    fn drop(&mut self) {
        drop(self.client.take());
        let _ = block_on(rt_core::sleep(std::time::Duration::from_millis(120)));
    }
}

/// Methods that only read (anything else on a collection writes).
const READ_METHODS: &[&str] = &["find", "findone", "countdocuments", "estimateddocumentcount", "count", "distinct", "aggregate", "getindexes", "stats", "explain"];

/// Whether a console line writes (for read-only / production checks).
pub fn is_write(line: &str) -> bool {
    let t = line.trim();
    if t.to_ascii_lowercase().starts_with("show ") {
        return false;
    }
    match parse(t) {
        Ok(Call::Collection { method, args, .. }) => {
            // An aggregation that writes ($out / $merge).
            let m = method.to_ascii_lowercase();
            !READ_METHODS.contains(&m.as_str()) || (m == "aggregate" && args.iter().any(|a| a.to_string().contains("\"$out\"") || a.to_string().contains("\"$merge\"")))
        }
        Ok(Call::Command(c)) => {
            let first = c.as_object().and_then(|o| o.keys().next()).map(|k| k.to_ascii_lowercase()).unwrap_or_default();
            !matches!(first.as_str(), "ping" | "buildinfo" | "serverstatus" | "dbstats" | "collstats" | "listcollections" | "listdatabases" | "listindexes" | "find" | "count" | "distinct" | "hello" | "ismaster" | "connectionstatus" | "hostinfo")
        }
        Ok(Call::Show(_)) => false,
        Err(_) => true,
    }
}

// ---------------------------------------------------------------- shell syntax

/// mongosh-style JSON → strict JSON with Extended JSON for the helpers.
pub fn shell_json(src: &str) -> Result<J, String> {
    let s = normalize(src)?;
    serde_json::from_str(&s).map_err(|e| format!("{e} in {}", s.chars().take(200).collect::<String>()))
}

fn normalize(src: &str) -> Result<String, String> {
    let c: Vec<char> = src.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch == '"' || ch == '\'' {
            // A string (single quotes become double).
            let q = ch;
            let mut j = i + 1;
            let mut s = String::new();
            while j < c.len() && c[j] != q {
                if c[j] == '\\' && j + 1 < c.len() {
                    s.push(c[j]);
                    s.push(c[j + 1]);
                    j += 2;
                    continue;
                }
                if c[j] == '"' && q == '\'' {
                    s.push('\\');
                }
                s.push(c[j]);
                j += 1;
            }
            if j >= c.len() {
                return Err("a string is not closed".into());
            }
            out.push('"');
            out.push_str(&s.replace("\\'", "'"));
            out.push('"');
            i = j + 1;
        } else if ch.is_alphabetic() || ch == '_' || ch == '$' {
            let mut j = i;
            while j < c.len() && (c[j].is_alphanumeric() || c[j] == '_' || c[j] == '$' || c[j] == '.') {
                j += 1;
            }
            let word: String = c[i..j].iter().collect();
            // Helper call: Name("arg") / Name(arg).
            if j < c.len() && c[j] == '(' {
                let close = j + c[j..].iter().position(|&x| x == ')').ok_or("a ( is not closed")?;
                let inner: String = c[j + 1..close].iter().collect();
                let arg = inner.trim().trim_matches(|x| x == '"' || x == '\'').to_string();
                let v = match word.as_str() {
                    "ObjectId" => format!("{{\"$oid\":\"{arg}\"}}"),
                    "ISODate" | "Date" => format!("{{\"$date\":\"{arg}\"}}"),
                    "NumberLong" => format!("{{\"$numberLong\":\"{arg}\"}}"),
                    "NumberInt" => arg.clone(),
                    "NumberDecimal" | "Decimal128" => format!("{{\"$numberDecimal\":\"{arg}\"}}"),
                    "UUID" => format!("{{\"$uuid\":\"{arg}\"}}"),
                    other => return Err(format!("{other}(…) is not supported here")),
                };
                out.push_str(&v);
                i = close + 1;
                continue;
            }
            match word.as_str() {
                "true" | "false" | "null" => out.push_str(&word),
                // An unquoted key.
                _ => {
                    out.push('"');
                    out.push_str(&word);
                    out.push('"');
                }
            }
            i = j;
        } else {
            out.push(ch);
            i += 1;
        }
    }
    // Trailing commas (`{a: 1,}`) are fine in the shell.
    Ok(out.replace(",}", "}").replace(",]", "]").replace(", }", "}").replace(", ]", "]"))
}

/// A parsed console line.
#[derive(Debug, PartialEq)]
enum Call {
    /// `db.<coll>.<method>(args…)` with chained `.sort()`, `.skip()`, `.limit()`, `.projection()`.
    Collection { coll: String, method: String, args: Vec<J>, chain: Vec<(String, J)> },
    Command(J),
    Show(String),
}

/// Split `a, b, c` at top level (not inside brackets or strings).
fn split_top(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut depth = 0i32;
    let mut q: Option<char> = None;
    let mut cur = String::new();
    let mut prev = ' ';
    for ch in s.chars() {
        match q {
            Some(x) if ch == x && prev != '\\' => q = None,
            Some(_) => {}
            None => match ch {
                '"' | '\'' => q = Some(ch),
                '{' | '[' | '(' => depth += 1,
                '}' | ']' | ')' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(std::mem::take(&mut cur));
                    prev = ch;
                    continue;
                }
                _ => {}
            },
        }
        cur.push(ch);
        prev = ch;
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// `name(args)` segments of `a(x).b(y)`.
fn calls(s: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = vec![];
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < c.len() {
        while i < c.len() && (c[i] == '.' || c[i].is_whitespace()) {
            i += 1;
        }
        let start = i;
        while i < c.len() && c[i] != '(' {
            i += 1;
        }
        if i >= c.len() {
            return Err(format!("expected (…) after {}", c[start..].iter().collect::<String>()));
        }
        let name: String = c[start..i].iter().collect::<String>().trim().to_string();
        // Matching parenthesis, outside strings.
        let mut depth = 0;
        let mut q: Option<char> = None;
        let open = i;
        while i < c.len() {
            match (q, c[i]) {
                (Some(x), ch) if ch == x && c[i - 1] != '\\' => q = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => q = Some(c[i]),
                (None, '(') => depth += 1,
                (None, ')') => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if i >= c.len() {
            return Err("a ( is not closed".into());
        }
        out.push((name, c[open + 1..i].iter().collect()));
        i += 1;
    }
    Ok(out)
}

fn parse(line: &str) -> Result<Call, String> {
    let t = line.trim().trim_end_matches(';').trim();
    let lower = t.to_ascii_lowercase();
    if let Some(what) = lower.strip_prefix("show ") {
        return Ok(Call::Show(what.trim().to_string()));
    }
    if t.starts_with('{') {
        return Ok(Call::Command(shell_json(t)?));
    }
    let rest = t.strip_prefix("db.").ok_or("expected db.<collection>.<method>(…), db.runCommand({…}), {…} or show collections")?;
    if let Some(inner) = rest.strip_prefix("runCommand(").and_then(|r| r.strip_suffix(')')) {
        return Ok(Call::Command(shell_json(inner)?));
    }
    // db.getCollection("name").method(…) or db.name.method(…).
    let (coll, after) = if let Some(r) = rest.strip_prefix("getCollection(") {
        let close = r.find(')').ok_or("getCollection( is not closed")?;
        (r[..close].trim().trim_matches(|x| x == '"' || x == '\'').to_string(), &r[close + 1..])
    } else {
        let dot = rest.find('.').ok_or("expected db.<collection>.<method>(…)")?;
        (rest[..dot].to_string(), &rest[dot..])
    };
    let segs = calls(after)?;
    let ((method, args), chain) = segs.split_first().ok_or("no method")?;
    let args = split_top(args).iter().map(|a| shell_json(a)).collect::<Result<Vec<_>, _>>()?;
    let chain = chain.iter().map(|(n, a)| Ok((n.clone(), if a.trim().is_empty() { J::Null } else { shell_json(a)? }))).collect::<Result<Vec<_>, String>>()?;
    Ok(Call::Collection { coll, method: method.clone(), args, chain })
}

// ---------------------------------------------------------------- results

fn doc(v: &J) -> Result<Document, String> {
    match Bson::from_extended_json(v).map_err(|e| e.to_string())? {
        Bson::Document(d) => Ok(d),
        other => Err(format!("expected a document, got {}", Bson::to_relaxed_json(&other))),
    }
}

fn cell(b: &Bson) -> Option<String> {
    Some(match b {
        Bson::Null | Bson::Undefined => return None,
        Bson::String(s) => s.clone(),
        Bson::ObjectId(o) => format!("ObjectId(\"{}\")", o.to_hex()),
        Bson::Boolean(x) => x.to_string(),
        other => match other.to_relaxed_json() {
            J::String(s) => s,
            // One-key Extended JSON wrappers of scalars: the value itself.
            J::Object(o) if o.len() == 1 && ["$date", "$numberDecimal", "$numberLong", "$numberDouble", "$numberInt"].iter().any(|k| o.contains_key(*k)) => {
                let v = o.values().next().cloned().unwrap_or_default();
                v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())
            }
            v => v.to_string(),
        },
    })
}

/// Documents → a grid (columns: `_id` first, then fields in first-seen order).
fn docs_grid(docs: &[Document], sql: &str) -> ResultSet {
    let mut cols: Vec<String> = vec![];
    for d in docs {
        for k in d.keys() {
            if !cols.iter().any(|c| c == k) {
                cols.push(k.to_string());
            }
        }
    }
    if let Some(i) = cols.iter().position(|c| c == "_id") {
        let id = cols.remove(i);
        cols.insert(0, id);
    }
    let rows = docs.iter().map(|d| cols.iter().map(|c| d.get(c).and_then(cell)).collect()).collect();
    ResultSet { columns: cols, rows, sql: sql.into(), ..Default::default() }
}

fn first_batch(reply: &Document) -> (Vec<Document>, bool) {
    let cursor = match reply.get("cursor") {
        Some(Bson::Document(c)) => c,
        _ => return (vec![], false),
    };
    let more = match cursor.get("id") {
        Some(Bson::Int64(n)) => *n != 0,
        Some(Bson::Int32(n)) => *n != 0,
        _ => false,
    };
    let docs = match cursor.get("firstBatch") {
        Some(Bson::Array(a)) => a.iter().filter_map(|b| if let Bson::Document(d) = b { Some(d.clone()) } else { None }).collect(),
        _ => vec![],
    };
    (docs, more)
}

fn one(key: &str, v: Bson) -> Document {
    let mut d = Document::new();
    d.insert(key, v);
    d
}

impl Mongo {
    pub fn connect(cfg: &ConnConfig) -> Result<Self, String> {
        let enc = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
        let auth = if cfg.user.trim().is_empty() { String::new() } else { format!("{}:{}@", enc(cfg.user.trim()), enc(&cfg.resolved_password())) };
        let port = if cfg.port == 0 { 27017 } else { cfg.port };
        let db = if cfg.database.trim().is_empty() { "test".to_string() } else { cfg.database.trim().to_string() };
        // Users usually live in admin.
        let uri = format!("mongodb://{auth}{}:{port}/{db}?authSource=admin&directConnection=true&appName=kernway-studio", cfg.host.trim());
        let client = block_on(Client::connect(&uri))?.map_err(|e| e.to_string())?;
        // Reach the server now (a bad password fails at connect, not at the first command).
        block_on(client.run_command("admin", one("ping", Bson::Int32(1))))?.map_err(|e| e.to_string())?;
        Ok(Self { client: Some(client), db })
    }

    fn command(&self, cmd: Document) -> Result<Document, String> {
        block_on(self.client().run_command(&self.db, cmd))?.map_err(|e| e.to_string())
    }

    fn run(&mut self, line: &str, max_rows: usize) -> Result<ResultSet, String> {
        let max = max_rows.clamp(1, 100_000) as i64;
        match parse(line)? {
            Call::Show(what) => match what.as_str() {
                "collections" | "tables" => self.query("{listCollections: 1, nameOnly: true}", max_rows),
                "dbs" | "databases" => {
                    let r = block_on(self.client().run_command("admin", one("listDatabases", Bson::Int32(1))))?.map_err(|e| e.to_string())?;
                    let docs: Vec<Document> = match r.get("databases") {
                        Some(Bson::Array(a)) => a.iter().filter_map(|b| if let Bson::Document(d) = b { Some(d.clone()) } else { None }).collect(),
                        _ => vec![],
                    };
                    Ok(docs_grid(&docs, line))
                }
                other => Err(format!("show {other}: try show collections or show dbs")),
            },
            Call::Command(c) => {
                let reply = self.command(doc(&c)?)?;
                let (docs, more) = first_batch(&reply);
                if docs.is_empty() && reply.get("cursor").is_none() {
                    return Ok(docs_grid(&[reply], line));
                }
                let mut rs = docs_grid(&docs, line);
                rs.truncated = more;
                Ok(rs)
            }
            Call::Collection { coll, method, args, chain } => {
                let arg = |i: usize| args.get(i).cloned().unwrap_or(J::Object(Default::default()));
                let name = Bson::String(coll.clone());
                let mut cmd = Document::new();
                match method.as_str() {
                    "find" | "findOne" => {
                        cmd.insert("find", name);
                        cmd.insert("filter", doc(&arg(0))?);
                        if let Some(p) = args.get(1) {
                            cmd.insert("projection", doc(p)?);
                        }
                        let mut limit = if method == "findOne" { 1 } else { max };
                        for (n, v) in &chain {
                            match n.as_str() {
                                "sort" => {
                                    cmd.insert("sort", doc(v)?);
                                }
                                "projection" => {
                                    cmd.insert("projection", doc(v)?);
                                }
                                "skip" => {
                                    cmd.insert("skip", Bson::Int64(v.as_i64().unwrap_or(0)));
                                }
                                "limit" => limit = v.as_i64().unwrap_or(max).clamp(1, max),
                                other => return Err(format!(".{other}() is not supported (sort, skip, limit, projection)")),
                            }
                        }
                        cmd.insert("limit", Bson::Int64(limit));
                        cmd.insert("batchSize", Bson::Int64(limit));
                        let reply = self.command(cmd)?;
                        let (docs, _) = first_batch(&reply);
                        Ok(docs_grid(&docs, line))
                    }
                    "aggregate" => {
                        let pipeline = match arg(0) {
                            J::Array(a) => a.iter().map(doc).map(|d| d.map(Bson::Document)).collect::<Result<Vec<_>, _>>()?,
                            _ => return Err("aggregate takes an array of stages".into()),
                        };
                        cmd.insert("aggregate", name);
                        cmd.insert("pipeline", Bson::Array(pipeline));
                        cmd.insert("cursor", one("batchSize", Bson::Int64(max)));
                        let reply = self.command(cmd)?;
                        let (docs, more) = first_batch(&reply);
                        let mut rs = docs_grid(&docs, line);
                        rs.truncated = more;
                        Ok(rs)
                    }
                    "countDocuments" | "count" => {
                        cmd.insert("count", name);
                        cmd.insert("query", doc(&arg(0))?);
                        let r = self.command(cmd)?;
                        let n = r.get("n").and_then(cell);
                        Ok(ResultSet { columns: vec!["count".into()], rows: vec![vec![n]], sql: line.into(), ..Default::default() })
                    }
                    "distinct" => {
                        cmd.insert("distinct", name);
                        cmd.insert("key", Bson::String(arg(0).as_str().ok_or("distinct('field', filter)")?.to_string()));
                        cmd.insert("query", doc(&args.get(1).cloned().unwrap_or(J::Object(Default::default())))?);
                        let r = self.command(cmd)?;
                        let vals = match r.get("values") {
                            Some(Bson::Array(a)) => a.clone(),
                            _ => vec![],
                        };
                        Ok(ResultSet { columns: vec!["value".into()], rows: vals.iter().map(|v| vec![cell(v)]).collect(), sql: line.into(), ..Default::default() })
                    }
                    "getIndexes" => {
                        cmd.insert("listIndexes", name);
                        let reply = self.command(cmd)?;
                        Ok(docs_grid(&first_batch(&reply).0, line))
                    }
                    "insertOne" | "insertMany" => {
                        let docs = match (method.as_str(), arg(0)) {
                            ("insertMany", J::Array(a)) => a.iter().map(doc).collect::<Result<Vec<_>, _>>()?,
                            ("insertOne", v) => vec![doc(&v)?],
                            _ => return Err("insertMany takes an array of documents".into()),
                        };
                        cmd.insert("insert", name);
                        cmd.insert("documents", Bson::Array(docs.into_iter().map(Bson::Document).collect()));
                        self.write_reply(cmd, line)
                    }
                    "updateOne" | "updateMany" | "replaceOne" => {
                        let mut u = Document::new();
                        u.insert("q", doc(&arg(0))?);
                        u.insert(
                            "u",
                            match arg(1) {
                                J::Array(a) => Bson::Array(a.iter().map(doc).map(|d| d.map(Bson::Document)).collect::<Result<Vec<_>, _>>()?),
                                v => Bson::Document(doc(&v)?),
                            },
                        );
                        u.insert("multi", Bson::Boolean(method == "updateMany"));
                        if args.get(2).and_then(|o| o.get("upsert")).and_then(J::as_bool) == Some(true) {
                            u.insert("upsert", Bson::Boolean(true));
                        }
                        cmd.insert("update", name);
                        cmd.insert("updates", Bson::Array(vec![Bson::Document(u)]));
                        self.write_reply(cmd, line)
                    }
                    "deleteOne" | "deleteMany" => {
                        let mut d = Document::new();
                        d.insert("q", doc(&arg(0))?);
                        d.insert("limit", Bson::Int32(if method == "deleteOne" { 1 } else { 0 }));
                        cmd.insert("delete", name);
                        cmd.insert("deletes", Bson::Array(vec![Bson::Document(d)]));
                        self.write_reply(cmd, line)
                    }
                    "drop" => {
                        cmd.insert("drop", name);
                        self.write_reply(cmd, line)
                    }
                    other => Err(format!("{other}() is not supported — use db.runCommand({{…}})")),
                }
            }
        }
    }

    /// A write command: rows affected, or its write errors.
    fn write_reply(&self, cmd: Document, line: &str) -> Result<ResultSet, String> {
        let r = self.command(cmd)?;
        if let Some(Bson::Array(errs)) = r.get("writeErrors")
            && let Some(Bson::Document(e)) = errs.first()
        {
            return Err(e.get("errmsg").and_then(cell).unwrap_or_else(|| "write error".into()));
        }
        let n = match (r.get("nModified"), r.get("n")) {
            (Some(m), _) => m,
            (None, Some(n)) => n,
            _ => &Bson::Int32(0),
        };
        let n: u64 = cell(n).and_then(|s| s.parse().ok()).unwrap_or(0);
        Ok(ResultSet { affected: Some(n), sql: line.into(), ..Default::default() })
    }
}

impl Driver for Mongo {
    fn query(&mut self, sql: &str, max_rows: usize) -> Result<ResultSet, String> {
        self.run(sql, max_rows)
    }

    /// The collections (and views): what a table is in MongoDB.
    fn tables(&mut self) -> Result<Vec<TableInfo>, String> {
        Ok(self.objects()?.into_iter().map(|o| TableInfo { schema: self.db.clone(), name: o.name, kind: if o.kind == "view" { "view".into() } else { "table".into() } }).collect())
    }

    fn columns(&mut self, _t: &TableInfo) -> Result<Vec<ColumnInfo>, String> {
        Ok(vec![])
    }

    /// Collections and views of the database (the navigator).
    fn objects(&mut self) -> Result<Vec<ObjectInfo>, String> {
        let mut cmd = Document::new();
        cmd.insert("listCollections", Bson::Int32(1));
        let reply = self.command(cmd)?;
        let mut out: Vec<ObjectInfo> = first_batch(&reply)
            .0
            .iter()
            .filter_map(|d| {
                let name = d.get("name").and_then(cell)?;
                let kind = if d.get("type").and_then(cell).as_deref() == Some("view") { "view" } else { "collection" };
                (!name.starts_with("system.")).then(|| ObjectInfo { name, kind: kind.into(), valid: true })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_syntax_to_commands() {
        assert_eq!(shell_json("{status: 'NEW', total: {$gt: 10}, _id: ObjectId(\"65a1b2c3d4e5f60718293a4b\")}").unwrap(), serde_json::json!({"status": "NEW", "total": {"$gt": 10}, "_id": {"$oid": "65a1b2c3d4e5f60718293a4b"}}));
        assert_eq!(shell_json("{at: ISODate('2026-11-27T10:00:00Z'), n: NumberLong(5), d: NumberDecimal('1.10'),}").unwrap()["d"], serde_json::json!({"$numberDecimal": "1.10"}));
        assert_eq!(shell_json("{s: \"it's \\\"ok\\\"\"}").unwrap()["s"], "it's \"ok\"");
        match parse("db.orders.find({status: 'NEW'}, {total: 1}).sort({total: -1}).skip(5).limit(20)").unwrap() {
            Call::Collection { coll, method, args, chain } => {
                assert_eq!((coll.as_str(), method.as_str(), args.len()), ("orders", "find", 2));
                assert_eq!(chain.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["sort", "skip", "limit"]);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(parse("db.getCollection('order lines').countDocuments({})").unwrap(), Call::Collection { coll, .. } if coll == "order lines"));
        assert!(matches!(parse("db.runCommand({ping: 1})").unwrap(), Call::Command(_)));
        assert!(matches!(parse("show collections").unwrap(), Call::Show(_)));
        // Reads and writes.
        assert!(!is_write("db.orders.find({})") && !is_write("db.orders.aggregate([{$match: {}}])") && !is_write("show dbs"));
        assert!(is_write("db.orders.deleteMany({})") && is_write("db.orders.aggregate([{$out: 'x'}])") && is_write("db.runCommand({dropDatabase: 1})"));
        assert!(!is_write("db.runCommand({ping: 1})"));
    }
}
