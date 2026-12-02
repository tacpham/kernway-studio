//! The SQL simulator against real databases: the sample in `samples/sql-debug`
//! is installed, then stepped through on Oracle and MySQL — and the tables
//! are checked to be **unchanged** afterwards (nothing but reads may run).
//!
//! Needs the databases (skipped otherwise):
//! ```text
//! KERNWAY_ORACLE_URL=oracle://kernway:kernway_pw@127.0.0.1:1521/FREEPDB1
//! KERNWAY_MYSQL_URL=mysql://kernway:kernway_pw@127.0.0.1:3307/kernway_test
//! ```
//! (`docker run gvenzl/oracle-free:23-slim` / `mysql:8.0`, as the framework's CI does.)

use kernway::db::{self, ConnConfig, Driver, Kind};
use kernway::sqlsim::engine::{Bp, Control, Event, Loc, Outcome, Resume, Sim};
use kernway::sqlsim::lex::Dialect;
use kernway::sqlsim::value::V;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Tests sharing a database's sample schema run one at a time.
static ORACLE: std::sync::Mutex<()> = std::sync::Mutex::new(());
static MYSQL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn conn_from_url(url: &str, kind: Kind) -> ConnConfig {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (creds, host) = rest.rsplit_once('@').expect("user@host");
    let (user, password) = creds.split_once(':').unwrap_or((creds, ""));
    let (hostport, database) = host.split_once('/').unwrap_or((host, ""));
    let (h, port) = hostport.rsplit_once(':').map(|(h, p)| (h, p.parse().unwrap())).unwrap_or((hostport, kind.default_port()));
    ConnConfig { name: format!("{}-live", kind.id()), kind, host: h.into(), port, database: database.into(), user: user.into(), password: password.into(), read_only: false, auto_commit: true, ..Default::default() }
}

fn sample(p: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/sql-debug").join(p)
}

/// Install sample files with the studio's own script runner.
fn install(drv: &mut dyn Driver, files: &[&str], d: Dialect) {
    for f in files {
        let text = std::fs::read_to_string(sample(f)).unwrap();
        for s in db::split_script(&text, d) {
            if let Err(e) = drv.query(&s.text, 10) {
                panic!("{f} line {}: {e}\n{}", s.line, s.text);
            }
        }
    }
}

fn scalar(drv: &mut dyn Driver, sql: &str) -> String {
    drv.query(sql, 1).unwrap().rows[0][0].clone().unwrap_or_default()
}

/// Each pause: the line and the frame names (outermost first).
type Pauses = Rc<RefCell<Vec<(u32, Vec<String>)>>>;

/// Records pauses (with the frame stack) and events.
#[derive(Default, Clone)]
struct Log {
    pauses: Pauses,
    events: Rc<RefCell<Vec<Event>>>,
    watch: Rc<RefCell<Vec<String>>>,
}

struct Rec {
    log: Log,
    resume: Resume,
    bp: Option<(u32, Bp)>,
    watch: Option<String>,
}

impl Control for Rec {
    fn breakpoint(&mut self, loc: &Loc) -> Bp {
        match &self.bp {
            Some((l, b)) if *l == loc.line && loc.path.as_ref().is_some_and(|p| p.ends_with("order_pkg.pkb")) => b.clone(),
            _ => Bp::No,
        }
    }
    fn pause(&mut self, _r: &str, sim: &mut Sim) -> Resume {
        self.log.pauses.borrow_mut().push((sim.loc().line, sim.frames.iter().map(|f| f.name.clone()).collect()));
        if let Some(w) = &self.watch {
            self.log.watch.borrow_mut().push(sim.evaluate(w).map(|v| v.display()).unwrap_or_else(|e| e));
        }
        self.resume
    }
    fn event(&mut self, e: Event) {
        self.log.events.borrow_mut().push(e);
    }
}

#[allow(clippy::too_many_arguments)] // a test helper: every knob of one simulated run
fn simulate(cfg: &ConnConfig, cache: &Path, source: &str, program: &str, args: &[&str], resume: Resume, bp: Option<(u32, Bp)>, watch: Option<&str>) -> (Outcome, Log) {
    let log = Log::default();
    let db = kernway::sqlsim::db::open_cfg(cfg, Some(cache.to_path_buf())).expect("connect");
    let mut sim = Sim::new(db, Box::new(Rec { log: log.clone(), resume, bp, watch: watch.map(str::to_string) }));
    sim.stop_on_entry(resume != Resume::Continue);
    let path = sample(source);
    sim.load(source, Some(path.clone()), std::fs::read_to_string(&path).unwrap()).unwrap();
    let a: Vec<(Option<String>, String)> = args.iter().map(|a| (None, a.to_string())).collect();
    (sim.run(program, &a), log)
}

fn writes(log: &Log) -> Vec<(String, Option<usize>)> {
    log.events.borrow().iter().filter_map(|e| if let Event::Write { table, count, .. } = e { Some((table.clone(), *count)) } else { None }).collect()
}

fn outputs(log: &Log) -> Vec<String> {
    log.events.borrow().iter().filter_map(|e| if let Event::Output { text, .. } = e { Some(text.clone()) } else { None }).collect()
}

#[test]
fn oracle_package_is_simulated_without_writing() {
    let _g = ORACLE.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(url) = std::env::var("KERNWAY_ORACLE_URL") else {
        eprintln!("skip: KERNWAY_ORACLE_URL not set");
        return;
    };
    let cfg = conn_from_url(&url, Kind::Oracle);
    let mut drv = db::oracle::Oracle::connect(&cfg).expect("connect");
    install(&mut drv, &["oracle/01_schema.sql", "oracle/02_audit_pkg.sql", "oracle/order_pkg.pks", "oracle/order_pkg.pkb"], Dialect::Oracle);
    // A real order to cancel (setup, not simulation).
    drv.query("INSERT INTO orders (id, customer_id, status, total) VALUES (900, 2, 'NEW', 79)", 1).unwrap();
    drv.query("INSERT INTO order_lines VALUES (900, 11, 1, 79)", 1).unwrap();
    drv.query("INSERT INTO order_lines VALUES (900, 12, 2, 4.25)", 1).unwrap();
    drv.query("COMMIT", 1).unwrap();
    let before = |drv: &mut dyn Driver| (scalar(drv, "SELECT COUNT(*) FROM orders"), scalar(drv, "SELECT COUNT(*) FROM cart"), scalar(drv, "SELECT qty FROM stock WHERE product_id = 10"), scalar(drv, "SELECT COUNT(*) FROM shop_audit"));
    let snapshot = before(&mut drv);
    assert_eq!(snapshot, ("1".into(), "4".into(), "40".into(), "1".into()));
    let cache = std::env::temp_dir().join(format!("kw-sim-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);

    // 1. The happy path, stepping into everything.
    let (out, log) = simulate(&cfg, &cache, "oracle/order_pkg.pkb", "ORDER_PKG.PLACE_ORDER", &["1", "NULL"], Resume::StepIn, None, None);
    assert_eq!(out.error, None, "{:#?}", log.events.borrow());
    assert_eq!(out.out_params, [("P_ORDER_ID".to_string(), V::num(1001))]);
    let frames: Vec<String> = log.pauses.borrow().iter().filter_map(|(_, f)| f.last().cloned()).collect();
    for f in ["ORDER_PKG.PLACE_ORDER", "ORDER_PKG.CART_TOTAL", "ORDER_PKG.DISCOUNT", "AUDIT_PKG.LOG_EVENT"] {
        assert!(frames.iter().any(|x| x == f), "stepped into {f}: {frames:?}");
    }
    // AUDIT_PKG's source came from the database into the cache folder.
    // Named after the schema that owns it: the connection's user.
    let cached = cache.join("oracle-live").join(format!("{}.AUDIT_PKG.pkb", cfg.user.to_ascii_uppercase()));
    assert!(std::fs::read_to_string(&cached).unwrap().contains("PROCEDURE log_event"), "{cached:?}");
    let w = writes(&log);
    assert_eq!(
        w,
        [
            ("ORDERS".to_string(), Some(1)),
            ("ORDER_LINES".into(), Some(1)),
            ("STOCK".into(), Some(1)),
            ("ORDER_LINES".into(), Some(1)),
            ("STOCK".into(), Some(1)),
            ("ORDER_LINES".into(), Some(1)),
            ("STOCK".into(), Some(1)),
            ("CART".into(), Some(3)),
            ("SHOP_AUDIT".into(), Some(1)),
        ]
    );
    let ev = log.events.borrow();
    let Some(Event::Write { triggers, rows, .. }) = ev.iter().find(|e| matches!(e, Event::Write { table, .. } if table == "ORDERS")) else { panic!() };
    assert_eq!(triggers, &["ORDERS_AUDIT".to_string()]);
    assert_eq!(rows.rows[0], [V::num(1001), V::num(1), V::Str("NEW".into()), V::Num("115.87".into())]);
    let Some(Event::Write { rows, .. }) = ev.iter().find(|e| matches!(e, Event::Write { table, .. } if table == "STOCK")) else { panic!() };
    let new_qty = rows.columns.iter().position(|c| c == "→QTY").unwrap();
    assert_eq!(rows.rows[0][new_qty], V::num(38), "40 - 2 coffee bags");
    drop(ev);
    assert_eq!(outputs(&log), ["order 1001: 115.87"]);
    assert!(log.events.borrow().iter().any(|e| matches!(e, Event::Commit { writes: 9, .. })));

    // 2. Errors: blocked, not enough stock (after the simulated INSERT), unknown customer.
    let (out, _) = simulate(&cfg, &cache, "oracle/order_pkg.pkb", "order_pkg.place_order", &["3", "NULL"], Resume::Continue, None, None);
    assert_eq!(out.error.as_deref(), Some("unhandled exception ORA-20001: ORA-20001: customer 3 is BLOCKED"));
    let (out, log) = simulate(&cfg, &cache, "oracle/order_pkg.pkb", "order_pkg.place_order", &["2", "NULL"], Resume::Continue, None, None);
    assert_eq!(out.error.as_deref(), Some("unhandled exception ORA-20003: ORA-20003: not enough Grinder: 1 left"));
    assert_eq!(writes(&log), [("ORDERS".to_string(), Some(1))]);
    let (out, _) = simulate(&cfg, &cache, "oracle/order_pkg.pkb", "order_pkg.place_order", &["99", "NULL"], Resume::Continue, None, None);
    assert_eq!(out.error.as_deref(), Some("unhandled exception ORA-20004: ORA-20004: no customer 99"));

    // 3. Explicit cursor + MERGE.
    let (out, log) = simulate(&cfg, &cache, "oracle/order_pkg.pkb", "order_pkg.cancel_order", &["900"], Resume::Continue, None, None);
    assert_eq!(out.error, None);
    // Each MERGE previewed with the rows it would merge (one per line).
    assert_eq!(writes(&log), [("STOCK".to_string(), Some(1)), ("STOCK".into(), Some(1)), ("ORDERS".into(), Some(1))]);
    assert_eq!(outputs(&log), ["2 line(s) returned to stock"]);

    // 4. A conditional breakpoint in cart_total's loop, with a watch.
    let line = std::fs::read_to_string(sample("oracle/order_pkg.pkb")).unwrap().lines().position(|l| l.contains("v_total := v_total + r.qty")).unwrap() as u32 + 1;
    let (out, log) = simulate(&cfg, &cache, "oracle/order_pkg.pkb", "ORDER_PKG.CART_TOTAL", &["1"], Resume::Continue, Some((line, Bp::When("r.qty > 1".into()))), Some("v_total"));
    assert_eq!(out.error, None);
    assert_eq!(out.returned, Some(V::Num("128.75".into())));
    assert_eq!(*log.watch.borrow(), ["0", "116"], "paused for qty 2 (before) and qty 3 (after 37 + 79)");

    // Nothing was written by any simulation.
    assert_eq!(before(&mut drv), snapshot);

    // The Database window's routine list and source.
    let r = drv.routines().unwrap();
    assert!(r.iter().any(|r| r.name == "ORDER_PKG" && r.kind == "package" && r.valid), "{r:?}");
    let src = drv.routine_source("ORDER_PKG", "package").unwrap();
    assert!(src.contains("CREATE OR REPLACE PACKAGE BODY order_pkg"), "{src}");
    // Compile errors come back with their lines.
    let e = drv.query("CREATE OR REPLACE PROCEDURE kw_broken IS\nBEGIN\n  undefined_thing;\nEND;", 1).unwrap_err();
    assert!(e.contains("PROCEDURE KW_BROKEN compiled with errors") && e.contains("line 3"), "{e}");
    let _ = drv.query("DROP PROCEDURE kw_broken", 1);
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn mysql_procedure_is_simulated_without_writing() {
    let _g = MYSQL.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(url) = std::env::var("KERNWAY_MYSQL_URL") else {
        eprintln!("skip: KERNWAY_MYSQL_URL not set");
        return;
    };
    let cfg = conn_from_url(&url, Kind::MySql);
    let mut drv = db::mysql::MySql::connect(&cfg).expect("connect");
    install(&mut drv, &["mysql/shop.sql"], Dialect::MySql);
    let snapshot = (scalar(&mut drv, "SELECT qty FROM shop_stock WHERE product_id = 10"), scalar(&mut drv, "SELECT status FROM shop_orders WHERE id = 1"));
    let cache = std::env::temp_dir().join(format!("kw-sim-cache-my-{}", std::process::id()));

    let (out, log) = simulate(&cfg, &cache, "mysql/shop.sql", "ship_order", &["1", "@shipped"], Resume::StepIn, None, None);
    assert_eq!(out.error, None, "{:#?}", log.events.borrow());
    assert_eq!(out.out_params, [("P_SHIPPED".to_string(), V::num(2))]);
    assert_eq!(writes(&log), [("shop_stock".to_string(), Some(1)), ("shop_stock".into(), Some(1)), ("shop_orders".into(), Some(1))]);
    let out_text = outputs(&log).join("\n");
    assert!(out_text.contains("order 1 shipped, total 49.75"), "{out_text}");

    for (order, msg) in [("2", "order already shipped"), ("3", "not enough stock"), ("99", "no such order")] {
        let (out, _) = simulate(&cfg, &cache, "mysql/shop.sql", "ship_order", &[order, "@s"], Resume::Continue, None, None);
        assert_eq!(out.error.as_deref(), Some(format!("unhandled exception SQLEXCEPTION: {msg}").as_str()), "order {order}");
    }
    assert_eq!((scalar(&mut drv, "SELECT qty FROM shop_stock WHERE product_id = 10"), scalar(&mut drv, "SELECT status FROM shop_orders WHERE id = 1")), snapshot);
    let r = drv.routines().unwrap();
    assert!(r.iter().any(|r| r.name == "ship_order" && r.kind == "procedure"), "{r:?}");
    assert!(drv.routine_source("ship_order", "procedure").unwrap().contains("CREATE DEFINER"));
    let _ = std::fs::remove_dir_all(&cache);
}

/// The SQL editor's database features on Oracle: manual commit (a second
/// session does not see the change until Commit; Rollback undoes it),
/// EXPLAIN PLAN, compile errors with lines, the object list.
#[test]
fn oracle_editor_features() {
    let _g = ORACLE.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(url) = std::env::var("KERNWAY_ORACLE_URL") else {
        eprintln!("skip: KERNWAY_ORACLE_URL not set");
        return;
    };
    let cfg = conn_from_url(&url, Kind::Oracle);
    let mut a = db::oracle::Oracle::connect(&cfg).expect("connect");
    let mut b = db::oracle::Oracle::connect(&cfg).expect("connect");
    let _ = a.query("DROP TABLE kw_tx PURGE", 1);
    a.query("CREATE TABLE kw_tx (id NUMBER PRIMARY KEY, v VARCHAR2(10))", 1).unwrap();
    // Manual commit: invisible to another session until committed.
    a.set_auto_commit(false).unwrap();
    assert_eq!(a.query("INSERT INTO kw_tx VALUES (1, 'a')", 1).unwrap().affected, Some(1));
    assert_eq!(scalar(&mut b, "SELECT COUNT(*) FROM kw_tx"), "0", "not committed yet");
    a.commit().unwrap();
    assert_eq!(scalar(&mut b, "SELECT COUNT(*) FROM kw_tx"), "1", "committed");
    a.query("UPDATE kw_tx SET v = 'b'", 1).unwrap();
    a.rollback().unwrap();
    assert_eq!(scalar(&mut b, "SELECT v FROM kw_tx"), "a", "rolled back");
    // Auto-commit: visible at once.
    a.set_auto_commit(true).unwrap();
    a.query("UPDATE kw_tx SET v = 'c'", 1).unwrap();
    assert_eq!(scalar(&mut b, "SELECT v FROM kw_tx"), "c");
    // EXPLAIN PLAN: not run, plan text and steps; a full scan is pointed out.
    let p = a.explain("SELECT * FROM kw_tx WHERE v = 'x'").unwrap();
    assert!(p.text.contains("KW_TX"), "{}", p.text);
    assert!(p.steps.rows.iter().any(|r| r[1].as_deref().unwrap_or("").contains("TABLE ACCESS")), "{:?}", p.steps.rows);
    assert!(p.hints.iter().any(|h| h.contains("Full scan of KW_TX")), "{:?}", p.hints);
    let p = a.explain("UPDATE kw_tx SET v = 'z' WHERE id = 1").unwrap();
    assert!(p.text.contains("UPDATE"), "DML is explained, not run");
    assert_eq!(scalar(&mut b, "SELECT v FROM kw_tx"), "c");
    // Compile: errors with their lines.
    a.query("CREATE OR REPLACE PACKAGE kw_pk AS PROCEDURE p; END;", 1).unwrap();
    let e = a.query("CREATE OR REPLACE PACKAGE BODY kw_pk AS\n  PROCEDURE p IS\n  BEGIN\n    no_such_thing;\n  END;\nEND;", 1).unwrap_err();
    assert!(e.contains("PACKAGE BODY KW_PK compiled with errors") && e.contains("line 4, col"), "{e}");
    let errs = a.compile("KW_PK", "package").unwrap();
    assert!(errs.iter().any(|x| x.part == "PACKAGE BODY" && x.line == 4), "{errs:?}");
    let objs = a.objects().unwrap();
    assert!(objs.iter().any(|o| o.name == "KW_PK" && o.kind == "package" && !o.valid), "invalid package listed");
    assert!(objs.iter().any(|o| o.name == "KW_TX" && o.kind == "table"));
    let src = a.routine_source("KW_PK", "package spec").unwrap();
    assert!(src.contains("PACKAGE kw_pk") && !src.contains("BODY"), "{src}");
    a.query("DROP PACKAGE kw_pk", 1).unwrap();
    a.query("DROP TABLE kw_tx PURGE", 1).unwrap();
}

#[test]
fn mysql_editor_features() {
    let _g = MYSQL.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(url) = std::env::var("KERNWAY_MYSQL_URL") else {
        eprintln!("skip: KERNWAY_MYSQL_URL not set");
        return;
    };
    let cfg = conn_from_url(&url, Kind::MySql);
    let mut a = db::mysql::MySql::connect(&cfg).expect("connect");
    let mut b = db::mysql::MySql::connect(&cfg).expect("connect");
    a.query("DROP TABLE IF EXISTS kw_tx", 1).unwrap();
    a.query("CREATE TABLE kw_tx (id INT PRIMARY KEY, v VARCHAR(10)) ENGINE=InnoDB", 1).unwrap();
    a.set_auto_commit(false).unwrap();
    a.query("INSERT INTO kw_tx VALUES (1, 'a')", 1).unwrap();
    assert_eq!(scalar(&mut b, "SELECT COUNT(*) FROM kw_tx"), "0");
    a.commit().unwrap();
    assert_eq!(scalar(&mut b, "SELECT COUNT(*) FROM kw_tx"), "1");
    a.query("DELETE FROM kw_tx", 1).unwrap();
    a.rollback().unwrap();
    assert_eq!(scalar(&mut b, "SELECT COUNT(*) FROM kw_tx"), "1");
    a.set_auto_commit(true).unwrap();
    let p = a.explain("SELECT * FROM kw_tx WHERE v = 'x'").unwrap();
    assert!(p.text.contains("kw_tx"), "{}", p.text);
    assert!(p.hints.iter().any(|h| h.contains("Full scan of kw_tx")), "{:?}", p.hints);
    let before = a.stats().unwrap();
    assert!(!before.is_empty(), "session counters readable");
    let objs = a.objects().unwrap();
    assert!(objs.iter().any(|o| o.name == "kw_tx" && o.kind == "table"));
    a.query("DROP TABLE kw_tx", 1).unwrap();
}

/// Relations, dependencies and source search (navigator, diagram, Find Usages)
/// on the sample schema.
#[test]
fn oracle_relations_and_usages() {
    let _g = ORACLE.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(url) = std::env::var("KERNWAY_ORACLE_URL") else {
        eprintln!("skip: KERNWAY_ORACLE_URL not set");
        return;
    };
    let cfg = conn_from_url(&url, Kind::Oracle);
    let mut drv = db::oracle::Oracle::connect(&cfg).expect("connect");
    install(&mut drv, &["oracle/01_schema.sql", "oracle/02_audit_pkg.sql", "oracle/order_pkg.pks", "oracle/order_pkg.pkb"], Dialect::Oracle);
    let d = drv.table_details("orders").unwrap();
    assert_eq!(d.pk, ["ID"]);
    assert!(d.fks.iter().any(|f| f.ref_table == "CUSTOMERS" && f.columns == ["CUSTOMER_ID"] && f.ref_columns == ["ID"]), "{:?}", d.fks);
    assert!(d.referenced_by.iter().any(|f| f.table == "ORDER_LINES" && f.columns == ["ORDER_ID"]), "{:?}", d.referenced_by);
    assert!(d.indexes.iter().any(|x| x.unique && x.columns == ["ID"]), "{:?}", d.indexes);
    let all = drv.schema_fks().unwrap();
    assert!(all.iter().any(|f| f.table == "CART" && f.ref_table == "PRODUCTS"), "{all:?}");
    // ORDER_PKG uses AUDIT_PKG and tables; AUDIT_PKG is used by ORDER_PKG.
    let deps = drv.dependencies("ORDER_PKG", "package").unwrap();
    assert!(deps.uses.iter().any(|o| o.name == "AUDIT_PKG"), "{:?}", deps.uses);
    assert!(deps.uses.iter().any(|o| o.name == "ORDERS" && o.kind == "table"), "{:?}", deps.uses);
    let deps = drv.dependencies("AUDIT_PKG", "package").unwrap();
    assert!(deps.used_by.iter().any(|o| o.name == "ORDER_PKG" && o.kind == "package body"), "{:?}", deps.used_by);
    let hits = drv.find_in_source("audit_pkg").unwrap();
    assert!(hits.iter().any(|h| h.name == "ORDER_PKG" && h.kind == "package body" && h.text.contains("audit_pkg.log_event")), "{hits:?}");
    // Its line is the line of the body file kernway writes.
    let body = drv.routine_source("ORDER_PKG", "package body").unwrap();
    let h = hits.iter().find(|h| h.name == "ORDER_PKG").unwrap();
    assert!(body.lines().nth(h.line as usize - 1).unwrap().contains("audit_pkg.log_event"), "line {} maps to the file", h.line);
}

#[test]
fn mysql_relations_and_usages() {
    let _g = MYSQL.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(url) = std::env::var("KERNWAY_MYSQL_URL") else {
        eprintln!("skip: KERNWAY_MYSQL_URL not set");
        return;
    };
    let cfg = conn_from_url(&url, Kind::MySql);
    let mut drv = db::mysql::MySql::connect(&cfg).expect("connect");
    install(&mut drv, &["mysql/shop.sql"], Dialect::MySql);
    drv.query("DROP TABLE IF EXISTS kw_child", 1).unwrap();
    drv.query("CREATE TABLE kw_child (id INT PRIMARY KEY, order_id INT, CONSTRAINT kw_fk FOREIGN KEY (order_id) REFERENCES shop_orders (id))", 1).unwrap();
    let d = drv.table_details("shop_orders").unwrap();
    assert_eq!(d.pk, ["id"]);
    assert!(d.referenced_by.iter().any(|f| f.table == "kw_child" && f.columns == ["order_id"]), "{:?}", d.referenced_by);
    let c = drv.table_details("kw_child").unwrap();
    assert!(c.fks.iter().any(|f| f.ref_table == "shop_orders"), "{:?}", c.fks);
    // ship_order calls order_total (MySQL has no catalog: kernway reads the code).
    let deps = drv.dependencies("order_total", "function").unwrap();
    assert!(deps.used_by.iter().any(|o| o.name == "ship_order"), "{:?}", deps.used_by);
    let deps = drv.dependencies("ship_order", "procedure").unwrap();
    assert!(deps.uses.iter().any(|o| o.name == "order_total") && deps.uses.iter().any(|o| o.name == "shop_stock"), "{:?}", deps.uses);
    let hits = drv.find_in_source("order_total").unwrap();
    assert!(hits.iter().any(|h| h.name == "ship_order"), "{hits:?}");
    drv.query("DROP TABLE kw_child", 1).unwrap();
}
