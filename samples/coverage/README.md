# Code coverage samples

One small "shop pricing" module per language, with tests that cover some of
it but deliberately not all: the bulk discount is tested, the VIP branch and
the invalid-quantity check are not. Open a folder in kernway studio and use
**Run → Run Tests with Coverage**: covered lines get a green stripe in the
gutter, missed lines red, lines with untaken branches yellow, and the
Coverage tab lists every file.

| Folder   | Engine kernway uses                                   |
|----------|-------------------------------------------------------|
| `java`   | JaCoCo through Maven                                  |
| `rust`   | cargo-llvm-cov (downloaded into kernway's tools store) |
| `python` | coverage.py (downloaded into kernway's tools store)   |
| `node`   | Node's built-in V8 coverage (`node --test`)           |
| `typescript` | V8 coverage of `.ts` run by Node itself (Node 22.18+) |
| `csharp` | coverlet collector (`dotnet test`)                    |
| `go`     | `go test -coverprofile`                               |
| `swift`  | `swift test --enable-code-coverage` + `llvm-cov export`  |
