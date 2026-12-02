"""An ACP agent for kernway's Local History test: on each prompt it edits
files through the client (fs/write_text_file), reporting each edit as a tool
call — first Order.java, then NOTES.md — and ends the turn. Tool results are
reported only after the write, as real agents do.
"""
import json, sys

def send(o):
    sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()

def read():
    line = sys.stdin.readline()
    return json.loads(line) if line else None

next_id = 1000
session = "edit-session"
cwd = ""

def call(method, params):
    global next_id
    next_id += 1
    send({"jsonrpc": "2.0", "id": next_id, "method": method, "params": params})
    return read()

while True:
    m = read()
    if m is None:
        break
    method, mid, p = m.get("method"), m.get("id"), m.get("params", {})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": False}, "authMethods": []}})
    elif method == "session/new":
        cwd = p.get("cwd", "")
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": session}})
    elif method == "session/prompt":
        upd = lambda u: send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": u}})
        for n, (name, old, new) in enumerate([("Order.java", "return sum;", "return sum - discount();"), ("NOTES.md", "# Notes", "# Notes\n\nTotals include the discount.")]):
            path = cwd + "/" + name
            tid = "e%d" % n
            upd({"sessionUpdate": "tool_call", "toolCallId": tid, "title": "Edit " + name, "kind": "edit", "status": "pending", "rawInput": {"path": path}})
            text = call("fs/read_text_file", {"sessionId": session, "path": path})["result"]["content"]
            call("fs/write_text_file", {"sessionId": session, "path": path, "content": text.replace(old, new)})
            upd({"sessionUpdate": "tool_call_update", "toolCallId": tid, "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "edited"}}]})
        # A new file.
        path = cwd + "/Discount.java"
        upd({"sessionUpdate": "tool_call", "toolCallId": "new", "title": "Write Discount.java", "kind": "edit", "status": "pending", "rawInput": {"path": path}})
        call("fs/write_text_file", {"sessionId": session, "path": path, "content": "class Discount {}\n"})
        upd({"sessionUpdate": "tool_call_update", "toolCallId": "new", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "written"}}]})
        upd({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "done"}})
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
