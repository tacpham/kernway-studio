//! Complete backups (each database's own engine) on real databases: a database
//! holding much more than tables — jobs, events, policies, extensions,
//! partitions, large objects, users, roles, grants, synonyms, binary data — is
//! backed up into a `.kwbackup` folder, damaged and emptied, restored; the
//! inventory taken at backup time (every object, every table's rows and
//! content checksum) must match the restored database exactly.
//!
//! KERNWAY_{POSTGRES,MYSQL,MSSQL,ORACLE}_URL (skipped when unset); SQLite always.
//! PostgreSQL needs pg_dump / pg_restore (KERNWAY_PG_BIN or PATH).
//! These tests EMPTY the connection's database: use throwaway databases.

use kernway::db::backup::{self as script, RestoreMode};
use kernway::db::native;
use kernway::db::{self, ConnConfig, Driver, Kind};

fn conn(url: &str, kind: Kind) -> ConnConfig {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (creds, host) = rest.rsplit_once('@').expect("user@host");
    let (user, password) = creds.split_once(':').unwrap_or((creds, ""));
    let (hostport, database) = host.split_once('/').unwrap_or((host, ""));
    let (h, port) = hostport.rsplit_once(':').map(|(h, p)| (h, p.parse().unwrap())).unwrap_or((hostport, kind.default_port()));
    ConnConfig { name: format!("{}-native", kind.id()), kind, host: h.into(), port, database: database.into(), user: user.into(), password: password.into(), auto_commit: true, trust_cert: true, ..Default::default() }
}

fn run(d: &mut dyn Driver, sql: &str) {
    d.query(sql, 1).unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn one(d: &mut dyn Driver, sql: &str) -> String {
    d.query(sql, 10).unwrap_or_else(|e| panic!("{sql}: {e}")).rows.first().and_then(|r| r.first().cloned().flatten()).unwrap_or_default()
}

fn empty_schema(d: &mut dyn Driver, kind: Kind) {
    for s in script::schema_drops(d, kind).unwrap() {
        let _ = d.query(&s, 1);
    }
}

/// Back up, run `damage`, restore (empty first), compare; `after` checks the
/// restored database still works.
fn round_trip(d: &mut dyn Driver, cfg: &ConnConfig, damage: &dyn Fn(&mut dyn Driver), after: &dyn Fn(&mut dyn Driver)) {
    let dir = std::env::temp_dir().join(format!("kw-native-{}-{}.kwbackup", std::process::id(), cfg.kind.id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = d.commit();
    let m = native::backup(d, cfg, &dir, true, &|_| {}).unwrap_or_else(|e| panic!("backup: {e}"));
    eprintln!("{}: {} — {} — files {:?} — notes {:?}", cfg.kind.label(), m.engine, kernway::db::inventory::summary(&m.inventory), m.files, m.notes);
    assert!(m.inventory.tables.values().map(|t| t.rows).sum::<u64>() > 0);
    assert_eq!(native::read_manifest(&dir).unwrap(), m, "the manifest is written");
    damage(d);
    let r = native::restore(d, cfg, &dir, RestoreMode::Empty, &|_| {}).unwrap_or_else(|e| panic!("restore: {e}"));
    if !r.differences.is_empty() {
        eprintln!("--- import.log ---\n{}", std::fs::read_to_string(dir.join("import.log")).unwrap_or_default());
        eprintln!("--- export.log ---\n{}", std::fs::read_to_string(dir.join("export.log")).unwrap_or_default());
    }
    assert_eq!(r.differences, Vec::<String>::new(), "identical to the backup (notes: {:?})", r.notes);
    after(d);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sqlite_complete() {
    let file = std::env::temp_dir().join(format!("kw-native-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let cfg = ConnConfig { name: "lite".into(), kind: Kind::Sqlite, database: file.display().to_string(), auto_commit: true, ..Default::default() };
    let mut d = db::open(&cfg).unwrap();
    let d = d.as_mut();
    for s in [
        "PRAGMA user_version = 42",
        "CREATE TABLE customer (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, photo BLOB)",
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customer(id), total NUMERIC, with_tax NUMERIC GENERATED ALWAYS AS (total * 1.1) STORED)",
        "CREATE INDEX orders_customer ON orders (customer_id)",
        "CREATE VIEW big AS SELECT customer_id, sum(total) t FROM orders GROUP BY 1 HAVING t > 10",
        "CREATE TRIGGER orders_ai AFTER INSERT ON orders BEGIN UPDATE customer SET name = name WHERE id = NEW.customer_id; END",
        "INSERT INTO customer (name, photo) VALUES ('Ánh', X'00FF10807F'), ('Bảo', NULL)",
        "INSERT INTO orders (customer_id, total) VALUES (1, 12.5), (2, 40)",
        "DELETE FROM orders WHERE customer_id = 2",
        "DELETE FROM customer WHERE id = 2",
        "INSERT INTO customer (name) VALUES ('Chi')",
    ] {
        run(d, s);
    }
    round_trip(
        d,
        &cfg,
        &|d| {
            run(d, "DROP TABLE orders");
            run(d, "UPDATE customer SET photo = X'00'");
        },
        &|d| {
            assert_eq!(one(d, "PRAGMA user_version"), "42");
            run(d, "INSERT INTO customer (name) VALUES ('Dũng')");
            assert_eq!(one(d, "SELECT max(id) FROM customer"), "4", "AUTOINCREMENT goes on (sqlite_sequence)");
            assert_eq!(one(d, "SELECT hex(photo) FROM customer WHERE id = 1"), "00FF10807F", "binary data whole");
        },
    );
    let _ = std::fs::remove_file(file);
}

#[test]
fn postgres_complete() {
    let Ok(url) = std::env::var("KERNWAY_POSTGRES_URL") else { return eprintln!("KERNWAY_POSTGRES_URL not set — skipping") };
    if native::pg_tool("pg_dump", 0).is_err() {
        return eprintln!("pg_dump not found — skipping");
    }
    let cfg = conn(&url, Kind::Postgres);
    let mut d = db::open(&cfg).unwrap();
    let d = d.as_mut();
    let _ = d.query("DROP SCHEMA IF EXISTS sales CASCADE", 1);
    let _ = d.query("DROP EXTENSION IF EXISTS pgcrypto CASCADE", 1);
    for r in d.query("SELECT oid FROM pg_largeobject_metadata", 1000).unwrap().rows {
        let _ = d.query(&format!("SELECT lo_unlink({})", r[0].clone().unwrap()), 1);
    }
    empty_schema(d, Kind::Postgres);
    for s in [
        "CREATE EXTENSION pgcrypto",
        "CREATE SCHEMA sales",
        "CREATE DOMAIN sales.money_vnd AS NUMERIC(14,0) CHECK (VALUE >= 0)",
        "CREATE TYPE sales.state AS ENUM ('new', 'paid')",
        "CREATE TABLE sales.customer (id INT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, name TEXT NOT NULL, secret BYTEA, owner TEXT DEFAULT current_user)",
        "CREATE TABLE sales.orders (id BIGSERIAL, created DATE NOT NULL, customer_id INT REFERENCES sales.customer(id), amount sales.money_vnd, state sales.state DEFAULT 'new', PRIMARY KEY (id, created)) PARTITION BY RANGE (created)",
        "CREATE TABLE sales.orders_2025 PARTITION OF sales.orders FOR VALUES FROM ('2025-01-01') TO ('2026-01-01')",
        "CREATE TABLE sales.orders_2026 PARTITION OF sales.orders FOR VALUES FROM ('2026-01-01') TO ('2027-01-01')",
        "ALTER TABLE sales.customer ENABLE ROW LEVEL SECURITY",
        "CREATE POLICY own_rows ON sales.customer USING (owner = current_user)",
        "CREATE FUNCTION sales.total(c INT) RETURNS NUMERIC LANGUAGE sql STABLE SET search_path FROM CURRENT AS $$ SELECT coalesce(sum(amount), 0) FROM sales.orders WHERE customer_id = c $$",
        "CREATE VIEW sales.totals AS SELECT id, name, sales.total(id) total FROM sales.customer",
        "COMMENT ON TABLE sales.customer IS 'Khách hàng'",
        "CREATE TABLE public.notes (id SERIAL PRIMARY KEY, doc OID)",
    ] {
        run(d, s);
    }
    run(d, "INSERT INTO sales.customer (name, secret) VALUES ('Ánh', digest('x', 'sha256')), ('Bảo', '\\x00ff10'::bytea)");
    run(d, "INSERT INTO sales.orders (created, customer_id, amount, state) VALUES ('2025-06-01', 1, 120000, 'paid'), ('2026-02-01', 1, 30000, 'new'), ('2026-03-01', 2, 5, 'new')");
    run(d, "INSERT INTO public.notes (doc) VALUES (lo_from_bytea(0, '\\x48656c6c6f00ff'::bytea))");
    round_trip(
        d,
        &cfg,
        &|d| {
            run(d, "DROP SCHEMA sales CASCADE");
            run(d, "UPDATE public.notes SET doc = NULL");
        },
        &|d| {
            assert_eq!(one(d, "SELECT count(*) FROM pg_extension WHERE extname = 'pgcrypto'"), "1", "the extension");
            assert_eq!(one(d, "SELECT count(*) FROM pg_policy WHERE polname = 'own_rows'"), "1", "the RLS policy");
            assert_eq!(one(d, "SELECT count(*) FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid WHERE c.relkind = 'r'"), "2", "the partitions");
            assert_eq!(one(d, "SELECT encode(lo_get(doc), 'hex') FROM public.notes"), "48656c6c6f00ff", "the large object");
            assert_eq!(one(d, "SELECT obj_description('sales.customer'::regclass)"), "Khách hàng");
            run(d, "INSERT INTO sales.customer (name) VALUES ('Chi')");
            assert_eq!(one(d, "SELECT max(id) FROM sales.customer"), "3", "identity goes on");
            assert!(d.query("INSERT INTO sales.orders (created, amount) VALUES ('2026-04-01', -1)", 1).is_err(), "the domain's CHECK holds");
        },
    );
    let _ = d.query("DROP SCHEMA IF EXISTS sales CASCADE", 1);
    let _ = d.query("DROP EXTENSION IF EXISTS pgcrypto CASCADE", 1);
    let _ = d.query("DROP TABLE IF EXISTS public.notes", 1);
}

#[test]
fn mysql_complete() {
    let Ok(url) = std::env::var("KERNWAY_MYSQL_URL") else { return eprintln!("KERNWAY_MYSQL_URL not set — skipping") };
    let cfg = conn(&url, Kind::MySql);
    let mut d = db::open(&cfg).unwrap();
    let d = d.as_mut();
    empty_schema(d, Kind::MySql);
    for s in [
        "CREATE TABLE customer (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(40) NOT NULL, photo BLOB, code BINARY(4), FULLTEXT KEY ft_name (name)) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4",
        "CREATE TABLE orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT, total DECIMAL(10,2), with_tax DECIMAL(12,3) AS (total * 1.1) STORED, CONSTRAINT fk_c FOREIGN KEY (customer_id) REFERENCES customer(id)) AUTO_INCREMENT = 1000",
        "CREATE TABLE log (id INT AUTO_INCREMENT PRIMARY KEY, at DATETIME(6), what VARCHAR(80))",
        "CREATE PROCEDURE add_order(c INT, t DECIMAL(10,2)) BEGIN INSERT INTO orders (customer_id, total) VALUES (c, t); END",
        "CREATE VIEW big AS SELECT customer_id, SUM(total) t FROM orders GROUP BY customer_id",
        "CREATE TRIGGER orders_ai AFTER INSERT ON orders FOR EACH ROW INSERT INTO log (at, what) VALUES (NOW(6), CONCAT('order ', NEW.id))",
        "CREATE EVENT purge_log ON SCHEDULE EVERY 1 DAY STARTS '2030-01-01 00:00:00' DISABLE DO DELETE FROM log WHERE at < NOW() - INTERVAL 30 DAY",
    ] {
        run(d, s);
    }
    run(d, "INSERT INTO customer (name, photo, code) VALUES ('Ánh', 0x00FF10807F, 0xDEADBEEF), ('Bảo', NULL, NULL)");
    run(d, "CALL add_order(1, 12.50)");
    run(d, "CALL add_order(2, 40)");
    round_trip(
        d,
        &cfg,
        &|d| {
            run(d, "DROP EVENT purge_log");
            run(d, "UPDATE customer SET photo = 0x00");
        },
        &|d| {
            assert_eq!(one(d, "SELECT HEX(photo) FROM customer WHERE id = 1"), "00FF10807F", "binary data whole");
            assert_eq!(one(d, "SELECT HEX(code) FROM customer WHERE id = 1"), "DEADBEEF");
            assert_eq!(one(d, "SELECT COUNT(*) FROM information_schema.events WHERE event_schema = DATABASE() AND event_name = 'purge_log'"), "1", "the event");
            run(d, "CALL add_order(1, 1)");
            assert_eq!(one(d, "SELECT MAX(id) FROM orders"), "1002", "AUTO_INCREMENT goes on");
        },
    );
}

#[test]
fn sqlserver_complete() {
    let Ok(url) = std::env::var("KERNWAY_MSSQL_URL") else { return eprintln!("KERNWAY_MSSQL_URL not set — skipping") };
    let cfg = conn(&url, Kind::SqlServer);
    let mut d = db::open(&cfg).unwrap();
    let d = d.as_mut();
    let _ = d.query("DROP SYNONYM IF EXISTS sales.all_orders", 1);
    let _ = d.query("DROP TABLE IF EXISTS sales.orders", 1);
    let _ = d.query("DROP SCHEMA IF EXISTS sales", 1);
    let _ = d.query("DROP USER IF EXISTS report_reader", 1);
    let _ = d.query("DROP ROLE IF EXISTS reporting", 1);
    empty_schema(d, Kind::SqlServer);
    for s in [
        "CREATE SCHEMA sales",
        "CREATE TABLE sales.orders (id INT IDENTITY(1,1) PRIMARY KEY, customer NVARCHAR(40) NOT NULL, total DECIMAL(10,2), scan VARBINARY(MAX), rv ROWVERSION)",
        "CREATE SYNONYM sales.all_orders FOR sales.orders",
        "CREATE ROLE reporting",
        "CREATE USER report_reader WITHOUT LOGIN",
        "ALTER ROLE reporting ADD MEMBER report_reader",
        "GRANT SELECT ON SCHEMA::sales TO reporting",
        "CREATE VIEW sales.big AS SELECT customer, SUM(total) t FROM sales.orders GROUP BY customer",
    ] {
        run(d, s);
    }
    run(d, "INSERT INTO sales.orders (customer, total, scan) VALUES (N'Ánh', 12.50, 0x00FF10807F), (N'Bảo', 40, NULL)");
    round_trip(
        d,
        &cfg,
        &|d| {
            run(d, "DROP SYNONYM sales.all_orders");
            run(d, "DELETE FROM sales.orders");
        },
        &|d| {
            assert_eq!(one(d, "SELECT CONVERT(varchar(40), scan, 2) FROM sales.orders WHERE id = 1"), "00FF10807F", "binary data whole");
            assert_eq!(one(d, "SELECT COUNT(*) FROM sys.database_role_members rm JOIN sys.database_principals u ON u.principal_id = rm.member_principal_id WHERE u.name = 'report_reader'"), "1", "users and roles");
            run(d, "INSERT INTO sales.all_orders (customer, total) VALUES (N'Chi', 1)");
            assert_eq!(one(d, "SELECT MAX(id) FROM sales.orders"), "3", "IDENTITY goes on, through the synonym");
        },
    );
    let _ = d.query("DROP SYNONYM IF EXISTS sales.all_orders", 1);
    let _ = d.query("DROP VIEW IF EXISTS sales.big", 1);
    let _ = d.query("DROP TABLE IF EXISTS sales.orders", 1);
    let _ = d.query("DROP SCHEMA IF EXISTS sales", 1);
    let _ = d.query("DROP USER IF EXISTS report_reader", 1);
    let _ = d.query("DROP ROLE IF EXISTS reporting", 1);
}

#[test]
fn oracle_complete() {
    let Ok(url) = std::env::var("KERNWAY_ORACLE_URL") else { return eprintln!("KERNWAY_ORACLE_URL not set — skipping") };
    let cfg = conn(&url, Kind::Oracle);
    let mut d = db::open(&cfg).unwrap();
    let d = d.as_mut();
    native::oracle_empty_schema(d).unwrap();
    for s in [
        "CREATE SEQUENCE ORDER_NO START WITH 100 INCREMENT BY 5 NOCACHE",
        "CREATE TABLE CUSTOMER (ID NUMBER GENERATED ALWAYS AS IDENTITY PRIMARY KEY, NAME VARCHAR2(40) NOT NULL, PHOTO BLOB, NOTE CLOB, CODE RAW(8))",
        "CREATE TABLE ORDERS (ID NUMBER DEFAULT ORDER_NO.NEXTVAL PRIMARY KEY, CUSTOMER_ID NUMBER REFERENCES CUSTOMER(ID), TOTAL NUMBER(10,2), CREATED TIMESTAMP WITH TIME ZONE DEFAULT SYSTIMESTAMP)",
        "CREATE INDEX ORDERS_CUSTOMER ON ORDERS (CUSTOMER_ID)",
        "CREATE OR REPLACE PACKAGE SHOP AS FUNCTION TOTAL_OF(C NUMBER) RETURN NUMBER; END SHOP;",
        "CREATE OR REPLACE PACKAGE BODY SHOP AS FUNCTION TOTAL_OF(C NUMBER) RETURN NUMBER IS V NUMBER; BEGIN SELECT NVL(SUM(TOTAL), 0) INTO V FROM ORDERS WHERE CUSTOMER_ID = C; RETURN V; END; END SHOP;",
        "CREATE OR REPLACE VIEW BIG AS SELECT ID, NAME, SHOP.TOTAL_OF(ID) T FROM CUSTOMER",
        "COMMENT ON TABLE ORDERS IS 'Đơn hàng'",
        "BEGIN DBMS_SCHEDULER.CREATE_JOB(job_name => 'PURGE_ORDERS', job_type => 'PLSQL_BLOCK', job_action => 'BEGIN NULL; END;', repeat_interval => 'FREQ=DAILY', enabled => FALSE); END;",
    ] {
        run(d, s);
    }
    run(d, "INSERT INTO CUSTOMER (NAME, PHOTO, NOTE, CODE) VALUES ('Ánh', HEXTORAW('00FF10807F'), TO_CLOB(RPAD('x', 4000, 'y')) || RPAD('z', 2000, 'z'), HEXTORAW('DEADBEEF'))");
    run(d, "INSERT INTO CUSTOMER (NAME) VALUES ('Bảo')");
    run(d, "INSERT INTO ORDERS (CUSTOMER_ID, TOTAL) VALUES (1, 12.5)");
    run(d, "INSERT INTO ORDERS (CUSTOMER_ID, TOTAL) VALUES (2, 40)");
    // Not committed yet: refused (Data Pump would not see these rows).
    let _ = d.set_auto_commit(false);
    run(d, "UPDATE ORDERS SET TOTAL = TOTAL");
    let e = native::backup(d, &cfg, &std::env::temp_dir().join("kw-never.kwbackup"), false, &|_| {}).unwrap_err();
    assert!(e.contains("uncommitted"), "{e}");
    d.commit().unwrap();
    let _ = d.set_auto_commit(true);
    round_trip(
        d,
        &cfg,
        &|d| {
            run(d, "BEGIN DBMS_SCHEDULER.DROP_JOB('PURGE_ORDERS'); END;");
            run(d, "DELETE FROM ORDERS");
        },
        &|d| {
            assert_eq!(one(d, "SELECT RAWTOHEX(DBMS_LOB.SUBSTR(PHOTO, 5, 1)) FROM CUSTOMER WHERE ID = 1"), "00FF10807F", "BLOB whole");
            assert_eq!(one(d, "SELECT DBMS_LOB.GETLENGTH(NOTE) FROM CUSTOMER WHERE ID = 1"), "6000", "CLOB whole");
            assert_eq!(one(d, "SELECT COUNT(*) FROM user_scheduler_jobs WHERE job_name = 'PURGE_ORDERS'"), "1", "the scheduler job");
            run(d, "INSERT INTO ORDERS (CUSTOMER_ID, TOTAL) VALUES (1, 1)");
            assert_eq!(one(d, "SELECT MAX(ID) FROM ORDERS"), "110", "the sequence goes on (NOCACHE: no gap)");
            run(d, "INSERT INTO CUSTOMER (NAME) VALUES ('Chi')");
            assert_eq!(one(d, "SELECT MAX(ID) FROM CUSTOMER"), "3", "identity goes on");
        },
    );
}
