#!/usr/bin/env python3
"""Write docs/modules/<id>.md for every built-in module, from a running kernway.

    kernway mcp  (the window must be running)  →  scripts/module-docs.py

Each page has two parts:
  * what a person reads first ("How to use") — written by hand, kept as is
    when the page is written again (everything above the GENERATED line);
  * where to find it (menus, keys, windows) and its MCP tools — written from
    what the running kernway reports (`modules` tool), so it never drifts
    from the code.
Usage: scripts/module-docs.py [path/to/kernway]   (default: target/debug/kernway)
"""
import json, os, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "docs", "modules")
MARK = "<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->"
# Only the modules of this repository (a build with more modules lists them too).
BUILTIN = ["run", "debug", "markdown", "db", "http", "xml", "json", "csv", "yaml", "toml", "properties",
           "ini", "kernway", "vault", "docker", "shell", "coverage", "terminal", "git", "ssh", "agent"]
TITLES = {"run": "Run", "debug": "Debug", "markdown": "Markdown", "db": "Databases", "http": "HTTP client",
          "xml": "XML", "json": "JSON", "csv": "CSV", "yaml": "YAML", "toml": "TOML", "properties": ".properties",
          "ini": "INI", "kernway": "Kernway apps", "vault": "Vault (encrypted settings)", "docker": "Docker", "shell": "Shell scripts",
          "coverage": "Code coverage", "terminal": "Terminal", "git": "Git", "ssh": "Remote hosts (SSH / SFTP)",
          "agent": "Agent chat"}


def modules(exe):
    req = [{"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}},
           {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "modules", "arguments": {}}}]
    p = subprocess.run([exe, "mcp"], input="\n".join(json.dumps(r) for r in req) + "\n",
                       capture_output=True, text=True, timeout=30)
    last = [l for l in p.stdout.splitlines() if l.strip()][-1]
    r = json.loads(last)["result"]
    if r.get("isError"):
        sys.exit("kernway: " + r["content"][0]["text"])
    return json.loads(r["content"][0]["text"])


def keys(k):
    if not k:
        return ""
    return " · `" + k + "`" if isinstance(k, str) else " · `" + json.dumps(k) + "`"


def generated(m):
    out = [MARK, "", "## Where to find it", ""]
    wins = m.get("tool_windows") or []
    for w in wins:
        out.append(f"* **{w['tip']}** — tool window, {w['side'].lower()} side")
    for c in m.get("commands") or []:
        where = c.get("menu") or "Find Action"
        if c.get("submenu"):
            where += " ▸ " + c["submenu"]
        out.append(f"* {where} ▸ **{c['label']}**{keys(c.get('keys'))}")
    if not wins and not m.get("commands"):
        out.append("* Works by itself on the files it knows: open one in the editor.")
    out += ["", "## For agents (MCP)", "",
            f"Every action above is also a tool, so an agent connected to kernway can do it. "
            f"State: `{m.get('state_tool')}`. Read tools only look; Edit tools change files or settings; "
            f"Run tools start something.", "",
            "| Tool | Risk | What it does |", "|---|---|---|"]
    for t in m["tools"]:
        d = t["description"].replace("|", "\\|").replace("\n", " ")
        out.append(f"| `{t['name']}` | {t['risk']} | {d} |")
    out += ["", f"_Module `{m['id']}` {m.get('version', '')}._", ""]
    return "\n".join(out)


def main():
    exe = sys.argv[1] if len(sys.argv) > 1 else os.path.join(ROOT, "target", "debug", "kernway")
    os.makedirs(OUT, exist_ok=True)
    found = {m["id"]: m for m in modules(exe)}
    index = ["# Modules — user guides", "",
             "One page per built-in module: how to use it, where to find it, and the tools agents use for it.",
             "Writing a module: [../MODULE-AUTHORS.md](../MODULE-AUTHORS.md). The module standard: [../MODULES.md](../MODULES.md).",
             "", "| Module | What it does |", "|---|---|"]
    for mid in BUILTIN:
        m = found.get(mid)
        if not m:
            print(f"  {mid}: not loaded (turned off?) — page left as it was")
            continue
        path = os.path.join(OUT, f"{mid}.md")
        head = f"# {TITLES[mid]}\n\n{m['description']}\n\n## How to use\n\n_(to be written)_\n"
        if os.path.exists(path):
            text = open(path, encoding="utf-8").read()
            head = text.split(MARK)[0].rstrip() + "\n"
        open(path, "w", encoding="utf-8").write(head + "\n" + generated(m))
        index.append(f"| [{TITLES[mid]}]({mid}.md) | {m['description'].replace('|', '/')} |")
        print(f"  docs/modules/{mid}.md")
    open(os.path.join(OUT, "README.md"), "w", encoding="utf-8").write("\n".join(index) + "\n")


if __name__ == "__main__":
    main()
