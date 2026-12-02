//! Redis through kernway framework's own RESP client (`kernway-redis`), in
//! the same windows as the SQL databases:
//!
//! * **Console:** one command per line (`HGETALL user:1`, quotes allowed). The
//!   reply is shown as a grid: one value; `field | value` for hashes and
//!   `WITHSCORES`; `# | value` for lists; JSON text for nested replies.
//! * **Navigator:** the keys (SCAN, up to 10 000), grouped by type: strings,
//!   hashes, lists, sets, sorted sets, streams. Double-click a key to see its
//!   value with the right command, plus its TTL.
//! * **Safety:** read-only connections refuse writing commands. Production
//!   connections ask before them (see `db::is_write`, which knows Redis's
//!   read commands).

use super::{ColumnInfo, ConnConfig, Driver, ObjectInfo, ResultSet, TableInfo, block_on};
use kernway_redis::{Connection, Options, Value};

pub struct Redis {
    conn: Connection,
}

/// Commands that only read (refused nowhere; everything else may write).
pub const READ_COMMANDS: &[&str] = &[
    "get", "mget", "getrange", "strlen", "exists", "type", "ttl", "pttl", "expiretime", "pexpiretime", "keys", "scan", "randomkey", "dbsize", "dump", "object", "memory",
    "hget", "hmget", "hgetall", "hkeys", "hvals", "hlen", "hexists", "hstrlen", "hscan", "hrandfield",
    "lrange", "llen", "lindex", "lpos",
    "smembers", "sismember", "smismember", "scard", "sscan", "srandmember", "sinter", "sunion", "sdiff", "sintercard",
    "zrange", "zrevrange", "zrangebyscore", "zrevrangebyscore", "zrangebylex", "zscore", "zmscore", "zcard", "zcount", "zrank", "zrevrank", "zscan", "zlexcount", "zrandmember",
    "xrange", "xrevrange", "xlen", "xinfo", "xpending", "xread",
    "bitcount", "getbit", "bitpos", "pfcount", "geopos", "geodist", "geohash", "geosearch",
    "info", "ping", "echo", "time", "lastsave", "role", "command", "client", "config", "slowlog", "latency", "lolwut", "pubsub", "json.get", "json.type", "ft.search", "ft.info",
];

/// Split a command line into arguments: spaces separate, `"…"` / `'…'` quote,
/// `\` escapes inside double quotes (like redis-cli).
pub fn split_args(line: &str) -> Result<Vec<String>, String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if c == '\\' => match chars.next() {
                Some('n') => cur.push('\n'),
                Some('t') => cur.push('\t'),
                Some('r') => cur.push('\r'),
                Some(x) => cur.push(x),
                None => return Err("a \\ at the end of the line".into()),
            },
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            None => {
                cur.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err("a quote is not closed".into());
    }
    if started {
        out.push(cur);
    }
    Ok(out)
}

fn bulk_text(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        // Binary: shown as hex.
        Err(_) => format!("0x{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()),
    }
}

/// A reply as one cell's text (nested replies as JSON).
fn cell(v: &Value) -> Option<String> {
    Some(match v {
        Value::Nil => return None,
        Value::Simple(s) | Value::BigNumber(s) | Value::Verbatim(_, s) => s.clone(),
        Value::Error(e) => format!("(error) {e}"),
        Value::Int(n) => n.to_string(),
        Value::Bulk(b) => bulk_text(b),
        Value::Double(d) => d.to_string(),
        Value::Bool(b) => b.to_string(),
        other => json(other).to_string(),
    })
}

fn json(v: &Value) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        Value::Nil => J::Null,
        Value::Int(n) => J::from(*n),
        Value::Double(d) => serde_json::Number::from_f64(*d).map(J::Number).unwrap_or(J::Null),
        Value::Bool(b) => J::Bool(*b),
        Value::Array(a) | Value::Set(a) | Value::Push(a) => J::Array(a.iter().map(json).collect()),
        Value::Map(m) => J::Object(m.iter().map(|(k, v)| (cell(k).unwrap_or_default(), json(v))).collect()),
        other => cell(other).map(J::String).unwrap_or(J::Null),
    }
}

/// The reply of `args` as a grid.
pub fn grid(args: &[String], v: Value) -> Result<ResultSet, String> {
    let cmd = args.first().map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let has = |w: &str| args.iter().any(|a| a.eq_ignore_ascii_case(w));
    let two = |a: &[String], b: &str| ResultSet { columns: vec![a[0].clone(), b.to_string()], ..Default::default() };
    let mut rs = match v {
        Value::Error(e) => return Err(e),
        Value::Map(m) => {
            let mut rs = two(&["field".into()], "value");
            rs.rows = m.iter().map(|(k, v)| vec![cell(k), cell(v)]).collect();
            rs
        }
        Value::Array(a) | Value::Set(a) => {
            let pairs = matches!(cmd.as_str(), "hgetall" | "config") || (cmd.starts_with('z') && has("withscores"));
            if cmd == "xrange" || cmd == "xrevrange" {
                // Entries: [id, [field, value, …]].
                let mut rs = two(&["id".into()], "fields");
                rs.rows = a
                    .iter()
                    .map(|e| match e {
                        Value::Array(p) if p.len() == 2 => {
                            let fields = match &p[1] {
                                Value::Array(f) => serde_json::Value::Object(f.chunks(2).map(|kv| (cell(&kv[0]).unwrap_or_default(), kv.get(1).map(json).unwrap_or_default())).collect()),
                                other => json(other),
                            };
                            vec![cell(&p[0]), Some(fields.to_string())]
                        }
                        other => vec![None, cell(other)],
                    })
                    .collect();
                rs
            } else if pairs && a.len() % 2 == 0 && a.iter().all(|x| !matches!(x, Value::Array(_))) {
                let mut rs = two(&[if cmd.starts_with('z') { "member".into() } else { "field".into() }], if cmd.starts_with('z') { "score" } else { "value" });
                rs.rows = a.chunks(2).map(|kv| vec![cell(&kv[0]), cell(&kv[1])]).collect();
                rs
            } else if cmd.starts_with('z') && a.iter().all(|x| matches!(x, Value::Array(p) if p.len() == 2)) {
                // RESP3 ZRANGE … WITHSCORES: [[member, score], …].
                let mut rs = two(&["member".into()], "score");
                rs.rows = a.iter().map(|x| if let Value::Array(p) = x { vec![cell(&p[0]), cell(&p[1])] } else { vec![] }).collect();
                rs
            } else {
                let mut rs = two(&["#".into()], "value");
                rs.rows = a.iter().enumerate().map(|(i, x)| vec![Some((i + 1).to_string()), cell(x)]).collect();
                rs
            }
        }
        other => ResultSet { columns: vec!["value".into()], rows: vec![vec![cell(&other)]], ..Default::default() },
    };
    rs.sql = args.join(" ");
    Ok(rs)
}

impl Redis {
    pub fn connect(cfg: &ConnConfig) -> Result<Self, String> {
        let mut o = Options::tcp(cfg.host.trim(), if cfg.port == 0 { 6379 } else { cfg.port });
        let pw = cfg.resolved_password();
        if !pw.is_empty() {
            let user = cfg.user.trim();
            o = o.auth((!user.is_empty()).then_some(user), &pw);
        }
        let db = cfg.database.trim();
        if !db.is_empty() {
            o = o.database(db.parse().map_err(|_| format!("database must be a number (0–15), not {db}"))?);
        }
        o = o.client_name("kernway-studio").command_timeout(std::time::Duration::from_secs(30));
        let conn = block_on(Connection::open(&o))?.map_err(|e| e.to_string())?;
        Ok(Self { conn })
    }

    fn run(&mut self, args: &[String]) -> Result<Value, String> {
        let a: Vec<&[u8]> = args.iter().map(|s| s.as_bytes()).collect();
        block_on(self.conn.command(&a))?.map_err(|e| e.to_string())
    }
}

/// The command showing a key of `kind` (navigator double-click).
pub fn view_command(key: &str, kind: &str) -> String {
    let k = if key.contains(char::is_whitespace) || key.contains('"') || key.is_empty() { format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\"")) } else { key.to_string() };
    match kind {
        "hash" => format!("HGETALL {k}"),
        "list" => format!("LRANGE {k} 0 999"),
        "set" => format!("SMEMBERS {k}"),
        "zset" => format!("ZRANGE {k} 0 999 WITHSCORES"),
        "stream" => format!("XRANGE {k} - + COUNT 1000"),
        "ReJSON-RL" | "json" => format!("JSON.GET {k}"),
        _ => format!("GET {k}"),
    }
}

impl Driver for Redis {
    fn query(&mut self, sql: &str, max_rows: usize) -> Result<ResultSet, String> {
        let args = split_args(sql.trim().trim_end_matches(';'))?;
        if args.is_empty() {
            return Err("type a Redis command, e.g. GET key".into());
        }
        let v = self.run(&args)?;
        let mut rs = grid(&args, v)?;
        if rs.rows.len() > max_rows {
            rs.rows.truncate(max_rows);
            rs.truncated = true;
        }
        Ok(rs)
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>, String> {
        Ok(vec![])
    }

    fn columns(&mut self, _t: &TableInfo) -> Result<Vec<ColumnInfo>, String> {
        Ok(vec![])
    }

    /// Keys (SCAN, at most 10 000) with their types — the navigator's tree.
    fn objects(&mut self) -> Result<Vec<ObjectInfo>, String> {
        let mut keys: Vec<String> = vec![];
        let mut cursor = 0u64;
        loop {
            let page = block_on(self.conn.scan(cursor, None, Some(1000)))?.map_err(|e| e.to_string())?;
            keys.extend(page.items);
            cursor = page.cursor;
            if cursor == 0 || keys.len() >= 10_000 {
                break;
            }
        }
        keys.sort();
        keys.dedup();
        keys.truncate(10_000);
        // TYPE of each key, pipelined.
        let cmds: Vec<Vec<Vec<u8>>> = keys.iter().map(|k| vec![b"TYPE".to_vec(), k.as_bytes().to_vec()]).collect();
        let mut out = vec![];
        for (chunk_keys, chunk) in keys.chunks(500).zip(cmds.chunks(500)) {
            let types = block_on(self.conn.pipeline(chunk))?.map_err(|e| e.to_string())?;
            for (k, t) in chunk_keys.iter().zip(types) {
                let kind = t.ok().and_then(|v| cell(&v)).unwrap_or_else(|| "string".into());
                out.push(ObjectInfo { name: k.clone(), kind, valid: true });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines_and_grids() {
        assert_eq!(split_args(r#"HSET "user:1 x" name "Trần \"A\"" age 3"#).unwrap(), ["HSET", "user:1 x", "name", "Trần \"A\"", "age", "3"]);
        assert_eq!(split_args("SET k ''").unwrap(), ["SET", "k", ""]);
        assert!(split_args("GET \"x").is_err());
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let rs = grid(&a(&["HGETALL", "u"]), Value::Array(vec![Value::Bulk(b"name".to_vec()), Value::Bulk(b"Ann".to_vec())])).unwrap();
        assert_eq!((rs.columns.clone(), rs.rows.clone()), (a(&["field", "value"]), vec![vec![Some("name".into()), Some("Ann".into())]]));
        let rs = grid(&a(&["LRANGE", "l", "0", "-1"]), Value::Array(vec![Value::Bulk(b"x".to_vec()), Value::Nil])).unwrap();
        assert_eq!(rs.rows, vec![vec![Some("1".into()), Some("x".into())], vec![Some("2".into()), None]]);
        let rs = grid(&a(&["GET", "bin"]), Value::Bulk(vec![0xff, 0x00])).unwrap();
        assert_eq!(rs.rows[0][0].as_deref(), Some("0xff00"), "binary as hex");
        assert!(grid(&a(&["GET"]), Value::Error("ERR wrong number of arguments".into())).is_err());
        assert_eq!(view_command("a b", "hash"), "HGETALL \"a b\"");
        assert!(!super::super::is_write("HGETALL user:1") && super::super::is_write("HSET user:1 a b") && super::super::is_write("FLUSHALL"));
    }
}
