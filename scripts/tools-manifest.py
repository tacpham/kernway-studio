#!/usr/bin/env python3
"""Pin the external tools kernway installs on demand, and record them.

Writes `tools/manifest.json`. For every tool and OS/CPU it records:

  * the pinned version and the upstream URL;
  * the SHA-256 of the file (computed here, by downloading it once);
  * the file name in kernway's own mirror (a GitHub release, see
    .github/workflows/tools-mirror.yml).

It also stores each tool's licence under `tools/licenses/<tool>/`.

The app installs a tool from the mirror first and falls back to upstream. In
both cases the file must match the SHA-256 recorded here.

Run it to move to newer versions, then check THIRD-PARTY-NOTICES.md and run
the mirror workflow:

    python3 scripts/tools-manifest.py
"""
import hashlib, json, os, pathlib, sys, urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "tools"

# ---- pinned versions (edit here to upgrade)
RUST_ANALYZER = "2026-11-23"
NETCOREDBG = "3.2.0-1092"
JDTLS = ("1.63.0", "202610191322")
PYRIGHT = "1.1.414"
TS_LS = "6.1.0"
TYPESCRIPT = "5.9.3"  # 7.x (the native port) has no tsserver
# csharp-ls per .NET SDK major (the tool runs on the SDK's runtime).
CSHARP_LS = {"11": "0.29.0", "10": "0.20.0", "9": "0.20.0", "8": "0.15.0", "7": "0.10.0"}
GOPLS = "v0.24.0"
CARGO_LLVM_COV = "0.9.2"
COVERAGE_PY = "7.17.5"
JS_DEBUG = "1.140.1"
ASM_LSP = "0.10.1"
GROOVY_LS = ("2026-05-19", "347d098a928707223ce44b52cc45174a6327a5f3")  # no releases: a pinned commit, built locally
KOTLIN_LSP = "271.2085.0"
BGE_SMALL_EN = "5c38ec7c405ec4b44b94cc5a9bb96e735b38267a"  # embedding model for the code index's meaning search (a Hugging Face commit)
CODELLDB = "1.12.3"  # C / C++ / Rust / Swift debugger where lldb-dap is missing  # JetBrains kotlin-lsp (bundles its own Java runtime)


def get(url):
    req = urllib.request.Request(url, headers={"User-Agent": "kernway-tools-manifest"})
    with urllib.request.urlopen(req, timeout=300) as r:
        return r.read()


def sha(url):
    data = get(url)
    print(f"  {len(data) / 1e6:7.1f} MB  {url}", file=sys.stderr)
    return hashlib.sha256(data).hexdigest(), len(data)


def asset(url, file):
    h, n = sha(url)
    return {"upstream": url, "file": file, "sha256": h, "size": n}


def licence(tool, files):
    d = OUT / "licenses" / tool
    d.mkdir(parents=True, exist_ok=True)
    for name, url in files.items():
        (d / name).write_bytes(get(url))


def coverage_tools():
    """Code coverage: cargo-llvm-cov (Rust) and coverage.py (Python)."""
    out = {}
    cl = f"https://github.com/taiki-e/cargo-llvm-cov/releases/download/v{CARGO_LLVM_COV}"
    cl_targets = {
        "macos-aarch64": "aarch64-apple-darwin.tar.gz",
        "macos-x86_64": "x86_64-apple-darwin.tar.gz",
        "linux-x86_64": "x86_64-unknown-linux-gnu.tar.gz",
        "linux-aarch64": "aarch64-unknown-linux-gnu.tar.gz",
        "windows-x86_64": "x86_64-pc-windows-msvc.zip",
        "windows-aarch64": "aarch64-pc-windows-msvc.zip",
    }
    out["cargo-llvm-cov"] = {
        "version": CARGO_LLVM_COV, "license": "Apache-2.0 OR MIT", "requires": "rustup",
        "homepage": "https://github.com/taiki-e/cargo-llvm-cov", "source": "https://github.com/taiki-e/cargo-llvm-cov",
        "assets": {t: asset(f"{cl}/cargo-llvm-cov-{f}", f"cargo-llvm-cov-{CARGO_LLVM_COV}-{f}") for t, f in cl_targets.items()},
    }
    licence("cargo-llvm-cov", {
        "LICENSE-MIT": f"https://raw.githubusercontent.com/taiki-e/cargo-llvm-cov/v{CARGO_LLVM_COV}/LICENSE-MIT",
        "LICENSE-APACHE": f"https://raw.githubusercontent.com/taiki-e/cargo-llvm-cov/v{CARGO_LLVM_COV}/LICENSE-APACHE",
    })
    # The pure-Python wheel: put on PYTHONPATH of the project's interpreter, nothing installed into it.
    meta = json.loads(get(f"https://pypi.org/pypi/coverage/{COVERAGE_PY}/json"))
    wheel = next(u for u in meta["urls"] if u["filename"].endswith("py3-none-any.whl"))
    out["coverage.py"] = {
        "version": COVERAGE_PY, "license": "Apache-2.0", "requires": "python3",
        "homepage": "https://coverage.readthedocs.io", "source": "https://github.com/nedbat/coveragepy",
        "assets": {"any": asset(wheel["url"], wheel["filename"])},
    }
    licence("coverage.py", {"LICENSE.txt": f"https://raw.githubusercontent.com/nedbat/coveragepy/{COVERAGE_PY}/LICENSE.txt"})
    return out


def js_debug_tool():
    """vscode-js-debug's standalone DAP server (Node.js / TypeScript debugging)."""
    f = f"js-debug-dap-v{JS_DEBUG}.tar.gz"
    licence("js-debug", {"LICENSE": f"https://raw.githubusercontent.com/microsoft/vscode-js-debug/v{JS_DEBUG}/LICENSE"})
    return {"js-debug": {
        "version": JS_DEBUG, "license": "MIT", "requires": "node", "homepage": "https://github.com/microsoft/vscode-js-debug",
        "source": "https://github.com/microsoft/vscode-js-debug", "entry": "js-debug/src/dapDebugServer.js",
        "assets": {"any": asset(f"https://github.com/microsoft/vscode-js-debug/releases/download/v{JS_DEBUG}/{f}", f)},
    }}


def asm_lsp_tool():
    """asm-lsp: assembly language server (hover docs for instructions and
    registers, go to label, completion). Prebuilt for macOS and x86-64 Linux;
    elsewhere kernway builds it with cargo."""
    base = f"https://github.com/bergercookie/asm-lsp/releases/download/v{ASM_LSP}"
    targets = {
        "macos-aarch64": "aarch64-apple-darwin.tar.gz",
        "macos-x86_64": "x86_64-apple-darwin.tar.gz",
        "linux-x86_64": "x86_64-unknown-linux-gnu.tar.gz",
    }
    licence("asm-lsp", {"LICENSE": f"https://raw.githubusercontent.com/bergercookie/asm-lsp/v{ASM_LSP}/LICENSE"})
    return {"asm-lsp": {
        "version": ASM_LSP, "license": "BSD-2-Clause", "homepage": "https://github.com/bergercookie/asm-lsp",
        "source": "https://github.com/bergercookie/asm-lsp", "build": f"cargo install asm-lsp --version {ASM_LSP} --locked",
        "assets": {t: asset(f"{base}/asm-lsp-{f}", f"asm-lsp-{ASM_LSP}-{f}") for t, f in targets.items()},
    }}


def kotlin_lsp_tool():
    """JetBrains' Kotlin language server: one archive per OS with its own
    Java runtime. JetBrains publishes a .sha256 next to each archive, so the
    ~360 MB files are not downloaded here, only their checksums and sizes."""
    base = f"https://download.jetbrains.com/language-server/kotlin-server/{KOTLIN_LSP}"
    targets = {
        "macos-aarch64": f"kotlin-server-{KOTLIN_LSP}-aarch64.sit",
        "macos-x86_64": f"kotlin-server-{KOTLIN_LSP}.sit",
        "linux-x86_64": f"kotlin-server-{KOTLIN_LSP}.tar.gz",
        "linux-aarch64": f"kotlin-server-{KOTLIN_LSP}-aarch64.tar.gz",
        "windows-x86_64": f"kotlin-server-{KOTLIN_LSP}.win.zip",
        "windows-aarch64": f"kotlin-server-{KOTLIN_LSP}-aarch64.win.zip",
    }
    assets = {}
    for t, f in targets.items():
        url = f"{base}/{f}"
        h = get(url + ".sha256").decode().split()[0]
        req = urllib.request.Request(url, method="HEAD", headers={"User-Agent": "kernway-tools-manifest"})
        with urllib.request.urlopen(req, timeout=60) as r:
            n = int(r.headers["Content-Length"])
        print(f"  {n / 1e6:7.1f} MB  {url}", file=sys.stderr)
        # .sit is a zip archive (macOS); the extension tells tar nothing, so keep the name.
        assets[t] = {"upstream": url, "file": f, "sha256": h, "size": n}
    licence("kotlin-lsp", {"LICENSE.txt": "https://raw.githubusercontent.com/Kotlin/kotlin-lsp/main/LICENSE.txt"})
    return {"kotlin-lsp": {
        "version": KOTLIN_LSP, "license": "Apache-2.0 (with proprietary JetBrains components)",
        "homepage": "https://github.com/Kotlin/kotlin-lsp", "source": "https://github.com/Kotlin/kotlin-lsp",
        "assets": assets,
    }}


def groovy_ls_tool():
    """groovy-language-server (Groovy, Gradle build scripts, Jenkinsfiles).
    It publishes no builds: kernway downloads the source of a pinned commit
    and builds the jar with the project's Gradle wrapper (needs a JDK)."""
    date, commit = GROOVY_LS
    url = f"https://codeload.github.com/GroovyLanguageServer/groovy-language-server/tar.gz/{commit}"
    licence("groovy-language-server", {"LICENSE": f"https://raw.githubusercontent.com/GroovyLanguageServer/groovy-language-server/{commit}/LICENSE"})
    return {"groovy-language-server": {
        "version": f"{date}-{commit[:7]}", "commit": commit, "license": "Apache-2.0", "requires": "jdk",
        "homepage": "https://github.com/GroovyLanguageServer/groovy-language-server",
        "source": "https://github.com/GroovyLanguageServer/groovy-language-server",
        "build": "./gradlew shadowJar", "entry": "build/libs/groovy-language-server-all.jar",
        "assets": {"any": asset(url, f"groovy-language-server-{commit[:7]}.tar.gz")},
    }}


def codelldb_tool():
    """CodeLLDB: an LLDB-based debug adapter with its own LLDB inside, for
    C / C++ / Rust / Swift on machines without lldb-dap (Windows, most Linux
    distributions, a Mac without Xcode). A .vsix is a zip archive."""
    base = f"https://github.com/vadimcn/codelldb/releases/download/v{CODELLDB}"
    targets = {
        "macos-aarch64": "codelldb-darwin-arm64.vsix",
        "macos-x86_64": "codelldb-darwin-x64.vsix",
        "linux-x86_64": "codelldb-linux-x64.vsix",
        "linux-aarch64": "codelldb-linux-arm64.vsix",
        "windows-x86_64": "codelldb-win32-x64.vsix",
    }
    licence("codelldb", {"LICENSE": f"https://raw.githubusercontent.com/vadimcn/codelldb/v{CODELLDB}/LICENSE"})
    return {"codelldb": {
        "version": CODELLDB, "license": "MIT (bundles LLVM LLDB: Apache-2.0 WITH LLVM-exception)",
        "homepage": "https://github.com/vadimcn/codelldb", "source": "https://github.com/vadimcn/codelldb",
        "entry": "extension/adapter/codelldb",
        "assets": {t: asset(f"{base}/{f}", f"codelldb-{CODELLDB}-{f.removeprefix('codelldb-')}") for t, f in targets.items()},
    }}


# `--only coverage|js-debug|asm-lsp|kotlin-lsp|groovy-language-server|codelldb`: refresh just these entries in the existing manifest.
if sys.argv[1:2] == ["--only"] and len(sys.argv) == 3:
    m = json.loads((OUT / "manifest.json").read_text())
    m["tools"].update({"coverage": coverage_tools, "js-debug": js_debug_tool, "asm-lsp": asm_lsp_tool, "kotlin-lsp": kotlin_lsp_tool, "groovy-language-server": groovy_ls_tool, "codelldb": codelldb_tool}[sys.argv[2]]())
    (OUT / "manifest.json").write_text(json.dumps(m, indent=2) + "\n")
    print("updated", OUT / "manifest.json", file=sys.stderr)
    sys.exit(0)

tools = {}

# rust-analyzer: one binary per target (.gz, Windows .zip).
ra = f"https://github.com/rust-lang/rust-analyzer/releases/download/{RUST_ANALYZER}"
ra_targets = {
    "macos-aarch64": "aarch64-apple-darwin.gz",
    "macos-x86_64": "x86_64-apple-darwin.gz",
    "linux-x86_64": "x86_64-unknown-linux-gnu.gz",
    "linux-aarch64": "aarch64-unknown-linux-gnu.gz",
    "windows-x86_64": "x86_64-pc-windows-msvc.zip",
    "windows-aarch64": "aarch64-pc-windows-msvc.zip",
}
tools["rust-analyzer"] = {
    "version": RUST_ANALYZER, "license": "MIT OR Apache-2.0", "homepage": "https://rust-analyzer.github.io",
    "source": "https://github.com/rust-lang/rust-analyzer",
    "assets": {t: asset(f"{ra}/rust-analyzer-{f}", f"rust-analyzer-{RUST_ANALYZER}-{f}") for t, f in ra_targets.items()},
}
licence("rust-analyzer", {
    "LICENSE-MIT": f"https://raw.githubusercontent.com/rust-lang/rust-analyzer/{RUST_ANALYZER}/LICENSE-MIT",
    "LICENSE-APACHE": f"https://raw.githubusercontent.com/rust-lang/rust-analyzer/{RUST_ANALYZER}/LICENSE-APACHE",
})

# netcoredbg (the C# debugger).
nd = f"https://github.com/Samsung/netcoredbg/releases/download/{NETCOREDBG}"
nd_targets = {
    "macos-aarch64": "netcoredbg-osx-arm64.zip",
    "linux-x86_64": "netcoredbg-linux-amd64.tar.gz",
    "linux-aarch64": "netcoredbg-linux-arm64.tar.gz",
    "windows-x86_64": "netcoredbg-win64.zip",
}
tools["netcoredbg"] = {
    "version": NETCOREDBG, "license": "MIT", "homepage": "https://github.com/Samsung/netcoredbg",
    "source": "https://github.com/Samsung/netcoredbg",
    "assets": {t: asset(f"{nd}/{f}", f"netcoredbg-{NETCOREDBG}-{f.removeprefix('netcoredbg-')}") for t, f in nd_targets.items()},
}
licence("netcoredbg", {"LICENSE": f"https://raw.githubusercontent.com/Samsung/netcoredbg/{NETCOREDBG}/LICENSE"})

# Eclipse JDT Language Server: one archive for every OS (needs Java 21+).
jv, jts = JDTLS
jf = f"jdt-language-server-{jv}-{jts}.tar.gz"
tools["jdtls"] = {
    "version": jv, "license": "EPL-2.0", "requires": "java21", "homepage": "https://github.com/eclipse-jdtls/eclipse.jdt.ls",
    "source": "https://github.com/eclipse-jdtls/eclipse.jdt.ls",
    "assets": {"any": asset(f"https://download.eclipse.org/jdtls/milestones/{jv}/{jf}", jf)},
}
licence("jdtls", {"LICENSE": f"https://raw.githubusercontent.com/eclipse-jdtls/eclipse.jdt.ls/v{jv}/LICENSE"})


# bge-small-en-v1.5 (BAAI): the embedding model of the code index's meaning
# search over docs and comments — three files of one pinned Hugging Face commit.
_hf = f"https://huggingface.co/BAAI/bge-small-en-v1.5/resolve/{BGE_SMALL_EN}"
tools["bge-small-en-v1.5"] = {
    "version": BGE_SMALL_EN[:7], "license": "MIT", "homepage": "https://huggingface.co/BAAI/bge-small-en-v1.5",
    "source": "https://huggingface.co/BAAI/bge-small-en-v1.5",
    "assets": {k: asset(f"{_hf}/{f}", f"bge-small-en-v1.5-{BGE_SMALL_EN[:7]}-{f}") for k, f in [("config", "config.json"), ("vocab", "vocab.txt"), ("model", "model.safetensors")]},
}
licence("bge-small-en-v1.5", {"LICENSE": "https://raw.githubusercontent.com/FlagOpen/FlagEmbedding/master/LICENSE"})

def npm(pkg, ver):
    meta = json.loads(get(f"https://registry.npmjs.org/{pkg}/{ver}"))
    url = meta["dist"]["tarball"]
    return asset(url, f"{pkg}-{ver}.tgz"), meta.get("license", "")


# pyright, typescript-language-server + typescript: npm tarballs, run with Node.js.
a, lic = npm("pyright", PYRIGHT)
tools["pyright"] = {"version": PYRIGHT, "license": lic, "requires": "node", "homepage": "https://github.com/microsoft/pyright",
                    "source": "https://github.com/microsoft/pyright", "entry": "package/langserver.index.js", "assets": {"any": a}}
licence("pyright", {"LICENSE.txt": f"https://raw.githubusercontent.com/microsoft/pyright/{PYRIGHT}/LICENSE.txt"})
a, lic = npm("typescript-language-server", TS_LS)
tools["typescript-language-server"] = {"version": TS_LS, "license": lic, "requires": "node", "homepage": "https://github.com/typescript-language-server/typescript-language-server",
                                       "source": "https://github.com/typescript-language-server/typescript-language-server", "entry": "package/lib/cli.mjs", "assets": {"any": a}}
licence("typescript-language-server", {"LICENSE": f"https://raw.githubusercontent.com/typescript-language-server/typescript-language-server/v{TS_LS}/LICENSE"})
a, lic = npm("typescript", TYPESCRIPT)
tools["typescript"] = {"version": TYPESCRIPT, "license": lic, "requires": "node", "homepage": "https://www.typescriptlang.org",
                       "source": "https://github.com/microsoft/TypeScript", "assets": {"any": a}}
licence("typescript", {
    "LICENSE.txt": f"https://raw.githubusercontent.com/microsoft/TypeScript/v{TYPESCRIPT}/LICENSE.txt",
    "ThirdPartyNoticeText.txt": f"https://raw.githubusercontent.com/microsoft/TypeScript/v{TYPESCRIPT}/ThirdPartyNoticeText.txt",
})

# csharp-ls: a .NET tool package (.nupkg) per SDK major.
seen = {}
cs_assets = {}
for sdk, ver in CSHARP_LS.items():
    if ver not in seen:
        seen[ver] = asset(f"https://api.nuget.org/v3-flatcontainer/csharp-ls/{ver}/csharp-ls.{ver}.nupkg", f"csharp-ls.{ver}.nupkg")
    cs_assets[f"dotnet{sdk}"] = seen[ver]
tools["csharp-ls"] = {"version": CSHARP_LS["11"], "license": "MIT", "requires": "dotnet", "homepage": "https://github.com/razzmatazz/csharp-language-server",
                      "source": "https://github.com/razzmatazz/csharp-language-server", "assets": cs_assets}
licence("csharp-ls", {"LICENSE": "https://raw.githubusercontent.com/razzmatazz/csharp-language-server/main/LICENSE"})

# gopls: Go publishes no binaries — the mirror builds them (sha256 filled by
# the mirror workflow); without the mirror, `go install` (needs Go).
tools["gopls"] = {"version": GOPLS, "license": "BSD-3-Clause", "homepage": "https://pkg.go.dev/golang.org/x/tools/gopls",
                  "source": "https://go.googlesource.com/tools", "build": f"go install golang.org/x/tools/gopls@{GOPLS}",
                  "assets": {t: {"upstream": None, "file": f"gopls-{GOPLS}-{t}" + (".exe" if t.startswith("windows") else ""), "sha256": None}
                             for t in ["macos-aarch64", "macos-x86_64", "linux-x86_64", "linux-aarch64", "windows-x86_64"]}}
licence("gopls", {"LICENSE": f"https://raw.githubusercontent.com/golang/tools/gopls/{GOPLS}/LICENSE"})

tools.update(coverage_tools())
tools.update(js_debug_tool())
tools.update(asm_lsp_tool())
tools.update(kotlin_lsp_tool())
tools.update(groovy_ls_tool())
tools.update(codelldb_tool())

manifest = {
    "about": "External tools kernway installs on demand (pinned, verified). Written by scripts/tools-manifest.py.",
    # kernway's own copy of every file (a GitHub release made by .github/workflows/tools-mirror.yml).
    # Empty until that release exists: then upstream only. KERNWAY_TOOLS_MIRROR overrides it.
    "mirror": os.environ.get("KERNWAY_TOOLS_MIRROR", ""),
    "tools": tools,
}
OUT.mkdir(exist_ok=True)
(OUT / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
print("wrote", OUT / "manifest.json", file=sys.stderr)
