//! Export / import round trips on real databases: a table with awkward values
//! is exported in every format, emptied, imported back — and must come back
//! cell for cell. The SQL format also recreates a dropped table from its DDL.
//!
//! KERNWAY_ORACLE_URL=oracle://kernway:kernway_pw@127.0.0.1:1521/FREEPDB1
//! KERNWAY_MYSQL_URL=mysql://kernway:kernway_pw@127.0.0.1:3307/kernway_test
//! (skipped when unset).

use kernway::db::export::Format;
use kernway::db::transfer::{self, ExportJob, ImportJob};
use kernway::db::{self, ConnConfig, Driver, Kind};
use kernway::sqlsim::lex::Dialect;
use std::path::PathBuf;

fn conn_from_url(url: &str, kind: Kind) -> ConnConfig {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (creds, host) = rest.rsplit_once('@').expect("user@host");
    let (user, password) = creds.split_once(':').unwrap_or((creds, ""));
    let (hostport, database) = host.split_once('/').unwrap_or((host, ""));
    let (h, port) = hostport.rsplit_once(':').map(|(h, p)| (h, p.parse().unwrap())).unwrap_or((hostport, kind.default_port()));
    ConnConfig { name: format!("{}-xfer", kind.id()), kind, host: h.into(), port, database: database.into(), user: user.into(), password: password.into(), read_only: false, auto_commit: true, ..Default::default() }
}

fn all(d: &mut dyn Driver, table: &str) -> Vec<Vec<Option<String>>> {
    d.query(&format!("SELECT * FROM {table} ORDER BY 1"), 100_000).unwrap().rows
}

fn round_trip(d: &mut dyn Driver, dialect: Dialect, table: &str, create: &str, inserts: &[&str]) {
    let _ = d.query(&format!("DROP TABLE {table}"), 1);
    d.query(create, 1).unwrap();
    for i in inserts {
        d.query(i, 1).unwrap_or_else(|e| panic!("{i}: {e}"));
    }
    let want = all(d, table);
    assert!(want.len() >= 3);
    let dir = std::env::temp_dir().join(format!("kw-xfer-{}-{dialect:?}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for f in [Format::Csv, Format::Tsv, Format::Json, Format::Jsonl, Format::Xml] {
        let job = ExportJob { tables: vec![table.into()], format: f, dir: dir.clone(), one_file: None, ddl: false, data: true, query: None, xsd: false , xslt: None};
        let out = transfer::export(d, dialect, &job, &|_, _| {}).unwrap();
        assert_eq!(out.tables, vec![(table.to_string(), want.len() as u64)], "{f:?}");
        let file: PathBuf = out.files[0].clone();
        // Empty the table, import the file back.
        let imp = ImportJob { table: table.into(), path: file.clone(), format: f, mapping: vec![], truncate: true, auto_commit: true, drop_tables: vec![], xslt: None };
        let r = transfer::import(d, dialect, &imp, &|_| {}).unwrap_or_else(|e| panic!("{f:?} import: {e}\n{}", std::fs::read_to_string(&file).unwrap()));
        assert_eq!(r.rows, want.len() as u64, "{f:?}");
        assert_eq!(all(d, table), want, "{f:?} round trip\n{}", std::fs::read_to_string(&file).unwrap());
    }
    // A table that cannot be exported is skipped, the others are not.
    let job = ExportJob { tables: vec!["NO_SUCH_TABLE_KW".into(), table.into()], format: Format::Csv, dir: dir.join("skip"), one_file: None, ddl: false, data: true, query: None, xsd: false , xslt: None};
    let out = transfer::export(d, dialect, &job, &|_, _| {}).unwrap();
    assert_eq!(out.tables, vec![(table.to_string(), want.len() as u64)]);
    assert_eq!(out.skipped.len(), 1, "{:?}", out.skipped);
    assert_eq!(std::fs::read_dir(dir.join("skip")).unwrap().count(), 1, "no file (nor temp file) left for the skipped table");
    // SQL: DDL + data in one script; the table is dropped and recreated from it.
    let job = ExportJob { tables: vec![table.into()], format: Format::SqlInsert, dir: dir.clone(), one_file: Some("all.sql".into()), ddl: true, data: true, query: None, xsd: false , xslt: None};
    let out = transfer::export(d, dialect, &job, &|_, _| {}).unwrap();
    let script = std::fs::read_to_string(&out.files[0]).unwrap();
    assert!(script.to_ascii_uppercase().contains("CREATE TABLE"), "{script}");
    d.query(&format!("DROP TABLE {table}"), 1).unwrap();
    let imp = ImportJob { table: table.into(), path: out.files[0].clone(), format: Format::SqlInsert, mapping: vec![], truncate: false, auto_commit: true, drop_tables: vec![], xslt: None };
    let r = transfer::import(d, dialect, &imp, &|_| {}).unwrap_or_else(|e| panic!("sql import: {e}\n{script}"));
    assert_eq!(r.statements, 1 + want.len() as u64, "CREATE + one INSERT per row");
    assert_eq!(all(d, table), want, "SQL round trip\n{script}");
    // A failing import changes nothing (one transaction).
    let bad = dir.join("bad.csv");
    let cols = d.query(&format!("SELECT * FROM {table} WHERE 1 = 0"), 1).unwrap().columns;
    // Row 2 has an id that is not a number: the whole import fails.
    std::fs::write(&bad, format!("{}\n999,ok\nnot-a-number,bad\n", cols[..2].join(","))).unwrap();
    let imp = ImportJob { table: table.into(), path: bad, format: Format::Csv, mapping: vec![], truncate: true, auto_commit: true, drop_tables: vec![], xslt: None };
    let e = transfer::import(d, dialect, &imp, &|_| {}).unwrap_err();
    assert!(e.contains("rows 1"), "the failing batch is named: {e}");
    assert_eq!(all(d, table), want, "rolled back: the DELETE and the inserted rows are undone");
    let _ = d.query(&format!("DROP TABLE {table}"), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A SELECT (a join with an expression) exported to CSV / JSON / XML + XSD —
/// every row, the XML valid against its schema — then a backup of two tables
/// (DDL + data, one script), the tables dropped, restored from the script;
/// restored again over existing tables: same rows, no duplicates.
fn query_export_and_backup_restore(d: &mut dyn Driver, dialect: Dialect, p: &str, c: &str, ty: [&str; 3]) {
    let [int, text, dec] = ty;
    let _ = d.query(&format!("DROP TABLE {c}"), 1);
    let _ = d.query(&format!("DROP TABLE {p}"), 1);
    d.query(&format!("CREATE TABLE {p} (id {int} PRIMARY KEY, name {text})"), 1).unwrap();
    // A table-level FOREIGN KEY (MySQL ignores a REFERENCES written on the column).
    d.query(&format!("CREATE TABLE {c} (id {int} PRIMARY KEY, p_id {int}, amount {dec}, note {text}, FOREIGN KEY (p_id) REFERENCES {p}(id))"), 1).unwrap();
    for (i, n) in [(1, "Ánh"), (2, "B & <C>")] {
        d.query(&format!("INSERT INTO {p} (id, name) VALUES ({i}, '{n}')"), 1).unwrap();
    }
    for (i, pid, a, note) in [(10, 1, "12.50", "'x'"), (11, 2, "-3.25", "NULL"), (12, 1, "0.00", "'a, \"b\"'")] {
        d.query(&format!("INSERT INTO {c} (id, p_id, amount, note) VALUES ({i}, {pid}, {a}, {note})"), 1).unwrap();
    }
    let q = format!("SELECT c.id, p.name, c.amount * 2 AS doubled FROM {c} c JOIN {p} p ON p.id = c.p_id ORDER BY c.id");
    let want = d.query(&q, 1000).unwrap().rows;
    assert_eq!(want.len(), 3);
    let dir = std::env::temp_dir().join(format!("kw-q-{}-{dialect:?}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for f in [Format::Csv, Format::Json, Format::Xml] {
        let job = ExportJob { tables: vec!["report".into()], format: f, dir: dir.clone(), one_file: None, ddl: false, data: true, query: Some(format!("{q};")), xsd: f == Format::Xml , xslt: None};
        let out = transfer::export(d, dialect, &job, &|_, _| {}).unwrap();
        assert_eq!(out.tables, vec![("report".to_string(), 3)], "{f:?}: {:?}", out.skipped);
        let file = dir.join(format!("report.{}", f.extension()));
        if f == Format::Xml {
            assert!(out.files.contains(&dir.join("report.xsd")), "the schema is written: {:?}", out.files);
        }
        let mut got: Vec<Vec<Option<String>>> = vec![];
        let mut cols = vec![];
        transfer::read_batches(&file, f, 100, &mut |c, r| {
            cols = c.to_vec();
            got.extend(r);
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{f:?}: {e}"));
        assert_eq!(cols.iter().map(|c| c.to_ascii_lowercase()).collect::<Vec<_>>(), ["id", "name", "doubled"], "{f:?}");
        assert_eq!(got.len(), 3, "{f:?}");
        for (g, w) in got.iter().zip(&want) {
            assert_eq!(g[1], w[1], "{f:?} text");
            let num = |v: &Option<String>| v.as_deref().and_then(|x| x.parse::<f64>().ok());
            assert_eq!((num(&g[0]), num(&g[2])), (num(&w[0]), num(&w[2])), "{f:?} numbers");
        }
    }
    // Backup: the two tables, DDL and data, one script (parents first).
    let job = ExportJob { tables: vec![c.into(), p.into()], format: Format::SqlInsert, dir: dir.clone(), one_file: Some("backup.sql".into()), ddl: true, data: true, query: None, xsd: false , xslt: None};
    let out = transfer::export(d, dialect, &job, &|_, _| {}).unwrap();
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    let script = std::fs::read_to_string(&out.files[0]).unwrap();
    let made = transfer::script_tables(&script, dialect);
    assert_eq!(made.iter().map(|t| t.to_ascii_lowercase()).collect::<Vec<_>>(), [p.to_ascii_lowercase(), c.to_ascii_lowercase()], "parents first:\n{}", script.chars().take(600).collect::<String>());
    let before = (all(d, p), all(d, c));
    let restore = |d: &mut dyn Driver| {
        let mut drop = made.clone();
        drop.reverse(); // children first
        let job = ImportJob { table: String::new(), path: out.files[0].clone(), format: Format::SqlInsert, mapping: vec![], truncate: false, auto_commit: true, drop_tables: drop, xslt: None };
        transfer::import(d, dialect, &job, &|_| {}).unwrap_or_else(|e| panic!("restore: {e}"));
    };
    d.query(&format!("DROP TABLE {c}"), 1).unwrap();
    d.query(&format!("DROP TABLE {p}"), 1).unwrap();
    restore(d);
    assert_eq!((all(d, p), all(d, c)), before, "restored into an empty schema");
    restore(d);
    assert_eq!((all(d, p), all(d, c)), before, "restored over the existing tables: no duplicates");
    let _ = d.query(&format!("DROP TABLE {c}"), 1);
    let _ = d.query(&format!("DROP TABLE {p}"), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oracle_export_import_round_trip() {
    let Ok(url) = std::env::var("KERNWAY_ORACLE_URL") else { return eprintln!("KERNWAY_ORACLE_URL not set — skipping") };
    let mut d = db::open(&conn_from_url(&url, Kind::Oracle)).unwrap();
    let long = "x".repeat(5000);
    round_trip(
        d.as_mut(),
        Dialect::Oracle,
        "KW_XFER",
        "CREATE TABLE KW_XFER (ID NUMBER PRIMARY KEY, NAME VARCHAR2(60), NOTE CLOB, PRICE NUMBER(30,2), CREATED DATE, TS TIMESTAMP(6), FLAG NUMBER(1))",
        &[
            "INSERT INTO KW_XFER VALUES (1, 'Trần Văn Ánh', 'line1' || CHR(10) || 'line2, \"quoted\"', 12.5, DATE '2026-11-27', TIMESTAMP '2026-11-27 10:11:12.345678', 1)",
            "INSERT INTO KW_XFER VALUES (2, NULL, NULL, 1234567890123456789012345678.10, NULL, NULL, 0)",
            "INSERT INTO KW_XFER VALUES (3, ' padded ', '<tag> & ''apos'' \\ back', -0.5, TO_DATE('2026-01-02 03:04:05', 'YYYY-MM-DD HH24:MI:SS'), TIMESTAMP '2026-01-02 03:04:05', NULL)",
            &format!("DECLARE v CLOB := RPAD('x', 32000, 'x'); BEGIN INSERT INTO KW_XFER (ID, NOTE) VALUES (4, SUBSTR(v, 1, {})); END;", long.len()),
        ],
    );
    query_export_and_backup_restore(d.as_mut(), Dialect::Oracle, "KW_BK_P", "KW_BK_C", ["NUMBER(10)", "VARCHAR2(40)", "NUMBER(10,2)"]);
}

#[test]
fn mysql_export_import_round_trip() {
    let Ok(url) = std::env::var("KERNWAY_MYSQL_URL") else { return eprintln!("KERNWAY_MYSQL_URL not set — skipping") };
    let mut d = db::open(&conn_from_url(&url, Kind::MySql)).unwrap();
    round_trip(
        d.as_mut(),
        Dialect::MySql,
        "kw_xfer",
        "CREATE TABLE kw_xfer (id INT PRIMARY KEY, name VARCHAR(60), note TEXT, price DECIMAL(30,2), created DATE, ts DATETIME(6), flag TINYINT(1))",
        &[
            "INSERT INTO kw_xfer VALUES (1, 'Trần Văn Ánh', 'line1\\nline2, \"quoted\"', 12.5, '2026-11-27', '2026-11-27 10:11:12.345678', 1)",
            "INSERT INTO kw_xfer VALUES (2, NULL, NULL, 1234567890123456789012345678.10, NULL, NULL, 0)",
            "INSERT INTO kw_xfer VALUES (3, ' padded ', '<tag> & ''apos'' \\\\ back', -0.5, '2026-01-02', '2026-01-02 03:04:05', NULL)",
            &format!("INSERT INTO kw_xfer (id, note) VALUES (4, REPEAT('x', {}))", 5000),
        ],
    );
    query_export_and_backup_restore(d.as_mut(), Dialect::MySql, "kw_bk_p", "kw_bk_c", ["INT", "VARCHAR(40)", "DECIMAL(10,2)"]);
}

/// Child before parent in the selection: the script still recreates both.
fn fk_order(d: &mut dyn Driver, dialect: Dialect, parent: &str, child: &str, int: &str) {
    let _ = d.query(&format!("DROP TABLE {child}"), 1);
    let _ = d.query(&format!("DROP TABLE {parent}"), 1);
    d.query(&format!("CREATE TABLE {parent} (id {int} PRIMARY KEY)"), 1).unwrap();
    d.query(&format!("CREATE TABLE {child} (id {int} PRIMARY KEY, p_id {int}, FOREIGN KEY (p_id) REFERENCES {parent} (id))"), 1).unwrap();
    d.query(&format!("INSERT INTO {parent} VALUES (1)"), 1).unwrap();
    d.query(&format!("INSERT INTO {child} VALUES (10, 1)"), 1).unwrap();
    let dir = std::env::temp_dir().join(format!("kw-fk-{}-{dialect:?}", std::process::id()));
    let job = ExportJob { tables: vec![child.into(), parent.into()], format: Format::SqlInsert, dir: dir.clone(), one_file: Some("s.sql".into()), ddl: true, data: true, query: None, xsd: false , xslt: None};
    let out = transfer::export(d, dialect, &job, &|_, _| {}).unwrap();
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    assert_eq!(out.tables[0].0.to_ascii_uppercase(), parent.to_ascii_uppercase(), "parent first: {:?}", out.tables);
    d.query(&format!("DROP TABLE {child}"), 1).unwrap();
    d.query(&format!("DROP TABLE {parent}"), 1).unwrap();
    let imp = ImportJob { table: parent.into(), path: out.files[0].clone(), format: Format::SqlInsert, mapping: vec![], truncate: false, auto_commit: true, drop_tables: vec![], xslt: None };
    transfer::import(d, dialect, &imp, &|_| {}).unwrap_or_else(|e| panic!("{e}\n{}", std::fs::read_to_string(&out.files[0]).unwrap()));
    assert_eq!(all(d, child), vec![vec![Some("10".into()), Some("1".into())]]);
    let _ = d.query(&format!("DROP TABLE {child}"), 1);
    let _ = d.query(&format!("DROP TABLE {parent}"), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oracle_script_recreates_parents_before_children() {
    let Ok(url) = std::env::var("KERNWAY_ORACLE_URL") else { return };
    let mut d = db::open(&conn_from_url(&url, Kind::Oracle)).unwrap();
    fk_order(d.as_mut(), Dialect::Oracle, "KW_FK_P", "KW_FK_C", "NUMBER");
}

#[test]
fn mysql_script_recreates_parents_before_children() {
    let Ok(url) = std::env::var("KERNWAY_MYSQL_URL") else { return };
    let mut d = db::open(&conn_from_url(&url, Kind::MySql)).unwrap();
    fk_order(d.as_mut(), Dialect::MySql, "kw_fk_p", "kw_fk_c", "INT");
}

#[test]
fn postgres_export_import_round_trip() {
    let Ok(url) = std::env::var("KERNWAY_POSTGRES_URL") else { return eprintln!("KERNWAY_POSTGRES_URL not set — skipping") };
    let mut d = db::open(&conn_from_url(&url, Kind::Postgres)).unwrap();
    round_trip(
        d.as_mut(),
        Dialect::Postgres,
        "kw_xfer",
        "CREATE TABLE kw_xfer (id INT PRIMARY KEY, name VARCHAR(60), note TEXT, price NUMERIC(30,2), created DATE, ts TIMESTAMP(6), flag BOOLEAN)",
        &[
            "INSERT INTO kw_xfer VALUES (1, 'Trần Văn Ánh', E'line1\\nline2, \"quoted\"', 12.5, '2026-11-27', '2026-11-27 10:11:12.345678', true)",
            "INSERT INTO kw_xfer VALUES (2, NULL, NULL, 1234567890123456789012345678.10, NULL, NULL, false)",
            "INSERT INTO kw_xfer VALUES (3, ' padded ', '<tag> & ''apos'' \\ back', -0.5, '2026-01-02', '2026-01-02 03:04:05', NULL)",
            "INSERT INTO kw_xfer (id, note) VALUES (4, repeat('x', 5000))",
        ],
    );
    fk_order(d.as_mut(), Dialect::Postgres, "kw_fk_p", "kw_fk_c", "INT");
    query_export_and_backup_restore(d.as_mut(), Dialect::Postgres, "kw_bk_p", "kw_bk_c", ["INT", "VARCHAR(40)", "NUMERIC(10,2)"]);
}

/// SQLite needs no server: always runs.
#[test]
fn sqlite_export_import_round_trip() {
    let file = std::env::temp_dir().join(format!("kw-xfer-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let cfg = ConnConfig { name: "lite".into(), kind: Kind::Sqlite, database: file.display().to_string(), auto_commit: true, ..Default::default() };
    let mut d = db::open(&cfg).unwrap();
    round_trip(
        d.as_mut(),
        Dialect::Sqlite,
        "kw_xfer",
        "CREATE TABLE kw_xfer (id INTEGER PRIMARY KEY, name TEXT, note TEXT, price NUMERIC, created DATE, flag BOOLEAN)",
        &[
            "INSERT INTO kw_xfer VALUES (1, 'Trần Văn Ánh', 'line1' || char(10) || 'line2, \"quoted\"', '12.50', '2026-11-27', 1)",
            "INSERT INTO kw_xfer VALUES (2, NULL, NULL, NULL, NULL, 0)",
            "INSERT INTO kw_xfer VALUES (3, ' padded ', '<tag> & ''apos'' \\ back', -0.5, '2026-01-02', NULL)",
            "INSERT INTO kw_xfer (id, note) VALUES (4, printf('%.*c', 5000, 'x'))",
        ],
    );
    fk_order(d.as_mut(), Dialect::Sqlite, "kw_fk_p", "kw_fk_c", "INTEGER");
    query_export_and_backup_restore(d.as_mut(), Dialect::Sqlite, "kw_bk_p", "kw_bk_c", ["INTEGER", "TEXT", "NUMERIC"]);
    drop(d);
    let _ = std::fs::remove_file(file);
}

#[test]
fn sqlserver_export_import_round_trip() {
    // KERNWAY_MSSQL_URL=mssql://user:pw@127.0.0.1:1433/db (self-signed certificate trusted)
    let Ok(url) = std::env::var("KERNWAY_MSSQL_URL") else { return eprintln!("KERNWAY_MSSQL_URL not set — skipping") };
    let mut cfg = conn_from_url(&url, Kind::SqlServer);
    cfg.trust_cert = true;
    let mut d = db::open(&cfg).unwrap();
    round_trip(
        d.as_mut(),
        Dialect::SqlServer,
        "kw_xfer",
        "CREATE TABLE kw_xfer (id INT PRIMARY KEY, name NVARCHAR(60), note NVARCHAR(MAX), price DECIMAL(30,2), created DATE, ts DATETIME2(6), flag BIT)",
        &[
            "INSERT INTO kw_xfer VALUES (1, N'Trần Văn Ánh', N'line1' + CHAR(10) + N'line2, \"quoted\"', 12.5, '2026-11-27', '2026-11-27 10:11:12.345678', 1)",
            "INSERT INTO kw_xfer VALUES (2, NULL, NULL, 1234567890123456789012345678.10, NULL, NULL, 0)",
            "INSERT INTO kw_xfer VALUES (3, N' padded ', N'<tag> & ''apos'' \\ back', -0.5, '2026-01-02', '2026-01-02 03:04:05', NULL)",
            "INSERT INTO kw_xfer (id, note) VALUES (4, REPLICATE(CAST(N'x' AS NVARCHAR(MAX)), 5000))",
        ],
    );
    fk_order(d.as_mut(), Dialect::SqlServer, "kw_fk_p", "kw_fk_c", "INT");
    query_export_and_backup_restore(d.as_mut(), Dialect::SqlServer, "kw_bk_p", "kw_bk_c", ["INT", "NVARCHAR(40)", "DECIMAL(10,2)"]);
    // A T-SQL script with GO batches: the procedure (with `;` inside) runs whole.
    let dir = std::env::temp_dir().join(format!("kw-go-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("p.sql");
    std::fs::write(&f, "IF OBJECT_ID('kw_go_t') IS NOT NULL DROP TABLE kw_go_t;\nCREATE TABLE kw_go_t (n INT);\nGO\nCREATE OR ALTER PROCEDURE kw_go_p AS\nBEGIN\n  INSERT INTO kw_go_t VALUES (1);\n  INSERT INTO kw_go_t VALUES (2);\nEND\nGO\nEXEC kw_go_p;\nGO\n").unwrap();
    let imp = ImportJob { table: "kw_go_t".into(), path: f, format: Format::SqlInsert, mapping: vec![], truncate: false, auto_commit: true, drop_tables: vec![], xslt: None };
    let r = transfer::import(d.as_mut(), Dialect::SqlServer, &imp, &|_| {}).unwrap();
    assert_eq!(r.statements, 3, "three batches");
    assert_eq!(all(d.as_mut(), "kw_go_t"), vec![vec![Some("1".into())], vec![Some("2".into())]]);
    let _ = d.query("DROP PROCEDURE kw_go_p", 1);
    let _ = d.query("DROP TABLE kw_go_t", 1);
    let _ = std::fs::remove_dir_all(dir);
}

/// XSLT around the data: an export also transformed (an HTML report), and an
/// import of XML of another shape (a partner's `<customers>`), turned into
/// rows by a stylesheet. SQLite: always runs (needs xsltproc).
#[test]
fn xslt_on_export_and_import() {
    if kernway::xml::tool("xsltproc").is_none() {
        return eprintln!("xsltproc not installed — skipping");
    }
    let dir = std::env::temp_dir().join(format!("kw-xslt-db-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = ConnConfig { name: "lite".into(), kind: Kind::Sqlite, database: dir.join("x.db").display().to_string(), auto_commit: true, ..Default::default() };
    let mut d = db::open(&cfg).unwrap();
    d.query("CREATE TABLE customer (code TEXT PRIMARY KEY, name TEXT, credit NUMERIC)", 1).unwrap();
    d.query("INSERT INTO customer VALUES ('C1', 'Ánh & Co', 12.5)", 1).unwrap();
    // Export ▸ XML + report.xsl → customer.xml and customer.html.
    std::fs::write(dir.join("report.xsl"), r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="html"/>
<xsl:template match="/rows"><table><xsl:for-each select="row"><tr><td><xsl:value-of select="code"/></td><td><xsl:value-of select="name"/></td></tr></xsl:for-each></table></xsl:template></xsl:stylesheet>"#).unwrap();
    let job = ExportJob { tables: vec!["customer".into()], format: Format::Xml, dir: dir.join("out"), one_file: None, ddl: false, data: true, query: None, xsd: false, xslt: Some(dir.join("report.xsl")) };
    let out = transfer::export(d.as_mut(), Dialect::Sqlite, &job, &|_, _| {}).unwrap();
    assert!(out.files.contains(&dir.join("out/customer.html")), "{:?}", out.files);
    let html = std::fs::read_to_string(dir.join("out/customer.html")).unwrap();
    assert!(html.contains("<td>C1</td>") && html.contains("<td>Ánh &amp; Co</td>"), "{html}");
    // Import ▸ a partner's XML (attributes, other names) through a stylesheet.
    std::fs::write(dir.join("partner.xml"), r#"<?xml version="1.0"?><customers><customer id="C2" credit="100"><fullName>Bảo</fullName></customer><customer id="C3"><fullName>Chi</fullName></customer></customers>"#).unwrap();
    std::fs::write(dir.join("to-rows.xsl"), r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="xml"/>
<xsl:template match="/customers"><rows><xsl:for-each select="customer"><row><code><xsl:value-of select="@id"/></code><name><xsl:value-of select="fullName"/></name><xsl:choose><xsl:when test="@credit"><credit><xsl:value-of select="@credit"/></credit></xsl:when><xsl:otherwise><credit null="true"/></xsl:otherwise></xsl:choose></row></xsl:for-each></rows></xsl:template></xsl:stylesheet>"#).unwrap();
    let imp = ImportJob { table: "customer".into(), path: dir.join("partner.xml"), format: Format::Xml, mapping: vec![], truncate: false, auto_commit: true, drop_tables: vec![], xslt: Some(dir.join("to-rows.xsl")) };
    let r = transfer::import(d.as_mut(), Dialect::Sqlite, &imp, &|_| {}).unwrap();
    assert_eq!(r.rows, 2);
    assert_eq!(all(d.as_mut(), "customer"), vec![vec![Some("C1".into()), Some("Ánh & Co".into()), Some("12.5".into())], vec![Some("C2".into()), Some("Bảo".into()), Some("100".into())], vec![Some("C3".into()), Some("Chi".into()), None]]);
    // A broken stylesheet: nothing imported, the error says where.
    std::fs::write(dir.join("bad.xsl"), "<xsl:stylesheet version=\"1.0\" xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\">\n<xsl:template match=\"/\"><xsl:value-of select=\"a[\"/></xsl:template>\n</xsl:stylesheet>").unwrap();
    let imp = ImportJob { xslt: Some(dir.join("bad.xsl")), ..imp };
    let e = transfer::import(d.as_mut(), Dialect::Sqlite, &imp, &|_| {}).unwrap_err();
    assert!(e.contains("bad.xsl:2"), "{e}");
    drop(d);
    let _ = std::fs::remove_dir_all(&dir);
}
