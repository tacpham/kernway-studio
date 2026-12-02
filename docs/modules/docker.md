# Docker

## How to use

The project's Docker Compose services with their state, ports and logs.

* The **Services** window (bottom) lists the services of the project's `compose.yaml` / `docker-compose.yml`: running or not, health, ports; select one for its logs.
* **Docker ▸ Compose Up / Up Without Building / Down / Restart / Stop / Pull Images** — run in the Run console.
* The status bar shows how many services run (`1/2 running`); click it for the Services window.

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* **Services — the project's Docker Compose containers** — tool window, bottom side
* Docker ▸ **Compose Up**
* Docker ▸ **Compose Up Without Building**
* Docker ▸ **Compose Down**
* Docker ▸ **Restart Services**
* Docker ▸ **Stop Services**
* Docker ▸ **Pull Images**
* Docker ▸ **Show Services**

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `docker_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `docker_state` | Read | The docker module: whether docker is here, the project's compose file, its services with their container (state, health, ports, image) as last seen (refreshed every few seconds while the Services window shows), errors, and the service whose logs are shown. |
| `docker_ps` | Read | Containers of the project's compose stack (or all containers) with state, health and ports, asked from docker now. |
| `docker_compose` | Run | Run a docker compose action on the project's stack: up (build + start, detached), up-no-build, build, down, stop, start, restart, pull, ps. Optional services list. Runs in the Run console, waits for it to finish and returns its output tail. |
| `docker_logs` | Read | Recent logs of a compose service (or container name). |
| `docker_show` | Read | Show the Services tool window, with a service's logs when `service` is given. |

_Module `docker` 1.0.0._
