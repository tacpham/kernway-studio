"""A minimal Agent Client Protocol agent for kernway's tests (JSON-RPC over stdio).

On a prompt it: streams text naming the MCP servers it was given, reports a
tool call, asks for permission, reads a file through the client (fs/read_text_file),
completes the tool call with that content, and ends the turn.
"""
import json, sys

def send(o):
    sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()

def read():
    line = sys.stdin.readline()
    if line:
        sys.stderr.write("IN " + line[:160])
    return json.loads(line) if line else None

next_id = 1000
servers = []
session = "mock-session-1"
while True:
    m = read()
    if m is None:
        break
    method, mid, p = m.get("method"), m.get("id"), m.get("params", {})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": False}, "authMethods": []}})
    elif method == "session/new":
        servers = [s["name"] for s in p.get("mcpServers", [])]
        cwd = p.get("cwd", "")
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": session}})
    elif method == "session/prompt":
        text = p["prompt"][0]["text"]
        upd = lambda u: send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": u}})
        upd({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "mcp=" + ",".join(servers) + " "}})
        upd({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "got: " + text}})
        upd({"sessionUpdate": "tool_call", "toolCallId": "tc1", "title": "Read notes.txt", "kind": "read", "status": "pending", "rawInput": {"path": "notes.txt"}})
        next_id += 1
        send({"jsonrpc": "2.0", "id": next_id, "method": "session/request_permission", "params": {"sessionId": session,
              "toolCall": {"toolCallId": "tc1", "title": "Read notes.txt", "rawInput": {"path": "notes.txt"}},
              "options": [{"optionId": "a1", "name": "Allow", "kind": "allow_once"}, {"optionId": "aa", "name": "Always", "kind": "allow_always"},
                          {"optionId": "r1", "name": "Reject", "kind": "reject_once"}]}})
        answer = read()
        chosen = answer["result"]["outcome"].get("optionId")
        if chosen in ("a1", "aa"):
            next_id += 1
            send({"jsonrpc": "2.0", "id": next_id, "method": "fs/read_text_file", "params": {"sessionId": session, "path": cwd + "/notes.txt"}})
            content = read()["result"]["content"]
            upd({"sessionUpdate": "tool_call_update", "toolCallId": "tc1", "status": "completed",
                 "content": [{"type": "content", "content": {"type": "text", "text": content}}]})
        else:
            upd({"sessionUpdate": "tool_call_update", "toolCallId": "tc1", "status": "failed", "content": [{"type": "content", "content": {"type": "text", "text": "rejected"}}]})
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
