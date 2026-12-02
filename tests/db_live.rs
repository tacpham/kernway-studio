//! SQL against real databases from samples/databases/compose.yaml
//! (`docker compose up -d mysql postgres`). Each test is skipped when its
//! database is not reachable.

use kernway::db::{ConnConfig, Kind, Reply, Session};
use std::time::Duration;

fn reachable(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_ok()
}

fn wait(s: &Session) -> Reply {
    s.rx.recv_timeout(Duration::from_secs(30)).expect("no reply")
}

#[test]
fn mysql_via_kernway_framework_driver() {
    if !reachable(33306) {
        return eprintln!("MySQL on 33306 not running — skipping (samples/databases: docker compose up -d mysql)");
    }
    let cfg = ConnConfig { name: "shop".into(), kind: Kind::MySql, host: "127.0.0.1".into(), port: 33306, database: "shop".into(), user: "shop".into(), password: "shop".into(), read_only: false, auto_commit: true, ..Default::default() };
    let s = Session::open(cfg.clone(), || {});
    assert!(matches!(wait(&s), Reply::Connected { .. }));
    s.query(1, "SELECT id, name, tier FROM customers ORDER BY id", 100).unwrap();
    let Reply::Result { result: Ok(rs), .. } = wait(&s) else { panic!() };
    assert_eq!(rs.columns, ["id", "name", "tier"]);
    assert_eq!(rs.rows.len(), 4);
    assert_eq!(rs.rows[0], [Some("1".into()), Some("Alice".into()), Some("gold".into())]);
    s.query(2, "SELECT * FROM products", 2).unwrap();
    let Reply::Result { result: Ok(rs), .. } = wait(&s) else { panic!() };
    assert!(rs.truncated && rs.rows.len() == 2, "max_rows applies");
    s.query(3, "SELECT * FROM no_such_table", 10).unwrap();
    let Reply::Result { result: Err(e), .. } = wait(&s) else { panic!() };
    assert!(e.contains("no_such_table"), "{e}");
    s.tables(4);
    let Reply::Tables { result: Ok(t), .. } = wait(&s) else { panic!() };
    assert_eq!(t.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["customers", "orders", "products"]);
    s.columns(5, t[1].clone());
    let Reply::Columns { result: Ok(c), .. } = wait(&s) else { panic!() };
    assert_eq!(c[0].name, "id");
    // Read-only connections refuse writes before they reach the server.
    let ro = Session::open(ConnConfig { read_only: true, ..cfg }, || {});
    let _ = wait(&ro);
    assert!(ro.query(6, "DELETE FROM orders", 10).is_err());
    assert!(ro.query(7, "SELECT 1", 10).is_ok());
}

#[test]
fn postgres_via_kernway_framework_driver() {
    if !reachable(35432) {
        return eprintln!("PostgreSQL on 35432 not running — skipping (samples/databases: docker compose up -d postgres)");
    }
    let cfg = ConnConfig { name: "shop-pg".into(), kind: Kind::Postgres, host: "127.0.0.1".into(), port: 35432, database: "shop".into(), user: "shop".into(), password: "shop".into(), read_only: false, auto_commit: true, ..Default::default() };
    let s = Session::open(cfg.clone(), || {});
    match wait(&s) {
        Reply::Connected { .. } => {}
        other => panic!("{other:?}"),
    }
    s.query(1, "SELECT o.id, c.name, o.status FROM orders o JOIN customers c ON c.id = o.customer_id ORDER BY o.id", 100).unwrap();
    let Reply::Result { result: Ok(rs), .. } = wait(&s) else { panic!() };
    assert_eq!(rs.columns, ["id", "name", "status"]);
    assert_eq!(rs.rows[1], [Some("1002".into()), Some("Bob".into()), Some("PAYMENT_DECLINED".into())]);
    s.query(2, "UPDATE products SET stock = stock WHERE sku LIKE 'K%'", 10).unwrap();
    let Reply::Result { result: Ok(rs), .. } = wait(&s) else { panic!() };
    assert_eq!(rs.affected, Some(1));
    s.query(3, "SELECT * FROM nope", 10).unwrap();
    let Reply::Result { result: Err(e), .. } = wait(&s) else { panic!() };
    assert!(e.contains("42P01") && e.contains("nope"), "{e}");
    s.query(4, "SELECT generate_series(1, 1000)", 10).unwrap();
    let Reply::Result { result: Ok(rs), .. } = wait(&s) else { panic!() };
    assert!(rs.truncated && rs.rows.len() == 10);
    s.tables(5);
    let Reply::Tables { result: Ok(t), .. } = wait(&s) else { panic!() };
    let names: Vec<&str> = t.iter().map(|t| t.name.as_str()).collect();
    assert!(["customers", "orders", "products"].iter().all(|n| names.contains(n)), "{names:?}");
    // Wrong password: a clean authentication error.
    let bad = Session::open(ConnConfig { password: "wrong".into(), ..cfg }, || {});
    let Reply::Failed(e) = wait(&bad) else { panic!("wrong password accepted") };
    assert!(e.contains("28P01") || e.to_lowercase().contains("password"), "{e}");
}

/// Redis (KERNWAY_REDIS_URL=redis://127.0.0.1:6380/9): commands, grids, the
/// key list by type, and read-only refusing writes but not reads.
#[test]
fn redis_console_keys_and_read_only() {
    let Ok(url) = std::env::var("KERNWAY_REDIS_URL") else { return eprintln!("KERNWAY_REDIS_URL not set — skipping") };
    let rest = url.trim_start_matches("redis://");
    let (hostport, db) = rest.split_once('/').unwrap_or((rest, "0"));
    let (host, port) = hostport.rsplit_once(':').unwrap();
    let cfg = ConnConfig { name: "cache".into(), kind: Kind::Redis, host: host.into(), port: port.parse().unwrap(), database: db.into(), auto_commit: true, ..Default::default() };
    let s = Session::open(cfg.clone(), || {});
    assert!(matches!(wait(&s), Reply::Connected { .. }));
    let id = std::cell::Cell::new(0u64);
    let run = |sql: &str| {
        id.set(id.get() + 1);
        s.query(id.get(), sql, 1000).unwrap();
        match wait(&s) {
            Reply::Result { result, .. } => result,
            other => panic!("{other:?}"),
        }
    };
    for c in ["DEL kwtest:s kwtest:h kwtest:l kwtest:z kwtest:x", "SET kwtest:s \"Trần Ánh\"", "HSET kwtest:h name Ann age 31", "RPUSH kwtest:l a b c", "ZADD kwtest:z 1 one 2 two", "XADD kwtest:x * k v"] {
        run(c).unwrap_or_else(|e| panic!("{c}: {e}"));
    }
    assert_eq!(run("GET kwtest:s").unwrap().rows, vec![vec![Some("Trần Ánh".into())]]);
    let h = run("HGETALL kwtest:h").unwrap();
    assert_eq!(h.columns, ["field", "value"]);
    assert_eq!(h.rows.len(), 2);
    assert_eq!(run("ZRANGE kwtest:z 0 -1 WITHSCORES").unwrap().rows, vec![vec![Some("one".into()), Some("1".into())], vec![Some("two".into()), Some("2".into())]]);
    assert_eq!(run("LRANGE kwtest:l 0 -1").unwrap().rows.len(), 3);
    assert_eq!(run("XRANGE kwtest:x - +").unwrap().columns, ["id", "fields"]);
    assert!(run("NOSUCHCMD").is_err());
    // The navigator's keys, with their types.
    id.set(id.get() + 1);
    s.send(kernway::db::Req::Objects { id: id.get() });
    let Reply::Objects { result: Ok(objs), .. } = wait(&s) else { panic!() };
    let kind = |k: &str| objs.iter().find(|o| o.name == k).map(|o| o.kind.clone());
    assert_eq!((kind("kwtest:h").as_deref(), kind("kwtest:z").as_deref(), kind("kwtest:x").as_deref()), (Some("hash"), Some("zset"), Some("stream")));
    // Read-only: reads pass, writes are refused before they reach the server.
    let ro = Session::open(ConnConfig { read_only: true, ..cfg }, || {});
    let _ = wait(&ro);
    assert!(ro.query(100, "HGETALL kwtest:h", 10).is_ok());
    assert!(ro.query(101, "SET kwtest:s x", 10).is_err());
    assert!(ro.query(102, "FLUSHALL", 10).is_err());
    run("DEL kwtest:s kwtest:h kwtest:l kwtest:z kwtest:x").unwrap();
}

/// MongoDB (KERNWAY_MONGO_URL=mongodb://user:pw@127.0.0.1:27100/kwtest_studio):
/// mongosh-style commands, collections in the navigator, read-only.
#[test]
fn mongodb_console_collections_and_read_only() {
    let Ok(url) = std::env::var("KERNWAY_MONGO_URL") else { return eprintln!("KERNWAY_MONGO_URL not set — skipping") };
    let rest = url.trim_start_matches("mongodb://");
    let (creds, rest) = rest.rsplit_once('@').unwrap();
    let (user, password) = creds.split_once(':').unwrap();
    let (hostport, db) = rest.split_once('/').unwrap();
    let (host, port) = hostport.rsplit_once(':').unwrap();
    let cfg = ConnConfig { name: "docs".into(), kind: Kind::MongoDb, host: host.into(), port: port.parse().unwrap(), database: db.into(), user: user.into(), password: password.into(), auto_commit: true, ..Default::default() };
    let s = Session::open(cfg.clone(), || {});
    match wait(&s) {
        Reply::Connected { .. } => {}
        other => panic!("{other:?}"),
    }
    let id = std::cell::Cell::new(0u64);
    let run = |sql: &str| {
        id.set(id.get() + 1);
        s.query(id.get(), sql, 1000).unwrap();
        match wait(&s) {
            Reply::Result { result, .. } => result,
            other => panic!("{other:?}"),
        }
    };
    let _ = run("db.kw_orders.drop()");
    let r = run("db.kw_orders.insertMany([{_id: 1, customer: 'Trần Ánh', status: 'NEW', total: NumberDecimal('120.50'), at: ISODate('2026-11-27T10:00:00Z'), items: [{sku: 'A', qty: 2}]}, {_id: 2, customer: 'Lê Bình', status: 'PAID', total: NumberDecimal('42')}, {_id: 3, customer: 'Ann', status: 'NEW', total: NumberDecimal('7.5')}])").unwrap();
    assert_eq!(r.affected, Some(3));
    let rs = run("db.kw_orders.find({status: 'NEW'}, {customer: 1, total: 1}).sort({total: -1}).limit(10)").unwrap();
    assert_eq!(rs.columns, ["_id", "customer", "total"]);
    assert_eq!(rs.rows, vec![vec![Some("1".into()), Some("Trần Ánh".into()), Some("120.50".into())], vec![Some("3".into()), Some("Ann".into()), Some("7.5".into())]]);
    let one = run("db.kw_orders.findOne({_id: 1})").unwrap();
    let items = one.columns.iter().position(|c| c == "items").unwrap();
    assert_eq!(one.rows[0][items].as_deref(), Some(r#"[{"sku":"A","qty":2}]"#), "nested values as JSON");
    assert_eq!(run("db.kw_orders.countDocuments({status: 'NEW'})").unwrap().rows, vec![vec![Some("2".into())]]);
    assert_eq!(run("db.kw_orders.distinct('status', {})").unwrap().rows.len(), 2);
    let agg = run("db.kw_orders.aggregate([{$group: {_id: '$status', n: {$sum: 1}}}, {$sort: {_id: 1}}])").unwrap();
    assert_eq!(agg.rows, vec![vec![Some("NEW".into()), Some("2".into())], vec![Some("PAID".into()), Some("1".into())]]);
    assert_eq!(run("db.kw_orders.updateOne({_id: 2}, {$set: {status: 'SHIPPED'}})").unwrap().affected, Some(1));
    assert_eq!(run("db.kw_orders.getIndexes()").unwrap().rows.len(), 1, "the _id index");
    assert!(run("db.kw_orders.find({$bad: 1})").is_err(), "server errors come back");
    // Multi-line commands and the raw command form.
    assert_eq!(run("db.runCommand({\n  count: 'kw_orders'\n})").unwrap().rows[0][0].as_deref(), Some("3"));
    // The navigator's collections.
    id.set(id.get() + 1);
    s.send(kernway::db::Req::Objects { id: id.get() });
    let Reply::Objects { result: Ok(objs), .. } = wait(&s) else { panic!() };
    assert!(objs.iter().any(|o| o.name == "kw_orders" && o.kind == "collection"), "{objs:?}");
    // Read-only: find passes, deleteMany is refused before it is sent.
    let ro = Session::open(ConnConfig { read_only: true, ..cfg }, || {});
    let _ = wait(&ro);
    assert!(ro.query(900, "db.kw_orders.find({})", 10).is_ok());
    assert!(ro.query(901, "db.kw_orders.deleteMany({})", 10).is_err());
    assert_eq!(run("db.kw_orders.deleteMany({status: 'NEW'})").unwrap().affected, Some(2));
    run("db.kw_orders.drop()").unwrap();
}
