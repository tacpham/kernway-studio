//! Code coverage: run a project's tests with a coverage engine, read the
//! report back, and show it (gutter stripes, a report tab, MCP).
//!
//! | Project            | Engine                                   | Report read                 |
//! |--------------------|------------------------------------------|-----------------------------|
//! | Maven              | JaCoCo Maven plugin (prepare-agent)      | `target/site/jacoco/*.xml`  |
//! | Gradle             | Gradle's JaCoCo plugin, via init script  | `build/reports/jacoco/…xml` |
//! | Cargo              | cargo-llvm-cov (kernway tools store)     | LCOV                        |
//! | .NET               | coverlet collector (`XPlat Code Coverage`)| Cobertura XML              |
//! | Python             | coverage.py (wheel from the tools store) | Cobertura XML               |
//! | Node (jest/vitest) | the test runner's own coverage           | LCOV                        |
//! | Node (other)       | V8's built-in coverage (`NODE_V8_COVERAGE`) | V8 JSON                  |
//! | Go                 | `go test -coverprofile`                  | Go cover profile            |
//! | Swift              | `swift test --enable-code-coverage`, then `llvm-cov export` | LCOV     |
//!
//! Nothing is installed into the user's project: cargo-llvm-cov and
//! coverage.py come from kernway's tools store (pinned, SHA-256 verified),
//! JaCoCo is resolved by Maven/Gradle themselves, and the rest is built in.
//!
//! Every report is turned into the same [`Report`]: per file, hits per line and
//! covered/total branches per line.

use crate::build::{self, ProjectInfo, Tool};
use serde_json::{Value as J, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// JaCoCo version used through Maven (Gradle uses its own pinned default).
pub const JACOCO: &str = "0.8.13";

// ---------------------------------------------------------------- model

/// Coverage of one source file. Lines are 1-based.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileCov {
    /// Executable line → times executed.
    pub lines: BTreeMap<u32, u64>,
    /// Line → (branches covered, branches total).
    pub branches: BTreeMap<u32, (u32, u32)>,
}

/// How a line is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineState {
    Covered,
    /// Executed, but some branches never taken.
    Partial,
    Missed,
}

impl FileCov {
    /// State of a 1-based line; `None` = not executable.
    pub fn state(&self, line: u32) -> Option<LineState> {
        let hits = *self.lines.get(&line)?;
        if hits == 0 {
            return Some(LineState::Missed);
        }
        match self.branches.get(&line) {
            Some((c, t)) if c < t => Some(LineState::Partial),
            _ => Some(LineState::Covered),
        }
    }

    /// Hover text for a line.
    pub fn tip(&self, line: u32) -> Option<String> {
        let hits = *self.lines.get(&line)?;
        let mut s = match hits {
            0 => "Not executed by any test".to_string(),
            1 => "Executed once".to_string(),
            n => format!("Executed {n} times"),
        };
        if let Some((c, t)) = self.branches.get(&line) {
            s.push_str(&format!("\nBranches: {c} of {t} taken"));
        }
        Some(s)
    }

    pub fn totals(&self) -> Totals {
        Totals {
            lines_covered: self.lines.values().filter(|h| **h > 0).count() as u64,
            lines_total: self.lines.len() as u64,
            branches_covered: self.branches.values().map(|b| b.0 as u64).sum(),
            branches_total: self.branches.values().map(|b| b.1 as u64).sum(),
        }
    }

    /// Lines never executed, as compact ranges (`3-5, 9`).
    pub fn missed_ranges(&self) -> String {
        let mut out: Vec<String> = vec![];
        let mut run: Option<(u32, u32)> = None;
        let flush = |run: Option<(u32, u32)>, out: &mut Vec<String>| {
            if let Some((a, b)) = run {
                out.push(if a == b { a.to_string() } else { format!("{a}-{b}") });
            }
        };
        let mut prev_exec: Option<u32> = None;
        for (&l, &h) in &self.lines {
            if h == 0 {
                // Consecutive executable lines extend the run, even across
                // non-executable lines (blank lines, braces) in between.
                run = match run {
                    Some((a, b)) if prev_exec == Some(b) => Some((a, l)),
                    r => {
                        flush(r, &mut out);
                        Some((l, l))
                    }
                };
            }
            prev_exec = Some(l);
        }
        flush(run, &mut out);
        out.join(", ")
    }

    /// Add another measurement of the same file. `sum`: counts add up
    /// (separate runs); otherwise the larger wins (the same run reported twice).
    fn merge(&mut self, o: &FileCov, sum: bool) {
        for (l, h) in &o.lines {
            let e = self.lines.entry(*l).or_insert(0);
            *e = if sum { *e + h } else { (*e).max(*h) };
        }
        for (l, (c, t)) in &o.branches {
            let e = self.branches.entry(*l).or_insert((0, 0));
            *e = if *t == e.1 { (e.0.max(*c), *t) } else if *t > e.1 { (*c, *t) } else { *e };
        }
    }
}

/// Counters for a file, a folder or the whole report.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Totals {
    pub lines_covered: u64,
    pub lines_total: u64,
    pub branches_covered: u64,
    pub branches_total: u64,
}

impl Totals {
    pub fn add(&mut self, o: Totals) {
        self.lines_covered += o.lines_covered;
        self.lines_total += o.lines_total;
        self.branches_covered += o.branches_covered;
        self.branches_total += o.branches_total;
    }
    /// Line coverage in percent (`None` = nothing executable).
    pub fn line_pct(&self) -> Option<f64> {
        (self.lines_total > 0).then(|| self.lines_covered as f64 * 100.0 / self.lines_total as f64)
    }
    pub fn branch_pct(&self) -> Option<f64> {
        (self.branches_total > 0).then(|| self.branches_covered as f64 * 100.0 / self.branches_total as f64)
    }
    pub fn to_json(&self) -> J {
        json!({
            "lines": { "covered": self.lines_covered, "total": self.lines_total, "percent": self.line_pct().map(round1) },
            "branches": { "covered": self.branches_covered, "total": self.branches_total, "percent": self.branch_pct().map(round1) },
        })
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// A coverage report: absolute source path → coverage.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub files: BTreeMap<PathBuf, FileCov>,
    /// The raw report files it was read from.
    pub sources: Vec<PathBuf>,
    /// What produced it ("JaCoCo (Maven)", …).
    pub engine: String,
    pub created: Option<SystemTime>,
    /// Problems while reading (unreadable report, file not found…).
    pub warnings: Vec<String>,
}

impl Report {
    pub fn totals(&self) -> Totals {
        let mut t = Totals::default();
        for f in self.files.values() {
            t.add(f.totals());
        }
        t
    }

    pub fn file(&self, path: &Path) -> Option<&FileCov> {
        self.files.get(path).or_else(|| self.files.get(&std::fs::canonicalize(path).ok()?))
    }

    fn add_file(&mut self, path: PathBuf, cov: FileCov, sum: bool) {
        match self.files.get_mut(&path) {
            Some(f) => f.merge(&cov, sum),
            None => {
                self.files.insert(path, cov);
            }
        }
    }

    /// Merge another report (a separate run: counts add up).
    pub fn absorb(&mut self, o: Report) {
        for (p, f) in o.files {
            self.add_file(p, f, true);
        }
        self.sources.extend(o.sources);
        self.warnings.extend(o.warnings);
    }

    /// Keep only files inside `root` that exist, minus dependency folders
    /// and the tests themselves (as IntelliJ does: coverage is of the code
    /// under test).
    pub fn retain_project(&mut self, root: &Path) {
        let skip = ["node_modules", ".venv", "venv", "site-packages", ".cargo", "target/debug/build"];
        self.files.retain(|p, f| {
            p.starts_with(root) && !f.lines.is_empty() && p.is_file() && !is_test_file(p.strip_prefix(root).unwrap_or(p)) && {
                let s = p.to_string_lossy();
                !skip.iter().any(|d| s.contains(&format!("/{d}/")) || s.contains(&format!("\\{d}\\")))
            }
        });
    }

    /// Summary for agents: totals, then per file the percentages and the lines
    /// never executed (`limit` files, worst first).
    pub fn to_json(&self, root: Option<&Path>, limit: usize, path_filter: Option<&str>) -> J {
        let rel = |p: &Path| root.and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p).to_string_lossy().replace('\\', "/");
        let mut files: Vec<(&PathBuf, &FileCov, Totals)> = self
            .files
            .iter()
            .filter(|(p, _)| path_filter.is_none_or(|f| rel(p).contains(f)))
            .map(|(p, f)| (p, f, f.totals()))
            .collect();
        files.sort_by(|a, b| a.2.line_pct().partial_cmp(&b.2.line_pct()).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(b.0)));
        let shown: Vec<J> = files
            .iter()
            .take(limit)
            .map(|(p, f, t)| {
                let mut j = t.to_json();
                j["file"] = json!(rel(p));
                j["missedLines"] = json!(f.missed_ranges());
                let partial: Vec<u32> = f.lines.keys().copied().filter(|l| f.state(*l) == Some(LineState::Partial)).collect();
                if !partial.is_empty() {
                    j["partialBranchLines"] = json!(partial);
                }
                j
            })
            .collect();
        let mut j = self.totals().to_json();
        j["engine"] = json!(self.engine);
        j["fileCount"] = json!(files.len());
        j["files"] = json!(shown);
        if files.len() > limit {
            j["truncated"] = json!(format!("{} more files; pass limit or path to see them", files.len() - limit));
        }
        if !self.warnings.is_empty() {
            j["warnings"] = json!(self.warnings);
        }
        j
    }
}

/// A test source (by folder or name), relative to the project root:
/// `test/`, `tests/`, `__tests__/`, `src/test/`, `*.test.ts`, `*.spec.js`,
/// `test_*.py`, `*_test.py`, `*_test.go`, `*Tests.cs`…
pub fn is_test_file(rel: &Path) -> bool {
    let dirs: Vec<String> = rel.parent().map(|d| d.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect()).unwrap_or_default();
    if dirs.iter().any(|d| matches!(d.as_str(), "test" | "tests" | "__tests__" | "spec")) || dirs.iter().any(|d| d.ends_with(".tests") || d.ends_with(".test")) {
        return true;
    }
    let name = rel.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = name.split('.').next().unwrap_or("");
    name.contains(".test.") || name.contains(".spec.") || (name.ends_with(".py") && (stem.starts_with("test_") || stem.ends_with("_test")))
        || name.ends_with("_test.go") || (name.ends_with(".cs") && (stem.ends_with("Tests") || stem.ends_with("Test")))
}

// ---------------------------------------------------------------- report formats

/// Resolve a path from a report: absolute, else against each base.
fn resolve(p: &str, bases: &[&Path]) -> PathBuf {
    let p = p.trim();
    let raw = Path::new(p);
    let found = if raw.is_absolute() { Some(raw.to_path_buf()) } else { bases.iter().map(|b| b.join(raw)).find(|c| c.is_file()) };
    let path = found.unwrap_or_else(|| bases.first().map(|b| b.join(raw)).unwrap_or_else(|| raw.to_path_buf()));
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// LCOV (`SF:`, `DA:`, `BRDA:`, `end_of_record`), from cargo-llvm-cov, jest, vitest…
pub fn parse_lcov(text: &str, base: &Path) -> Report {
    let mut r = Report::default();
    let mut cur: Option<(PathBuf, FileCov)> = None;
    // BRDA: line → (taken, total), accumulated per record.
    for line in text.lines() {
        let line = line.trim();
        if let Some(sf) = line.strip_prefix("SF:") {
            cur = Some((resolve(sf, &[base]), FileCov::default()));
        } else if let Some(da) = line.strip_prefix("DA:") {
            let mut it = da.split(',');
            if let (Some(l), Some(h), Some((_, f))) = (it.next().and_then(|v| v.parse::<u32>().ok()), it.next(), cur.as_mut()) {
                let h = h.parse::<f64>().map(|v| v.max(0.0) as u64).unwrap_or(0);
                // Several DA lines for one line (macros, generics): keep the max.
                let e = f.lines.entry(l).or_insert(0);
                *e = (*e).max(h);
            }
        } else if let Some(br) = line.strip_prefix("BRDA:") {
            let parts: Vec<&str> = br.split(',').collect();
            if let (Some(l), Some(taken), Some((_, f))) = (parts.first().and_then(|v| v.parse::<u32>().ok()), parts.get(3), cur.as_mut()) {
                let e = f.branches.entry(l).or_insert((0, 0));
                e.1 += 1;
                if *taken != "-" && taken.parse::<u64>().unwrap_or(0) > 0 {
                    e.0 += 1;
                }
            }
        } else if line == "end_of_record"
            && let Some((p, f)) = cur.take()
        {
            r.add_file(p, f, false);
        }
    }
    r
}

/// Cobertura XML: coverlet (.NET), coverage.py.
pub fn parse_cobertura(text: &str, report_dir: &Path, root: &Path) -> Result<Report, String> {
    let doc = roxmltree::Document::parse(text).map_err(|e| format!("not a valid Cobertura report: {e}"))?;
    let sources: Vec<PathBuf> = doc.descendants().filter(|n| n.has_tag_name("source")).filter_map(|n| n.text()).map(|t| PathBuf::from(t.trim())).collect();
    let mut bases: Vec<&Path> = sources.iter().map(PathBuf::as_path).collect();
    bases.push(root);
    bases.push(report_dir);
    let mut r = Report::default();
    for class in doc.descendants().filter(|n| n.has_tag_name("class")) {
        let Some(name) = class.attribute("filename") else { continue };
        let mut f = FileCov::default();
        // Only the class's own <lines> (methods repeat them).
        for lines in class.children().filter(|n| n.has_tag_name("lines")) {
            for l in lines.children().filter(|n| n.has_tag_name("line")) {
                let Some(no) = l.attribute("number").and_then(|v| v.parse::<u32>().ok()) else { continue };
                let hits = l.attribute("hits").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0).max(0.0) as u64;
                let e = f.lines.entry(no).or_insert(0);
                *e = (*e).max(hits);
                if l.attribute("branch").is_some_and(|b| b.eq_ignore_ascii_case("true"))
                    && let Some((c, t)) = l.attribute("condition-coverage").and_then(condition_coverage)
                {
                    f.branches.insert(no, (c, t));
                }
            }
        }
        r.add_file(resolve(name, &bases), f, false);
    }
    Ok(r)
}

/// `"50% (1/2)"` → (1, 2).
fn condition_coverage(s: &str) -> Option<(u32, u32)> {
    let inner = s.split('(').nth(1)?.trim_end_matches(')');
    let (a, b) = inner.split_once('/')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// JaCoCo XML. Source files are named by package + file name, so they are
/// looked up among the project's sources (`index`), preferring `module`.
pub fn parse_jacoco(text: &str, module: &Path, index: &SourceIndex) -> Result<Report, String> {
    // JaCoCo writes a DOCTYPE pointing at report.dtd; roxmltree must allow it.
    let opts = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let doc = roxmltree::Document::parse_with_options(text, opts).map_err(|e| format!("not a valid JaCoCo report: {e}"))?;
    let mut r = Report::default();
    for pkg in doc.descendants().filter(|n| n.has_tag_name("package")) {
        let pname = pkg.attribute("name").unwrap_or("");
        for sf in pkg.children().filter(|n| n.has_tag_name("sourcefile")) {
            let Some(fname) = sf.attribute("name") else { continue };
            let rel = if pname.is_empty() { fname.to_string() } else { format!("{pname}/{fname}") };
            let Some(path) = index.find(&rel, module) else {
                r.warnings.push(format!("source not found for {rel}"));
                continue;
            };
            let mut f = FileCov::default();
            for l in sf.children().filter(|n| n.has_tag_name("line")) {
                let num = |a: &str| l.attribute(a).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
                let nr = num("nr");
                if nr == 0 {
                    continue;
                }
                // ci = covered instructions: JaCoCo has no hit counts.
                f.lines.insert(nr, if num("ci") > 0 { 1 } else { 0 });
                let (mb, cb) = (num("mb"), num("cb"));
                if mb + cb > 0 {
                    f.branches.insert(nr, (cb, mb + cb));
                }
            }
            r.add_file(path, f, false);
        }
    }
    Ok(r)
}

/// Go cover profile (`mode: count`, `pkg/file.go:3.14,5.2 2 1`).
pub fn parse_go(text: &str, root: &Path) -> Report {
    // Import paths start with the module path from go.mod.
    let module = std::fs::read_to_string(root.join("go.mod"))
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.trim().strip_prefix("module ").map(|m| m.trim().trim_matches('"').to_string())))
        .unwrap_or_default();
    let mut r = Report::default();
    let mut per: HashMap<PathBuf, FileCov> = HashMap::new();
    for line in text.lines().skip_while(|l| l.starts_with("mode:")) {
        // name:startLine.startCol,endLine.endCol numStmts count
        let Some((loc, rest)) = line.rsplit_once(':') else { continue };
        let mut it = rest.split_whitespace();
        let (Some(range), Some(_stmts), Some(count)) = (it.next(), it.next(), it.next()) else { continue };
        let count: u64 = count.parse().unwrap_or(0);
        let Some((a, b)) = range.split_once(',') else { continue };
        let line_of = |s: &str| s.split('.').next().and_then(|v| v.parse::<u32>().ok());
        let (Some(start), Some(end)) = (line_of(a), line_of(b)) else { continue };
        let rel = loc.strip_prefix(&module).map(|s| s.trim_start_matches('/')).unwrap_or(loc);
        let path = resolve(rel, &[root]);
        let f = per.entry(path).or_default();
        for l in start..=end {
            // A line in several blocks: a block that ran counts.
            let e = f.lines.entry(l).or_insert(0);
            *e = (*e).max(count);
        }
    }
    for (p, f) in per {
        r.add_file(p, f, false);
    }
    r
}

/// V8 coverage JSON files written by Node with `NODE_V8_COVERAGE=dir`.
/// Ranges are nested (function, then blocks inside); a line's count is the
/// count of the innermost range around its first non-blank character.
pub fn parse_v8_dir(dir: &Path, root: &Path) -> Report {
    let mut r = Report::default();
    let Ok(rd) = std::fs::read_dir(dir) else { return r };
    for e in rd.flatten() {
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        let Ok(j) = serde_json::from_str::<J>(&text) else { continue };
        for script in j["result"].as_array().into_iter().flatten() {
            let Some(url) = script["url"].as_str() else { continue };
            let Some(path) = url.strip_prefix("file://").map(|p| PathBuf::from(percent_decode(p))) else { continue };
            if !path.starts_with(root) || path.components().any(|c| c.as_os_str() == "node_modules") {
                continue;
            }
            let Ok(src) = std::fs::read_to_string(&path) else { continue };
            let mut ranges: Vec<(usize, usize, u64)> = vec![];
            for f in script["functions"].as_array().into_iter().flatten() {
                for rg in f["ranges"].as_array().into_iter().flatten() {
                    let s = rg["startOffset"].as_u64().unwrap_or(0) as usize;
                    let e = rg["endOffset"].as_u64().unwrap_or(0) as usize;
                    ranges.push((s, e, rg["count"].as_u64().unwrap_or(0)));
                }
            }
            let ts = path.extension().is_some_and(|e| matches!(e.to_str(), Some("ts" | "mts" | "cts" | "tsx")));
            let cov = v8_lines(&src, &ranges, ts);
            r.add_file(std::fs::canonicalize(&path).unwrap_or(path), cov, true);
        }
    }
    r
}

/// Lines of `src` from V8 ranges (offsets are UTF-16 code units).
///
/// TypeScript run by Node itself (type stripping, Node 22.18+ / 23.6+) keeps
/// every character's position, so the offsets fit the `.ts` file as is;
/// `ts` = also skip type-only lines (interfaces, type aliases, declares),
/// which are erased and never run.
pub fn v8_lines(src: &str, ranges: &[(usize, usize, u64)], ts: bool) -> FileCov {
    let mut f = FileCov::default();
    let mut off = 0usize; // UTF-16 offset of the line start
    let mut in_block_comment = false;
    // Brace depth inside an interface / type literal being skipped.
    let mut type_depth: i32 = 0;
    for (i, line) in src.split('\n').enumerate() {
        let t = line.trim();
        let lead: usize = line.chars().take_while(|c| c.is_whitespace()).map(char::len_utf16).sum();
        let len: usize = line.chars().map(char::len_utf16).sum::<usize>() + 1;
        let mut code = !t.is_empty();
        if in_block_comment {
            code = false;
            if t.contains("*/") {
                in_block_comment = false;
            }
        } else if t.starts_with("/*") {
            code = false;
            in_block_comment = !t.contains("*/");
        }
        // TypeScript declarations erased at run time (tracked before the
        // brace filter below, which would hide their closing `}`).
        if ts && code {
            if type_depth > 0 {
                code = false;
                type_depth += t.matches('{').count() as i32 - t.matches('}').count() as i32;
            } else {
                let decl = t.strip_prefix("export ").unwrap_or(t);
                let decl = decl.strip_prefix("declare ").unwrap_or(decl);
                if decl.starts_with("interface ") || decl.starts_with("type ") || decl.starts_with("abstract interface ") {
                    code = false;
                    type_depth = (t.matches('{').count() as i32 - t.matches('}').count() as i32).max(0);
                }
            }
        }
        // Not statements: comments, lone braces, imports.
        if t.starts_with("//") || t.starts_with('*') || matches!(t, "}" | "{" | "};" | "})" | "});" | ")" | ");" | "]" | "];") || t.starts_with("import ") || t.starts_with("#!") {
            code = false;
        }
        if code {
            let at = off + lead;
            let inner = ranges.iter().filter(|(s, e, _)| *s <= at && at < *e).min_by_key(|(s, e, _)| e - s);
            if let Some((_, _, c)) = inner {
                f.lines.insert(i as u32 + 1, *c);
            }
        }
        off += len;
    }
    f
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Project source files by name, to resolve JaCoCo's `package/File.java`.
#[derive(Default)]
pub struct SourceIndex {
    by_name: HashMap<String, Vec<PathBuf>>,
}

impl SourceIndex {
    pub fn build(root: &Path) -> SourceIndex {
        let mut idx = SourceIndex::default();
        fn walk(dir: &Path, depth: usize, idx: &mut SourceIndex) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                let n = e.file_name().to_string_lossy().into_owned();
                if p.is_dir() {
                    if depth < 20 && !n.starts_with('.') && !crate::project::IGNORED_DIRS.contains(&n.as_str()) && n != "build" {
                        walk(&p, depth + 1, idx);
                    }
                } else if [".java", ".kt", ".groovy", ".scala"].iter().any(|x| n.ends_with(x)) {
                    idx.by_name.entry(n).or_default().push(p);
                }
            }
        }
        walk(root, 0, &mut idx);
        idx
    }

    /// The file whose path ends with `rel` (`com/acme/Shop.java`), preferring one under `module`.
    pub fn find(&self, rel: &str, module: &Path) -> Option<PathBuf> {
        let name = rel.rsplit('/').next()?;
        let cands: Vec<&PathBuf> = self.by_name.get(name)?.iter().filter(|p| p.to_string_lossy().replace('\\', "/").ends_with(rel)).collect();
        let pick = cands.iter().find(|p| p.starts_with(module)).or(cands.first())?;
        Some(std::fs::canonicalize(pick).unwrap_or_else(|_| (*pick).clone()))
    }
}

// ---------------------------------------------------------------- running

/// The coverage engine chosen for a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    JacocoMaven,
    JacocoGradle,
    LlvmCov,
    Coverlet,
    CoveragePy,
    Jest,
    Vitest,
    V8,
    Go,
    Swift,
}

impl Engine {
    pub fn label(self) -> &'static str {
        match self {
            Engine::JacocoMaven => "JaCoCo (Maven)",
            Engine::JacocoGradle => "JaCoCo (Gradle)",
            Engine::LlvmCov => "cargo-llvm-cov",
            Engine::Coverlet => "coverlet",
            Engine::CoveragePy => "coverage.py",
            Engine::Jest => "Jest",
            Engine::Vitest => "Vitest",
            Engine::V8 => "Node.js (V8)",
            Engine::Go => "go test -cover",
            Engine::Swift => "swift test (llvm-cov)",
        }
    }
}

/// How to run the tests with coverage (decided without touching the network).
#[derive(Clone, Debug)]
pub struct Plan {
    pub root: PathBuf,
    pub engine: Engine,
    /// `.kernway/coverage` in the project: raw data and reports we write.
    pub out: PathBuf,
    pub info: ProjectInfo,
    /// Python interpreter (CoveragePy).
    pub python: Option<PathBuf>,
}

/// Python project markers (the build module does not know Python).
pub fn is_python(root: &Path) -> bool {
    ["pyproject.toml", "setup.py", "setup.cfg", "pytest.ini", "tox.ini", "requirements.txt"].iter().any(|f| root.join(f).is_file())
}

/// The project's interpreter: a virtualenv in the project, else python3.
pub fn python_of(root: &Path) -> Option<PathBuf> {
    for v in [".venv", "venv", "env"] {
        for exe in ["bin/python", "Scripts/python.exe"] {
            let p = root.join(v).join(exe);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    crate::dap::providers::which(&["python3", "python"], "KERNWAY_PYTHON")
}

pub fn plan(root: &Path) -> Result<Plan, String> {
    let info = build::detect(root);
    let out = root.join(".kernway").join("coverage");
    let mut python = None;
    let engine = match info.tool {
        Tool::Maven => Engine::JacocoMaven,
        Tool::Gradle => Engine::JacocoGradle,
        Tool::Cargo => Engine::LlvmCov,
        Tool::Dotnet => Engine::Coverlet,
        Tool::Go => Engine::Go,
        Tool::Swift => Engine::Swift,
        Tool::Npm => {
            let pkg: J = std::fs::read_to_string(root.join("package.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(J::Null);
            let test = pkg["scripts"]["test"].as_str().unwrap_or("");
            if test.contains("vitest") {
                Engine::Vitest
            } else if test.contains("jest") {
                Engine::Jest
            } else if test.is_empty() || test.contains("no test specified") {
                return Err("package.json has no test script".into());
            } else {
                Engine::V8
            }
        }
        Tool::None if is_python(root) || has_python_tests(root) => {
            python = Some(python_of(root).ok_or("Python was not found — install Python 3")?);
            Engine::CoveragePy
        }
        Tool::Make => return Err("coverage is not available for make projects (C / assembly) yet".into()),
        Tool::None => return Err("no tests to run: open a Maven, Gradle, Cargo, .NET, Node, Go or Python project".into()),
    };
    Ok(Plan { root: root.to_path_buf(), engine, out, info, python })
}

fn has_python_tests(root: &Path) -> bool {
    let names = |d: &Path| std::fs::read_dir(d).map(|rd| rd.flatten().any(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        n.starts_with("test_") && n.ends_with(".py")
    })).unwrap_or(false);
    names(root) || names(&root.join("tests"))
}

/// Where kernway keeps a tool from its store.
fn tool_dir(name: &str) -> Option<PathBuf> {
    let v = crate::tools::version(name)?;
    Some(crate::settings::config_dir()?.join("tools").join(name).join(v))
}

fn exe(n: &str) -> String {
    if cfg!(windows) { format!("{n}.exe") } else { n.to_string() }
}

fn q(p: &Path) -> String {
    format!("\"{}\"", p.display())
}

/// `VAR=value cmd` for the platform shell.
fn with_env(vars: &[(&str, String)], cmd: &str) -> String {
    if cfg!(windows) {
        let sets: Vec<String> = vars.iter().map(|(k, v)| format!("set \"{k}={v}\"")).collect();
        format!("{} && {cmd}", sets.join(" && "))
    } else {
        let sets: Vec<String> = vars.iter().map(|(k, v)| format!("{k}=\"{v}\"")).collect();
        format!("{} {cmd}", sets.join(" "))
    }
}

/// Run `b` after `a` whatever `a`'s exit status.
fn then_always(a: &str, b: &str) -> String {
    if cfg!(windows) { format!("{a} & {b}") } else { format!("{a}; {b}") }
}

/// Install what the plan needs (may download) and return the shell command.
/// Clears the previous run's raw data. `log` receives progress lines.
pub fn prepare(plan: &Plan, log: &dyn Fn(String)) -> Result<String, String> {
    if plan.out.is_dir() {
        // Only our own folder (.kernway/coverage), rebuilt by every run.
        let _ = std::fs::remove_dir_all(&plan.out);
    }
    // `.kernway/` with its .gitignore (coverage/ is not committed).
    let _ = crate::workspace::ProjectDir::new(&plan.root).ensure();
    std::fs::create_dir_all(&plan.out).map_err(|e| format!("{}: {e}", plan.out.display()))?;
    let root = &plan.root;
    let out = &plan.out;
    Ok(match plan.engine {
        Engine::JacocoMaven => {
            let mvn = crate::dap::providers::java_env::maven(Some(root), None).map(|p| q(&p)).unwrap_or_else(|| "mvn".into());
            let j = format!("org.jacoco:jacoco-maven-plugin:{JACOCO}");
            // Test failures still produce a report.
            format!("{mvn} -B -Dmaven.test.failure.ignore=true {j}:prepare-agent test {j}:report")
        }
        Engine::JacocoGradle => {
            let g = crate::dap::providers::java_env::gradle(Some(root)).map(|p| q(&p)).unwrap_or_else(|| "gradle".into());
            let init = out.join("kernway-jacoco.gradle");
            std::fs::write(&init, GRADLE_INIT).map_err(|e| e.to_string())?;
            format!("{g} --init-script {} test jacocoTestReport", q(&init))
        }
        Engine::LlvmCov => {
            let bin = install_cargo_llvm_cov(log)?;
            let lcov = out.join("lcov.info");
            // llvm-tools: the profile tools of the active toolchain (rustup).
            let tools = if crate::dap::providers::which(&["rustup"], "KERNWAY_RUSTUP").is_some() { "rustup component add llvm-tools-preview && " } else { "" };
            format!("{tools}{} llvm-cov --workspace --ignore-run-fail --lcov --output-path {}", q(&bin), q(&lcov))
        }
        Engine::Coverlet => {
            let dotnet = crate::dotnet::dotnet_exe().map(|p| q(&p)).unwrap_or_else(|| "dotnet".into());
            let missing = test_projects_without_coverlet(root);
            if !missing.is_empty() {
                return Err(format!(
                    "These test projects do not reference the coverlet collector, so .NET cannot measure coverage:\n  {}\nAdd it with: dotnet add <project> package coverlet.collector",
                    missing.join("\n  ")
                ));
            }
            format!("{dotnet} test --collect:\"XPlat Code Coverage\" --results-directory {}", q(&out.join("dotnet")))
        }
        Engine::CoveragePy => {
            let py = plan.python.clone().ok_or("no Python interpreter")?;
            let lib = install_coverage_py(log)?;
            let data = out.join(".coverage");
            let has_pytest = studio_sys::process::command(&py).args(["-c", "import pytest"]).current_dir(root).status().is_ok_and(|s| s.success());
            let runner = if has_pytest { "-m pytest" } else { "-m unittest discover" };
            let sep = if cfg!(windows) { ";" } else { ":" };
            let pp = match std::env::var("PYTHONPATH") {
                Ok(v) if !v.is_empty() => format!("{}{sep}{v}", lib.display()),
                _ => lib.display().to_string(),
            };
            let env = [("PYTHONPATH", pp), ("COVERAGE_FILE", data.display().to_string())];
            let run = with_env(&env, &format!("{} -m coverage run --branch --source={} {runner}", q(&py), q(root)));
            let xml = with_env(&env, &format!("{} -m coverage xml -o {}", q(&py), q(&out.join("coverage.xml"))));
            then_always(&run, &xml)
        }
        Engine::Jest => format!("npm test -- --coverage --coverageReporters=lcov --coverageDirectory={}", q(&out.join("js"))),
        Engine::Vitest => format!("npm test -- --coverage.enabled --coverage.reporter=lcov --coverage.reportsDirectory={}", q(&out.join("js"))),
        Engine::V8 => with_env(&[("NODE_V8_COVERAGE", out.join("v8").display().to_string())], "npm test"),
        Engine::Go => format!("go test -covermode=count -coverprofile={} ./...", q(&out.join("go.out"))),
        Engine::Swift => {
            if cfg!(windows) {
                return Err("Swift coverage is not supported on Windows yet".into());
            }
            // The test bundle's binary: …PackageTests.xctest/Contents/MacOS/… on
            // macOS, the .xctest file itself on Linux.
            let (llvm_cov, find) = if cfg!(target_os = "macos") {
                ("xcrun llvm-cov", "find .build/debug/ -path '*PackageTests.xctest/Contents/MacOS/*PackageTests' -type f | head -n 1")
            } else {
                ("llvm-cov", "find .build/debug/ -maxdepth 1 -name '*PackageTests.xctest' -type f | head -n 1")
            };
            let export = format!(
                "{llvm_cov} export -format=lcov -instr-profile .build/debug/codecov/default.profdata \"$({find})\" -ignore-filename-regex='\\.build/' > {}",
                q(&out.join("lcov.info"))
            );
            then_always(&format!("swift test --enable-code-coverage{}", crate::build::swift_test_flags()), &export)
        }
    })
}

/// Applies JaCoCo to every Java project of the build and writes an XML report
/// after the tests, even when tests fail.
const GRADLE_INIT: &str = r#"// Written by kernway studio for "Run Tests with Coverage".
allprojects {
    plugins.withId('java') {
        apply plugin: 'jacoco'
        tasks.withType(Test).configureEach { ignoreFailures = true; finalizedBy 'jacocoTestReport' }
        tasks.matching { it.name == 'jacocoTestReport' }.configureEach { reports { xml.required = true } }
    }
}
"#;

/// .NET test projects (`IsTestProject`, a test SDK or xunit/nunit/mstest)
/// that lack `coverlet.collector`.
fn test_projects_without_coverlet(root: &Path) -> Vec<String> {
    crate::dotnet::projects(root)
        .iter()
        .filter_map(|p| {
            let path = root.join(&p.dir);
            let csproj = std::fs::read_dir(&path).ok()?.flatten().map(|e| e.path()).find(|f| f.extension().is_some_and(|e| e == "csproj" || e == "fsproj" || e == "vbproj"))?;
            let t = std::fs::read_to_string(&csproj).ok()?;
            let test = t.contains("Microsoft.NET.Test.Sdk") || t.contains("<IsTestProject>true") || t.contains("xunit") || t.contains("NUnit") || t.contains("MSTest");
            (test && !t.contains("coverlet.collector")).then(|| csproj.strip_prefix(root).unwrap_or(&csproj).display().to_string())
        })
        .collect()
}

/// cargo-llvm-cov from kernway's tools store (downloaded once).
pub fn install_cargo_llvm_cov(log: &dyn Fn(String)) -> Result<PathBuf, String> {
    let dir = tool_dir("cargo-llvm-cov").ok_or("cargo-llvm-cov missing from the tools manifest")?;
    let bin = dir.join(exe("cargo-llvm-cov"));
    if bin.is_file() {
        return Ok(bin);
    }
    let cache = dir.parent().ok_or("bad tools path")?.join("downloads");
    let f = crate::tools::fetch("cargo-llvm-cov", &crate::tools::target(), &cache, log)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    log("Unpacking cargo-llvm-cov…".into());
    let st = studio_sys::process::command("tar").arg("-xf").arg(&f).arg("-C").arg(&dir).status().map_err(|e| format!("tar: {e}"))?;
    let _ = std::fs::remove_dir_all(&cache);
    if !st.success() || !bin.is_file() {
        return Err(format!("unpacking cargo-llvm-cov into {} failed", dir.display()));
    }
    log(format!("cargo-llvm-cov installed in {}", dir.display()));
    Ok(bin)
}

/// coverage.py's pure-Python wheel, unpacked into the tools store; returned
/// folder goes on PYTHONPATH (nothing is installed into the project's Python).
pub fn install_coverage_py(log: &dyn Fn(String)) -> Result<PathBuf, String> {
    let dir = tool_dir("coverage.py").ok_or("coverage.py missing from the tools manifest")?;
    if dir.join("coverage").join("__init__.py").is_file() {
        return Ok(dir);
    }
    let cache = dir.parent().ok_or("bad tools path")?.join("downloads");
    let f = crate::tools::fetch("coverage.py", "any", &cache, log)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    log("Unpacking coverage.py…".into());
    // A wheel is a zip; bsdtar (macOS, Windows 10+) and unzip both read it.
    let ok = studio_sys::process::command("tar").arg("-xf").arg(&f).arg("-C").arg(&dir).status().is_ok_and(|s| s.success())
        || studio_sys::process::command("unzip").arg("-oq").arg(&f).arg("-d").arg(&dir).status().is_ok_and(|s| s.success());
    let _ = std::fs::remove_dir_all(&cache);
    if !ok || !dir.join("coverage").join("__init__.py").is_file() {
        return Err(format!("unpacking coverage.py into {} failed", dir.display()));
    }
    log(format!("coverage.py installed in {}", dir.display()));
    Ok(dir)
}

/// Read what the run produced (reports newer than `since`).
pub fn collect(plan: &Plan, since: SystemTime) -> Result<Report, String> {
    let root = std::fs::canonicalize(&plan.root).unwrap_or_else(|_| plan.root.clone());
    let fresh = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|t| t >= since);
    let mut report = Report { engine: plan.engine.label().to_string(), created: Some(SystemTime::now()), ..Default::default() };
    let add = |r: Result<Report, String>, src: PathBuf, report: &mut Report| match r {
        Ok(mut r) => {
            r.sources = vec![src];
            report.absorb(r);
        }
        Err(e) => report.warnings.push(format!("{}: {e}", src.display())),
    };
    let read = |p: &Path| std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()));
    match plan.engine {
        Engine::JacocoMaven | Engine::JacocoGradle => {
            let name = if plan.engine == Engine::JacocoMaven { "jacoco.xml" } else { "jacocoTestReport.xml" };
            let reports = find_files(&root, name, 12);
            let index = SourceIndex::build(&root);
            for p in reports.into_iter().filter(|p| fresh(p)) {
                // The module is the folder holding target/ or build/.
                let module = p.ancestors().find(|a| a.file_name().is_some_and(|n| n == "target" || n == "build")).and_then(Path::parent).unwrap_or(&root).to_path_buf();
                let r = read(&p).and_then(|t| parse_jacoco(&t, &module, &index));
                add(r, p, &mut report);
            }
        }
        Engine::LlvmCov | Engine::Swift | Engine::Jest | Engine::Vitest => {
            let p = if matches!(plan.engine, Engine::LlvmCov | Engine::Swift) { plan.out.join("lcov.info") } else { plan.out.join("js").join("lcov.info") };
            if p.is_file() {
                let r = read(&p).map(|t| parse_lcov(&t, &root));
                add(r, p, &mut report);
            }
        }
        Engine::Coverlet => {
            for p in find_files(&plan.out.join("dotnet"), "coverage.cobertura.xml", 4) {
                let dir = p.parent().unwrap_or(&root).to_path_buf();
                let r = read(&p).and_then(|t| parse_cobertura(&t, &dir, &root));
                add(r, p, &mut report);
            }
        }
        Engine::CoveragePy => {
            let p = plan.out.join("coverage.xml");
            if p.is_file() {
                let r = read(&p).and_then(|t| parse_cobertura(&t, &root, &root));
                add(r, p, &mut report);
            }
        }
        Engine::V8 => {
            let d = plan.out.join("v8");
            let r = parse_v8_dir(&d, &root);
            add(Ok(r), d, &mut report);
        }
        Engine::Go => {
            let p = plan.out.join("go.out");
            if p.is_file() {
                let r = read(&p).map(|t| parse_go(&t, &root));
                add(r, p, &mut report);
            }
        }
    }
    report.retain_project(&root);
    if report.files.is_empty() {
        let mut msg = format!("{} produced no coverage data", plan.engine.label());
        if !report.warnings.is_empty() {
            msg.push_str(&format!(":\n{}", report.warnings.join("\n")));
        } else {
            msg.push_str(" — did the tests compile and run? See the Run console.");
        }
        return Err(msg);
    }
    Ok(report)
}

/// Files named `name` under `dir` (skipping dependency folders, not build outputs).
fn find_files(dir: &Path, name: &str, depth: usize) -> Vec<PathBuf> {
    let mut out = vec![];
    fn walk(d: &Path, name: &str, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let n = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if depth > 0 && !matches!(n.as_str(), "node_modules" | ".git" | ".venv" | "venv" | "src") {
                    walk(&p, name, depth - 1, out);
                }
            } else if n == name {
                out.push(p);
            }
        }
    }
    walk(dir, name, depth, &mut out);
    out.sort();
    out
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    /// A temp folder removed when the test ends (pass or fail).
    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    impl std::ops::Deref for Tmp {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    fn tmp(name: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("kw-cov-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Tmp(std::fs::canonicalize(&d).unwrap())
    }

    #[test]
    fn lcov_lines_and_branches() {
        let d = tmp("lcov");
        std::fs::write(d.join("a.rs"), "x\n").unwrap();
        let t = "SF:a.rs\nDA:1,3\nDA:2,0\nDA:2,0\nBRDA:1,0,0,1\nBRDA:1,0,1,-\nend_of_record\n";
        let r = parse_lcov(t, &d);
        let f = r.file(&d.join("a.rs")).unwrap();
        assert_eq!(f.lines.get(&1), Some(&3));
        assert_eq!(f.state(1), Some(LineState::Partial));
        assert_eq!(f.state(2), Some(LineState::Missed));
        assert_eq!(f.state(3), None);
        assert_eq!(r.totals().lines_covered, 1);
        assert_eq!(r.totals().branches_total, 2);
    }

    #[test]
    fn cobertura_from_coverage_py() {
        let d = tmp("cob");
        std::fs::create_dir_all(d.join("pkg")).unwrap();
        std::fs::write(d.join("pkg/shop.py"), "x\n").unwrap();
        let t = format!(
            r#"<?xml version="1.0" ?><coverage><sources><source>{}</source></sources><packages><package name="pkg"><classes>
            <class name="shop.py" filename="pkg/shop.py"><methods/><lines>
              <line number="1" hits="1"/><line number="2" hits="0"/>
              <line number="3" hits="2" branch="true" condition-coverage="50% (1/2)" missing-branches="5"/>
            </lines></class></classes></package></packages></coverage>"#,
            d.display()
        );
        let r = parse_cobertura(&t, &d, &d).unwrap();
        let f = r.file(&d.join("pkg/shop.py")).unwrap();
        assert_eq!(f.state(3), Some(LineState::Partial));
        assert_eq!(f.missed_ranges(), "2");
    }

    #[test]
    fn jacoco_resolves_sources_by_package() {
        let d = tmp("jacoco");
        let src = d.join("shop/src/main/java/com/acme");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("Shop.java"), "class Shop {}\n").unwrap();
        let t = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><!DOCTYPE report PUBLIC "-//JACOCO//DTD Report 1.1//EN" "report.dtd"><report name="shop">
          <package name="com/acme"><class name="com/acme/Shop" sourcefilename="Shop.java"/>
          <sourcefile name="Shop.java"><line nr="3" mi="0" ci="4" mb="1" cb="1"/><line nr="4" mi="2" ci="0" mb="0" cb="0"/></sourcefile></package></report>"#;
        let idx = SourceIndex::build(&d);
        let r = parse_jacoco(t, &d.join("shop"), &idx).unwrap();
        let f = r.file(&src.join("Shop.java")).unwrap();
        assert_eq!(f.state(3), Some(LineState::Partial));
        assert_eq!(f.state(4), Some(LineState::Missed));
    }

    #[test]
    fn go_profile_maps_module_paths() {
        let d = tmp("go");
        std::fs::write(d.join("go.mod"), "module example.com/shop\n\ngo 1.22\n").unwrap();
        std::fs::write(d.join("shop.go"), "package shop\n").unwrap();
        let t = "mode: count\nexample.com/shop/shop.go:3.20,5.2 2 4\nexample.com/shop/shop.go:7.10,8.2 1 0\n";
        let r = parse_go(t, &d);
        let f = r.file(&d.join("shop.go")).unwrap();
        assert_eq!(f.lines.get(&4), Some(&4));
        assert_eq!(f.state(8), Some(LineState::Missed));
    }

    #[test]
    fn v8_innermost_range_wins() {
        // function f(x) {\n  if (x) {\n    return 1;\n  }\n  return 2;\n}\nf(1);\n
        let src = "function f(x) {\n  if (x) {\n    return 1;\n  }\n  return 2;\n}\nf(1);\n";
        let whole = src.len();
        let ret2 = src.find("  return 2").unwrap();
        // Script ran once; f ran once; the block after the if-return never ran.
        let ranges = vec![(0, whole, 1), (0, src.find("\nf(1)").unwrap(), 1), (ret2, src.find("\n}\nf").unwrap(), 0)];
        let f = v8_lines(src, &ranges, false);
        assert_eq!(f.state(1), Some(LineState::Covered));
        assert_eq!(f.state(3), Some(LineState::Covered));
        assert_eq!(f.state(4), None); // lone brace
        assert_eq!(f.state(5), Some(LineState::Missed));
        assert_eq!(f.state(7), Some(LineState::Covered));
    }

    #[test]
    fn v8_typescript_skips_type_only_lines() {
        let src = "export interface Line {\n  qty: number;\n}\ntype Cents = number;\nexport function f(l: Line): Cents {\n  return l.qty;\n}\n";
        let f = v8_lines(src, &[(0, src.len(), 1), (src.find("export function").unwrap(), src.len() - 1, 0)], true);
        assert_eq!(f.lines.keys().copied().collect::<Vec<_>>(), vec![5, 6], "only the function's lines are executable");
        assert_eq!(f.state(6), Some(LineState::Missed));
    }

    #[test]
    fn test_sources_are_recognised() {
        for t in ["test/pricing.test.ts", "tests/test_pricing.py", "src/test/java/a/ShopTest.java", "Shop.Tests/PricingTests.cs", "pricing_test.go", "src/__tests__/a.js", "src/a.spec.ts"] {
            assert!(is_test_file(Path::new(t)), "{t}");
        }
        for c in ["src/pricing.ts", "shop/pricing.py", "src/main/java/a/Shop.java", "Shop/Pricing.cs", "pricing.go", "src/contest.js", "src/latest/x.rs"] {
            assert!(!is_test_file(Path::new(c)), "{c}");
        }
    }

    #[test]
    fn missed_ranges_join_across_blank_lines() {
        let mut f = FileCov::default();
        for (l, h) in [(1, 1), (3, 0), (4, 0), (7, 0), (9, 1), (10, 0)] {
            f.lines.insert(l, h);
        }
        assert_eq!(f.missed_ranges(), "3-7, 10");
    }
}
