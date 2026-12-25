<p align="center">
  <img src="assets/brand/wordmark.svg" alt="kernway studio — One studio for the whole flow." width="560">
</p>

# kernway studio

**One studio for the whole flow.** A lightweight native app for code, debugging, logs, HTTP and SQL. It debugs any language through the Debug Adapter Protocol (DAP).

kernway studio (command: `kernway`) is a single native binary written in Rust ([egui](https://github.com/emilk/egui)). It opens a multi-gigabyte log as fast as a ten-line file, and debugs any language that has a DAP adapter. Java needs no extra tooling: kernway has its own JDWP debugger written in pure Rust, so no JDK, JDI or IDE is required on the editor side.

For a guided tour of the code, see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
To add a feature as a module and sign it, see [docs/MODULE-AUTHORS.md](docs/MODULE-AUTHORS.md).

> **Learning from kernway:** [docs/KNOWLEDGE.md](docs/KNOWLEDGE.md) explains the ideas it is built on — how debuggers work, DAP, JDWP, .NET debugging, processes, log parsing, immediate-mode UI, ropes, MCP and agent protocols — each pointing to the code that uses it. [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) explains how the code is organised.

## Features

A page per module — how to use it, where to find it, its tools for agents: [docs/modules](docs/modules/README.md).

### Editing and viewing
- **Huge files**: files over 48 MB are memory-mapped and opened read-only. A background thread builds a sparse line index (one checkpoint every 64 lines), so the first screen appears immediately. A 2 GB file opens in under 1 ms, is fully indexed in about 0.4 s, and a search takes about 65 ms.
- **Normal files** (up to 48 MB) load into a rope ([ropey](https://github.com/cessen/ropey)) and support full editing: undo/redo, selection, copy/paste, auto-indent and IME input.
- **Syntax highlighting** with small hand-written lexers for Java, Kotlin, C#, Rust, Go, Swift, C/C++, JavaScript/TypeScript, Python, assembly, CSS and SCSS/Sass/Less, JSON, TOML, Markdown, shell, Dockerfile, XML (pom.xml, standalone.xml…), properties/YAML, `.http` files, SQL and log files (ERROR/WARN levels, stack traces).
- **Themes**: IntelliJ Light and Dracula.
- **Zoom**: Ctrl/⌘ + mouse wheel (or Ctrl/⌘ `+` / `-` / `0`) changes the editor font size. The size is remembered.
- **Project view** with a lazily loaded file tree.
- **Search Everywhere** (⇧⇧, or the toolbar's magnifier), as in IntelliJ: the tabs **All · Classes · Files · Symbols · Actions · Text**, each also opened by its own key — Go to Class ⌘O (Ctrl+N), Go to File ⇧⌘O (Ctrl+Shift+N), Go to Symbol ⌥⌘O (Ctrl+Alt+Shift+N), Find Action ⇧⌘A (Ctrl+Shift+A); pressing the key again moves to the next tab. All shows each kind under its title, the first few and "… more". IntelliJ's fuzzy matching (`OrdCtl` finds `OrderController`, `test/order` searches the path), `Order.java:12` opens line 12. Classes and symbols come from the language servers (`workspace/symbol`); Text searches the project's files. **Recent Files** (⌘E / Ctrl+E): Enter goes back to the previous file. Open File… and Open Folder… are in the File menu; New is ⌘N (Alt+Insert on Windows / Linux), as in IntelliJ.
- **Find / Replace in the file** (⌘F / ⌘R): IntelliJ's bar — Match Case (⌥C), Words (⌥W), Regex (⌥X), "3/12", every match highlighted and marked on the scrollbar, Enter / ⇧Enter, ⌘G / ⇧⌘G (F3 / ⇧F3) for the next / previous one, Replace and Replace All (one Undo). Go to Line is ⌘L (Ctrl+G).
- **Live Templates, Postfix Completion, Surround With** — the same for every language and script, with or without a language server (IntelliJ's): an abbreviation + **Tab** (`psvm`, `sout`, `fori`, `iter`, `ifn`; `fn`, `tfn`, `p` in Rust; `iferr` in Go; `main`, `def` in Python; `shebang`, `if`, `for` in shell; `func`, `try` in PowerShell; `sel`, `ins`, `crt` in SQL…), `expr.var` / `.if` / `.for` / `.return` / `.nn` / `.not` + Tab, **Surround With** ⌥⌘T (Ctrl+Alt+T, 1…9 pick), **Insert Live Template** ⌘J (Ctrl+J). The variables of a template are filled in with Tab / ⇧Tab (Enter goes to the next one too, Esc stops); typing in one changes its copies (`for (int i = 0; i < n; i++)`); ↑ / ↓ go through a variable's choices. Language servers' completion snippets work the same way. Built-in templates for Java, Kotlin, Groovy, C#, Rust, Go, Swift, C, C++, JavaScript, TypeScript, Python, shell, PowerShell, SQL, Dockerfile, YAML, XML, Markdown and CSS (`assets/templates/`, VS Code snippet format plus `"kind": "postfix" | "surround"`); your own go in `<config>/kernway/templates/<language>.json` or the project's `.kernway/templates/`, and VS Code `*.code-snippets` files dropped there are read too.
- **Refactoring and Generate by IntelliJ's keys**, from the language server's actions: Rename ⇧F6 (every file; a script without a server: in the file, whole words), Extract Variable / Method / Constant / Field / Parameter ⌥⌘V / ⌥⌘M / ⌥⌘C / ⌥⌘F / ⌥⌘P, Inline ⌥⌘N, Change Signature ⌘F6, Refactor This ⌃T, Generate ⌘N in the editor (Alt+Insert), Override / Implement Methods ⌃O / ⌃I, Optimize Imports ⌃⌥O; one action is applied at once, several make a menu. Code and Refactor menus as in IntelliJ.
- **Editing by the keys** (kernway's own, every language): Complete Current Statement ⇧⌘⏎ (closes brackets, adds `;` / ` { }` / `:` / `; then … fi`), Extend / Shrink Selection ⌥↑ / ⌥↓ (Ctrl+W / Ctrl+Shift+W), Move Statement ⇧⌘↑↓ (with its block), Move Line ⌥⇧↑↓, Duplicate ⌘D, Delete Line ⌘⌫ (Ctrl+Y), Comment ⌘/ and ⌥⌘/ (each language's comment), Start New Line ⇧⏎ / ⌥⌘⏎, Join Lines ⌃⇧J, Toggle Case ⇧⌘U. New Scratch File is ⇧⌘N; on Windows / Linux Close Tab is Ctrl+F4 (IntelliJ's).
- **Find / Replace in Files** (⇧⌘F / ⇧⌘R, Ctrl+Shift+F / Ctrl+Shift+R; Navigate menu; right-click a folder in the Project tree), as in IntelliJ: results as you type, with Match Case (⌥C), Words (⌥W) and Regex (⌥X), the whole project or one folder, file masks (`*.java, !*Test.java`), and a preview of the selected match; ↑ / ↓ and Enter open it. The project is searched like ripgrep (its `ignore` crate: `.gitignore` respected, build folders and binary files skipped), and edited open files as they are in the editor. Replace All (regex groups as `$1`) asks first; open files change in the editor (Undo works), the others on disk, recorded in Local History. MCP: `find_in_files`, `replace_in_files`.
- **Run console**: runs tasks such as `mvn spring-boot:run` or `standalone.sh --debug`. When a JVM prints `Listening for transport dt_socket at address: N`, kernway attaches to it automatically.
- **Code navigation for every language**: Rust, Python, TypeScript/JavaScript, Java, Kotlin, Groovy/Gradle, C#, Go, Swift, C/C++ and assembly, using each language's own server (rust-analyzer, pyright, typescript-language-server, jdtls, JetBrains' kotlin-lsp, groovy-language-server, csharp-ls, gopls, sourcekit-lsp, clangd, asm-lsp).
- **Code insight while you type**, from the same servers, as in IntelliJ: errors and warnings under the code (wavy underline, ✕ / ⚠ in the gutter, marks on the scrollbar), the signature and doc comment when the pointer rests on a name, and completion as you type (Ctrl+Space, or ⌥Esc on macOS) with snippets and the imports the server adds. The server of the open file starts by itself once installed; servers that push their problems and servers that are asked for them (kotlin-lsp, rust-analyzer) both work, and saving runs rust-analyzer's `cargo check`.
- **Quick fixes and the problem counter**, as in IntelliJ: ⌥⏎ / Alt+Enter (or the light bulb in the gutter, or "Show quick fixes" in the problem's popup) lists the server's fixes — imports, type changes, refactorings — and applies the chosen one; the counter at the top right of the editor shows ✕ errors ⚠ warnings (✓ when the file is clean), F2 / ⇧F2 go to the next / previous problem.
- **Auto-save, as in IntelliJ**: modified files are written when kernway loses the focus, when a tab or the window closes, when the app quits, and before runs, builds, tests and debug sessions; nothing is ever lost on quit. A new file without a name is kept as a scratch file. Files changed on disk (by an agent, git, another editor) are reloaded when their tab has no edits of its own.
- **Local History**: every time kernway writes a file — saves, auto-saves, quick fixes, agents' edits (MCP tools and the Agent chat), reverts — it is recorded with who did it and why, in a private store outside the project (the project's own git is never touched). Right-click ▸ Local History shows the changes as diffs, compared with now, with Revert.
- **Open With from Finder (macOS):** kernway studio is listed for text and code files (XML, JSON, YAML, SQL, `.http`, Java, Kotlin, Rust…) and for folders, as an alternative app — make it the default with Get Info ▸ Open with ▸ Change All…. A file opens in a tab, a folder as the project, whether kernway is running or not.
- **Reformat Code** (⌥⌘L / Ctrl+Alt+L, or right-click in the editor) for XML and JSON: indentation only — numbers keep every digit, strings and escapes, XML entities, CDATA and comments stay as written; one undo step; a file that is not well-formed is left alone and the status bar says why.
- **XML**, on libxml2 / libxslt (the `xmllint` and `xsltproc` programs of macOS and Linux): XML files (`.xml`, `.xsd`, `.xsl`, `.wsdl`…) are checked while you type — well-formed, and valid against the XSD the file names — with the problems underlined and counted like code problems. **Transform with XSLT…** (right-click an XML or XSL file in the editor or the Project tree): the stylesheet's `xsl:param`s with their defaults, the output named by its `xsl:output`, the result in a tab, the stylesheet's errors with their line. MCP: `xml_validate`, `xml_transform`.
- **Remote Hosts (SSH)**, on kernway framework's own SSH client: a navigator of the project's servers like the Database one (a folder per customer — ABC, DEF… — that opens and closes, hosts dragged between folders or moved with Move to Folder, folders renamed; environment tags, prod in red; a filter; `~/.ssh/config` can be imported; `{ }` edits the hosts as JSON). Each host has, on hover and in its right-click menu, New Terminal (command line) and New File Manager (SFTP), logins by key file (passphrase-protected too), ssh-agent or password — passwords and passphrases kept only in the project's encrypted settings. An unknown server shows its key fingerprint before anything is remembered in `~/.ssh/known_hosts`; a changed key is refused as a possible attack. Terminals open as tabs in the centre (full xterm emulation: colours, vim, htop, scrollback, selection and copy, paste); several terminals share one login. **SFTP file manager**, laid out like a file commander: this computer | the server, each a full-height list with icons by file type, size, date and permissions; select one or many (click, ⌘/Ctrl-click, ⇧-click, ⌘A); the command bar and its keys — F3 Open, F4 Edit, F5 Copy to the other side, F6 Rename (many at once: one new name per line), F7 New Folder, ⇧F4 New File, F8 / Delete, Enter, ⌫, Tab between the panes — and a right-click menu; → / ← and dragging between the panes (or dropping files from the desktop) copy, with progress and Cancel per transfer (each on its own SFTP session). A server file opens in kernway's editor and saving it uploads it back. If the file changed on the server since it was opened, nothing is overwritten: kernway asks — **Compare** (the differences), **Use Server's Version**, **Overwrite** or Cancel. Tunnels come next.
  - **Actions** (same keys as IntelliJ and as kernway's SQL editor):
    - **Go to Declaration**: ⌘B, or ⌘+click;
    - **Go to Implementation**: ⌥⌘B;
    - **Find Usages**: ⌥F7;
    - **Call Hierarchy**: ⌃⌥H, callers or callees, expanded level by level.
  - **Where:** these are also in the editor's right-click menu, and results show in the **Usages** window.
  - **Installing servers:** the first time a language needs its server, kernway asks, then downloads a pinned version into its own tools folder and checks its SHA-256. Each tool keeps its own licence; see `tools/manifest.json`, `tools/licenses/` and THIRD-PARTY-NOTICES.
  - **Try it:** `samples/code-nav`, the same small shop in eight languages.
  - **Assembly** (GNU as `.s`/`.S`, NASM/YASM/MASM `.asm`; x86-64, ARM64, ARM, RISC-V): syntax colours like every other language, asm-lsp for Go to Declaration of labels and the instruction reference on hover, `make` projects built and debugged with lldb. kernway reads the dialect from the sources (for example NASM + x86-64) and gives asm-lsp a matching configuration, unless the project has its own `.asm-lsp.toml`. When paused in an assembly file, the Variables panel shows the general-purpose registers; the other register sets can be expanded.
- **Commit tool window and Git**, as in IntelliJ (⌘0 / Alt+0; Git menu), through your `git` (its config, hooks, credential helpers and SSH keys; never a hanging prompt):
  - the changes ticked to commit — merge conflicts first, unversioned files last and not ticked — with Show Diff, Open, Rollback… (⌥⌘Z / Ctrl+Alt+Z);
  - the message (⌘K focuses it, ⌘⏎ commits), Amend, Commit, Commit and Push…; open files are saved first;
  - the branch menu: New Branch…, each branch's Checkout / Merge into Current / Rebase Current onto / Delete, remote branches checked out tracking them, Fetch;
  - Update Project (⌘T / Ctrl+T: pull), Push… (⇧⌘K / Ctrl+Shift+K: the commits it sends; a new branch gets its upstream), Stash Changes… and Pop / Apply / Drop;
  - a merge / rebase in progress: Continue or Abort; a conflict's **Resolve…** — each conflicting region Yours / Theirs / Both, or Accept Yours / Theirs for the whole file.
  - MCP: `git_status`, `git_commit`, `git_push`, `git_pull`, `git_branch`. (Reset Font Size moved to ⌥⌘0: ⌘0 is the Commit window, as in IntelliJ.)
- **File Structure** (⌘F12 / Ctrl+F12) and **breadcrumbs** above the editor (`Order › total`, click to go there), as in IntelliJ: from the language server's symbols, and kernway's own outline for files without one (shell and PowerShell functions, SQL objects, Markdown headings, YAML keys, Dockerfile stages…).
- **Git history** (any language, through your `git`):
  - **Show History**: the commits of a file (renames followed) or of a folder, with the change of the selected commit;
  - **Show History for Selection**: only the commits that changed the selected lines (`git log -L`);
  - **Annotate with Git Blame**: who changed each line, and when, in a column left of the line numbers. Unsaved edits show as "Not committed", and clicking a line opens its commit;
  - **Open File at This Revision** and **Show Whole Commit**, from a commit's right-click menu.
  
  These are in the right-click menus of the project tree, the editor tabs and the editor, and in the **Git** tool window.
- **Worktrees** (`git worktree`, as AI agents use them — docs/WORKTREES.md):
  - a folder that is a linked worktree is known as one: the title and the project switcher show the repository, the branch and "worktree of <main checkout>"; commit, branches, history and annotate work in it as in the main checkout;
  - the **Git** tool window's **Worktrees** tab lists every worktree of the repository — path, branch, head, changed files, ahead / behind the main checkout's branch (↑ / ↓), locked, prunable — with **Open in New Window**, **Compare with <main branch>** (the diff of what it changed since it left it, uncommitted changes included), **Remove Worktree…** (asks first and says how many ignored files — .env, local databases, build output — go with the folder; refused for the main checkout, a locked one, one with changes, the one open in the window, and a detached HEAD whose commits no branch holds) and **Prune**;
  - worktrees of the repository that lie inside the project (`wt/feat`) are the same code again: the code index, Find in Files, Replace in Files and Go to File leave them out (`code_index_state` and the Code Index dialog name them); open one to work in it;
  - MCP: `git_worktrees` (list; `compare=<path>`), `git_worktree_prune`, `git_worktree_remove_dialog` (asks the person).
- **Font**: [JetBrains Mono](https://www.jetbrains.com/lp/mono/), bundled under the SIL Open Font License ([assets/fonts/OFL.txt](assets/fonts/OFL.txt)).

### Debugging
- One generic DAP client works with every language. Built-in providers:

  | Language | `type` in launch.json | Adapter |
  |---|---|---|
  | Java / Kotlin | `java` | built in (pure-Rust JDWP → DAP), nothing to install |
  | C# / F# / .NET | `coreclr` | [netcoredbg](https://github.com/Samsung/netcoredbg) |
  | Python | `debugpy` | [debugpy](https://github.com/microsoft/debugpy) |
  | JavaScript / TypeScript (Node.js) | `node` | [vscode-js-debug](https://github.com/microsoft/vscode-js-debug), downloaded by kernway |
  | Go | `go` | [Delve](https://github.com/go-delve/delve) (`dlv dap`) |
  | C / C++ / Rust / Swift / assembly | `lldb-dap` | [lldb-dap](https://lldb.llvm.org/) |
  | anything else | any | your adapter, named in `"kernway.adapter"` |

  Adapters are found on `PATH`. You can also point to them with an environment variable: `KERNWAY_NETCOREDBG`, `KERNWAY_PYTHON`, `KERNWAY_DLV` or `KERNWAY_LLDB_DAP`.
- **Configurations** use the VS Code `launch.json` format. kernway reads them from `.kernway/launch.json` (its own file, editable in the UI) and `.vscode/launch.json`. JSON with comments is accepted, and `${workspaceFolder}`, `${file}`, `${env:NAME}`… are expanded.
- **Run/Debug Configurations dialog** (IntelliJ layout, a native window):
  - configurations grouped by type (Spring Boot, Tomcat Server, WildFly / JBoss, Payara / GlassFish, Application, JAR Application, Remote JVM Debug, other languages…); **+** adds one, it can also be copied or removed;
  - **Form** tab with the fields of that type, or **JSON** tab to edit as text or **paste** a configuration — even a whole `launch.json`;
  - problems are shown **in red before you start**: missing JDK, Maven not found, a folder that is not a Tomcat/WildFly/Payara installation, a required field left empty. *Debug* stays disabled until they are fixed;
  - **▾** next to a path lists what kernway found on this machine (JDKs with their version, application servers, Maven installations); leaving JDK empty uses the system JDK (`JAVA_HOME`, or `/usr/libexec/java_home` on macOS);
  - the exact **command line** that will run is shown under the form;
  - *Store as project file* saves the configuration to `.kernway/launch.json`; edits apply on **OK / Apply**, **Cancel** discards them.
  
  Each language plugs in the same way (`DebuggerProvider::form`, `check`, `suggest` in `src/dap/providers/`).
- **Breakpoints**
  - Click the gutter or press **⌘F8** (Ctrl+F8) to toggle a breakpoint.
  - **Alt+click** or **middle-click** enables or disables it. A disabled breakpoint stays in the list but is not sent to the debugger.
  - **Right-click** or **Ctrl/⌘+Shift+F8** opens its properties:
    - **condition**, e.g. `i > 5 && name.equals("x")`;
    - **pass count**: `5`, `>= 5` or `% 5`;
    - **log message** with `{expr}` placeholders. A breakpoint with a log message is a *logpoint*: it prints the message and keeps running.
  - For Java, kernway evaluates conditions and log expressions itself, because JDWP has no expression evaluator (see `src/dap/expr.rs` and `src/jdwp/eval.rs`). Other adapters receive the standard DAP fields and evaluate them natively.
  - Breakpoints are saved in `.kernway/workspace.json` (personal, git-ignored).
- **While paused**: the call stack (loaded page by page), variables with lazily expanded objects and arrays (large arrays are paged), stepping, and exception breakpoints.
- **Java extras**
  - Breakpoints in classes that are not loaded yet are set as soon as the JVM loads them. This covers startup code and redeployed applications.
  - Step filters skip JDK and framework code.
  - "Exceptions thrown in" breakpoints can be limited to a package pattern such as `com.acme.*`.

### Java: debug from startup, or attach
- **Debug from startup** (`"request": "launch"`): kernway starts the program itself, with the JDWP agent suspended (`suspend=y`). Your `command` must contain the `${jdwpAgent}` placeholder at the place where the agent options go:
  ```jsonc
  {
    "name": "Spring Boot (Maven) — debug from startup",
    "type": "java", "request": "launch",
    "command": "mvn spring-boot:run \"-Dspring-boot.run.jvmArguments=${jdwpAgent}\"",
    "cwd": "${workspaceFolder}"
  }
  ```
  `"jar": "…"`, or `"mainClass"` together with `"classPaths"`, builds a plain `java` command for you. kernway sets the breakpoints while the VM is still frozen, so code that runs during startup (constructors, `@PostConstruct`, static initializers) can be debugged.
- **Kernway app auto-detection**: a Cargo project with a `deploy.properties` (Kernway Framework, KEP-0016) gets a "Kernway app" configuration (its binary under LLDB, as `kernway dev` runs it), **Run ▸ Kernway** (kernway dev with its handover state in the status bar, build, deploy, roll back), its routes in an **Endpoints** window with the access its `HttpSecurity` policy gives each one, kernway-ui's custom elements, attributes and commands completed in its HTML pages, and its `deploy.properties` / `application.properties` keys completed and checked — see [docs/modules/kernway.md](docs/modules/kernway.md).
- **Spring Boot auto-detection**: if the workspace has a `pom.xml` or a Gradle build that uses Spring Boot, kernway creates a ready-to-use "debug from startup" configuration (`"framework": "spring-boot"`, `"buildTool": "maven" | "gradle"`; optional `mavenHome`, `javaHome`, `profiles`, `vmArgs`). It uses the project's `./mvnw` / `./gradlew`, else Maven / Gradle on `PATH`.
- **Application servers** — just name the server and its folder; kernway builds the command:
  ```jsonc
  { "name": "Tomcat", "type": "java", "request": "launch",
    "server": "tomcat",            // or "wildfly" (also JBoss EAP), "payara" (also GlassFish)
    "serverHome": "/opt/apache-tomcat-11",
    "javaHome": "/path/to/jdk-21"  // optional; default: the system JDK
  }
  ```
  | Server | How kernway starts it | Startup code (`init()`, listeners) |
  |---|---|---|
  | Tomcat | `catalina.sh run`, agent in `CATALINA_OPTS` | stops (kernway injects `suspend=y`) |
  | WildFly / JBoss EAP | `standalone.sh`, agent in `JAVA_OPTS`; `"portOffset"` supported | stops |
  | Payara / GlassFish | `asadmin start-domain --verbose --debug <domain>`; the debug port is read from `domain.xml` | stops if the domain's debug-options use `suspend=y` |

  Verified end to end on Tomcat 11, WildFly 42 and Payara 7 (see `tests/java_servers.rs`): breakpoint in a servlet's `init()` during deployment, conditional breakpoint and logpoint in `doGet`, variables, resume, and **Stop** shuts the whole server down.
- **Attach / Remote JVM Debug** (`"request": "attach"`, `hostName`, `port`; defaults to `localhost:5005`). Start the server with the JDWP agent:
  - WildFly/JBoss: `$JBOSS_HOME/bin/standalone.sh --debug *:8787`
  - Spring Boot: `java -agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005 -jar app.jar`
  - Remote server: `ssh -N -L 8787:localhost:8787 user@server`, then attach to `localhost:8787`.

### Any other adapter
```jsonc
"kernway.adapter": { "command": "my-dap", "args": ["--stdio"] }                          // DAP over stdio
"kernway.adapter": { "host": "127.0.0.1", "port": 4711 }                                 // already listening
"kernway.adapter": { "command": "x-dap", "args": ["--port", "${port}"], "transport": "tcp" } // spawn, then connect
```

### C# / .NET

Open a folder with a `.sln` or `.csproj`: kernway reads the solution (no `dotnet` process needed), lists its projects as modules (ASP.NET Core apps, console apps, libraries, tests) and creates a run/debug configuration per runnable project — the URL and environment come from `Properties/launchSettings.json`. **F5** builds the project (`dotnet build`), then debugs it with [netcoredbg](https://github.com/Samsung/netcoredbg) (MIT); kernway downloads netcoredbg for your OS the first time if it is not installed. The configuration dialog marks in red a missing `dotnet` or an SDK too old for the project's target framework. C# code, logs (`Microsoft.Extensions.Logging` lines, .NET stack traces with frames marked 1 = .NET runtime, 2 = libraries, 3 = your code) and the debugger look exactly like Java's. Try it on `samples/dotnet-shop`.

### Node.js / TypeScript

Debugged with vscode-js-debug, the debugger VS Code uses (MIT). kernway downloads it into its tools store the first time; Node.js must be installed.

- **Configurations:** a project with a `package.json` gets one per npm script that runs it (`npm start`, `dev`, `serve`, `test`). *Node: Current File* runs the open file, and *Node: Attach (9229)* attaches to `node --inspect`.
- **TypeScript:** breakpoints go in the `.ts` files. Source maps take care of tsc, ts-node, tsx, Jest and Vitest, and Node 22.18+ runs `.ts` files itself.
- **Several processes:** each Node process gets its own session tab, such as `npm test › test/pricing.test.ts`. That covers `npm` → `node` and test runners that start one process per file. The tab that hits a breakpoint takes the focus.

Try it on `samples/coverage/typescript`: set a breakpoint in `src/pricing.ts`, then debug *npm test*.

## Projects, builds and Docker
When a folder opens, kernway recognises it — **without running anything**, from the build files — and records the result in `.kernway/project.json` so the next open is instant:

* **Build system and modules**: Maven (`<modules>`, recursively), Gradle (`include`), Cargo workspaces, npm, Go, .NET. Each module is marked *application* or *library*.
* **Build the whole project or one module** (Maven `-pl <module> -am`, Gradle `:<module>:build`…); compiler errors are parsed into `file:line: message`.
* **Run configurations created for you** (and saved to `.kernway/launch.json`): one *Spring Boot* configuration per application module; for a **Docker Compose** stack, one *attach* configuration per service whose JVM runs a JDWP agent (port found in `JAVA_TOOL_OPTIONS`/`JAVA_OPTS`/command and its published host port), plus **"Docker: all services"**.
* **Debug several services at once**: each runs in its own session, shown as tabs in the Debug window; a service that hits a breakpoint takes the focus. Breakpoints and probes apply to all sessions; the Events window shows every service on one timeline, with a column per service and the W3C `traceparent` of each request.
* **Compound configurations** (`"type": "compound", "configurations": [names]`) start several configurations together.

Docker is driven through the `docker` CLI (`docker compose config` gives kernway the normalised model, cached until the compose file changes).

`samples/microshop` is the reference scenario: 7 Maven modules, 6 Spring Boot services in Docker with PostgreSQL and Kafka, calling each other with trace propagation — and a bug to find.

## Code coverage
**Run → Run Tests with Coverage** runs the project's tests under its coverage engine, then shows the result:

* **In the editor:** a stripe right of the line numbers. Green means covered, yellow means some branches never taken, and red means never executed. Hover the stripe for hit and branch counts. Lines not covered are also marked on the scrollbar.
* **In a Coverage tab (centre area):** line and branch percentages per folder and file, with the lines not covered. Click a file to open it at its first line not covered.

| Project | Engine | Installed |
|---|---|---|
| Maven | JaCoCo Maven plugin (`prepare-agent`, `report`) | resolved by Maven |
| Gradle | Gradle's JaCoCo plugin, applied by an init script | built into Gradle |
| Cargo | cargo-llvm-cov | kernway tools store, plus `rustup component add llvm-tools-preview` |
| .NET | coverlet collector (`dotnet test --collect "XPlat Code Coverage"`) | the test project's `coverlet.collector` package |
| Python | coverage.py (pytest, else unittest) | kernway tools store, on `PYTHONPATH` only |
| Node / TypeScript | Jest / Vitest coverage when the test script uses them (TypeScript mapped by their source maps); otherwise V8's built-in coverage (`NODE_V8_COVERAGE`), which also fits `.ts` files Node runs itself (type stripping, Node 22.18+) — interfaces and type aliases get no stripe | built in |
| Go | `go test -coverprofile` | built in |

Nothing is added to your project. A failing test still produces a report. Test files themselves are left out of the report, as in IntelliJ. Not mapped yet: TypeScript compiled by `tsc` and run as JavaScript from an output folder (the report would show the `.js` files). Agents use `coverage_run` and `coverage_report` (MCP). Samples for every language are in `samples/coverage`.

## HTTP client and load tests

The **HTTP** tool window (globe icon) sends requests two ways — **from a `.http` file** (IntelliJ HTTP Client format: `### name`, `METHOD URL`, headers, body, `{{variables}}`, environments in `http-client.env.json` / `http-client.private.env.json`) or **by hand** in a form (method, URL, headers, body, checks; *Save to .http* turns it into a file entry). Responses show status, time, size, pretty JSON, headers and check results. Checks and captures use the same expressions as conditional breakpoints: `# @assert json.status == "PAID"`, `# @capture orderId = json.id` (then `{{orderId}}` in later requests and checks). IntelliJ response handlers work too: `> {% client.test(…); client.global.set("orderId", response.body.id); %}` (JavaScript, sandboxed).

**Load test** any request JMeter-style — virtual users, duration or iterations, ramp-up — with live req/s, error rate, latency p50/p90/p95/p99/max and a per-second chart; failed checks count as errors. Requests run on kernway framework's own async HTTP client (`rt-core` runtime, keep-alive pool), so a few threads drive thousands of users. Try `samples/microshop/requests.http`.

## Databases

The **Database** tool window (cylinder icon): connections, a schema tree (tables, views, columns), a SQL console coloured like the editor (Ctrl/Cmd+Enter runs the statement under the caret) and a fast result grid (numbers right-aligned, NULL dimmed, up to 10 000 rows by default, *Fetch all* for the rest). **Double-click a cell** to view it whole — pretty JSON / XML, hex for binary (BLOB / bytea), *Save to file*. **Export** typed results as CSV, TSV, JSON, JSON Lines, XML, Markdown or SQL `INSERT`s (numbers stay exact, NULL stays null, booleans stay booleans).

**Export and import whole tables.**

- **Export Data…** (right-click a table) and **Export Schema…** (right-click a connection):
  - formats: CSV, TSV, JSON, JSON Lines, XML, SQL or Markdown;
  - SQL can include the DDL (Oracle `DBMS_METADATA`, MySQL `SHOW CREATE`), and many tables can go into one script, parents before children so the script recreates the schema;
  - rows are streamed, so a table of any size is never held in memory;
  - a table that cannot be read is skipped, and the file says why;
  - XML can come with an **XSD** beside it (column types, which columns may be NULL, string lengths), and the XML points at it.
- **Export ▾ ▸ All Rows of the Query to a File…** (the result grid): the SELECT runs again and *every* row is written — not only the rows shown — in any of the formats above, XML with its XSD.
- **Backup… / Restore…** (right-click a connection) — **complete, and checked**. Each database is backed up with its own engine, so nothing it holds is lost (jobs, queues, events, policies, extensions, partitions, large objects, users, roles, grants, statistics…), into a `<name>.kwbackup` folder:
  - **SQL Server** — `BACKUP DATABASE … WITH COPY_ONLY, CHECKSUM`, verified with `RESTORE VERIFYONLY`; the `.bak` stays on the server (a restore reads it there; T-SQL cannot write files to the server) and is copied here too when allowed;
  - **Oracle** — Data Pump (`DBMS_DATAPUMP`) of the schema, consistent at one SCN, the dump and its log brought over the connection; needs `READ, WRITE` on `DATA_PUMP_DIR` (one grant from the DBA). The export's row counts are checked against the database at once;
  - **PostgreSQL** — `pg_dump --format=custom` of the whole database, checked by reading it back (`pg_restore --list`); needs `pg_dump` / `pg_restore` of the server's version or newer (`brew install libpq`, `apt install postgresql-client-NN`, the installer's command line tools);
  - **MySQL** — kernway's dump made the way `mysqldump` makes it: `SHOW CREATE` of tables, views, routines, triggers and **events**, and the rows (binary values as exact hex);
  - **SQLite** — a copy of the file (`VACUUM INTO`);
  - optionally kernway's **portable SQL script** too, to move a schema to another server version.
  - **Proof:** `manifest.json` holds an **inventory** taken at backup time — every object of the catalog, and every table's row count and content checksum (computed by kernway from the rows, order-independent, NULLs and binary data included). A restore takes the inventory of what it restored and compares: the report says **identical to the backup**, or lists exactly what differs. A backup is refused while the session has uncommitted changes (the engines see committed data only).
  - Restore: empty the database first (it ends up exactly as backed up — the default), replace the backup's objects, or drop nothing; asks first on production; refused on read-only connections.
  - Tested on Oracle 23, PostgreSQL 18, MySQL 8, SQL Server 2022 and SQLite: databases with scheduler jobs, events, RLS policies, extensions, partitions, domains, large objects, users, roles, grants, synonyms are backed up, damaged and emptied, restored — identical every time.
- **Import Data…** (right-click a table):
  - reads CSV, TSV, JSON, JSON Lines, XML, or a SQL script;
  - files from elsewhere, too:
    - CSV with `,`, `;` (Excel in many locales), tab or `|` (the separator is detected), a byte-order mark, line breaks inside quotes;
    - JSON as an array of rows or an object holding one (`{"data": […]}`);
    - XML in any shape of repeated records (`<rows><row>`, Oracle's `<ROWSET><ROW>`, `<customers><customer id="1">` with attributes as columns, namespaces, CDATA, `xsi:nil`), read by a real XML parser;
  - an XML file that names an XSD, or has `<name>.xsd` beside it, is **checked against it before anything is inserted**: every wrong value is reported with its row and column;
  - shows the file's first rows and matches its columns to the table's (by name, or picked by hand);
  - can delete the existing rows first;
  - runs in **one transaction**: any error rolls everything back and names the failing rows;
  - asks first on a production connection, and is refused on a read-only one.
- **Round trips:** what kernway exports, it imports unchanged (NULL vs empty string, exact decimals, dates, multi-line text, Unicode, long CLOBs). This is tested on Oracle, MySQL, PostgreSQL, SQL Server and SQLite, with query exports and backup / restore.
- **XSLT** around the data: an XML export can also be transformed by a stylesheet (an HTML report, a partner's format), and XML of another shape can be turned into rows by a stylesheet before it is imported.
- **MCP tools:** `db_export_data` (tables, or a `query`; `xsd`, `xslt`), `db_import_data` (`xslt`), `db_backup`, `db_restore` (`mode`).

**ER diagrams: export.** Use **Export ▾** on a diagram:

- **PNG / SVG** for documents. Text uses the bundled JetBrains Mono, so the image looks the same on every machine.
- **`.kwdiagram`**: tables, columns, positions and relations in one file. It opens in any kernway studio as a diagram, with no database needed.
- **Mermaid** (`erDiagram`).
- **Entity Code…**: see below.

MCP tool: `db_diagram_export`.

**Generate Entity Code…** Right-click a table or a connection, or use Export ▾ on a diagram. Each table becomes one class (Python: one module):

| Language | Generated code |
|---|---|
| Java | JPA `@Entity`; `@ManyToOne` for a foreign key; `@IdClass` for a composite key |
| C# | EF Core data annotations, with navigation properties |
| Python | SQLAlchemy 2.0 (`Mapped`, `relationship`) |
| Go | structs with `db` / `gorm` tags |
| Rust | sqlx structs |

- **Types are mapped per database:** Oracle `NUMBER(p,0)` becomes an integer, `NUMBER(p,s)` an exact decimal, and Oracle `DATE` a date-time. Nullable columns become optional types.
- **Preview, Copy, Save to Folder.**
- **Tests:** the generated Java, C#, Python and Rust are compiled with javac, `dotnet build`, py_compile and rustc.
- **MCP tool:** `db_generate_entities`.

| Database | Driver |
|---|---|
| MySQL / MariaDB | kernway framework's own wire-protocol driver |
| PostgreSQL | kernway framework's own protocol-v3 driver (`kernway-orm-postgres`: TLS, SCRAM / MD5) |
| Oracle | kernway framework's own TNS / TTC driver (`kernway-orm-oracle`) |
| SQLite | kernway framework's own binding to a bundled SQLite (`kernway-orm-sqlite`): pick the database file, no server |
| Redis | kernway framework's own RESP client (`kernway-redis`). The console takes one command per line; the navigator shows keys grouped by type, and double-clicking a key shows its value. Read-only connections refuse writing commands. |
| SQL Server | kernway framework's own TDS driver (`kernway-orm-mssql`): TLS, SQL logins, scripts split on `GO`, `N'…'` Unicode literals. Use "Trust the server certificate" for self-signed dev servers. |
| MongoDB | kernway framework's own driver (`kernway-orm-mongodb`). The console takes mongosh syntax (`db.orders.find({status: 'NEW'}).sort({total: -1}).limit(20)`, `aggregate`, `insertMany`, `ObjectId(…)`, `ISODate(…)`); a command can span lines, with a blank line between commands. Documents show as a grid, with nested values as JSON. The navigator lists collections and views. Read-only connections refuse writes. |

Connections are made in a form (pick the type, it shows that type's fields, missing ones in red, *Test connection*) or edited as JSON — two views of the same settings. Read-only connections refuse writes.

### Encrypted project settings (master password)

Sensitive settings — database connections with hosts, users and passwords today — are stored **encrypted** in `.kernway/secrets.json` (AES-256-GCM; the key comes from the project's master password through **Argon2id**, 64 MiB / 3 passes, so GPUs cannot try passwords massively in parallel). Weak master passwords are refused: at least 12 characters or 4+ words, not a common password, ~50 bits — the dialog shows a strength meter and how long guessing would take. Older PBKDF2 vaults are upgraded automatically. The file is safe to commit: the team shares the master password, not the secrets. Opening the project asks for it; without it the source opens with no such settings. The master password is stored nowhere — unless you tick *Remember on this computer*: then the project's key (not the password) goes into the OS's own secret store (macOS Keychain, Windows Credential Manager, Secret Service) and the project opens unlocked; changing the password updates it, *File ▸ Forget remembered master password* removes it. *File ▸ Change master password / Lock project settings.* Agents cannot unlock — tools answer "locked, ask the user".

## Readable logs

The Run console understands log lines without any setup: Docker Compose service prefixes (one colour per service), Spring Boot/Logback lines (time, level badge, thread, short logger name, trace id), Java exceptions and stack traces. Every line gets a **local time** — container logs written in UTC are converted, and stack-trace lines carry the time of the log line they belong to (hover a line for the full date). Each stack frame is marked by source — **1** JDK, **2** other libraries/frameworks, **3** your project's code (highlighted) — and consecutive frames of the same library fold into one row (hover shows how many), so the error and your own frames stand out. **All / Warn+ / Errors** and a text filter narrow it down; **Raw** shows lines exactly as printed. Only the rows on screen are drawn and filters only scan new lines, so a 50 000-line console stays smooth.

## Smart logging (probes) — see the data without writing log code
While you debug a Java program, kernway captures what crosses the important boundaries and shows it in the **Events** tool window, live, without stopping the program and without any change to your code:

| Pack | What you see |
|---|---|
| **SQL (JDBC)** | every statement just before it is sent to the database, **with the bound parameter values** — `INSERT INTO orders (…) VALUES (?, ?, ?, ?) {1: 1001, 2: 7, 3: 414.0, 4: 'CONFIRMED'}` (PostgreSQL, MySQL, MariaDB, H2) |
| **HTTP in** | `GET /orders/7`, query string, client address and the W3C `traceparent` header (follow one request across microservices) — any servlet container or Spring MVC |
| **HTTP out** | calls made with `java.net.http.HttpClient` or Spring `RestTemplate` |
| **Kafka** | `KafkaProducer.send`: topic, key, value |

Each event records its thread and **the line of your code that caused it** (e.g. `OrderService.place:31` for an INSERT); double-click jumps there. Events are also written to `.kernway/logs/<session>-<time>.jsonl` and available to agents (`debug_events`, `debug_wait_event`).

Probes are just data in `.kernway/project.json` (**Probes…** in the Events window writes the built-in packs there). Turn packs on/off or add points for your own code — saving the file applies them to the running session:
```jsonc
{ "id": "payments", "name": "Payment gateway", "kind": "payments", "enabled": true,
  "points": [ { "class": "com.acme.pay.GatewayClient", "method": "charge", "args": 2,
                "message": "charge {arg0.amount()} {arg0.currency()} for order {orderId}",
                "fields": { "card": "{arg0.maskedCard()}" } } ] }
```
A point is a method (`class`, `method`, optionally `args` count or JVM `signature`); `message`/`fields` templates use `{expression}` with `this`, parameters by name or as `arg0`, `arg1`… (works for libraries compiled without debug info), fields and method calls.

How it works: a probe is a breakpoint at the method's first instruction that never suspends the program for more than the evaluation; values are read through JDWP, and `toString()` of the driver's prepared statement renders the final SQL. Calls made by kernway inside the JVM can't deadlock on other breakpoints (they are skipped during evaluation, like IntelliJ).

## Project settings: `.kernway/`
Like IntelliJ's `.idea/`, everything kernway knows about a project lives in one folder:

| File | Content | Git |
|---|---|---|
| `launch.json` | run/debug configurations | commit |
| `project.json` | how the project loads (build tool, modules, Docker) and probe packs | commit |
| `secrets.json` | sensitive settings (database connections…), **encrypted** with the master password | commit |
| `workspace.json` | your state: breakpoints, open files and cursors, selected configuration | ignored |
| `logs/*.jsonl` | captured events, one JSON object per line | ignored |
| `coverage/` | the last coverage run's raw data and reports | ignored |

Settings are pretty-printed JSON (editable, readable diffs); logs are JSONL (append-only, streamable). kernway writes the `.gitignore` for the personal entries, creates the folder only when there is something to save, and reopens your files where you left them. Application-wide preferences (theme, font size) stay in the OS config directory.

## Agent chat — any agent, inside the editor
The **✦** button on the right stripe opens the **Chat** tool window (like Copilot Chat in IntelliJ): type to an agent, see its answer stream in, tool calls as cards, and approve edits/commands on Allow / Always / Deny cards. The active file, cursor and selection are attached as a `#file` chip. Conversations are kept per project (`.kernway/agent/`, git-ignored) and can be resumed from **Sessions** — the agent really continues (Claude Code `--resume`, Codex thread, ACP `session/load`, and for local/API models kernway's own saved history), also after restarting kernway or switching model/mode; `/new` starts over.

Pick the agent in the composer — kernway detects what is installed or running:

| Agent | How kernway talks to it |
|---|---|
| **Claude Code** | its headless stream-json protocol (your Claude login, settings, CLAUDE.md, skills, MCP servers) |
| **Codex** | `codex exec --json`, resuming the thread; **Codex + local model** via `--oss` (Ollama / LM Studio) |
| **Gemini CLI, Goose, OpenCode, Claude/Codex ACP adapters** | the **Agent Client Protocol** (ACP — to agents what DAP is to debuggers) |
| **Ollama, LM Studio** (local) and any **OpenAI-compatible API** (OpenRouter, OpenAI, Gemini's endpoint, vLLM…) | kernway's built-in agent loop, with kernway's commands as the model's tools |
| **Your own** | add entries to `<config dir>/kernway/agents.json` (`"type": "acp"` + command, or `"type": "openai"` + `baseUrl`, `model`, `apiKeyEnv`) |

**Every agent gets kernway's tools**: the MCP server is handed over in ACP's `session/new`, passed to Codex as a config override, registered for Claude Code, or called directly by the built-in loop — so any of them can open files, build, deploy with Docker and debug. API keys are read from environment variables, never stored.

**No cloud account needed.** With [Ollama](https://ollama.com) running, pick *Ollama (local)* and a model — the agent loop is built for small local models: it talks to Ollama's native API with a real 32k context (Ollama's default silently truncates), gives the model a lean set of ~25 tools and a map of the project up front, edits by exact text (`replace_in_file`) instead of line numbers, corrects guessed file paths, understands tool calls written as JSON in the answer, stops repeated calls, and compacts long conversations. Bigger models do better (`qwen2.5-coder:7b`/`14b`, `qwen3-coder:30b`, `gpt-oss:20b`); 3–4B models handle look-ups but struggle with multi-step fixes. kernway refuses Ollama 0.9.x and older (they break tool calling for current models — update Ollama); if a server still rejects tool calls for a model, kernway switches to describing the tools in the prompt and reading calls from the answer.

Modes: **Agent** (asks before edits and commands), **Agent · auto-edit** (edits without asking), **Ask** (read-only).

## Automation and AI agents (MCP)
kernway can be driven by Claude Code or any agent that speaks the [Model Context Protocol](https://modelcontextprotocol.io): the agent works **in your open kernway window**, so you watch it set breakpoints, step and inspect — and can take over at any moment.

```sh
claude mcp add kernway -- /path/to/kernway mcp     # Claude Code; other clients: command `kernway mcp`
```

`kernway mcp` speaks MCP on stdio and forwards each tool call to the running window (started if needed) over a token-protected loopback endpoint (`<config dir>/kernway/automation.json`). The tools are generated from one command registry (`src/automation/mod.rs`) and the modules' own tools (`Module::mcp_tools`), so every new kernway command becomes available to agents automatically:

| Group | Tools |
|---|---|
| db | `db_state`, `db_connections`, `db_connection_set`, `db_connection_form`, `db_query`, `db_tables`, `db_columns`, `db_objects`, `db_table_details`, `db_explain`, `db_measure`, `db_commit`, `db_rollback`, `db_compile`, `db_routines`, `db_routine_source`, `db_dependencies`, `db_find_in_source`, `db_export`, `db_export_data`, `db_import_data`, `db_backup`, `db_restore`, `db_show_value`, `db_diagram`, `db_diagram_export`, `db_generate_entities`, `db_sql_tables`, `db_simulate`, `db_sql_action` (what a SQL file's menu does), `db_file_usages` |
| http | `http_requests`, `http_run` (a request of a `.http` file, or method/url/headers/body given inline), `http_load` (+ `wait`), `http_load_status`, `http_load_stop` |
| app | `app_state`, `screenshot` (the agent sees the window — no OS screen-recording permission), `show_tool_window`, `agent_chat` (talk to the editor's own chat agent) |
| files | `open_folder`, `open_file`, `read_file`, `search_file` (multi-GB files), `list_files`, `edit_file` |
| build | `project_info` |
| docker | `docker_ps`, `docker_compose` (up, down, build, restart… for some or all services; waits), `docker_logs` |
| debug | `debug_configs`, `debug_config_set`, `debug_start`, `debug_stop`, `debug_sessions`, `debug_focus`, `debug_state`, `debug_wait`, `debug_continue`, `debug_step`, `debug_pause`, `debug_action` (any debugger button / key), `debug_hotswap`, `debug_show`, `debug_configurations_dialog` |
| breakpoints | `debug_breakpoint_set` (condition / pass count / logpoint), `debug_breakpoint_remove`, `debug_breakpoints`, `debug_breakpoints_clear`, `debug_breakpoints_enable` |
| inspect | `debug_stack`, `debug_frame`, `debug_variables`, `debug_evaluate`, `debug_dap_request` (any DAP request: `disassemble`, `readMemory`, `writeMemory`, `modules`, `setVariable`…) |
| code | `code_navigate` (declaration, implementation, usages, callers, callees of a symbol, through the language server), `code_problems` (the errors and warnings the language server reports for a file), `code_fixes` (list and apply quick fixes), `local_history`, `local_history_diff`, `local_history_revert` (what kernway and agents changed, and undoing it), `ssh_hosts`, `ssh_host_set`, `ssh_terminal_open`, `ssh_terminal_read`, `ssh_terminal_type`, `ssh_sftp_show`, `ssh_sftp_list`, `ssh_sftp_open`, `ssh_sftp_download`, `ssh_sftp_upload` (Remote Hosts), `coverage_run`, `coverage_report` (tests with code coverage: totals and lines not covered per file) |
| git | `git_history` (a file, a folder or a line range, with patches), `git_blame`, `git_show` (a commit's change, or a file as it was) |
| events | `debug_events`, `debug_wait_event`, `debug_probes`, `debug_probes_set` |
| run | `run_state`, `run_show`, `run_task`, `run_build` (whole project or a module; waits, returns success + compiler problems), `run_output`, `run_wait`, `run_stop`, `run_clear`, `run_task_dialog` |
| vault | `vault_state`, `vault_unlock_dialog`, `vault_set_password_dialog`, `vault_change_password_dialog`, `vault_lock`, `vault_forget` |

### Work from anywhere (web / phone)
Open kernway and talk to an agent from claude.ai/code or the Claude mobile app — "deploy the stack, debug the payment service".

**One click**, on every OS:

| OS | Double-click | Or run |
|---|---|---|
| macOS | `scripts/kernway-agent.command` (opens in Terminal; drag it to the Dock) | `scripts/kernway-agent.sh [folder]` |
| Linux | the **kernway agent** menu entry, after `scripts/kernway-agent.sh --install-launcher` | `scripts/kernway-agent.sh [folder]` |
| Windows | `scripts\kernway-agent.cmd` | `powershell -File scripts\kernway-agent.ps1 [folder]` |

The script registers kernway's tools with Claude Code if needed, starts kernway on the folder you opened last (or reuses the running window), then runs `claude remote-control --chrome --continue` there — reattaching to your previous conversation, or starting a new session. Press space in that window for a QR code to open it on your phone. Try it without starting anything: `KERNWAY_DRY_RUN=1 scripts/kernway-agent.sh` (PowerShell: `$env:KERNWAY_DRY_RUN=1`). The first run stops at Claude Code's own prompts (enable Remote Control, trust the folder): answer them once, in that window.

Or by hand:

1. Once, give every Claude Code session kernway's tools:
   ```sh
   claude mcp add --scope user --transport stdio kernway -- /path/to/kernway mcp
   ```
2. Run `claude remote-control --continue` in the project folder (a new session when there is none to go back to); the session appears in claude.ai/code and the Claude app.
3. Optional, fewer questions: kernway asks *Allow agent action?* once per project — after **Allow**, agents' later actions there (debug, run, push…) run without asking (kept in `.kernway/workspace.json`; agent chat ▸ agent menu ▸ *Ask before agent actions* to be asked again). Pick **Agent · auto** in the chat for Claude Code's auto mode (no questions at all), or set `KERNWAY_AGENT_AUTO=1` on kernway's MCP server for an agent you run in auto mode elsewhere (`claude mcp add … -e KERNWAY_AGENT_AUTO=1 -- kernway mcp`). You can also allow kernway's tools in Claude Code (`"permissions": { "allow": ["mcp__kernway__*"] }` in `~/.claude/settings.json`).

Remote Control only makes outbound HTTPS connections — nothing on your machine is exposed; kernway's own endpoint stays on 127.0.0.1. It needs a claude.ai login on a plan that includes Remote Control, and one interactive `claude remote-control` run in a terminal to accept its first-run prompts.

Tools that start processes (`debug_start`, `run_task`) ask for your approval in the window the first time in a project (*Allow* / *Deny*); once allowed, later ones there run without asking. A project is a folder: a git worktree or scratch folder an agent opens a window on is a new project and asks once too. *Deny* refuses that one action only. To be asked again in a project: agent chat ▸ agent menu ▸ *Ask before agent actions* (or remove `agentActionsAllowed` from its `.kernway/workspace.json`). An agent reads whether a window will ask in `app_state` (`agent_actions_allowed`); the tools' descriptions say so, so an agent does not tell you that each call needs a click when it does not.

A typical agent loop: `debug_configs` → `debug_breakpoint_set` → `debug_start` → `run_wait` ("Started …") → `run_task` (`curl …`) → `debug_wait` → `debug_stack` / `debug_variables` / `debug_evaluate` → `debug_step` → … → `debug_stop`.

Verified end to end on `samples/microshop` with nothing but MCP calls: `project_info` → `run_build` → `docker_compose up` → `debug_start "Docker: all services"` (6 sessions) → one order through the gateway → `debug_events` (HTTP in/out, SQL with values, Kafka, across 6 services, one `traceparent`) → conditional breakpoint in payment-service → `debug_variables` / `debug_evaluate` find the cents-vs-dollars bug → `edit_file` → `build` (that module only) → `docker_compose up` (that service only) → re-attach → the order is confirmed.

## Keyboard shortcuts
On Windows and Linux, use Ctrl wherever ⌘ is shown.

| Action | Keys |
|---|---|
| Open file / open folder | ⌘O / ⇧⌘O |
| Save / save as | ⌘S / ⇧⌘S |
| New tab / close tab | ⌘N / ⌘W |
| Find in the file | ⌘F |
| Find / Replace in Files | ⇧⌘F / ⇧⌘R |
| Search Everywhere | ⇧⇧ |
| Go to Class / File / Symbol / Action | ⌘O / ⇧⌘O / ⌥⌘O / ⇧⌘A (Ctrl+N / Ctrl+Shift+N / Ctrl+Alt+Shift+N / Ctrl+Shift+A) |
| Recent Files | ⌘E |
| Replace in the file | ⌘R |
| Next / previous occurrence | ⌘G / ⇧⌘G (F3 / ⇧F3) |
| Go to line | ⌘L (Ctrl+G) |
| Show current file in the Project view | Alt+F1 |
| Zoom editor font | ⌘+wheel, ⌘+ / ⌘- / ⌘0 |
| Debug selected configuration | ⌃D (Windows / Linux: Shift+F9) |
| Resume program | ⌥⌘R (Windows / Linux: F9) |
| Stop | ⌘F2 (Ctrl+F2) |
| Step over / into / out | F8 / F7 / ⇧F8 |
| Run to cursor | ⌥F9 (Alt+F9) |
| Toggle breakpoint | ⌘F8 (Ctrl+F8) |
| Edit breakpoint (on a breakpoint line) / view breakpoints | ⇧⌘F8 (Ctrl+Shift+F8) |

The debugger's keys, icons and buttons are the same for every language and script — Java, Kotlin, C#, Python, Go, Rust / C / C++ / Swift, Node.js / TypeScript, the SQL and shell simulations — and follow IntelliJ IDEA's default keymap (`src/app/debug_keys.rs`). Pause has a button but no key, as in IntelliJ.

## Command line
```sh
kernway [folder] [file[:line]...]       # open a folder and files; file:line jumps to that line
kernway --bp FILE:LINE                  # set a breakpoint (repeatable)
kernway --attach HOST:PORT              # attach the Java debugger to a JVM
kernway --debug NAME                    # start the debug configuration called NAME
kernway --configurations[=NAME]         # open Run/Debug Configurations (on NAME)
kernway --help                          # these ways, printed (no window)
kernway --jdwp-dap                      # headless: serve the Java adapter as a DAP server on stdio
```
`--jdwp-dap` lets any DAP client (for example VS Code or Neovim) use kernway's Java debugger.

## Build and run
You need Rust (installed with [rustup](https://rustup.rs)).

```sh
cargo build --release
./target/release/kernway [project-folder] [file...]
```

On Linux you also need these system libraries:

```sh
sudo apt install libxkbcommon-dev libwayland-dev libx11-dev libgl1-mesa-dev
```

On Windows you need the Visual Studio Build Tools (C++).

### Development loop
```sh
scripts/dev.sh [folder] [file...]
```
Rebuilds and restarts kernway every time you save a source file (≈1–3 s: the dev profile compiles only what changed, while dependencies stay optimised). Release builds use LTO and take much longer — use them for shipping, not for iterating.

### Build for the machine you are on
The build scripts detect your OS and CPU and build **one binary for this machine**, which they put in `dist/`:

| Machine | Command | Specific tuning |
|---|---|---|
| macOS Apple Silicon / Intel | `./scripts/build.sh` | `aarch64`/`x86_64-apple-darwin`, tuned for this CPU |
| Linux x64 / arm64 | `./scripts/build.sh` | tuned for this CPU; linked with mold/lld when available |
| Windows x64 / ARM64 | `build.cmd` (or `scripts\build.ps1`) | tuned for this CPU; static CRT (no VC++ Redistributable needed) |

By default the scripts build with `-C target-cpu=native`. That is the fastest build, but it only runs on this machine or on machines with the same CPU generation.

Add `--portable` (`-Portable` on Windows) to build a binary you can copy to other machines with the same OS and architecture. Portable builds target a baseline CPU: Apple M1 on Apple Silicon, x86-64-v2 on Intel/AMD.

### CI
`.github/workflows/build.yml` tests and builds natively on each platform: macOS arm64/x64, Linux x64/arm64 and Windows x64/arm64. CI uses `--portable` builds. Pushing a `v*` tag also creates a GitHub Release with the zipped binaries.

## Tests
```sh
cargo test
```
Coverage engines against `samples/coverage` (Maven, Cargo, Python, Node, .NET, Go — each skipped when its toolchain is missing; downloads tools the first time):
```sh
KERNWAY_COVERAGE_LIVE=1 cargo test --test coverage_live -- --test-threads=1
```
The tests include end-to-end debugging against a real JVM (`tests/jdwp_live.rs`, needs `javac`). The tests for other languages (`tests/dap_languages.rs`) run only when their adapter is installed; otherwise they are skipped.

Application-server tests are opt-in (big downloads). Point them at unpacked distributions:
```sh
KERNWAY_TOMCAT_HOME=… KERNWAY_WILDFLY_HOME=… KERNWAY_PAYARA_HOME=… KERNWAY_SERVER_JAVA_HOME=<JDK 21> \
  cargo test --test java_servers -- --nocapture --test-threads=1
```

## License

kernway is **source-available**: free for personal and other noncommercial use (including schools, charities and government) under the [PolyForm Noncommercial License 1.0.0](LICENSE.md); using it for work (companies, freelancers, consultants) needs a commercial license. Plain-words summary, editions (Community / Business / Ops) and the 30-day company evaluation: [LICENSING.md](LICENSING.md). **To buy a license, contact the author: tacpham — [tac.pham.programmer@gmail.com](mailto:tac.pham.programmer@gmail.com).** Contributions: [CONTRIBUTING.md](CONTRIBUTING.md). Open-source components and their licenses: [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

JetBrains Mono is distributed under the SIL Open Font License 1.1 (see [assets/fonts/OFL.txt](assets/fonts/OFL.txt)).
