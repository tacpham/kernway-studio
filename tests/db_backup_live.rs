//! Whole-database backup and restore on real databases: a schema with every
//! kind of object (types, sequences, identities, generated columns, keys,
//! checks, indexes, functions, procedures, packages, triggers, views on
//! views, materialized views, synonyms) and data is backed up, the schema is
//! emptied, restored — and must come back whole: the same objects, the same
//! rows, its code working, triggers firing, identities and sequences going on
//! from where they were. Restored a second time over itself: no change.
//!
//! KERNWAY_{POSTGRES,MYSQL,MSSQL,ORACLE}_URL (skipped when unset); SQLite always.
//! These tests EMPTY the connection's schema: use throwaway databases.

use kernway::db::backup::{self, RestoreMode};
use kernway::db::{self, ConnConfig, Driver, Kind};

fn conn(url: &str, kind: Kind) -> ConnConfig {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (creds, host) = rest.rsplit_once('@').expect("user@host");
    let (user, password) = creds.split_once(':').unwrap_or((creds, ""));
    let (hostport, database) = host.split_once('/').unwrap_or((host, ""));
    let (h, port) = hostport.rsplit_once(':').map(|(h, p)| (h, p.parse().unwrap())).unwrap_or((hostport, kind.default_port()));
    ConnConfig { name: format!("{}-bk", kind.id()), kind, host: h.into(), port, database: database.into(), user: user.into(), password: password.into(), auto_commit: true, trust_cert: true, ..Default::default() }
}

fn q(d: &mut dyn Driver, sql: &str) -> Vec<Vec<Option<String>>> {
    d.query(sql, 1_000_000).unwrap_or_else(|e| panic!("{sql}: {e}")).rows
}

fn run(d: &mut dyn Driver, sql: &str) {
    d.query(sql, 1).unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn one(d: &mut dyn Driver, sql: &str) -> String {
    q(d, sql).first().and_then(|r| r.first().cloned().flatten()).unwrap_or_default()
}

/// The schema as a backup sees it: (kind, name) sorted.
fn objects(d: &mut dyn Driver, kind: Kind) -> Vec<(String, String)> {
    let dir = std::env::temp_dir().join(format!("kw-objs-{}-{:?}", std::process::id(), kind));
    let b = backup::backup(d, kind, &dir.join("o.sql"), false, &|_, _| {}).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let mut v: Vec<(String, String)> = b.objects.into_iter().map(|o| (o.kind, o.name)).collect();
    v.sort();
    v
}

/// Back up, empty, restore, compare with `snapshot`; restore again over it.
fn round_trip(d: &mut dyn Driver, kind: Kind, snapshot: &dyn Fn(&mut dyn Driver) -> Vec<String>) {
    let before_objects = objects(d, kind);
    let before = snapshot(d);
    let dir = std::env::temp_dir().join(format!("kw-bk-{}-{:?}", std::process::id(), kind));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("shop.sql");
    let b = backup::backup(d, kind, &path, true, &|_, _| {}).unwrap();
    assert!(b.skipped.is_empty(), "{:?}", b.skipped);
    if std::env::var_os("KW_SHOW_BACKUP").is_some() {
        eprintln!("{}", std::fs::read_to_string(&path).unwrap());
    }
    // Empty the schema: nothing left.
    for s in backup::schema_drops(d, kind).unwrap() {
        let _ = d.query(&s, 1);
    }
    assert_eq!(objects(d, kind), vec![], "the schema is empty");
    let r = backup::restore(d, kind, &path, RestoreMode::Keep, &|_| {}).unwrap_or_else(|e| panic!("restore: {e}\n--- script ---\n{}", std::fs::read_to_string(&path).unwrap().chars().take(6000).collect::<String>()));
    assert!(r.statements > 0);
    assert_eq!(objects(d, kind), before_objects, "every object back");
    let after = snapshot(d);
    for (a, b) in after.iter().zip(&before) {
        assert_eq!(a, b, "the same data, the code working");
    }
    // Over the existing objects (Replace drops them first).
    let r = backup::restore(d, kind, &path, RestoreMode::Replace, &|_| {}).unwrap_or_else(|e| panic!("restore again: {e}"));
    assert!(r.dropped > 0);
    assert_eq!(objects(d, kind), before_objects);
    assert_eq!(snapshot(d), before, "restored twice: no duplicates");
    let _ = std::fs::remove_dir_all(&dir);
}

fn rows_text(d: &mut dyn Driver, sql: &str) -> String {
    format!("{sql} → {:?}", q(d, sql))
}

#[test]
fn postgres_whole_schema() {
    let Ok(url) = std::env::var("KERNWAY_POSTGRES_URL") else { return eprintln!("KERNWAY_POSTGRES_URL not set — skipping") };
    let mut d = db::open(&conn(&url, Kind::Postgres)).unwrap();
    let d = d.as_mut();
    for s in backup::schema_drops(d, Kind::Postgres).unwrap() {
        let _ = d.query(&s, 1);
    }
    for s in [
        "CREATE TYPE mood AS ENUM ('happy', 'sad')",
        "CREATE SEQUENCE order_no START WITH 100 INCREMENT BY 5",
        "CREATE TABLE customer (id INT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, name TEXT NOT NULL, mood mood, email VARCHAR(60) UNIQUE, created DATE DEFAULT CURRENT_DATE)",
        "CREATE TABLE orders (id SERIAL PRIMARY KEY, customer_id INT REFERENCES customer(id) ON DELETE CASCADE, no INT DEFAULT nextval('order_no'), total NUMERIC(10,2) CHECK (total >= 0), with_tax NUMERIC GENERATED ALWAYS AS (total * 1.1) STORED)",
        "CREATE TABLE audit (id SERIAL PRIMARY KEY, what TEXT)",
        "CREATE INDEX orders_customer ON orders (customer_id, total DESC)",
        "CREATE FUNCTION order_total(c INT) RETURNS NUMERIC LANGUAGE sql STABLE SET search_path FROM CURRENT AS $$ SELECT coalesce(sum(total), 0) FROM orders WHERE customer_id = c $$",
        "CREATE FUNCTION audit_order() RETURNS trigger LANGUAGE plpgsql AS $fn$ BEGIN INSERT INTO audit (what) VALUES ('order ' || NEW.id || ';'); RETURN NEW; END; $fn$",
        "CREATE PROCEDURE add_order(c INT, t NUMERIC) LANGUAGE plpgsql AS $$ BEGIN INSERT INTO orders (customer_id, total) VALUES (c, t); END; $$",
        "CREATE VIEW customer_totals AS SELECT c.id, c.name, order_total(c.id) AS total FROM customer c",
        "CREATE VIEW big_customers AS SELECT * FROM customer_totals WHERE total > 10",
        "CREATE MATERIALIZED VIEW totals_snapshot AS SELECT id, total FROM customer_totals",
    ] {
        run(d, s);
    }
    run(d, "INSERT INTO customer (name, mood, email) VALUES ('Ánh', 'happy', 'a@x'), ('Bảo', 'sad', NULL), ('Chi', NULL, 'c@x')");
    run(d, "INSERT INTO orders (customer_id, total) VALUES (1, 12.50), (1, 3), (2, 40), (3, 0)");
    run(d, "CREATE TRIGGER orders_audit AFTER INSERT ON orders FOR EACH ROW EXECUTE FUNCTION audit_order()");
    run(d, "CALL add_order(3, 7.25)");
    run(d, "SELECT nextval('order_no')");
    // A restore refreshes materialized views (as pg_restore does): refreshed here too.
    run(d, "REFRESH MATERIALIZED VIEW totals_snapshot");
    // NOT NULL survives.
    let not_null = |d: &mut dyn Driver| one(d, "SELECT attnotnull::int FROM pg_attribute WHERE attrelid = 'customer'::regclass AND attname = 'name'");
    let snapshot = |d: &mut dyn Driver| {
        vec![
            rows_text(d, "SELECT id, name, mood::text, email, created = CURRENT_DATE FROM customer ORDER BY id"),
            rows_text(d, "SELECT id, customer_id, no, total, with_tax FROM orders ORDER BY id"),
            rows_text(d, "SELECT * FROM audit ORDER BY id"),
            rows_text(d, "SELECT * FROM big_customers ORDER BY id"),
            rows_text(d, "SELECT * FROM totals_snapshot ORDER BY id"),
            rows_text(d, "SELECT indexdef FROM pg_indexes WHERE indexname = 'orders_customer'"),
            not_null(d),
        ]
    };
    round_trip(d, Kind::Postgres, &snapshot);
    // Still alive: the identity, serial and sequence go on; the trigger fires; CHECK holds.
    run(d, "INSERT INTO customer (name) VALUES ('Dũng')");
    assert_eq!(one(d, "SELECT max(id) FROM customer"), "4", "identity after the highest");
    assert!(d.query("INSERT INTO customer (id, name) VALUES (99, 'x')", 1).is_err(), "GENERATED ALWAYS again");
    run(d, "CALL add_order(4, 1)");
    assert_eq!(one(d, "SELECT max(id) FROM orders"), "6", "serial after the highest");
    assert_eq!(one(d, "SELECT what FROM audit ORDER BY id DESC LIMIT 1"), "order 6;", "the trigger fires");
    assert_eq!(one(d, "SELECT nextval('order_no')"), "135", "the sequence goes on");
    assert!(d.query("INSERT INTO orders (customer_id, total) VALUES (1, -1)", 1).is_err(), "CHECK holds");
    assert!(d.query("INSERT INTO orders (customer_id, total) VALUES (77, 1)", 1).is_err(), "FOREIGN KEY holds");
}

#[test]
fn mysql_whole_schema() {
    let Ok(url) = std::env::var("KERNWAY_MYSQL_URL") else { return eprintln!("KERNWAY_MYSQL_URL not set — skipping") };
    let mut d = db::open(&conn(&url, Kind::MySql)).unwrap();
    let d = d.as_mut();
    for s in backup::schema_drops(d, Kind::MySql).unwrap() {
        let _ = d.query(&s, 1);
    }
    for s in [
        "CREATE TABLE customer (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(40) NOT NULL, email VARCHAR(60) UNIQUE, kind ENUM('a','b') DEFAULT 'a')",
        "CREATE TABLE orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT, total DECIMAL(10,2) CHECK (total >= 0), with_tax DECIMAL(12,3) AS (total * 1.1) STORED, KEY orders_customer (customer_id, total), CONSTRAINT fk_orders_customer FOREIGN KEY (customer_id) REFERENCES customer(id) ON DELETE CASCADE)",
        "CREATE TABLE audit (id INT AUTO_INCREMENT PRIMARY KEY, what VARCHAR(80))",
        "CREATE FUNCTION order_total(c INT) RETURNS DECIMAL(12,2) DETERMINISTIC READS SQL DATA RETURN (SELECT coalesce(sum(total), 0) FROM orders WHERE customer_id = c)",
        "CREATE PROCEDURE add_order(c INT, t DECIMAL(10,2)) BEGIN INSERT INTO orders (customer_id, total) VALUES (c, t); END",
        "CREATE VIEW customer_totals AS SELECT c.id, c.name, order_total(c.id) AS total FROM customer c",
        "CREATE VIEW big_customers AS SELECT * FROM customer_totals WHERE total > 10",
    ] {
        run(d, s);
    }
    run(d, "INSERT INTO customer (name, email, kind) VALUES ('Ánh', 'a@x', 'b'), ('Bảo', NULL, 'a'), ('Chi', 'c@x', NULL)");
    run(d, "INSERT INTO orders (customer_id, total) VALUES (1, 12.50), (1, 3), (2, 40), (3, 0)");
    run(d, "CREATE TRIGGER orders_audit AFTER INSERT ON orders FOR EACH ROW INSERT INTO audit (what) VALUES (CONCAT('order ', NEW.id, ';'))");
    run(d, "CALL add_order(3, 7.25)");
    let snapshot = |d: &mut dyn Driver| {
        vec![
            rows_text(d, "SELECT * FROM customer ORDER BY id"),
            rows_text(d, "SELECT * FROM orders ORDER BY id"),
            rows_text(d, "SELECT * FROM audit ORDER BY id"),
            rows_text(d, "SELECT * FROM big_customers ORDER BY id"),
        ]
    };
    round_trip(d, Kind::MySql, &snapshot);
    run(d, "CALL add_order(2, 1)");
    assert_eq!(one(d, "SELECT max(id) FROM orders"), "6", "AUTO_INCREMENT after the highest");
    assert_eq!(one(d, "SELECT what FROM audit ORDER BY id DESC LIMIT 1"), "order 6;", "the trigger fires");
    assert!(d.query("INSERT INTO orders (customer_id, total) VALUES (77, 1)", 1).is_err(), "FOREIGN KEY holds");
}

#[test]
fn sqlserver_whole_schema() {
    let Ok(url) = std::env::var("KERNWAY_MSSQL_URL") else { return eprintln!("KERNWAY_MSSQL_URL not set — skipping") };
    let mut d = db::open(&conn(&url, Kind::SqlServer)).unwrap();
    let d = d.as_mut();
    for s in backup::schema_drops(d, Kind::SqlServer).unwrap() {
        let _ = d.query(&s, 1);
    }
    for s in [
        "CREATE SEQUENCE order_no AS INT START WITH 100 INCREMENT BY 5",
        "CREATE TABLE customer (id INT IDENTITY(1,1) CONSTRAINT pk_customer PRIMARY KEY, name NVARCHAR(40) NOT NULL, email VARCHAR(60) CONSTRAINT uq_customer_email UNIQUE, created DATE DEFAULT (CONVERT(date, '2026-01-01')))",
        "CREATE TABLE orders (id INT IDENTITY(10,10) PRIMARY KEY, customer_id INT CONSTRAINT fk_orders_customer REFERENCES customer(id) ON DELETE CASCADE, no INT DEFAULT (NEXT VALUE FOR order_no), total DECIMAL(10,2) CONSTRAINT ck_total CHECK (total >= 0), with_tax AS (total * 1.1) PERSISTED)",
        "CREATE TABLE audit (id INT IDENTITY PRIMARY KEY, what NVARCHAR(80))",
        "CREATE INDEX ix_orders_customer ON orders (customer_id, total DESC) INCLUDE (no) WHERE total > 0",
        "CREATE FUNCTION dbo.order_total(@c INT) RETURNS DECIMAL(12,2) AS BEGIN RETURN (SELECT COALESCE(SUM(total), 0) FROM dbo.orders WHERE customer_id = @c); END",
        "CREATE FUNCTION dbo.orders_of(@c INT) RETURNS TABLE AS RETURN (SELECT id, total FROM dbo.orders WHERE customer_id = @c)",
        "CREATE PROCEDURE dbo.add_order @c INT, @t DECIMAL(10,2) AS BEGIN SET NOCOUNT ON; INSERT INTO dbo.orders (customer_id, total) VALUES (@c, @t); END",
        "CREATE VIEW dbo.customer_totals AS SELECT c.id, c.name, dbo.order_total(c.id) AS total FROM dbo.customer c",
        "CREATE VIEW dbo.big_customers AS SELECT * FROM dbo.customer_totals WHERE total > 10",
    ] {
        run(d, s);
    }
    run(d, "INSERT INTO customer (name, email) VALUES (N'Ánh', 'a@x'), (N'Bảo', NULL), (N'Chi', 'c@x')");
    run(d, "INSERT INTO orders (customer_id, total) VALUES (1, 12.50), (1, 3), (2, 40), (3, 0)");
    run(d, "CREATE TRIGGER dbo.orders_audit ON dbo.orders AFTER INSERT AS BEGIN SET NOCOUNT ON; INSERT INTO dbo.audit (what) SELECT CONCAT(N'order ', id, N';') FROM inserted; END");
    run(d, "EXEC dbo.add_order 3, 7.25");
    let snapshot = |d: &mut dyn Driver| {
        vec![
            rows_text(d, "SELECT * FROM customer ORDER BY id"),
            rows_text(d, "SELECT * FROM orders ORDER BY id"),
            rows_text(d, "SELECT * FROM audit ORDER BY id"),
            rows_text(d, "SELECT * FROM big_customers ORDER BY id"),
            rows_text(d, "SELECT * FROM dbo.orders_of(1) ORDER BY id"),
            rows_text(d, "SELECT filter_definition FROM sys.indexes WHERE name = 'ix_orders_customer'"),
        ]
    };
    round_trip(d, Kind::SqlServer, &snapshot);
    run(d, "EXEC dbo.add_order 2, 1");
    assert_eq!(one(d, "SELECT MAX(id) FROM orders"), "60", "IDENTITY after the highest");
    assert_eq!(one(d, "SELECT TOP 1 what FROM audit ORDER BY id DESC"), "order 60;", "the trigger fires");
    assert!(d.query("INSERT INTO orders (customer_id, total) VALUES (1, -1)", 1).is_err(), "CHECK holds");
}

#[test]
fn oracle_whole_schema() {
    let Ok(url) = std::env::var("KERNWAY_ORACLE_URL") else { return eprintln!("KERNWAY_ORACLE_URL not set — skipping") };
    let mut d = db::open(&conn(&url, Kind::Oracle)).unwrap();
    let d = d.as_mut();
    for s in backup::schema_drops(d, Kind::Oracle).unwrap() {
        let _ = d.query(&s, 1);
    }
    for s in [
        "CREATE TYPE NUM_LIST AS TABLE OF NUMBER",
        "CREATE SEQUENCE ORDER_NO START WITH 100 INCREMENT BY 5",
        "CREATE TABLE CUSTOMER (ID NUMBER GENERATED ALWAYS AS IDENTITY PRIMARY KEY, NAME VARCHAR2(40) NOT NULL, EMAIL VARCHAR2(60) CONSTRAINT UQ_CUSTOMER_EMAIL UNIQUE, CREATED DATE DEFAULT DATE '2026-01-01')",
        "CREATE TABLE ORDERS (ID NUMBER PRIMARY KEY, CUSTOMER_ID NUMBER CONSTRAINT FK_ORDERS_CUSTOMER REFERENCES CUSTOMER(ID) ON DELETE CASCADE, NO NUMBER, TOTAL NUMBER(10,2) CONSTRAINT CK_TOTAL CHECK (TOTAL >= 0), WITH_TAX NUMBER GENERATED ALWAYS AS (TOTAL * 1.1) VIRTUAL)",
        "CREATE TABLE AUDIT_LOG (ID NUMBER GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, WHAT VARCHAR2(80))",
        "CREATE INDEX ORDERS_CUSTOMER ON ORDERS (CUSTOMER_ID, TOTAL DESC)",
        "COMMENT ON TABLE ORDERS IS 'Orders of customers'",
        "CREATE OR REPLACE PACKAGE ORDER_PKG AS\n  FUNCTION TOTAL_OF(C NUMBER) RETURN NUMBER;\n  PROCEDURE ADD_ORDER(C NUMBER, T NUMBER);\n  FUNCTION IDS(C NUMBER) RETURN NUM_LIST;\nEND ORDER_PKG;",
        "CREATE OR REPLACE PACKAGE BODY ORDER_PKG AS\n  FUNCTION TOTAL_OF(C NUMBER) RETURN NUMBER IS V NUMBER; BEGIN SELECT NVL(SUM(TOTAL), 0) INTO V FROM ORDERS WHERE CUSTOMER_ID = C; RETURN V; END;\n  PROCEDURE ADD_ORDER(C NUMBER, T NUMBER) IS BEGIN INSERT INTO ORDERS (CUSTOMER_ID, TOTAL) VALUES (C, T); END;\n  FUNCTION IDS(C NUMBER) RETURN NUM_LIST IS V NUM_LIST; BEGIN SELECT ID BULK COLLECT INTO V FROM ORDERS WHERE CUSTOMER_ID = C ORDER BY ID; RETURN V; END;\nEND ORDER_PKG;",
        "CREATE OR REPLACE FUNCTION DOUBLE_IT(X NUMBER) RETURN NUMBER IS BEGIN RETURN X * 2; END;",
        "CREATE OR REPLACE VIEW CUSTOMER_TOTALS AS SELECT C.ID, C.NAME, ORDER_PKG.TOTAL_OF(C.ID) AS TOTAL FROM CUSTOMER C",
        "CREATE OR REPLACE VIEW BIG_CUSTOMERS AS SELECT * FROM CUSTOMER_TOTALS WHERE TOTAL > 10",
        "CREATE SYNONYM ALL_ORDERS FOR ORDERS",
    ] {
        run(d, s);
    }
    run(d, "INSERT INTO CUSTOMER (NAME, EMAIL) VALUES ('Ánh', 'a@x')");
    run(d, "INSERT INTO CUSTOMER (NAME, EMAIL) VALUES ('Bảo', NULL)");
    run(d, "INSERT INTO CUSTOMER (NAME, EMAIL) VALUES ('Chi', 'c@x')");
    run(d, "CREATE OR REPLACE TRIGGER ORDERS_BI BEFORE INSERT ON ORDERS FOR EACH ROW\nBEGIN\n  IF :NEW.ID IS NULL THEN :NEW.ID := ORDER_NO.NEXTVAL; END IF;\n  INSERT INTO AUDIT_LOG (WHAT) VALUES ('order ' || :NEW.ID || ';');\nEND;");
    for (c, t) in [(1, "12.50"), (1, "3"), (2, "40"), (3, "0")] {
        run(d, &format!("BEGIN ORDER_PKG.ADD_ORDER({c}, {t}); END;"));
    }
    let snapshot = |d: &mut dyn Driver| {
        vec![
            rows_text(d, "SELECT * FROM CUSTOMER ORDER BY ID"),
            rows_text(d, "SELECT * FROM ORDERS ORDER BY ID"),
            rows_text(d, "SELECT * FROM AUDIT_LOG ORDER BY ID"),
            rows_text(d, "SELECT * FROM BIG_CUSTOMERS ORDER BY ID"),
            rows_text(d, "SELECT COUNT(*) FROM ALL_ORDERS"),
            rows_text(d, "SELECT DOUBLE_IT(21), (SELECT COUNT(*) FROM TABLE(ORDER_PKG.IDS(1))) FROM dual"),
            rows_text(d, "SELECT comments FROM user_tab_comments WHERE table_name = 'ORDERS'"),
            rows_text(d, "SELECT object_name, status FROM user_objects WHERE status <> 'VALID' ORDER BY 1"),
        ]
    };
    round_trip(d, Kind::Oracle, &snapshot);
    run(d, "INSERT INTO CUSTOMER (NAME) VALUES ('Dũng')");
    assert_eq!(one(d, "SELECT MAX(ID) FROM CUSTOMER"), "4", "identity after the highest");
    assert!(d.query("INSERT INTO CUSTOMER (ID, NAME) VALUES (99, 'x')", 1).is_err(), "GENERATED ALWAYS again");
    run(d, "BEGIN ORDER_PKG.ADD_ORDER(4, 1); END;");
    // The sequence goes on past every value handed out (Oracle restarts a
    // cached sequence after its cached range, as Data Pump does: a gap).
    let id: i64 = one(d, "SELECT MAX(ID) FROM ORDERS").parse().unwrap();
    assert!(id > 115 && (id - 100) % 5 == 0, "the trigger takes the sequence, going on: {id}");
    assert_eq!(one(d, "SELECT WHAT FROM AUDIT_LOG WHERE ID = (SELECT MAX(ID) FROM AUDIT_LOG)"), format!("order {id};"));
}

#[test]
fn sqlite_whole_schema() {
    let file = std::env::temp_dir().join(format!("kw-bk-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let cfg = ConnConfig { name: "lite".into(), kind: Kind::Sqlite, database: file.display().to_string(), auto_commit: true, ..Default::default() };
    let mut d = db::open(&cfg).unwrap();
    let d = d.as_mut();
    for s in [
        "CREATE TABLE customer (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, email TEXT UNIQUE)",
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customer(id) ON DELETE CASCADE, total NUMERIC CHECK (total >= 0), with_tax NUMERIC GENERATED ALWAYS AS (total * 1.1) STORED)",
        "CREATE TABLE audit (id INTEGER PRIMARY KEY, what TEXT)",
        "CREATE INDEX orders_customer ON orders (customer_id, total DESC)",
        "CREATE VIEW customer_totals AS SELECT c.id, c.name, (SELECT coalesce(sum(total), 0) FROM orders o WHERE o.customer_id = c.id) AS total FROM customer c",
        "CREATE VIEW big_customers AS SELECT * FROM customer_totals WHERE total > 10",
        "CREATE TRIGGER orders_audit AFTER INSERT ON orders BEGIN INSERT INTO audit (what) VALUES ('order ' || NEW.id || ';'); UPDATE customer SET name = name || '' WHERE id = NEW.customer_id; END",
    ] {
        run(d, s);
    }
    run(d, "INSERT INTO customer (name, email) VALUES ('Ánh', 'a@x'), ('Bảo', NULL), ('Chi', 'c@x')");
    run(d, "INSERT INTO orders (customer_id, total) VALUES (1, 12.50), (1, 3), (2, 40), (3, 0)");
    let snapshot = |d: &mut dyn Driver| {
        vec![
            rows_text(d, "SELECT * FROM customer ORDER BY id"),
            rows_text(d, "SELECT * FROM orders ORDER BY id"),
            rows_text(d, "SELECT * FROM audit ORDER BY id"),
            rows_text(d, "SELECT * FROM big_customers ORDER BY id"),
        ]
    };
    round_trip(d, Kind::Sqlite, &snapshot);
    run(d, "INSERT INTO customer (name) VALUES ('Dũng')");
    assert_eq!(one(d, "SELECT max(id) FROM customer"), "4");
    run(d, "INSERT INTO orders (customer_id, total) VALUES (4, 1)");
    assert_eq!(one(d, "SELECT what FROM audit ORDER BY id DESC LIMIT 1"), "order 5;", "the trigger fires");
    let _ = std::fs::remove_file(file);
}
