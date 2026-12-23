//! What Claude Code is doing in the background for a project, read from the
//! files Claude Code itself writes (read only — nothing here writes or deletes
//! under `~/.claude` or Claude Code's temp folder):
//!
//! * **Workflow runs** — `~/.claude/projects/<slug>/<session>/subagents/workflows/<runId>/journal.jsonl`,
//!   one JSON object per line: `{"type":"started","key","agentId","label","phase"}` when an
//!   agent starts, `{"type":"result","key","agentId","result",…}` when it returns (`result`
//!   is its text or its structured output). Each agent's transcript is
//!   `agent-<id>.jsonl` beside it, with `agent-<id>.meta.json` (written as it starts).
//!   When a run ends, Claude Code writes `<session>/workflows/<runId>.json`: its status
//!   (`completed`, `killed`, `failed`), `error`, `startTime`, `durationMs`, `scriptPath`,
//!   `logs` and per agent `workflowProgress` (state, `startedAt`, `durationMs`). Until
//!   that file exists the run is still going. The script is
//!   `<session>/workflows/scripts/*.js`, starting `export const meta = {name, description, phases}`.
//! * **Background agents** — `<session>/subagents/agent-<id>.jsonl` whose
//!   `.meta.json` says `"requestShape":"background"`; ended once it handed its
//!   report back (`SubagentHandback`) or was interrupted.
//! * **Background shell jobs** — `/private/tmp/claude-<uid>/<slug>/<session>/tasks/<id>.output`
//!   (`/tmp/…` on Linux): the command's output; Claude Code appends
//!   `[exited with code N]` or `[killed]` when it ends. Scripts print `[k/N]` lines
//!   by convention, the latest of which says how far a job has got. (The same
//!   folder holds `a…` links to agent transcripts and `w…` workflow results: not jobs.)
//!
//! [`scan`] reads all of it into a [`Snapshot`]; [`Watch`] watches those folders
//! (no timer: a file system event marks the snapshot stale).

use serde_json::Value as J;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The state of an agent (of a workflow run, or in the background).
#[derive(Clone, Debug, PartialEq)]
pub enum AgentState {
    Running,
    Done,
    /// It returned, saying its task is not finished (`{"done": false, …}`).
    Unfinished,
    /// It ended without returning (its run ended first, or it was interrupted).
    Stopped,
    /// Claude Code recorded another end state for it (e.g. `failed`).
    Failed(String),
}

/// The state of a workflow run.
#[derive(Clone, Debug, PartialEq)]
pub enum RunState {
    Running,
    Completed,
    Killed,
    /// `failed`, or any other end state, with the run's error.
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct RunAgent {
    pub id: String,
    pub label: String,
    pub phase: String,
    pub state: AgentState,
    pub started: Option<SystemTime>,
    pub ended: Option<SystemTime>,
    /// Its last write (a running agent's last step).
    pub last_activity: Option<SystemTime>,
    /// What it returned: its text, or its structured output.
    pub result: Option<J>,
    pub transcript: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Run {
    pub id: String,
    pub session: String,
    pub name: String,
    pub description: String,
    pub script: Option<PathBuf>,
    /// The script was matched by time and phases (a running run's record does
    /// not name it yet), not by its name or the run's own record.
    pub script_guessed: bool,
    /// The script's phases, in order; phases only seen in the journal follow.
    pub phases: Vec<String>,
    pub state: RunState,
    pub started: Option<SystemTime>,
    pub ended: Option<SystemTime>,
    pub last_activity: Option<SystemTime>,
    pub agents: Vec<RunAgent>,
    /// The run's own log lines (from its record, once it ended).
    pub logs: Vec<String>,
}

/// A background (not workflow) agent: Claude Code's Agent tool, run in the background.
#[derive(Clone, Debug)]
pub struct BgAgent {
    pub id: String,
    pub session: String,
    pub description: String,
    pub state: AgentState,
    pub started: Option<SystemTime>,
    pub last_activity: Option<SystemTime>,
    /// Its report, once handed back.
    pub report: Option<String>,
    pub transcript: PathBuf,
}

/// How a background shell job ended.
#[derive(Clone, Debug, PartialEq)]
pub enum JobEnd {
    Exited(i32),
    Killed,
}

/// `[k/N]` progress printed by a job.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub k: u64,
    pub n: u64,
    /// The whole line it was on.
    pub line: String,
}

/// What a job's output says: its last line, its latest `[k/N]`, whether it ended.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct JobTail {
    pub last_line: String,
    pub progress: Option<Progress>,
    pub end: Option<JobEnd>,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: String,
    pub session: String,
    pub path: PathBuf,
    pub started: Option<SystemTime>,
    /// The output's last write: when it ended, for an ended job.
    pub last_activity: Option<SystemTime>,
    pub tail: JobTail,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub runs: Vec<Run>,
    pub agents: Vec<BgAgent>,
    pub jobs: Vec<Job>,
}

// ---------------------------------------------------------------- parsers

/// One agent as the journal tells it.
#[derive(Clone, Debug, PartialEq)]
pub struct JournalAgent {
    pub key: String,
    pub agent_id: String,
    pub label: String,
    pub phase: String,
    pub result: Option<J>,
}

/// The journal's agents, in the order they started. A line still being
/// written (or anything that is not JSON) is skipped; a result whose start
/// line is missing still counts.
pub fn parse_journal(text: &str) -> Vec<JournalAgent> {
    let mut out: Vec<JournalAgent> = vec![];
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<J>(line) else { continue };
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        match v["type"].as_str() {
            Some("started") => out.push(JournalAgent { key: s("key"), agent_id: s("agentId"), label: s("label"), phase: s("phase"), result: None }),
            Some("result") => {
                let (id, key) = (s("agentId"), s("key"));
                // The agent with that id; a retry under the same key is another id.
                let at = out.iter().rposition(|a| !id.is_empty() && a.agent_id == id).or_else(|| out.iter().rposition(|a| a.key == key && a.result.is_none()));
                match at {
                    Some(i) => out[i].result = Some(v["result"].clone()),
                    None => out.push(JournalAgent { key, agent_id: id, label: String::new(), phase: String::new(), result: Some(v["result"].clone()) }),
                }
            }
            _ => {}
        }
    }
    out
}

/// A workflow script's `meta`: name, description, phases.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Meta {
    pub name: String,
    pub description: String,
    pub phases: Vec<String>,
}

/// The `export const meta = {…}` object literal of a workflow script, read as
/// JSON5 (unquoted keys, single quotes, trailing commas) — never run.
pub fn parse_meta(script: &str) -> Option<Meta> {
    let at = script.find("export const meta")?;
    let open = at + script[at..].find('{')?;
    let lit = object_literal(&script[open..])?;
    let v: J = json5::from_str(lit).ok()?;
    let phases = v["phases"].as_array().map(|a| a.iter().filter_map(|p| p["title"].as_str().or(p.as_str()).map(str::to_string)).collect()).unwrap_or_default();
    Some(Meta { name: v["name"].as_str()?.to_string(), description: v["description"].as_str().unwrap_or_default().to_string(), phases })
}

/// `text` from its opening `{` to the matching `}` (braces inside strings,
/// template literals and line comments do not count).
fn object_literal(text: &str) -> Option<&str> {
    let b = text.as_bytes();
    let (mut depth, mut i) = (0usize, 0usize);
    while i < b.len() {
        match b[i] {
            q @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(&text[..=i]);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// An agent in a run's record (`workflowProgress`).
#[derive(Clone, Debug, PartialEq)]
pub struct RecordAgent {
    pub agent_id: String,
    pub label: String,
    pub phase: String,
    pub state: String,
    pub started_ms: Option<u64>,
    pub duration_ms: Option<u64>,
}

/// The record Claude Code writes when a run ends (`workflows/<runId>.json`).
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub status: String,
    pub error: Option<String>,
    pub name: String,
    pub summary: String,
    pub script_path: Option<PathBuf>,
    pub phases: Vec<String>,
    pub start_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub logs: Vec<String>,
    pub agents: Vec<RecordAgent>,
}

pub fn parse_record(text: &str) -> Option<Record> {
    let v: J = serde_json::from_str(text).ok()?;
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let agents = v["workflowProgress"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["type"] == "workflow_agent")
        .map(|p| RecordAgent {
            agent_id: p["agentId"].as_str().unwrap_or_default().into(),
            label: p["label"].as_str().unwrap_or_default().into(),
            phase: p["phaseTitle"].as_str().unwrap_or_default().into(),
            state: p["state"].as_str().unwrap_or_default().into(),
            started_ms: p["startedAt"].as_u64(),
            duration_ms: p["durationMs"].as_u64(),
        })
        .collect();
    Some(Record {
        status: v["status"].as_str()?.to_string(),
        error: v["error"].as_str().map(|e| e.lines().next().unwrap_or(e).to_string()),
        name: s("workflowName"),
        summary: s("summary"),
        script_path: v["scriptPath"].as_str().map(PathBuf::from),
        phases: v["phases"].as_array().map(|a| a.iter().filter_map(|p| p["title"].as_str().map(str::to_string)).collect()).unwrap_or_default(),
        start_ms: v["startTime"].as_u64(),
        duration_ms: v["durationMs"].as_u64(),
        logs: v["logs"].as_array().map(|a| a.iter().filter_map(|l| l.as_str().map(str::to_string)).collect()).unwrap_or_default(),
        agents,
    })
}

/// A line of output as a terminal leaves it: what follows its last carriage
/// return (a progress bar redrawn in place), colour codes removed.
fn screen_line(l: &str) -> String {
    strip_ansi(l.rsplit('\r').find(|s| !s.trim().is_empty()).unwrap_or("")).trim_end().to_string()
}

/// The end of a job's output: its last line, its latest `[k/N]` and the end
/// line Claude Code adds.
pub fn parse_job_tail(text: &str) -> JobTail {
    let lines: Vec<String> = text.lines().map(screen_line).filter(|l| !l.trim().is_empty()).collect();
    let mut t = JobTail::default();
    let mut body = &lines[..];
    if let Some(last) = lines.last() {
        if last == "[killed]" {
            t.end = Some(JobEnd::Killed);
        } else if let Some(code) = last.strip_prefix("[exited with code ").and_then(|r| r.strip_suffix(']')).and_then(|c| c.trim().parse().ok()) {
            t.end = Some(JobEnd::Exited(code));
        }
        if t.end.is_some() {
            body = &lines[..lines.len() - 1];
        }
    }
    t.last_line = body.last().cloned().unwrap_or_default();
    t.progress = body.iter().rev().find_map(|l| progress_in(l).map(|(k, n)| Progress { k, n, line: l.clone() }));
    t
}

/// The last `[k/N]` (k ≤ N, N > 0) in a line.
fn progress_in(line: &str) -> Option<(u64, u64)> {
    let mut found = None;
    for (i, _) in line.match_indices('[') {
        let rest = &line[i + 1..];
        let Some(end) = rest.find(']') else { continue };
        let Some((k, n)) = rest[..end].split_once('/') else { continue };
        if let (Ok(k), Ok(n)) = (k.trim().parse::<u64>(), n.trim().parse::<u64>())
            && n > 0
            && k <= n
        {
            found = Some((k, n));
        }
    }
    found
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            if it.peek() == Some(&'[') {
                it.next();
                for d in it.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else if !c.is_control() || c == '\t' {
            out.push(c);
        }
    }
    out
}

/// A background agent's transcript tail: whether it ended, and its report.
pub fn parse_agent_tail(text: &str) -> (AgentState, Option<String>) {
    for line in text.lines().rev() {
        let Ok(v) = serde_json::from_str::<J>(line) else { continue };
        let parts = v["message"]["content"].as_array().cloned().unwrap_or_default();
        match v["type"].as_str() {
            Some("assistant") => {
                if let Some(h) = parts.iter().find(|p| p["type"] == "tool_use" && p["name"] == "SubagentHandback") {
                    return (AgentState::Done, h["input"]["message"].as_str().map(str::to_string));
                }
                if v["message"]["stop_reason"] == "end_turn" {
                    let said: Vec<&str> = parts.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect();
                    return (AgentState::Done, (!said.is_empty()).then(|| said.join("\n")));
                }
                return (AgentState::Running, None);
            }
            Some("user") => {
                if parts.iter().any(|p| p["text"].as_str().is_some_and(|t| t.starts_with("[Request interrupted"))) {
                    return (AgentState::Stopped, None);
                }
                // A tool's answer: what decides is the call before it.
                if parts.iter().any(|p| p["type"] == "tool_result") {
                    continue;
                }
                return (AgentState::Running, None);
            }
            _ => continue,
        }
    }
    (AgentState::Running, None)
}

/// One line of what an agent did, as its transcript tells it.
#[derive(Clone, Debug, PartialEq)]
pub enum LogLine {
    /// Its own words.
    Said(String),
    /// A tool call: the tool and what it was given (its command, file…).
    Tool(String, String),
    /// A tool's answer (its first line), and whether it was an error.
    Result(String, bool),
}

/// What an agent's transcript says it did, oldest first: its words, its tool
/// calls and their answers' first lines. Lines that are not messages (API
/// requests, attachments) and the prompts it was given are skipped.
pub fn parse_transcript(text: &str) -> Vec<LogLine> {
    let mut out = vec![];
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<J>(line) else { continue };
        let role = v["type"].as_str().unwrap_or_default();
        if role != "assistant" && role != "user" {
            continue;
        }
        let parts: Vec<J> = match &v["message"]["content"] {
            J::String(s) if role == "assistant" => vec![serde_json::json!({ "type": "text", "text": s })],
            J::Array(a) => a.clone(),
            _ => continue,
        };
        for p in parts {
            match p["type"].as_str() {
                Some("text") if role == "assistant" => {
                    let t = p["text"].as_str().unwrap_or_default().trim();
                    if !t.is_empty() {
                        out.push(LogLine::Said(t.to_string()));
                    }
                }
                Some("tool_use") => out.push(LogLine::Tool(p["name"].as_str().unwrap_or("tool").to_string(), brief(&p["input"]))),
                Some("tool_result") => {
                    let body = match &p["content"] {
                        J::String(s) => s.clone(),
                        J::Array(a) => a.iter().filter_map(|x| x["text"].as_str()).collect::<Vec<_>>().join("\n"),
                        _ => String::new(),
                    };
                    let first = body.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("(no output)");
                    out.push(LogLine::Result(clip(first, 200), p["is_error"] == true));
                }
                _ => {}
            }
        }
    }
    out
}

/// The last `n` things the agent whose transcript is `path` did (only the
/// file's tail is read: transcripts grow to many MB).
pub fn agent_log(path: &Path, n: usize) -> Vec<LogLine> {
    let all = parse_transcript(&tail(path, 512 * 1024));
    let skip = all.len().saturating_sub(n);
    all.into_iter().skip(skip).collect()
}

/// The last `n` lines of a job's output, as a terminal would show them.
pub fn job_log(path: &Path, n: usize) -> Vec<String> {
    let lines: Vec<String> = tail(path, 64 * 1024).lines().map(screen_line).collect();
    let skip = lines.len().saturating_sub(n);
    lines.into_iter().skip(skip).collect()
}

/// A tool input in one line: the argument that says what it does (command, file, pattern…).
fn brief(input: &J) -> String {
    const MAIN: [&str; 9] = ["command", "file_path", "path", "pattern", "url", "query", "description", "prompt", "message"];
    let s = match input {
        J::Object(o) => match MAIN.iter().find_map(|k| o.get(*k).and_then(|v| v.as_str())) {
            Some(main) => main.to_string(),
            None => o.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| format!("{k}: {}", v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))).collect::<Vec<_>>().join(", "),
        },
        J::Null => String::new(),
        other => other.to_string(),
    };
    clip(&s.replace('\n', " "), 160)
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() > n { format!("{}…", s.chars().take(n).collect::<String>()) } else { s.to_string() }
}

// ---------------------------------------------------------------- reading the folders

/// Claude Code's folder name for a project: its path, non-alphanumerics as `-`.
pub fn project_slug(root: &Path) -> String {
    root.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// `~/.claude/projects/<slug>` (`$CLAUDE_CONFIG_DIR/projects/<slug>` when Claude Code is told to keep its files elsewhere).
pub fn projects_dir(root: &Path) -> Option<PathBuf> {
    let base = match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(d) => PathBuf::from(d),
        None => Path::new(&std::env::var_os("HOME")?).join(".claude"),
    };
    Some(base.join("projects").join(project_slug(root)))
}

/// Claude Code's temp folder for the project: `/private/tmp/claude-<uid>/<slug>` (macOS),
/// `/tmp/claude-<uid>/<slug>` (Linux). The uid is the home folder's owner.
pub fn tasks_root(root: &Path) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let home = std::env::var_os("HOME")?;
        let uid = std::fs::metadata(&home).ok()?.uid();
        let base = if cfg!(target_os = "macos") { "/private/tmp" } else { "/tmp" };
        Some(Path::new(base).join(format!("claude-{uid}")).join(project_slug(root)))
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        None
    }
}

fn ms(t: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(t)
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).ok()?.modified().ok()
}

fn ctime(p: &Path) -> Option<SystemTime> {
    let m = std::fs::metadata(p).ok()?;
    m.created().ok().or_else(|| m.modified().ok())
}

/// The last `max` bytes of a file, as text (a first line cut in two is not JSON: skipped by the parsers).
fn tail(p: &Path, max: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(p) else { return String::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(max)));
    let mut buf = vec![];
    let _ = f.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

fn dirs(p: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default()
}

/// How many shell jobs are read (the newest; the folder keeps every job ever run).
const JOBS: usize = 40;

/// Everything Claude Code runs (or ran) in the background for the project at `root`.
pub fn scan(root: &Path) -> Snapshot {
    let mut snap = Snapshot::default();
    if let Some(dir) = projects_dir(root) {
        for session in dirs(&dir) {
            let sid = session.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            snap.runs.extend(scan_runs(&session, &sid));
            snap.agents.extend(scan_agents(&session, &sid));
        }
    }
    if let Some(dir) = tasks_root(root) {
        let mut files: Vec<(SystemTime, PathBuf, String)> = vec![];
        for session in dirs(&dir) {
            let sid = session.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            for e in std::fs::read_dir(session.join("tasks")).into_iter().flatten().flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                // Links are agents' transcripts; `w…` files are workflow results.
                let is_link = e.file_type().is_ok_and(|t| t.is_symlink());
                if is_link || name.starts_with('w') || p.extension().is_none_or(|x| x != "output") {
                    continue;
                }
                files.push((mtime(&p).unwrap_or(UNIX_EPOCH), p, sid.clone()));
            }
        }
        files.sort_by(|a, b| b.0.cmp(&a.0));
        for (t, p, sid) in files.into_iter().take(JOBS) {
            let tail = parse_job_tail(&tail(&p, 16 * 1024));
            snap.jobs.push(Job { id: p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), session: sid, started: ctime(&p), last_activity: Some(t), tail, path: p });
        }
        // Running first, then the newest.
        snap.jobs.sort_by_key(|j| (j.tail.end.is_some(), std::cmp::Reverse(j.last_activity)));
    }
    snap.runs.sort_by_key(|r| (r.state != RunState::Running, std::cmp::Reverse(r.started)));
    snap.agents.sort_by_key(|a| (a.state != AgentState::Running, std::cmp::Reverse(a.started)));
    snap
}

fn scan_runs(session: &Path, sid: &str) -> Vec<Run> {
    let scripts: Vec<(PathBuf, SystemTime, Meta)> = std::fs::read_dir(session.join("workflows/scripts"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "js"))
        .filter_map(|p| {
            let meta = parse_meta(&std::fs::read_to_string(&p).ok()?)?;
            Some((p.clone(), mtime(&p)?, meta))
        })
        .collect();
    let mut runs = vec![];
    for dir in dirs(&session.join("subagents/workflows")) {
        let id = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let journal_path = dir.join("journal.jsonl");
        let journal = parse_journal(&std::fs::read_to_string(&journal_path).unwrap_or_default());
        let record = std::fs::read_to_string(session.join("workflows").join(format!("{id}.json"))).ok().and_then(|t| parse_record(&t));
        runs.push(build_run(&id, sid, &dir, &journal_path, journal, record, &scripts));
    }
    runs
}

fn build_run(id: &str, sid: &str, dir: &Path, journal_path: &Path, journal: Vec<JournalAgent>, record: Option<Record>, scripts: &[(PathBuf, SystemTime, Meta)]) -> Run {
    let state = match record.as_ref().map(|r| r.status.as_str()) {
        None => RunState::Running,
        Some("completed") => RunState::Completed,
        Some("killed") => RunState::Killed,
        Some(other) => RunState::Failed(record.as_ref().and_then(|r| r.error.clone()).unwrap_or_else(|| other.to_string())),
    };
    let ended_run = state != RunState::Running;
    let mut agents: Vec<RunAgent> = journal
        .into_iter()
        .map(|j| {
            let transcript = dir.join(format!("agent-{}.jsonl", j.agent_id));
            let rec = record.as_ref().and_then(|r| r.agents.iter().find(|a| a.agent_id == j.agent_id));
            let last = mtime(&transcript);
            let started = rec.and_then(|a| a.started_ms).map(ms).or_else(|| mtime(&dir.join(format!("agent-{}.meta.json", j.agent_id))));
            let state = match (&j.result, rec.map(|a| a.state.as_str())) {
                (Some(r), _) if r["done"] == false => AgentState::Unfinished,
                (Some(_), _) | (None, Some("done")) => AgentState::Done,
                (None, Some(s)) if ended_run && !matches!(s, "progress" | "queued" | "running") => AgentState::Failed(s.to_string()),
                (None, _) if ended_run => AgentState::Stopped,
                (None, _) => AgentState::Running,
            };
            let ended = match state {
                AgentState::Running => None,
                _ => rec.and_then(|a| Some(ms(a.started_ms? + a.duration_ms?))).or(last),
            };
            RunAgent { id: j.agent_id, label: j.label, phase: j.phase, state, started, ended, last_activity: last, result: j.result, transcript }
        })
        .collect();
    // Agents the record knows and the journal does not: kept, so a count is never short.
    if let Some(r) = &record {
        for a in &r.agents {
            if !agents.iter().any(|x| x.id == a.agent_id) {
                agents.push(RunAgent {
                    id: a.agent_id.clone(),
                    label: a.label.clone(),
                    phase: a.phase.clone(),
                    state: if a.state == "done" { AgentState::Done } else { AgentState::Stopped },
                    started: a.started_ms.map(ms),
                    ended: a.started_ms.zip(a.duration_ms).map(|(s, d)| ms(s + d)),
                    last_activity: None,
                    result: None,
                    transcript: dir.join(format!("agent-{}.jsonl", a.agent_id)),
                });
            }
        }
    }
    let started = record.as_ref().and_then(|r| r.start_ms).map(ms).or_else(|| agents.iter().filter_map(|a| a.started).min()).or_else(|| ctime(journal_path));
    let ended = record.as_ref().and_then(|r| Some(ms(r.start_ms? + r.duration_ms?)));
    let last_activity = agents.iter().filter_map(|a| a.last_activity).chain(mtime(journal_path)).max();
    // The script: the record names it; else the one named after the run; else the
    // newest script written before the run started whose phases hold the journal's
    // (a script is often run again, for each item: its age says little).
    let journal_phases: Vec<&str> = agents.iter().map(|a| a.phase.as_str()).filter(|p| !p.is_empty()).collect();
    let mut script_guessed = false;
    let named = record.as_ref().and_then(|r| r.script_path.clone()).map(|p| (p.clone(), scripts.iter().find(|s| s.0 == p).map(|s| s.2.clone())));
    let by_name = || scripts.iter().find(|s| s.0.file_stem().is_some_and(|n| n.to_string_lossy().ends_with(id))).map(|s| (s.0.clone(), Some(s.2.clone())));
    let script = named.or_else(by_name).or_else(|| {
        let start = started?;
        let s = scripts
            .iter()
            .filter(|s| s.1 <= start + Duration::from_secs(5))
            .filter(|s| journal_phases.iter().all(|p| s.2.phases.iter().any(|q| q == p)))
            .max_by_key(|s| s.1)?;
        script_guessed = true;
        Some((s.0.clone(), Some(s.2.clone())))
    });
    let meta = script.as_ref().and_then(|s| s.1.clone()).unwrap_or_default();
    let mut phases = if !meta.phases.is_empty() { meta.phases.clone() } else { record.as_ref().map(|r| r.phases.clone()).unwrap_or_default() };
    for a in &agents {
        if !a.phase.is_empty() && !phases.contains(&a.phase) {
            phases.push(a.phase.clone());
        }
    }
    let name = record.as_ref().map(|r| r.name.clone()).filter(|n| !n.is_empty()).or_else(|| (!meta.name.is_empty()).then(|| meta.name.clone())).unwrap_or_else(|| id.to_string());
    let description = (!meta.description.is_empty()).then(|| meta.description.clone()).or_else(|| record.as_ref().map(|r| r.summary.clone())).unwrap_or_default();
    Run { id: id.to_string(), session: sid.to_string(), name, description, script: script.map(|s| s.0), script_guessed, phases, state, started, ended, last_activity, agents, logs: record.map(|r| r.logs).unwrap_or_default() }
}

fn scan_agents(session: &Path, sid: &str) -> Vec<BgAgent> {
    let mut out = vec![];
    for e in std::fs::read_dir(session.join("subagents")).into_iter().flatten().flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_prefix("agent-").and_then(|n| n.strip_suffix(".meta.json")) else { continue };
        let Ok(meta) = std::fs::read_to_string(&p).map(|t| serde_json::from_str::<J>(&t).unwrap_or_default()) else { continue };
        if meta["requestShape"] != "background" || meta["inWorkflowRun"] == true {
            continue;
        }
        let transcript = session.join("subagents").join(format!("agent-{id}.jsonl"));
        let (state, report) = parse_agent_tail(&tail(&transcript, 256 * 1024));
        out.push(BgAgent { id: id.to_string(), session: sid.to_string(), description: meta["description"].as_str().unwrap_or(id).to_string(), state, started: [mtime(&p), ctime(&transcript)].into_iter().flatten().min(), last_activity: mtime(&transcript), report, transcript });
    }
    out
}

// ---------------------------------------------------------------- figures for the view

impl RunAgent {
    /// How long it ran (or has been running, at `now`).
    pub fn elapsed(&self, now: SystemTime) -> Option<Duration> {
        self.ended.unwrap_or(now).duration_since(self.started?).ok()
    }
}

impl Run {
    /// (agents that returned, agents started).
    pub fn counts(&self) -> (usize, usize) {
        (self.agents.iter().filter(|a| matches!(a.state, AgentState::Done | AgentState::Unfinished)).count(), self.agents.len())
    }

    pub fn elapsed(&self, now: SystemTime) -> Option<Duration> {
        self.ended.unwrap_or(now).duration_since(self.started?).ok()
    }

    /// Time left for the agents running now, from the average of those that
    /// returned (the run may still start more: their time is not known).
    /// None when nothing has returned yet or nothing is running.
    pub fn eta(&self, now: SystemTime) -> Option<Duration> {
        if self.state != RunState::Running {
            return None;
        }
        let done: Vec<Duration> = self.agents.iter().filter(|a| matches!(a.state, AgentState::Done | AgentState::Unfinished)).filter_map(|a| a.elapsed(now)).collect();
        if done.is_empty() {
            return None;
        }
        let avg = done.iter().sum::<Duration>() / done.len() as u32;
        self.agents.iter().filter(|a| a.state == AgentState::Running).map(|a| avg.saturating_sub(a.elapsed(now).unwrap_or_default())).max()
    }
}

impl BgAgent {
    pub fn elapsed(&self, now: SystemTime) -> Option<Duration> {
        let end = if self.state == AgentState::Running { now } else { self.last_activity.unwrap_or(now) };
        end.duration_since(self.started?).ok()
    }
}

impl Job {
    pub fn elapsed(&self, now: SystemTime) -> Option<Duration> {
        let end = if self.tail.end.is_some() { self.last_activity.unwrap_or(now) } else { now };
        end.duration_since(self.started?).ok()
    }
}

/// "45 s", "12 min", "2 h 05 min", "3 days".
pub fn human(d: Duration) -> String {
    match d.as_secs() {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min", s / 60),
        s if s < 86_400 => format!("{} h {:02} min", s / 3600, s % 3600 / 60),
        s => format!("{} days", s / 86_400),
    }
}

/// A result for people: text as it is; structured output as `key: value`
/// lines, long text values on their own indented lines (pretty JSON would
/// show a summary's line breaks as `\n`).
pub fn pretty(v: &J) -> String {
    fn go(v: &J, indent: usize, out: &mut String) {
        let pad = "  ".repeat(indent);
        match v {
            J::Object(m) => {
                for (k, x) in m {
                    match x {
                        J::String(s) if s.contains('\n') || s.len() > 80 => {
                            out.push_str(&format!("{pad}{k}:\n"));
                            for l in s.lines() {
                                out.push_str(&format!("{pad}  {l}\n"));
                            }
                        }
                        J::Object(_) | J::Array(_) if !is_empty(x) => {
                            out.push_str(&format!("{pad}{k}:\n"));
                            go(x, indent + 1, out);
                        }
                        _ => out.push_str(&format!("{pad}{k}: {}\n", scalar(x))),
                    }
                }
            }
            J::Array(a) => {
                for x in a {
                    match x {
                        J::Object(_) | J::Array(_) => {
                            out.push_str(&format!("{pad}-\n"));
                            go(x, indent + 1, out);
                        }
                        _ => out.push_str(&format!("{pad}- {}\n", scalar(x))),
                    }
                }
            }
            x => out.push_str(&format!("{pad}{}\n", scalar(x))),
        }
    }
    fn is_empty(x: &J) -> bool {
        x.as_object().is_some_and(|m| m.is_empty()) || x.as_array().is_some_and(|a| a.is_empty())
    }
    fn scalar(x: &J) -> String {
        match x {
            J::String(s) => s.clone(),
            other => other.to_string(),
        }
    }
    let mut out = String::new();
    go(v, 0, &mut out);
    out.trim_end().to_string()
}

pub fn agent_state_text(s: &AgentState) -> String {
    match s {
        AgentState::Running => "running".into(),
        AgentState::Done => "done".into(),
        AgentState::Unfinished => "done, not finished".into(),
        AgentState::Stopped => "stopped".into(),
        AgentState::Failed(e) => format!("failed: {e}"),
    }
}

pub fn run_state_text(s: &RunState) -> String {
    match s {
        RunState::Running => "running".into(),
        RunState::Completed => "completed".into(),
        RunState::Killed => "stopped".into(),
        RunState::Failed(e) => format!("failed: {e}"),
    }
}

pub fn job_state_text(e: &Option<JobEnd>) -> String {
    match e {
        None => "running".into(),
        Some(JobEnd::Exited(0)) => "ended".into(),
        Some(JobEnd::Exited(c)) => format!("ended, exit code {c}"),
        Some(JobEnd::Killed) => "stopped".into(),
    }
}

/// The snapshot for agents (MCP `agent_background`).
pub fn to_json(s: &Snapshot, now: SystemTime) -> J {
    let secs = |d: Option<Duration>| d.map(|d| d.as_secs());
    let runs: Vec<J> = s
        .runs
        .iter()
        .map(|r| {
            let (done, n) = r.counts();
            serde_json::json!({
                "id": r.id, "session": r.session, "name": r.name, "description": r.description, "state": run_state_text(&r.state),
                "agents_done": done, "agents": n, "elapsed_s": secs(r.elapsed(now)), "eta_s": secs(r.eta(now)),
                "script": r.script, "phases": r.phases,
                "agent_list": r.agents.iter().map(|a| serde_json::json!({ "id": a.id, "label": a.label, "phase": a.phase, "state": agent_state_text(&a.state), "elapsed_s": secs(a.elapsed(now)), "transcript": a.transcript })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let agents: Vec<J> = s.agents.iter().map(|a| serde_json::json!({ "id": a.id, "description": a.description, "state": agent_state_text(&a.state), "elapsed_s": secs(a.elapsed(now)), "transcript": a.transcript })).collect();
    let jobs: Vec<J> = s
        .jobs
        .iter()
        .map(|j| serde_json::json!({ "id": j.id, "state": job_state_text(&j.tail.end), "last_line": j.tail.last_line, "progress": j.tail.progress.as_ref().map(|p| format!("{}/{}", p.k, p.n)), "elapsed_s": secs(j.elapsed(now)), "output": j.path }))
        .collect();
    serde_json::json!({ "runs": runs, "background_agents": agents, "jobs": jobs })
}

// ---------------------------------------------------------------- watching

/// Watches the project's Claude Code folders; [`Watch::take_dirty`] says
/// whether anything in them changed since it was last asked. A change also
/// calls `wake` (a repaint), so the view reads them again when something
/// happens — not on a timer.
pub struct Watch {
    _watchers: Vec<notify::RecommendedWatcher>,
    dirty: Arc<AtomicBool>,
}

impl Watch {
    pub fn new(root: &Path, wake: impl Fn() + Send + Sync + Clone + 'static) -> Watch {
        use notify::Watcher;
        let dirty = Arc::new(AtomicBool::new(true));
        let mut watchers = vec![];
        for dir in [projects_dir(root), tasks_root(root)].into_iter().flatten() {
            // Not there yet (Claude Code never ran here): its parent, so its creation is seen.
            let target = if dir.is_dir() { dir.clone() } else { dir.parent().filter(|p| p.is_dir()).map(Path::to_path_buf).unwrap_or(dir.clone()) };
            let (d, wake) = (dirty.clone(), wake.clone());
            let Ok(mut w) = notify::recommended_watcher(move |ev: notify::Result<notify::Event>| {
                // Only what the view shows: not each conversation's own transcript.
                let relevant = ev.as_ref().map(|e| e.paths.iter().any(|p| relevant(p))).unwrap_or(true);
                if relevant && !d.swap(true, Ordering::SeqCst) {
                    wake();
                }
            }) else {
                continue;
            };
            if w.watch(&target, notify::RecursiveMode::Recursive).is_ok() {
                watchers.push(w);
            }
        }
        Watch { _watchers: watchers, dirty }
    }

    /// Something changed since the last call (true the first time).
    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::SeqCst)
    }

    /// Stale again (a read that was put off, or Reload).
    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::SeqCst);
    }
}

fn relevant(p: &Path) -> bool {
    let s = p.to_string_lossy();
    if s.contains(".claude/projects") {
        return s.contains("/subagents/") || s.contains("/workflows/");
    }
    // Claude Code's temporary folder: a job's output, not what is built in a scratchpad there.
    s.contains("/tasks/")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shapes copied from real Claude Code files; ids and text anonymised.
    const JOURNAL_RUNNING: &str = r#"{"type":"launched"}
{"type":"started","key":"v2:k1","agentId":"a111","label":"dev E1","phase":"Build"}
{"type":"started","key":"v2:k2","agentId":"a222","label":"dev E2","phase":"Build"}
{"type":"result","key":"v2:k1","agentId":"a111","result":{"done":true,"commit":"abc1234","summary":"Built E1.\nTests pass."},"toolsUsed":["Bash","Read"],"sessionId":"s1","remoteControlDeviceReport":false}
{"type":"started","key":"v2:k3","agentId":"a333","label":"review E1","phase":"Review"}
{"type":"result","key":"v2:k3","agentId":"a333","result":"No findings.","toolsUsed":["Read"],"sessionId":"s1","remoteControlDeviceReport":false}
{"type":"started","key":"v2:k4","agentId":"a444","label":"fix E"#;

    #[test]
    fn journal_of_a_run_in_progress() {
        let j = parse_journal(JOURNAL_RUNNING);
        assert_eq!(j.len(), 3, "the half-written last line is skipped");
        assert_eq!((j[0].label.as_str(), j[0].phase.as_str()), ("dev E1", "Build"));
        assert_eq!(j[0].result.as_ref().unwrap()["commit"], "abc1234");
        assert!(j[1].result.is_none(), "dev E2 is still running");
        assert_eq!(j[2].result, Some(J::String("No findings.".into())));
    }

    #[test]
    fn a_result_goes_to_its_agent_not_a_retry_under_the_same_key() {
        let text = r#"{"type":"started","key":"k","agentId":"a1","label":"x","phase":"P"}
{"type":"started","key":"k","agentId":"a2","label":"x","phase":"P"}
{"type":"result","key":"k","agentId":"a1","result":"first"}"#;
        let j = parse_journal(text);
        assert_eq!(j[0].result, Some(J::String("first".into())));
        assert!(j[1].result.is_none());
    }

    const SCRIPT: &str = "export const meta = {\n  name: 'verified-build',\n  description: 'Build items one at a time; {braces} in text',\n  phases: [{ title: 'Build' }, { title: 'Review' }, { title: 'Fix' }],\n}\nconst ROOT = '/x'\nexport default async function () {}\n";

    #[test]
    fn script_meta() {
        let m = parse_meta(SCRIPT).unwrap();
        assert_eq!(m.name, "verified-build");
        assert_eq!(m.description, "Build items one at a time; {braces} in text");
        assert_eq!(m.phases, ["Build", "Review", "Fix"]);
        assert!(parse_meta("const x = 1").is_none());
    }

    const RECORD_KILLED: &str = r#"{"runId":"wf_1","timestamp":"2026-12-23T21:46:40.321Z","taskId":"w1","script":"export const meta = {}","scriptPath":"/s/workflows/scripts/game-build-wf_1.js","args":{},"result":null,"agentCount":2,"logs":["E1: done abc1234"],"durationMs":70413,"error":"Error: Workflow aborted\n    at run (node:async_hooks:9268:20)","summary":"Game module: build the fixes","workflowName":"game-build","status":"killed","startTime":1798062329884,"phases":[{"title":"Build"},{"title":"Review"}],"workflowProgress":[{"type":"workflow_phase","index":1,"title":"Build"},{"type":"workflow_agent","index":1,"label":"dev E1","phaseIndex":1,"phaseTitle":"Build","agentId":"a111","state":"done","startedAt":1798062329912,"durationMs":30000},{"type":"workflow_agent","index":2,"label":"dev E2","phaseIndex":1,"phaseTitle":"Build","agentId":"a222","state":"progress","startedAt":1798062330000}]}"#;

    #[test]
    fn record_of_a_killed_run() {
        let r = parse_record(RECORD_KILLED).unwrap();
        assert_eq!(r.status, "killed");
        assert_eq!(r.error.as_deref(), Some("Error: Workflow aborted"), "first line only");
        assert_eq!(r.name, "game-build");
        assert_eq!((r.start_ms, r.duration_ms), (Some(1798062329884), Some(70413)));
        assert_eq!(r.agents.len(), 2);
        assert_eq!(r.agents[1].state, "progress");
        assert_eq!(r.logs, ["E1: done abc1234"]);
    }

    const TWO_AGENTS: &str = "{\"type\":\"started\",\"key\":\"k1\",\"agentId\":\"a111\",\"label\":\"dev E1\",\"phase\":\"Build\"}\n{\"type\":\"result\",\"key\":\"k1\",\"agentId\":\"a111\",\"result\":{\"done\":true}}\n{\"type\":\"started\",\"key\":\"k2\",\"agentId\":\"a222\",\"label\":\"dev E2\",\"phase\":\"Build\"}\n";

    #[test]
    fn an_agent_the_run_ended_without_is_stopped_and_counts_are_right() {
        let dir = Path::new("/nonexistent/run");
        let run = build_run("wf_1", "s", dir, &dir.join("journal.jsonl"), parse_journal(TWO_AGENTS), parse_record(RECORD_KILLED), &[]);
        assert_eq!(run.state, RunState::Killed);
        assert_eq!(run.agents[0].state, AgentState::Done);
        assert_eq!(run.agents[1].state, AgentState::Stopped);
        assert_eq!(run.counts(), (1, 2));
        assert_eq!(run.agents[0].elapsed(SystemTime::now()), Some(Duration::from_secs(30)));
        assert_eq!(run.elapsed(SystemTime::now()), Some(Duration::from_millis(70413)));
        assert_eq!(run.phases, ["Build", "Review"], "from the record when the script is gone");
        assert!(run.eta(SystemTime::now()).is_none(), "an ended run has nothing left");
    }

    #[test]
    fn a_failed_agent_and_an_unfinished_one() {
        let dir = Path::new("/nonexistent/run");
        let rec = RECORD_KILLED.replace("\"status\":\"killed\"", "\"status\":\"failed\"").replace("\"state\":\"progress\"", "\"state\":\"failed\"");
        let journal = parse_journal(&TWO_AGENTS.replace("{\"done\":true}", "{\"done\":false,\"left\":\"half\"}"));
        let run = build_run("wf_1", "s", dir, &dir.join("journal.jsonl"), journal, parse_record(&rec), &[]);
        assert_eq!(run.state, RunState::Failed("Error: Workflow aborted".into()));
        assert_eq!(run.agents[0].state, AgentState::Unfinished);
        assert_eq!(run.agents[1].state, AgentState::Failed("failed".into()));
    }

    #[test]
    fn a_running_run_and_its_eta() {
        let now = SystemTime::now();
        let dir = Path::new("/nonexistent/run");
        let mut run = build_run("wf_2", "s", dir, &dir.join("journal.jsonl"), parse_journal(JOURNAL_RUNNING), None, &[]);
        assert_eq!(run.state, RunState::Running);
        assert_eq!(run.counts(), (2, 3));
        assert!(run.eta(now).is_none(), "no times known");
        // Two returned in 10 and 20 min (15 on average); E2 has run 5 min: about 10 left.
        let m = |n: u64| Duration::from_secs(60 * n);
        run.agents[0].started = Some(now - m(30));
        run.agents[0].ended = Some(now - m(20));
        run.agents[2].started = Some(now - m(25));
        run.agents[2].ended = Some(now - m(5));
        run.agents[1].started = Some(now - m(5));
        assert_eq!(run.eta(now), Some(m(10)));
        run.agents[1].started = Some(now - m(40));
        assert_eq!(run.eta(now), Some(Duration::ZERO), "over the average: nothing more to promise");
    }

    #[test]
    fn a_running_runs_script_is_matched_by_time_and_phases() {
        let m = |n: u64| Duration::from_secs(60 * n);
        let start = SystemTime::now() - m(30);
        let tmp = std::env::temp_dir().join(format!("kernway-bg-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        // The agents' meta files are written as they start: their time is the run's start.
        let journal = parse_journal(JOURNAL_RUNNING);
        for j in &journal {
            let f = tmp.join(format!("agent-{}.meta.json", j.agent_id));
            std::fs::write(&f, "{}").unwrap();
            std::fs::File::options().write(true).open(&f).unwrap().set_modified(start).unwrap();
        }
        let meta = |name: &str, phases: &[&str]| Meta { name: name.into(), description: String::new(), phases: phases.iter().map(|p| p.to_string()).collect() };
        let scripts = vec![
            (PathBuf::from("/s/other.js"), start - m(1), meta("other", &["Plan"])),
            (PathBuf::from("/s/old-build.js"), start - m(3), meta("old-build", &["Build", "Review"])),
            (PathBuf::from("/s/verified-build.js"), start - Duration::from_secs(20), meta("verified-build", &["Build", "Review", "Fix"])),
            (PathBuf::from("/s/later.js"), start + m(2), meta("later", &["Build", "Review"])),
        ];
        let run = build_run("wf_2", "s", &tmp, &tmp.join("journal.jsonl"), journal, None, &scripts);
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!(run.started, Some(start));
        assert_eq!(run.script.as_deref(), Some(Path::new("/s/verified-build.js")));
        assert!(run.script_guessed);
        assert_eq!(run.name, "verified-build");
        assert_eq!(run.phases, ["Build", "Review", "Fix"]);
        // Named after the run: that one, not guessed.
        let named = vec![(PathBuf::from("/s/game-wf_2.js"), start - m(60), meta("game", &["Build", "Review"]))];
        let run = build_run("wf_2", "s", Path::new("/nonexistent"), Path::new("/nonexistent/j"), parse_journal(JOURNAL_RUNNING), None, &named);
        assert_eq!((run.name.as_str(), run.script_guessed), ("game", false));
    }

    #[test]
    fn a_job_with_progress_lines_still_running() {
        let out = "building…\n[1/40] alpha ok\n[2/40] beta ok\r[3/40] gamma \x1b[32mok\x1b[0m\nwaiting on gamma\n";
        let t = parse_job_tail(out);
        assert_eq!(t.end, None);
        assert_eq!(t.last_line, "waiting on gamma");
        assert_eq!(t.progress, Some(Progress { k: 3, n: 40, line: "[3/40] gamma ok".into() }));
    }

    #[test]
    fn a_job_that_ended() {
        let t = parse_job_tail("[1/2] a\n[2/2] b\nall done\n\n[exited with code 1]\n");
        assert_eq!(t.end, Some(JobEnd::Exited(1)));
        assert_eq!(t.last_line, "all done");
        assert_eq!(t.progress.map(|p| (p.k, p.n)), Some((2, 2)));
        let t = parse_job_tail("compiling\n[killed]\n");
        assert_eq!((t.end, t.last_line.as_str(), t.progress), (Some(JobEnd::Killed), "compiling", None));
        // Not progress: k over N, not numbers.
        assert_eq!(parse_job_tail("v[0/1x] and [5/3]\n").progress, None);
        assert_eq!(parse_job_tail("").last_line, "");
    }

    #[test]
    fn a_background_agent_ended_or_not() {
        let handed = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"SubagentHandback","input":{"message":"Report: done."}}],"stop_reason":"tool_use"}}
{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#;
        assert_eq!(parse_agent_tail(handed), (AgentState::Done, Some("Report: done.".into())));
        let working = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{}}],"stop_reason":"tool_use"}}
{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}
{"type":"api-request","sessionId":"s"}"#;
        assert_eq!(parse_agent_tail(working).0, AgentState::Running);
        let stopped = r#"{"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#;
        assert_eq!(parse_agent_tail(stopped).0, AgentState::Stopped);
    }

    #[test]
    fn a_transcript_reads_as_what_the_agent_did() {
        let t = r#"{"type":"user","message":{"role":"user","content":"Build E1"}}
{"type":"api-request","sessionId":"s"}
{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"…"},{"type":"text","text":"Looking at the tests."},{"type":"tool_use","name":"Bash","input":{"command":"cargo test\n--lib","description":"Run tests"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","content":[{"type":"text","text":"\n   Compiling x\nok"}],"is_error":false}]}}
{"type":"user","message":{"content":[{"type":"tool_result","content":"no such file","is_error":true}]}}
{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"/x/a.rs"}}]}}"#;
        assert_eq!(
            parse_transcript(t),
            [
                LogLine::Said("Looking at the tests.".into()),
                LogLine::Tool("Bash".into(), "cargo test --lib".into()),
                LogLine::Result("Compiling x".into(), false),
                LogLine::Result("no such file".into(), true),
                LogLine::Tool("Read".into(), "/x/a.rs".into()),
            ]
        );
    }

    #[test]
    fn results_read_as_text() {
        let v: J = serde_json::from_str(r#"{"done":true,"commit":"abc1234","summary":"Line one.\nLine two.","findings":[{"id":"F1","fix":"x"}],"left":[]}"#).unwrap();
        assert_eq!(pretty(&v), "done: true\ncommit: abc1234\nsummary:\n  Line one.\n  Line two.\nfindings:\n  -\n    id: F1\n    fix: x\nleft: []");
        assert_eq!(pretty(&J::String("plain".into())), "plain");
    }

    #[test]
    fn slug_like_claude_code() {
        assert_eq!(project_slug(Path::new("/Users/me/Documents/GitHub/kernway-studio.x")), "-Users-me-Documents-GitHub-kernway-studio-x");
        assert_eq!(human(Duration::from_secs(3725)), "1 h 02 min");
    }
}
