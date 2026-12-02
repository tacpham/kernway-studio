#!/usr/bin/env python3
"""Build kernway's tools mirror into a folder (used by .github/workflows/tools-mirror.yml).

  * Every upstream file in tools/manifest.json is downloaded and checked
    against its SHA-256, then stored under its mirror name.
  * gopls (Go publishes no binaries) is built for each target when Go is
    installed, and its SHA-256 is written into the manifest. Commit the
    manifest afterwards.
  * The licences and the manifest go along, and SHA256SUMS lists every file.

    python3 scripts/tools-mirror.py <out dir>
"""
import hashlib, json, os, pathlib, shutil, subprocess, sys, urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
out = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "tools-mirror")
out.mkdir(parents=True, exist_ok=True)
mpath = ROOT / "tools" / "manifest.json"
m = json.loads(mpath.read_text())


def sha(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()


done = set()
for name, t in m["tools"].items():
    for key, a in t["assets"].items():
        dst = out / a["file"]
        if a["file"] in done:
            continue
        done.add(a["file"])
        if a.get("upstream"):
            req = urllib.request.Request(a["upstream"], headers={"User-Agent": "kernway-tools-mirror"})
            with urllib.request.urlopen(req, timeout=600) as r:
                dst.write_bytes(r.read())
            if sha(dst) != a["sha256"]:
                sys.exit(f"{name}/{key}: SHA-256 mismatch for {a['upstream']}")
            print("ok   ", a["file"])
        elif name == "gopls" and shutil.which("go"):
            os_, arch = key.split("-")
            env = dict(os.environ, GOOS={"macos": "darwin"}.get(os_, os_), GOARCH={"x86_64": "amd64", "aarch64": "arm64"}[arch], CGO_ENABLED="0")
            gobin = out / f"_gopls-{key}"
            # Cross builds go to GOPATH/bin/<os>_<arch>: build with -o instead.
            mod = out / "_gopls-src"
            if not mod.exists():
                subprocess.run(["git", "clone", "--depth", "1", "--branch", f"gopls/{t['version']}", "https://go.googlesource.com/tools", str(mod)], check=True)
            subprocess.run(["go", "build", "-trimpath", "-ldflags=-s -w", "-o", str(dst.resolve()), "."], cwd=mod / "gopls", env=env, check=True)
            a["sha256"] = sha(dst)
            print("built", a["file"])
        else:
            print("skip ", a["file"], "(no upstream file and no Go to build it)")
shutil.rmtree(out / "_gopls-src", ignore_errors=True)
# The manifest (with gopls checksums) and the licences travel with the files.
mpath.write_text(json.dumps(m, indent=2) + "\n")
shutil.copy(mpath, out / "manifest.json")
shutil.make_archive(str(out / "licenses"), "zip", ROOT / "tools" / "licenses")
sums = [f"{sha(p)}  {p.name}" for p in sorted(out.iterdir()) if p.is_file() and p.name != "SHA256SUMS"]
(out / "SHA256SUMS").write_text("\n".join(sums) + "\n")
print(f"{len(sums)} files in {out}")
