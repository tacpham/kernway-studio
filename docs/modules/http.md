# HTTP client

## How to use

Send HTTP requests from `.http` files (the IntelliJ HTTP Client format) or from a form, see the responses, and run load tests.

* Open the **HTTP** window (globe icon). A `.http` file lists its requests (`### name`, `METHOD URL`, headers, body); ▶ next to one sends it.
* `{{variables}}` come from `http-client.env.json` / `http-client.private.env.json` — pick the environment in the toolbar.
* Checks and captures: `# @assert json.status == "PAID"`, `# @capture orderId = json.id`; results under **Checks**.
* Response handlers as in IntelliJ: `> {% client.test("created", () => client.assert(response.status === 201)); client.global.set("id", response.body.id); %}` under a request (or `> ./checks.js`). JavaScript, run inside kernway with no file or network access; each test is a check, `client.global.set` gives `{{id}}` to later requests.
* The **Manual** form sends a request without a file; *Save to .http* turns it into one.
* **Load test…** runs a request many times (users, duration, ramp-up) and reports latency percentiles and errors.
* The response opens under the editor: Body (pretty JSON), Headers, Checks, Load test.

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* **HTTP — requests (.http files and forms), load tests** — tool window, left side

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `http_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `http_state` | Read | The HTTP window: whether it is open, its mode (a .http file, or the Manual form), the file shown, the environment, captured variables, the last response (status, time, checks) and whether a request or a load test is running. |
| `http_requests` | Read | The project's .http request files and the requests of one of them (index, name, method, URL, checks, line), plus the environments from http-client.env.json. Requests use IntelliJ HTTP Client syntax: `### name`, `METHOD URL`, headers, blank line, body; `{{var}}` variables; `# @assert expr`, `# @capture name = json.id`, `# @load users=20 duration=30s`. |
| `http_run` | Run | Send one HTTP request and wait for the response: status, time, headers, body (JSON pretty-printable), check results and captured values (captured values are kept for later requests). Either pick a request of a .http file (path + request name or index) or give it directly (method, url, headers, body, asserts). |
| `http_load` | Run | Load test (JMeter-style): run a request with N virtual users for a duration (or N iterations each), ramping up over rampup. Returns at once with the start, or with wait=true when it ends. Results: requests, req/s, error rate, latency p50/p90/p95/p99/max, per-second series, errors. Failed @assert checks count as errors. |
| `http_load_status` | Read | Current or last load test: running flag and the same statistics as http_load. |
| `http_load_stop` | Run | Stop the running load test. |

_Module `http` 1.0.0._
