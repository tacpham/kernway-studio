# Code coverage

## How to use

Run the project's tests under its coverage engine and see which lines ran.

* **Run ▸ Run Tests with Coverage** — JaCoCo (Java), cargo-llvm-cov (Rust), coverlet (.NET), coverage.py (Python), V8 (Node), go cover.
* Covered, partly covered and never-run lines are marked in the editor's gutter; the **Coverage** tab lists files and percentages.

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* Run ▸ **Run Tests with Coverage**

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `coverage_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `coverage_state` | Read | The coverage module: whether a run is going on (and its phase), finished runs, the last error, the last report's totals and engine, and whether the editor shows it. |
| `coverage_run` | Run | Run the open project's tests with code coverage and wait for the result: Maven / Gradle (JaCoCo), Cargo (cargo-llvm-cov), .NET (coverlet collector), Python (coverage.py), Node (jest / vitest coverage, else V8), Go (go test -coverprofile). Missing engines are installed into kernway's tools store, never into the project. Returns line and branch totals and the least covered files with the lines never executed; the editor shows the coverage in the gutter and a Coverage tab opens. |
| `coverage_report` | Read | The last coverage run's result (run coverage_run first): totals, then files worst first with their missed lines and lines whose branches were not all taken. path = only files whose project-relative path contains it (a file path gives that file alone). |
| `coverage_show` | Read | Show the Coverage tab (the last report, or the run going on). |
| `coverage_in_editor` | Read | Show or hide the coverage stripes in the editor (`show`). |

_Module `coverage` 1.0.0._
