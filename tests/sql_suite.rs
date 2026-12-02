//! The SQL suite: the SQL simulator against real databases, one case per
//! behaviour of the language — branches, loops, cursors, exceptions, writes
//! (previewed, never run), transactions, parameters, packages, dynamic SQL,
//! built-in functions, breakpoints and stepping.
//!
//! Each dialect has a folder in tests/fixtures/sql/<dialect>: `setup.sql`
//! (the tables, their rows and the code installed in the database), the
//! program the simulator steps through, and `cases.json` — per case: what it
//! checks (`purpose`), the call (`run`, `args`) and what must come out
//! (`output` lines, `out` parameters, `returned`, `error`, `writes`,
//! `triggers`, `rollback`, `pending`, `watch` at a `-- @MARKER` line,
//! `steps_into` a frame). After every case the tables must be unchanged.
//!
//! Then every case runs **for real** on the same database, and what it
//! prints, its OUT parameters, its result and its error must be what the
//! case expects — so the expectations are the database's own behaviour, and
//! the simulator is checked against them. (Real writes are committed: the
//! data is rebuilt after each case that writes. A MySQL error returns no
//! result set, so its lines before an error are not compared for real.)
//!
//! Needs the databases (a dialect without its URL is skipped):
//! ```text
//! KERNWAY_ORACLE_URL=oracle://user:pw@127.0.0.1:1521/FREEPDB1
//! KERNWAY_MYSQL_URL=mysql://user:pw@127.0.0.1:3306/db
//! ```
//! The table is written to target/sql-suite.md.

use kernway::db::{self, ConnConfig, Driver, Kind};
use kernway::sqlsim::ast::{Mode, Param};
use kernway::sqlsim::engine::{Bp, Control, Event, Loc, Outcome, Resume, Sim};
use kernway::sqlsim::lex::Dialect;
use serde_json::Value as J;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

struct Suite {
    dialect: Dialect,
    kind: Kind,
    env: &'static str,
    dir: &'static str,
    /// The file the simulator steps through.
    program: &'static str,
    /// Installed in the database first, in order.
    install: &'static [&'static str],
    /// Tables that must be the same after every run.
    tables: &'static [&'static str],
}

const SUITES: &[Suite] = &[
    Suite {
        dialect: Dialect::Oracle,
        kind: Kind::Oracle,
        env: "KERNWAY_ORACLE_URL",
        dir: "oracle",
        program: "suite.pkb",
        install: &["setup.sql", "suite.pkb"],
        tables: &["kw_suite_customer", "kw_suite_order"],
    },
    Suite {
        dialect: Dialect::MySql,
        kind: Kind::MySql,
        env: "KERNWAY_MYSQL_URL",
        dir: "mysql",
        program: "suite.sql",
        install: &["setup.sql", "suite.sql"],
        tables: &["kw_suite_customer", "kw_suite_order"],
    },
];

fn conn_from_url(url: &str, kind: Kind) -> ConnConfig {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (creds, host) = rest.rsplit_once('@').expect("user@host");
    let (user, password) = creds.split_once(':').unwrap_or((creds, ""));
    let (hostport, database) = host.split_once('/').unwrap_or((host, ""));
    let (h, port) = hostport.rsplit_once(':').map(|(h, p)| (h, p.parse().unwrap())).unwrap_or((hostport, kind.default_port()));
    ConnConfig { name: format!("{}-suite", kind.id()), kind, host: h.into(), port, database: database.into(), user: user.into(), password: password.into(), auto_commit: true, ..Default::default() }
}

fn dir_of(s: &Suite) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sql").join(s.dir)
}

/// The tables' rows, as text: compared before and after.
fn snapshot(drv: &mut dyn Driver, tables: &[&str]) -> Vec<String> {
    tables
        .iter()
        .map(|t| {
            let rs = drv.query(&format!("SELECT * FROM {t} ORDER BY 1"), 1000).unwrap_or_else(|e| panic!("{t}: {e}"));
            format!("{t}: {:?}", rs.rows)
        })
        .collect()
}

#[derive(Default)]
struct Log {
    events: Vec<Event>,
    frames: Vec<String>,
    watched: Vec<String>,
}

struct Rec {
    log: Rc<RefCell<Log>>,
    program: &'static str,
    bp: Option<u32>,
    watch: Option<String>,
    step_in: bool,
}

impl Control for Rec {
    fn breakpoint(&mut self, loc: &Loc) -> Bp {
        match self.bp {
            Some(l) if l == loc.line && loc.path.as_ref().is_some_and(|p| p.ends_with(self.program)) => Bp::Yes,
            _ => Bp::No,
        }
    }
    fn pause(&mut self, _r: &str, sim: &mut Sim) -> Resume {
        let mut log = self.log.borrow_mut();
        log.frames.extend(sim.frames.iter().map(|f| f.name.clone()));
        if let Some(w) = &self.watch {
            log.watched.push(sim.evaluate(w).map(|v| v.text()).unwrap_or_else(|e| format!("error: {e}")));
        }
        if self.step_in { Resume::StepIn } else { Resume::Continue }
    }
    fn event(&mut self, e: Event) {
        self.log.borrow_mut().events.push(e);
    }
}

/// Line (1-based) of `-- @NAME`.
fn marker(text: &str, name: &str) -> u32 {
    text.lines().position(|l| l.trim_end().ends_with(&format!("-- @{name}"))).map(|i| i as u32 + 1).unwrap_or_else(|| panic!("no -- @{name} marker"))
}

struct Row {
    case: String,
    purpose: String,
    run: String,
    expect: String,
    seen: String,
    ok: bool,
    /// The real run: what it gave, and whether that is what the case expects.
    real: String,
    real_ok: bool,
}

/// The parameters of `run` (`PKG.PROC` or `proc`) in the program's text.
fn params_of(text: &str, d: Dialect, run: &str) -> (Vec<Param>, bool) {
    let name = run.rsplit('.').next().unwrap_or(run);
    for u in kernway::sqlsim::parse::parse(text, d).unwrap_or_default() {
        for s in &u.subs {
            if s.name.eq_ignore_ascii_case(name) && s.block.is_some() {
                return (s.params.clone(), s.returns.is_some());
            }
        }
    }
    (vec![], false)
}

/// What a real run gave.
#[derive(Default)]
struct Real {
    output: Vec<String>,
    out: Vec<(String, String)>,
    returned: Option<String>,
    error: Option<String>,
}

fn cell(v: &Option<String>) -> String {
    v.clone().unwrap_or_else(|| "NULL".into())
}

/// Run the case on the database itself.
fn run_real(drv: &mut dyn Driver, my: Option<&mut db::mysql::MySql>, s: &Suite, text: &str, c: &J) -> Real {
    let run = c["run"].as_str().unwrap();
    let (params, is_fn) = params_of(text, s.dialect, run);
    let args: Vec<String> = match &c["args"] {
        J::Array(a) => a.iter().map(|v| v.as_str().unwrap_or("NULL").to_string()).collect(),
        _ => vec![],
    };
    let mut real = Real::default();
    match s.dialect {
        Dialect::Oracle => {
            let mut decl = String::new();
            let mut call_args = vec![];
            let mut outs = vec![];
            for (i, p) in params.iter().enumerate() {
                let a = args.get(i).cloned();
                if p.mode == Mode::In {
                    if let Some(a) = a {
                        call_args.push(a);
                    }
                } else {
                    let v = format!("v{i}");
                    let init = if p.mode == Mode::InOut { format!(" := {}", a.unwrap_or("NULL".into())) } else { String::new() };
                    decl.push_str(&format!("  {v} {}{init};\n", p.ty));
                    call_args.push(v.clone());
                    outs.push((p.name.to_ascii_uppercase(), v));
                }
            }
            let call = format!("{run}({})", call_args.join(", "));
            let call = if call_args.is_empty() { run.to_string() } else { call };
            let body = if is_fn { format!("DBMS_OUTPUT.PUT_LINE('#ret ' || {call});") } else { format!("{call};") };
            let shows: String = outs.iter().map(|(n, v)| format!("  DBMS_OUTPUT.PUT_LINE('#out {n}=' || {v});\n")).collect();
            let block = format!("DECLARE\n{decl}BEGIN\n  {body}\n{shows}EXCEPTION\n  WHEN OTHERS THEN\n    DBMS_OUTPUT.PUT_LINE('#err ' || SQLERRM);\nEND;");
            let _ = drv.query("BEGIN DBMS_OUTPUT.ENABLE(NULL); END;", 1);
            if let Err(e) = drv.query(&block, 1) {
                real.error = Some(format!("(block) {e}"));
                return real;
            }
            let rs = drv.query("SELECT COLUMN_VALUE FROM TABLE(kw_suite_output)", 10_000).unwrap_or_default();
            for r in rs.rows {
                let line = cell(&r[0]);
                let line = if r[0].is_none() { String::new() } else { line };
                if let Some(e) = line.strip_prefix("#err ") {
                    real.error = Some(e.to_string());
                } else if let Some(r) = line.strip_prefix("#ret ") {
                    real.returned = Some(r.to_string());
                } else if let Some(o) = line.strip_prefix("#out ") {
                    let (n, v) = o.split_once('=').unwrap_or((o, ""));
                    real.out.push((n.to_string(), v.to_string()));
                } else {
                    real.output.push(line);
                }
            }
        }
        _ => {
            let my = my.expect("mysql");
            let mut call_args = vec![];
            let mut outs = vec![];
            for (i, p) in params.iter().enumerate() {
                let a = args.get(i).cloned().unwrap_or("NULL".into());
                if p.mode == Mode::In {
                    call_args.push(a);
                } else {
                    let v = format!("@kw_real_{i}");
                    let init = if p.mode == Mode::InOut { a } else { "NULL".into() };
                    let _ = my.query_all(&format!("SET {v} = {init}"));
                    call_args.push(v.clone());
                    outs.push((p.name.to_ascii_uppercase(), v));
                }
            }
            if is_fn {
                match my.query_all(&format!("SELECT {run}({})", call_args.join(", "))) {
                    Ok(rs) => real.returned = rs.first().and_then(|r| r.rows.first()).map(|r| cell(&r[0])),
                    Err(e) => real.error = Some(e),
                }
                return real;
            }
            match my.query_all(&format!("CALL {run}({})", call_args.join(", "))) {
                Ok(results) => {
                    for r in results {
                        for row in r.rows {
                            real.output.push(row.iter().map(cell).collect::<Vec<_>>().join(" | "));
                        }
                    }
                }
                Err(e) => real.error = Some(e),
            }
            for (n, v) in outs {
                let got = my.query_all(&format!("SELECT {v}")).ok().and_then(|rs| rs.into_iter().next()).and_then(|r| r.rows.into_iter().next()).map(|r| cell(&r[0]));
                real.out.push((n, got.unwrap_or_default()));
            }
        }
    }
    real
}

/// The real run against what the case expects (and the simulator's error).
fn judge_real(r: &Real, c: &J, sim_error: Option<&str>, mysql: bool) -> (String, bool) {
    let mut bad = vec![];
    let mut seen = vec![format!("prints {}", if r.output.is_empty() { "nothing".into() } else { r.output.join(" / ") })];
    let skip_lines = mysql && r.error.is_some();
    if let Some(o) = c.get("output")
        && !skip_lines
    {
        let want: Vec<String> = o.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        if r.output != want {
            bad.push(format!("printed {:?}", r.output));
        }
    }
    for (k, v) in c["out"].as_object().into_iter().flatten() {
        let got = r.out.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str());
        seen.push(format!("{k} = {}", got.unwrap_or("(none)")));
        if got != v.as_str() {
            bad.push(format!("{k} = {got:?}"));
        }
    }
    if let Some(want) = c["returned"].as_str() {
        seen.push(format!("returns {}", r.returned.as_deref().unwrap_or("(nothing)")));
        if r.returned.as_deref() != Some(want) {
            bad.push(format!("returned {:?}", r.returned));
        }
    }
    match (c["error"].as_str(), &r.error) {
        (Some(w), Some(e)) => {
            seen.push(format!("error: {e}"));
            // The same error: the case's words, or the simulator's message holds the database's.
            if !e.contains(w) && !sim_error.is_some_and(|s| s.contains(e.trim())) {
                bad.push(format!("error {e:?} (simulator: {sim_error:?})"));
            }
        }
        (Some(_), None) => bad.push("no error".into()),
        (None, Some(e)) => {
            seen.push(format!("error: {e}"));
            bad.push(format!("unexpected error {e:?}"));
        }
        (None, None) => {}
    }
    let ok = bad.is_empty();
    let mut seen = seen.join("; ");
    if !ok {
        seen = format!("{seen} — ✗ {}", bad.join("; "));
    }
    (seen, ok)
}

fn run_case(cfg: &ConnConfig, s: &Suite, text: &str, path: &Path, c: &J) -> Row {
    let name = c["case"].as_str().unwrap_or("?").to_string();
    let run = c["run"].as_str().expect("run");
    let log = Rc::new(RefCell::new(Log::default()));
    let watch = &c["watch"];
    let step_in = c.get("steps_into").is_some();
    let bp = watch["at"].as_str().map(|m| marker(text, m));
    let cache = std::env::temp_dir().join(format!("kw-sql-suite-{}-{}", s.dir, std::process::id()));
    let simdb = kernway::sqlsim::db::open_cfg(cfg, Some(cache)).expect("connect");
    let mut sim = Sim::new(simdb, Box::new(Rec { log: log.clone(), program: s.program, bp, watch: watch["expr"].as_str().map(String::from), step_in }));
    sim.stop_on_entry(step_in);
    sim.load(s.program, Some(path.to_path_buf()), text.to_string()).unwrap();
    let args: Vec<(Option<String>, String)> = match &c["args"] {
        J::Array(a) => a.iter().map(|v| (None, v.as_str().unwrap_or("NULL").to_string())).collect(),
        J::Object(m) => m.iter().map(|(k, v)| (Some(k.clone()), v.as_str().unwrap_or("NULL").to_string())).collect(),
        _ => vec![],
    };
    let out: Outcome = sim.run(run, &args);
    let log = log.borrow();

    // DBMS_OUTPUT lines as they are; a MySQL result set as its rows, the
    // values of each joined by " | ".
    let outputs: Vec<String> = log
        .events
        .iter()
        .filter_map(|e| if let Event::Output { text, .. } = e { Some(text.clone()) } else { None })
        .flat_map(|t| match t.strip_prefix("result set:") {
            Some(rest) => rest.lines().skip(1).map(|row| row.trim().split(", ").map(|cell| cell.split_once(" = ").map(|(_, v)| v).unwrap_or(cell)).collect::<Vec<_>>().join(" | ")).collect::<Vec<_>>(),
            None => vec![t],
        })
        .collect();
    let writes: Vec<(String, Option<usize>)> = log.events.iter().filter_map(|e| if let Event::Write { table, count, .. } = e { Some((table.to_ascii_uppercase(), *count)) } else { None }).collect();
    let triggers: Vec<String> = log.events.iter().flat_map(|e| if let Event::Write { triggers, .. } = e { triggers.clone() } else { vec![] }).map(|t| t.to_ascii_uppercase()).collect();
    let rolled_back = log.events.iter().any(|e| matches!(e, Event::Rollback { .. }));

    let mut expect = vec![];
    let mut seen = vec![];
    let mut bad = vec![];
    if let Some(o) = c.get("output") {
        let want: Vec<String> = o.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        expect.push(format!("prints {}", if want.is_empty() { "nothing".into() } else { want.join(" / ") }));
        if outputs != want {
            bad.push(format!("printed {outputs:?}"));
        }
    }
    seen.push(format!("prints {}", if outputs.is_empty() { "nothing".into() } else { outputs.join(" / ") }));
    match (c["error"].as_str(), &out.error) {
        (Some(w), Some(e)) => {
            expect.push(format!("error ~ {w}"));
            seen.push(format!("error: {e}"));
            if !e.contains(w) {
                bad.push(format!("error {e:?}"));
            }
        }
        (Some(w), None) => {
            expect.push(format!("error ~ {w}"));
            bad.push("no error".into());
        }
        (None, Some(e)) => {
            seen.push(format!("error: {e}"));
            bad.push(format!("unexpected error {e:?}"));
        }
        (None, None) => {}
    }
    if let Some(m) = c["out"].as_object() {
        for (k, v) in m {
            let got = out.out_params.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.text());
            expect.push(format!("{k} = {}", v.as_str().unwrap()));
            seen.push(format!("{k} = {}", got.clone().unwrap_or_else(|| "(none)".into())));
            if got.as_deref() != v.as_str() {
                bad.push(format!("{k} = {got:?}"));
            }
        }
    }
    if let Some(r) = c["returned"].as_str() {
        let got = out.returned.as_ref().map(|v| v.text());
        expect.push(format!("returns {r}"));
        seen.push(format!("returns {}", got.clone().unwrap_or_else(|| "(nothing)".into())));
        if got.as_deref() != Some(r) {
            bad.push(format!("returned {got:?}"));
        }
    }
    // No write unless the case expects one: the simulator must not invent writes.
    let want_writes: Vec<(String, Option<usize>)> = c["writes"].as_array().map(|a| a.iter().map(|w| (w[0].as_str().unwrap().to_string(), w[1].as_u64().map(|n| n as usize))).collect()).unwrap_or_default();
    if !want_writes.is_empty() {
        expect.push(format!("writes (previewed) {}", want_writes.iter().map(|(t, n)| format!("{t}×{}", n.map(|n| n.to_string()).unwrap_or("?".into()))).collect::<Vec<_>>().join(", ")));
    }
    if !writes.is_empty() {
        seen.push(format!("writes {}", writes.iter().map(|(t, n)| format!("{t}×{}", n.map(|n| n.to_string()).unwrap_or("?".into()))).collect::<Vec<_>>().join(", ")));
    }
    if writes != want_writes {
        bad.push(format!("writes {writes:?}"));
    }
    for t in c["triggers"].as_array().into_iter().flatten() {
        let t = t.as_str().unwrap();
        expect.push(format!("names trigger {t}"));
        if !triggers.iter().any(|x| x.ends_with(t)) {
            bad.push(format!("triggers {triggers:?}"));
        }
    }
    if c["rollback"] == true {
        expect.push("rolled back".into());
        if !rolled_back {
            bad.push("no rollback".into());
        }
    }
    if let Some(n) = c["committed"].as_u64() {
        let commits: Vec<usize> = log.events.iter().filter_map(|e| if let Event::Commit { writes, .. } = e { Some(*writes) } else { None }).collect();
        expect.push(format!("commits {n} write(s)"));
        seen.push(format!("commits {commits:?}"));
        if commits.last() != Some(&(n as usize)) {
            bad.push(format!("commits {commits:?}"));
        }
    }
    if let Some(p) = c["pending"].as_u64() {
        expect.push(format!("{p} pending"));
        if out.pending_writes != p as usize {
            bad.push(format!("{} pending", out.pending_writes));
        }
    }
    if let Some(vals) = watch["values"].as_array() {
        let want: Vec<String> = vals.iter().map(|v| v.as_str().unwrap().to_string()).collect();
        expect.push(format!("watch {} = {}", watch["expr"].as_str().unwrap(), want.join(", ")));
        seen.push(format!("watched {}", log.watched.join(", ")));
        if log.watched != want {
            bad.push(format!("watched {:?}", log.watched));
        }
    }
    if let Some(f) = c["steps_into"].as_str() {
        expect.push(format!("steps into {f}"));
        if !log.frames.iter().any(|x| x.to_ascii_uppercase().ends_with(f)) {
            let mut fr = log.frames.clone();
            fr.dedup();
            bad.push(format!("frames {fr:?}"));
        }
    }
    let ok = bad.is_empty();
    let mut seen = seen.join("; ");
    if !ok {
        seen = format!("{seen} — ✗ {}", bad.join("; "));
    }
    let shown_args = match &c["args"] {
        J::Null => String::new(),
        a => a.to_string(),
    };
    Row { case: name, purpose: c["purpose"].as_str().unwrap_or("").into(), run: format!("{run}{shown_args}"), expect: expect.join("; "), seen, ok, real: out.error.clone().unwrap_or_default(), real_ok: true }
}

#[test]
fn sql_suite() {
    let mut md = String::from("# SQL suite\n\nThe SQL simulator against real databases (tests/sql_suite.rs): one case per behaviour; writes are previewed and the tables are checked unchanged after every run.\n");
    let mut failed = 0;
    for s in SUITES {
        let Ok(url) = std::env::var(s.env) else {
            eprintln!("skip {}: {} not set", s.dir, s.env);
            md.push_str(&format!("\n## {} — skipped ({} not set)\n", s.dir, s.env));
            continue;
        };
        let cfg = conn_from_url(&url, s.kind);
        let dir = dir_of(s);
        let mut drv: Box<dyn Driver> = match s.kind {
            Kind::Oracle => Box::new(db::oracle::Oracle::connect(&cfg).expect("connect")),
            _ => Box::new(db::mysql::MySql::connect(&cfg).expect("connect")),
        };
        for f in s.install {
            let text = std::fs::read_to_string(dir.join(f)).unwrap();
            for st in db::split_script(&text, s.dialect) {
                if let Err(e) = drv.query(&st.text, 10) {
                    panic!("{f} line {}: {e}\n{}", st.line, st.text);
                }
            }
        }
        let before = snapshot(drv.as_mut(), s.tables);
        let path = dir.join(s.program);
        let text = std::fs::read_to_string(&path).unwrap();
        let cases: Vec<J> = serde_json::from_str(&std::fs::read_to_string(dir.join("cases.json")).unwrap()).expect("cases.json");
        let filter = std::env::var("KERNWAY_SQL_CASE").ok();
        let picked: Vec<&J> = cases.iter().filter(|c| filter.as_deref().is_none_or(|f| c["case"].as_str().unwrap_or("").to_ascii_lowercase().contains(&f.to_ascii_lowercase()))).collect();
        let mut rows: Vec<Row> = picked.iter().map(|c| run_case(&cfg, s, &text, &path, c)).collect();
        let after = snapshot(drv.as_mut(), s.tables);
        // The same cases for real (`real` held the simulator's error until now).
        let mut my = (s.kind == Kind::MySql).then(|| db::mysql::MySql::connect(&cfg).expect("connect"));
        let reinstall = |drv: &mut dyn Driver| {
            for f in s.install {
                let text = std::fs::read_to_string(dir.join(f)).unwrap();
                for st in db::split_script(&text, s.dialect) {
                    drv.query(&st.text, 10).unwrap_or_else(|e| panic!("{f}: {e}"));
                }
            }
        };
        for (r, c) in rows.iter_mut().zip(&picked) {
            let sim_error = std::mem::take(&mut r.real);
            let got = run_real(drv.as_mut(), my.as_mut(), s, &text, c);
            let (seen, ok) = judge_real(&got, c, Some(sim_error.as_str()).filter(|e| !e.is_empty()), s.kind == Kind::MySql);
            r.real = seen;
            r.real_ok = ok;
            if c.get("writes").is_some() {
                reinstall(drv.as_mut());
            }
        }
        let ok = rows.iter().filter(|r| r.ok).count();
        let real_ok = rows.iter().filter(|r| r.real_ok).count();
        md.push_str(&format!("\n## {} — simulated {ok}/{n}, real {real_ok}/{n}\n\n| Sim | Real | Case | Purpose | Run | Expected | Simulated | Real |\n|:-:|:-:|---|---|---|---|---|---|\n", s.dir, n = rows.len()));
        for r in &rows {
            let esc = |t: &str| t.replace('|', "\\|").replace('\n', " ");
            let mark = |b: bool| if b { "✓" } else { "✗" };
            md.push_str(&format!("| {} | {} | {} | {} | `{}` | {} | {} | {} |\n", mark(r.ok), mark(r.real_ok), r.case, esc(&r.purpose), esc(&r.run), esc(&r.expect), esc(&r.seen), esc(&r.real)));
            if !r.ok {
                failed += 1;
                eprintln!("✗ simulated {} / {}: {}", s.dir, r.case, r.seen);
            }
            if !r.real_ok {
                failed += 1;
                eprintln!("✗ real {} / {}: {}", s.dir, r.case, r.real);
            }
        }
        if before != after {
            failed += 1;
            md.push_str(&format!("\n**✗ The tables changed** — before:\n\n```\n{}\n```\nafter:\n\n```\n{}\n```\n", before.join("\n"), after.join("\n")));
            eprintln!("✗ {}: tables changed", s.dir);
        } else {
            md.push_str("\nTables unchanged after every run ✓\n");
        }
    }
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/sql-suite.md");
    std::fs::write(&out, &md).unwrap();
    assert_eq!(failed, 0, "{failed} failed — see {}", out.display());
}
