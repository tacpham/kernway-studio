//! Agent backends against protocol-faithful agents. The ACP test uses a mock
//! ACP agent (tests/fixtures/acp/mock_agent.py); skipped without python3.

#![allow(clippy::disallowed_methods)] // a test starts its tools itself (no window to keep quiet)

use kernway::agent::{self, AgentBackend, AgentEvent, Mode, Options};
use std::time::{Duration, Instant};

fn drain(b: &mut dyn AgentBackend, mut until: impl FnMut(&AgentEvent) -> bool) -> Vec<AgentEvent> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut all = vec![];
    while Instant::now() < deadline {
        for e in b.poll() {
            let stop = until(&e);
            all.push(e);
            if stop {
                return all;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out; got {all:?}");
}

#[test]
fn acp_agent_full_turn() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        return eprintln!("python3 not found — skipping");
    }
    let dir = std::env::temp_dir().join(format!("kw-acp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("notes.txt"), "secret notes").unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp/mock_agent.py");
    let mut b = agent::acp::Acp::new("mock", "python3", vec![script.display().to_string()], || {});
    b.start(Options { cwd: dir.clone(), model: String::new(), effort: String::new(), mode: Mode::Agent, resume: None }).unwrap();
    b.send("hello").unwrap();
    let evs = drain(&mut b, |e| matches!(e, AgentEvent::Permission { .. }));
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::Started { session_id, .. } if session_id == "mock-session-1")));
    let text: String = evs.iter().filter_map(|e| if let AgentEvent::TextDelta(t) = e { Some(t.as_str()) } else { None }).collect();
    assert!(text.contains("mcp=kernway"), "kernway's MCP server is handed to the agent: {text}");
    assert!(text.contains("got: hello"));
    let Some(AgentEvent::Permission { request_id, can_always, .. }) = evs.iter().find(|e| matches!(e, AgentEvent::Permission { .. })) else { unreachable!() };
    assert!(*can_always);
    b.answer(request_id, true, false);
    let evs = drain(&mut b, |e| matches!(e, AgentEvent::Done { .. }));
    // The agent read the file through kernway (fs/read_text_file) after approval.
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::ToolResult { output, is_error: false, .. } if output == "secret notes")), "{evs:?}");
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::Done { is_error: false, .. })));
    // A second turn, denied this time.
    b.send("again").unwrap();
    let evs = drain(&mut b, |e| matches!(e, AgentEvent::Permission { .. }));
    let Some(AgentEvent::Permission { request_id, .. }) = evs.last() else { unreachable!() };
    b.answer(request_id, false, false);
    let evs = drain(&mut b, |e| matches!(e, AgentEvent::Done { .. }));
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::ToolResult { is_error: true, .. })));
    b.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The built-in agent (Ollama / OpenAI-compatible) keeps its conversation in
/// `.kernway/agent/local/<session>.json`: a new backend started with that
/// session id continues it. A mock server answers with the number of messages
/// it received, so the test can see the history coming back.
#[test]
fn builtin_agent_resumes_after_restart() {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut r = BufReader::new(stream.try_clone().unwrap());
            let mut len = 0;
            loop {
                let mut l = String::new();
                if r.read_line(&mut l).unwrap_or(0) == 0 || l == "\r\n" {
                    break;
                }
                if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let n = v["messages"].as_array().map(|m| m.len()).unwrap_or(0);
            let chunk = serde_json::json!({ "choices": [{ "delta": { "content": format!("messages={n}") } }] });
            // Tokens in a last chunk, as OpenAI-compatible servers send them when asked.
            let usage = if v["stream_options"]["include_usage"] == true {
                format!("data: {}\n\n", serde_json::json!({ "choices": [], "usage": { "prompt_tokens": n * 100, "completion_tokens": 7 } }))
            } else {
                String::new()
            };
            let sse = format!("data: {chunk}\n\n{usage}data: [DONE]\n\n");
            let mut s = stream;
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}", sse.len());
        }
    });
    let dir = std::env::temp_dir().join(format!("kw-local-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let base = format!("http://127.0.0.1:{port}/v1");
    let opts = |resume: Option<String>| Options { cwd: dir.clone(), model: "mock".into(), effort: String::new(), mode: Mode::Ask, resume };
    let answer = |evs: &[AgentEvent]| evs.iter().rev().find_map(|e| if let AgentEvent::Text(t) = e { Some(t.clone()) } else { None }).unwrap();

    let mut a = agent::openai::OpenAi::new(&base, "", "mock", || {});
    a.start(opts(None)).unwrap();
    a.send("remember 42").unwrap();
    let evs = drain(&mut a, |e| matches!(e, AgentEvent::Done { .. }));
    let session = evs.iter().find_map(|e| if let AgentEvent::Started { session_id, .. } = e { Some(session_id.clone()) } else { None }).unwrap();
    assert!(session.starts_with("local-"));
    assert_eq!(answer(&evs), "messages=2", "system + user");
    // The turn's tokens reach the chat (asked for with stream_options, added up).
    let usage = evs.iter().find_map(|e| if let AgentEvent::Done { usage, .. } = e { Some(*usage) } else { None }).unwrap();
    assert_eq!((usage.input, usage.output), (200, 7), "{usage:?}");
    drop(a);

    // "Restart": a fresh backend resumed with the session id sees the old turn.
    let mut b = agent::openai::OpenAi::new(&base, "", "mock", || {});
    b.start(opts(Some(session.clone()))).unwrap();
    b.send("what number?").unwrap();
    let evs = drain(&mut b, |e| matches!(e, AgentEvent::Done { .. }));
    assert_eq!(answer(&evs), "messages=4", "system + user + assistant + new user");
    assert!(dir.join(".kernway/agent/local").join(format!("{session}.json")).exists());
    let _ = std::fs::remove_dir_all(&dir);
}
