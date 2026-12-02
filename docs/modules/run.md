# Run

## How to use

Runs shell commands (tasks) from the project's folder and shows their output — and the output of everything else kernway starts (builds, tests, programs, Docker Compose).

* **Run ▸ Run Task…** — type a command (`mvn test`, `npm run build`, `./deploy.sh`), choose the folder it starts in.
* The **Run** window at the bottom shows the output, read-only, with the same log colours as every other output in kernway; links to files open them at the line.
* **Run ▸ Stop Task** stops it (the whole process tree).
* Run / build commands kernway detects for your project (Maven, Gradle, Cargo, npm, dotnet…) appear in the toolbar's run configuration list.

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* **Run — output of the programs, builds and tests kernway runs (read-only log)** — tool window, bottom side
* Run ▸ **Run Task…**
* Run ▸ **Stop Task**

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `run_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `run_state` | Read | The Run module: the task running (its command), how the last one ended, the console's size. |
| `run_show` | Read | Show the Run window (the console) to the user. |
| `run_task_dialog` | Read | Open the Run Task dialog for the user (cwd = a folder to start in). |
| `run_task` | Run | Run a shell command in the project folder (curl, scripts…); output goes to the console. wait=true waits for it to finish and returns exit code + output tail. |
| `run_build` | Run | Build the whole project or one module (with the modules it depends on): goal build (compile+package, tests skipped), test or clean. Waits until it finishes and returns success, exit code, compiler problems (file:line: message) and the output tail. |
| `run_stop` | Edit | Stop the running task (whole process tree). |
| `run_clear` | Edit | Clear the console. |
| `run_output` | Read | Last lines of the console (program output, debugger messages, task output). |
| `run_wait` | Read | Wait until a NEW console line contains a text (e.g. "Started ShopApplication", "BUILD SUCCESS", "Exception"). Returns the line, or times out. |

_Module `run` 1.0.0._
