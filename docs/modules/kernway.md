# Kernway apps

## How to use

For an app built on the Kernway Framework (KEP-0016) — a Cargo project with a `deploy.properties` — kernway knows the app as IntelliJ knows a Spring Boot one:

* **Run/Debug configuration "Kernway app: <app.name>"**, made when the project opens (in place of the plain Cargo one for that binary). Debug builds `cargo build --bin <app.binary>` and runs it under LLDB from `app.dir`, with `KW_DEV=1` and `KW_RELEASE=dev` as `kernway dev` gives it: breakpoints in handlers stop.
* **Run ▸ Kernway** (also on `deploy.properties`' right-click menu), kernway-cli in the Run console from the folder of `deploy.properties`:
  * **Run App (kernway dev)**: rebuild on save and hand over without dropping a connection. The status bar says how the server is: *building…*, *serving (pid 4242, handed over in 3.7s)*, *build failed — the last build still serves*, *stopped*.
  * **Build Release** (`kernway build`), and for each deploy group (`group.<g>.hosts`): **Deploy to <g>**, **Roll Back <g>**, **Releases on <g>**.
  * `kernway` is kernway-cli's command (`cargo install --path <kernway>/crates/kernway-cli`), found on the PATH or in `~/.cargo/bin`.
* **`deploy.properties`**: the keys kernway-cli reads are offered as you type (with their default), and checked: `app.name` / `app.port` missing, a port or number it cannot read, a group without `hosts`, a key it does not read (with the one meant: `app.readypath` → `app.ready-path`), a line without `=`.
* **`application.properties`** (and `application-<profile>.properties`): the keys the app's code and its Kernway crates read are found in their sources — `config.get_str("server.port")`, `get_or("kernway.session.ttl-secs", 3600)`, `#[configuration(prefix = "db")]` fields, `with_prefix("logging.level.")` — and offered as you type with their default, the `KW_` environment variable that overrides them (`KW_SERVER__DRAIN_TIMEOUT`; a key with `-` has none, and that is said), the crate and their comment. A key no code reads is a warning, with the one meant.
* **Endpoints** window (bottom tool stripe), as Spring's Mappings: every route the app's crates declare — `.get("/path", handler)`, `.post`, `.put`, `.delete`, `.patch`, and `.metrics("/metrics")` — on a Kernway app builder (`KernwayApp::builder()…`, a variable or parameter that is one, `app: AppBuilder`; a cache's `.get(key)` is not a route), with the function adding it and the access its app's `HttpSecurity` policy gives it: `public`, `login`, `role X`, `roles A, B`, `denied`. An app's policy is the one it layers (`.layer(security_policy())`, or a `let security = HttpSecurity::new()…` it layers); in it the first rule matching the method and path wins (`/a/**` is `/a` and below, `/a/*` one segment), then its `any_request` (a login when there is none). Controller methods (`#[controller("/users")] impl UserController { #[route(GET, "/{id}")] … }`) are routes of each app mounting the controller (`.controller(Arc::new(UserController))`), with a method's `#[require_role("ADMIN")]` after the policy's access (*public, then role ADMIN*). An app layering none is *public (no HttpSecurity)* — *the handler may check auth itself* when its handler reads a `SecurityContext`, a session or a cookie; a helper adding routes to a builder it is given gets its crate's policy when the crate has only one. Hover the access for the rule that gave it; click a path or its `main.rs:42` to open it there; the filter keeps rows naming a path, method, role, handler or app. Saving a `.rs` file reads the routes again. A path held in a variable is shown in italics with its expression.
* **kernway-ui in HTML pages**: in a page that uses kernway-ui, its elements are offered after `<` (`<ui-sh` → `ui-shell`), their attributes once you type one (`nav`), the values an attribute takes inside its quotes, and in `command="--…"` the commands the elements answer to (`--toggle-nav`, with the element it belongs to). kernway-ui is found through the page's import map (`"kernway-ui": "/vendor/kernway-ui/index.js"`: a `/` path is looked for in the folders above the page), else `node_modules/kernway-ui`, else the kernway-ui repository itself. What it has comes from its Custom Elements Manifest (`custom-elements.json` beside the entry, or `package.json`'s `customElements`); without one, from its built JS (`customElements.define`, `static observedAttributes`, `static commands`). Attribute values come from the manifest's attribute types (`"full" | "rail" | "drawer"`), and the `data-ui-*` attributes from its `globalAttributes` list.
* In both files a `# comment` after a value is a warning: kernway-config keeps it in the value (`app.port = 8080  # web` is not a port).

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* **Endpoints — the Kernway app's routes and who may call them** — tool window, bottom side
* Run ▸ Kernway ▸ **Run App (kernway dev)**
* Run ▸ Kernway ▸ **Build Release (kernway build)**

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `kernway_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `kernway_state` | Read | The open project's Kernway app (its deploy.properties: app name, port, deploy groups) and, while `kernway dev` runs, how its server is (building, serving with its pid, build failed while the last build serves, stopped). |
| `kernway_config_keys` | Read | The configuration keys a Kernway app's code reads (its crates and the Kernway crates it uses, found in their sources): each key with its default, the KW_ environment variable that overrides it, its comment and where it is read; and the prefixes read whole (logging.level.). `path`: a file or folder of the Cargo project (default: the open project). |
| `kernway_endpoints` | Read | The Kernway app's routes (Spring's Mappings): each .get/.post/.put/.delete/.patch("/path", handler) its crates declare, with the access its HttpSecurity policy gives it (public, login, role X, roles A, B, denied — the first rule matching, then any_request), the rule's pattern, the handler and where it is declared. `filter`: only routes whose method, path or access contain it. |
| `kernway_run` | Run | Run kernway-cli for the project's app in the Run console, from the folder of its deploy.properties: dev (rebuild on change and hand over; answers once the server serves or fails), build (a release tarball), deploy / rollback / releases (on a deploy group). Waits for it and returns the output tail. |

_Module `kernway` 1.0.0._
