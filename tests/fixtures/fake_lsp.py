#!/usr/bin/env python3
"""A tiny language server for UI tests (no real one needed in CI).

It "understands" code by words: the declaration of a name is the first line
with `fn|def|function|func <name>`, its usages are the other lines with the
word, and the callers of a function are the functions whose bodies use it.
Only the files under the root folder are read.

Code insight, also by words: `BROKEN` is an error, `todo!` a warning (pushed
after each change, or answered to textDocument/diagnostic when
FAKE_LSP_PULL=1); hover shows a declaration and its `///` comment;
completion offers the declared names, a `println!` snippet and `HashMap`
(which adds its `use` line).
"""
import json, os, re, sys

if "--version" in sys.argv:
    print("fake-lsp 1.0")
    sys.exit(0)

root = None
docs = {}

def send(m):
    b = json.dumps(m).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(b) + b)
    sys.stdout.buffer.flush()

def read():
    n = None
    while True:
        l = sys.stdin.buffer.readline()
        if not l:
            return None
        l = l.strip()
        if not l:
            break
        if l.lower().startswith(b"content-length:"):
            n = int(l.split(b":")[1])
    return json.loads(sys.stdin.buffer.read(n))

def path(uri):
    from urllib.parse import unquote
    return unquote(uri[len("file://"):])

def uri(p):
    from urllib.parse import quote
    return "file://" + quote(p)

def files():
    for d, _, fs in os.walk(root):
        for f in sorted(fs):
            if f.endswith((".rs", ".py", ".ts", ".go")):
                p = os.path.join(d, f)
                yield p, docs.get(p) or open(p).read()

DECL = re.compile(r"\b(?:fn|def|function|func)\s+(\w+)")

def word_at(p, line, ch):
    text = docs.get(p) or open(p).read()
    l = text.split("\n")[line]
    for m in re.finditer(r"\w+", l):
        if m.start() <= ch <= m.end():
            return m.group(0)
    return None

def loc(p, i, a, b):
    return {"uri": uri(p), "range": {"start": {"line": i, "character": a}, "end": {"line": i, "character": b}}}

def occurrences(w):
    for p, t in files():
        for i, l in enumerate(t.split("\n")):
            for m in re.finditer(r"\b%s\b" % re.escape(w), l):
                yield p, i, m.start(), m.end(), l

def decl(w):
    for p, i, a, b, l in occurrences(w):
        m = DECL.search(l)
        if m and m.group(1) == w:
            return p, i, a, b
    return None

def item(w):
    d = decl(w)
    if not d:
        return None
    p, i, a, b = d
    r = {"start": {"line": i, "character": a}, "end": {"line": i, "character": b}}
    return {"name": w, "kind": 12, "detail": "fake", "uri": uri(p), "range": r, "selectionRange": r}

def enclosing(p, i):
    t = (docs.get(p) or open(p).read()).split("\n")
    for k in range(i, -1, -1):
        m = DECL.search(t[k])
        if m:
            return m.group(1)
    return None

PULL = os.environ.get("FAKE_LSP_PULL") == "1"
# Like kotlin-lsp while it imports the project: the first answers are empty.
EMPTY_PULLS = int(os.environ.get("FAKE_LSP_PULL_EMPTY", "0"))

def diagnostics(text):
    out = []
    for i, l in enumerate(text.split("\n")):
        for m in re.finditer(r"\bBROKEN\b", l):
            out.append({"range": {"start": {"line": i, "character": m.start()}, "end": {"line": i, "character": m.end()}}, "severity": 1, "message": "cannot find value `BROKEN` in this scope", "source": "fake"})
        for m in re.finditer(r"todo!", l):
            out.append({"range": {"start": {"line": i, "character": m.start()}, "end": {"line": i, "character": m.end()}}, "severity": 2, "message": "not yet implemented"})
    return out

def publish(p):
    if not PULL:
        send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": uri(p), "diagnostics": diagnostics(docs[p])}})

def hover(w):
    d = decl(w)
    if not d:
        return None
    p, i, a, b = d
    t = (docs.get(p) or open(p).read()).split("\n")
    doc = []
    k = i - 1
    while k >= 0 and t[k].strip().startswith("///"):
        doc.insert(0, t[k].strip()[3:].strip())
        k -= 1
    return {"contents": {"kind": "markdown", "value": "```rust\n%s\n```\n\n%s" % (t[i].strip().rstrip("{").strip(), " ".join(doc))}}

def completion():
    names = sorted({m.group(1) for _, t in files() for m in DECL.finditer(t)})
    items = [{"label": n, "kind": 3, "detail": "fn", "sortText": "1" + n} for n in names]
    items.append({"label": "println!", "kind": 15, "insertTextFormat": 2, "insertText": 'println!("${1:x}")$0', "sortText": "2"})
    items.append({"label": "HashMap", "kind": 22, "detail": "std::collections", "sortText": "3",
                  "additionalTextEdits": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": "use std::collections::HashMap;\n"}]})
    return {"isIncomplete": False, "items": items}

while True:
    m = read()
    if m is None:
        break
    meth, mid, prm = m.get("method"), m.get("id"), m.get("params") or {}
    if meth == "initialize":
        root = path(prm["rootUri"])
        caps = {"definitionProvider": True, "referencesProvider": True, "callHierarchyProvider": True, "hoverProvider": True, "completionProvider": {"triggerCharacters": [".", ":"]},
                "codeActionProvider": {"resolveProvider": True}, "documentFormattingProvider": True, "renameProvider": True, "documentSymbolProvider": True}
        if PULL:
            caps["diagnosticProvider"] = {"interFileDependencies": False, "workspaceDiagnostics": False}
        send({"jsonrpc": "2.0", "id": mid, "result": {"capabilities": caps}})
    elif meth == "textDocument/didOpen":
        docs[path(prm["textDocument"]["uri"])] = prm["textDocument"]["text"]
        publish(path(prm["textDocument"]["uri"]))
    elif meth == "textDocument/didChange":
        docs[path(prm["textDocument"]["uri"])] = prm["contentChanges"][-1]["text"]
        publish(path(prm["textDocument"]["uri"]))
    elif meth == "textDocument/diagnostic":
        p = path(prm["textDocument"]["uri"])
        if EMPTY_PULLS > 0:
            EMPTY_PULLS -= 1
            send({"jsonrpc": "2.0", "id": mid, "result": {"kind": "full", "items": []}})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"kind": "full", "items": diagnostics(docs.get(p) or open(p).read())}})
    elif meth == "textDocument/hover":
        p = path(prm["textDocument"]["uri"])
        w = word_at(p, prm["position"]["line"], prm["position"]["character"])
        send({"jsonrpc": "2.0", "id": mid, "result": hover(w) if w else None})
    elif meth == "textDocument/codeAction":
        # For BROKEN: "Replace BROKEN with 0" (preferred; its edit comes with codeAction/resolve)
        # and "Remove the line" (with its edit).
        res = []
        for d in prm["context"]["diagnostics"]:
            if "BROKEN" in d["message"]:
                u, r = prm["textDocument"]["uri"], d["range"]
                line = r["start"]["line"]
                res.append({"title": "Replace BROKEN with 0", "kind": "quickfix", "isPreferred": True, "diagnostics": [d], "data": {"uri": u, "range": r}})
                res.append({"title": "Remove the line", "kind": "quickfix", "diagnostics": [d],
                            "edit": {"changes": {u: [{"range": {"start": {"line": line, "character": 0}, "end": {"line": line + 1, "character": 0}}, "newText": ""}]}}})
        res.append({"title": "Sort the lines", "kind": "source"})
        # Like rust-analyzer: refactorings for a selection, generators at a name.
        u, r = prm["textDocument"]["uri"], prm["range"]
        if r["start"] != r["end"] and r["start"]["line"] == r["end"]["line"]:
            line, a, b = r["start"]["line"], r["start"]["character"], r["end"]["character"]
            text = (docs.get(path(u)) or open(path(u)).read()).split("\n")[line]
            expr = text[a:b]
            ind = text[:len(text) - len(text.lstrip())]
            res.append({"title": "Extract into variable", "kind": "refactor.extract", "edit": {"changes": {u: [
                {"range": {"start": {"line": line, "character": a}, "end": {"line": line, "character": b}}, "newText": "var_name"},
                {"range": {"start": {"line": line, "character": 0}, "end": {"line": line, "character": 0}}, "newText": ind + "let var_name = " + expr + ";\n"}]}}})
            res.append({"title": "Extract into function", "kind": "refactor.extract", "edit": {"changes": {}}})
        res.append({"title": "Generate getter", "kind": "refactor.rewrite", "edit": {"changes": {}}})
        res.append({"title": "Generate Default impl", "kind": "refactor.rewrite", "edit": {"changes": {}}})
        send({"jsonrpc": "2.0", "id": mid, "result": res})
    elif meth == "codeAction/resolve":
        a = prm
        if a.get("data"):
            a["edit"] = {"changes": {a["data"]["uri"]: [{"range": a["data"]["range"], "newText": "0"}]}}
        send({"jsonrpc": "2.0", "id": mid, "result": a})
    elif meth == "textDocument/completion":
        send({"jsonrpc": "2.0", "id": mid, "result": completion()})
    elif meth in ("textDocument/definition", "textDocument/implementation", "textDocument/references", "textDocument/prepareCallHierarchy"):
        p = path(prm["textDocument"]["uri"])
        w = word_at(p, prm["position"]["line"], prm["position"]["character"])
        res = None
        if w and meth in ("textDocument/definition", "textDocument/implementation"):
            d = decl(w)
            res = [loc(*d)] if d else []
        elif w and meth == "textDocument/references":
            d = decl(w)
            res = [loc(q, i, a, b) for q, i, a, b, _ in occurrences(w) if (q, i, a, b) != d]
        elif w:
            it = item(w)
            res = [it] if it else []
        send({"jsonrpc": "2.0", "id": mid, "result": res})
    elif meth == "textDocument/documentSymbol":
        # Hierarchical, like rust-analyzer: each declaration until its closing brace.
        p = path(prm["textDocument"]["uri"])
        lines = (docs.get(p) or open(p).read()).split("\n")
        def end_of(i):
            depth, seen = 0, False
            for k in range(i, len(lines)):
                depth += lines[k].count("{") - lines[k].count("}")
                seen = seen or "{" in lines[k]
                if seen and depth <= 0:
                    return k
            return i
        flat = []
        for i, l in enumerate(lines):
            m = re.search(r"\b(struct|trait|impl|enum|fn)\s+(\w+)", l)
            if m:
                kind = {"struct": 23, "trait": 11, "impl": 5, "enum": 10, "fn": 12}[m.group(1)]
                r = {"start": {"line": i, "character": 0}, "end": {"line": end_of(i), "character": 0}}
                sel = {"start": {"line": i, "character": m.start(2)}, "end": {"line": i, "character": m.end(2)}}
                flat.append({"name": m.group(2), "kind": kind, "range": r, "selectionRange": sel, "children": []})
        roots = []
        for sym in flat:
            parent = None
            for cand in flat:
                if cand is not sym and cand["range"]["start"]["line"] < sym["range"]["start"]["line"] <= cand["range"]["end"]["line"]:
                    if parent is None or cand["range"]["start"]["line"] > parent["range"]["start"]["line"]:
                        parent = cand
            (parent["children"] if parent else roots).append(sym)
        send({"jsonrpc": "2.0", "id": mid, "result": roots})
    elif meth == "textDocument/rename":
        p = path(prm["textDocument"]["uri"])
        w = word_at(p, prm["position"]["line"], prm["position"]["character"])
        changes = {}
        for q, i, a, b, _ in (occurrences(w) if w else []):
            changes.setdefault(uri(q), []).append({"range": {"start": {"line": i, "character": a}, "end": {"line": i, "character": b}}, "newText": prm["newName"]})
        send({"jsonrpc": "2.0", "id": mid, "result": {"changes": changes}})
    elif meth == "workspace/symbol":
        # Every declared function whose name has the query's letters in order (as servers match).
        q = (prm.get("query") or "").lower()
        def fuzzy(name):
            it = iter(name.lower())
            return all(c in it for c in q)
        res = []
        TYPES = {"struct": 23, "class": 5, "enum": 10, "trait": 11, "interface": 11}
        for p, t in files():
            for i, l in enumerate(t.split("\n")):
                m = DECL.search(l)
                if m and fuzzy(m.group(1)):
                    res.append({"name": m.group(1), "kind": 12, "location": loc(p, i, m.start(1), m.end(1)), "containerName": os.path.basename(p)})
                ty = re.search(r"\b(struct|class|enum|trait|interface)\s+(\w+)", l)
                if ty and fuzzy(ty.group(2)):
                    res.append({"name": ty.group(2), "kind": TYPES[ty.group(1)], "location": loc(p, i, ty.start(2), ty.end(2)), "containerName": os.path.basename(p)})
        send({"jsonrpc": "2.0", "id": mid, "result": res})
    elif meth == "callHierarchy/incomingCalls":
        w = prm["item"]["name"]
        d = decl(w)
        by = {}
        for q, i, a, b, _ in occurrences(w):
            if (q, i, a, b) == d:
                continue
            f = enclosing(q, i)
            if f and f != w:
                by.setdefault(f, []).append({"start": {"line": i, "character": a}, "end": {"line": i, "character": b}})
        send({"jsonrpc": "2.0", "id": mid, "result": [{"from": item(f), "fromRanges": rs} for f, rs in by.items() if item(f)]})
    elif meth == "callHierarchy/outgoingCalls":
        send({"jsonrpc": "2.0", "id": mid, "result": []})
    elif meth == "textDocument/formatting":
        # Re-indent by braces (prm.options.tabSize spaces), as one whole-document edit.
        text = docs.get(path(prm["textDocument"]["uri"]), "")
        size, depth, out = prm["options"]["tabSize"], 0, []
        for l in text.split("\n"):
            l = l.strip()
            if l.startswith("}"):
                depth -= 1
            out.append(" " * (size * depth) + l if l else "")
            depth += l.count("{") - l.count("}") + (1 if l.startswith("}") else 0)
        new = "\n".join(out).rstrip("\n") + "\n"
        n = text.count("\n")
        send({"jsonrpc": "2.0", "id": mid, "result": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": n + 1, "character": 0}}, "newText": new}]})
    elif meth == "shutdown":
        send({"jsonrpc": "2.0", "id": mid, "result": None})
    elif meth == "exit":
        break
    elif mid is not None:
        send({"jsonrpc": "2.0", "id": mid, "result": None})
