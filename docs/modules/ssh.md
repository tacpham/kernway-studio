# Remote hosts (SSH / SFTP)

## How to use

The project's servers, kept encrypted with the project (see Vault): terminals on them and an SFTP file manager.

* **View ▸ Remote Hosts** — hosts by folder; **+** adds one (host, port, user, key or password).
* Open a terminal on a host, or browse its files: a remote file opens in the editor and is uploaded when you save; download and upload files and folders.
* **Tunnels** — right-click a host ▸ **Tunnels…**: port forwards on its login. *Local* (`-L`): a port here reaches a host behind the server (a database, a web console); *dynamic* (`-D`): a SOCKS proxy through the server; *remote* (`-R`): a port on the server reaches this computer. Start / Stop each; *Start with the connection* opens it at every login. `LocalForward` / `DynamicForward` / `RemoteForward` of `~/.ssh/config` come in with **Import**.
* A **database through SSH**: in the database connection form, *Through SSH* picks the host; host and port are then the database as that server sees it. kernway opens the tunnel itself.
* Not built yet: jump hosts (`ssh -J`, a host reached through another).

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* **Remote Hosts — SSH terminals on your servers** — tool window, left side
* View ▸ **Remote Hosts**

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `ssh_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `ssh_state` | Read | The Remote Hosts module: the open project's hosts (as ssh_hosts), or why they are locked. |
| `ssh_show` | Read | Show the Remote Hosts window (the hosts by folder) to the user. |
| `ssh_hosts` | Read | The open project's Remote Hosts (SSH): name, address, user, login method, folder, environment (prod is marked), whether it is connected (with the server's version and host key) and its open terminals' ids. Secrets are never returned. |
| `ssh_host_set` | Edit | Add or change a Remote Host of the open project. auth = key (with key = the private key file, e.g. ~/.ssh/id_ed25519) \| agent \| password. Passwords are not accepted here: the user types them in the window (kept in the encrypted settings). rename = the host's current name when renaming. |
| `ssh_terminal_open` | Run | Open a terminal on a Remote Host in the window (logging in first; an unknown host key or a missing password is asked of the user in the window). Waits until the terminal shows its first output (or timeout_ms) and returns its id and screen. |
| `ssh_terminal_read` | Read | The screen of an SSH terminal (text, cursor position, whether it is still connected). |
| `ssh_terminal_type` | Run | Type into an SSH terminal (a newline is Enter) — it runs on the server. wait_ms (default 1500) lets the output come; wait_for = text to wait for on the screen instead (up to timeout_ms). Returns the screen. |
| `ssh_sftp_show` | Read | Show a Remote Host's SFTP file manager to the user (a tab: this computer \| the server, transfers), logging in first. path = the server folder to show, local = this computer's folder, select = names to select in the server folder (to point the user at them). |
| `ssh_sftp_list` | Read | List a folder on a Remote Host over SFTP (logging in first): name, dir, size, modified (UTC), mode. path defaults to the login's home folder. |
| `ssh_sftp_open` | Read | Open a file of a Remote Host in the editor (a local copy; saving the tab — or edit_file / replace_in_file on local_copy — uploads it back to the server). |
| `ssh_sftp_download` | Edit | Download a file from a Remote Host to this computer (local = the file to write; relative paths are in the project). |
| `ssh_sftp_upload` | Run | Upload a file or a folder (with everything in it) from this computer to a Remote Host — it changes the server. |
| `ssh_tunnels` | Read | The tunnels (port forwards) of the Remote Hosts, or of one `host`: each with its index, kind (local = ssh -L, dynamic = ssh -D SOCKS proxy, remote = ssh -R), `forward` as OpenSSH writes it, whether it starts with the connection (auto), and its state: stopped \| starting \| listening (listening_on: the address, with the port chosen) \| failed (error). |
| `ssh_tunnel_set` | Edit | Add a tunnel to a Remote Host (or change tunnel `index`): kind local (a port here reaches to_host:to_port as the server sees it — a database behind a bastion), dynamic (a SOCKS proxy here) or remote (listen_port on the server reaches to_host:to_port here). listen_port 0 / omitted = any free port. bind = the listen address (default 127.0.0.1 here, localhost on the server). auto = start with each connection. Saved with the host (encrypted settings). |
| `ssh_tunnel_start` | Run | Start a tunnel of a Remote Host (logging in first when needed: an unknown host key or a missing password is asked of the user in the window — then `waiting` says so). Waits until it listens and returns listening_on, or why it failed. |
| `ssh_tunnel_stop` | Edit | Stop a tunnel (the connection stays). |
| `ssh_tunnel_remove` | Edit | Remove a tunnel from a Remote Host (stopped first); the ones after it move up one index. |
| `ssh_tunnels_show` | Read | Show a host's Tunnels dialog to the user (the list with Start / Stop, Add / Edit). |

_Module `ssh` 1.0.0._
