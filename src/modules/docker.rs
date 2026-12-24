//! The docker module: the project's Docker Compose stack.
//!
//! * **Services** tool window (bottom): every service of the compose file
//!   with its container's state, health and ports; select one to read its
//!   logs (refreshed while shown). Up / Down for the stack, and Restart,
//!   Stop, Start, Rebuild on a service's right-click menu.
//! * A **Docker** menu (compose up, up without building, down, restart,
//!   stop, pull) and "N/M running" in the status bar.
//! * MCP: `docker_state`, `docker_ps`, `docker_compose` (runs in the Run
//!   console and waits), `docker_logs`, `docker_show`.
//!
//! The compose library is `src/docker.rs`, which the core shares: the
//! project's recognition reads the compose model from it, and the Java
//! debugger turns JDWP-enabled services into "Docker: <service>" attach
//! configurations. Without this module those still work.

use crate::chrome::{self, Icon};
use crate::module::{Command, Host, McpReply, McpTool, Menu, Module, Risk, Side, StatusItem, ToolWindow};
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const ID: &str = "docker";
const TIP: &str = "Services — the project's Docker Compose containers";
const LOG_LINES: usize = 300;

/// A container of the stack, as `docker compose ps` tells it.
#[derive(Clone, Debug, PartialEq)]
struct Container {
    name: String,
    service: String,
    state: String,
    status: String,
    health: String,
    ports: String,
    image: String,
}

impl Container {
    fn from_ps(c: &J) -> Self {
        let s = |k: &str| c[k].as_str().unwrap_or("").to_string();
        Container {
            name: c["Name"].as_str().or(c["Names"].as_str()).unwrap_or("").to_string(),
            service: s("Service"),
            state: s("State"),
            status: s("Status"),
            health: s("Health"),
            ports: ports_text(c),
            image: s("Image"),
        }
    }

    fn json(&self) -> J {
        json!({ "name": self.name, "service": self.service, "state": self.state, "status": self.status, "health": self.health, "ports": self.ports, "image": self.image })
    }
}

/// "8080→80, 5005" from the `Publishers` (compose) or `Ports` (docker ps) of a container.
fn ports_text(c: &J) -> String {
    match c["Publishers"].as_array() {
        Some(list) => {
            let mut seen = vec![];
            for p in list {
                let (published, target) = (p["PublishedPort"].as_u64().unwrap_or(0), p["TargetPort"].as_u64().unwrap_or(0));
                let t = if published == 0 { target.to_string() } else if published == target { published.to_string() } else { format!("{published}→{target}") };
                if !seen.contains(&t) {
                    seen.push(t);
                }
            }
            seen.join(", ")
        }
        None => c["Ports"].as_str().unwrap_or("").to_string(),
    }
}

/// What a background refresh found.
struct Refresh {
    file: PathBuf,
    /// The compose file's services (None: unchanged since the last time).
    services: Option<Result<Vec<String>, String>>,
    containers: Result<Vec<Container>, String>,
}

/// The `docker` program, when there is one.
fn docker_here() -> bool {
    crate::dap::providers::which(&["docker"], "KERNWAY_DOCKER").is_some_and(|p| p.is_file())
}

/// Does this `docker` error mean the engine is not running (Docker Desktop
/// closed, the service stopped)? The CLI is there and `docker compose config`
/// still lists the services, so without this the stack looks usable until a
/// click fails.
fn engine_down(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    [
        "cannot connect to the docker daemon",
        "is the docker daemon running",
        "error during connect",
        "docker daemon is not running",
        "dockerdesktoplinuxengine",
        "docker_engine",
        "//./pipe/",
        "docker.sock",
    ]
    .iter()
    .any(|p| e.contains(p))
}

/// What to say when Docker cannot run a compose action (None: it can).
fn not_ready(here: Option<bool>, engine: Option<bool>) -> Option<&'static str> {
    match (here, engine) {
        (Some(false), _) => Some("Docker is not installed here (or not on the PATH): install Docker Desktop, then open the project again."),
        (_, Some(false)) => Some("Docker is installed but not running: start Docker Desktop (or the Docker service), then click Refresh."),
        (Some(true), Some(true)) => None,
        _ => Some("Docker is being checked…"),
    }
}

fn mtime(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

#[derive(Default)]
pub struct Docker {
    /// Is the docker program here (asked once)?
    here: Option<bool>,
    file: Option<PathBuf>,
    /// The compose file's services, and the file's time when they were read.
    services: Vec<String>,
    services_of: Option<(PathBuf, Option<std::time::SystemTime>)>,
    containers: Vec<Container>,
    /// Does the engine answer (None: not asked yet)? From the last `ps`.
    engine: Option<bool>,
    error: Option<String>,
    refreshed: Option<Instant>,
    refreshing: Option<mpsc::Receiver<Refresh>>,
    /// The service whose logs are shown.
    selected: Option<String>,
    logs: String,
    logs_of: Option<String>,
    logs_at: Option<Instant>,
    logs_rx: Option<mpsc::Receiver<(String, Result<String, String>)>>,
    /// The tool window was drawn lately (refresh faster then).
    shown_at: Option<Instant>,
    /// Compose commands running for a tool call: token → task.
    tasks: HashMap<u64, crate::module::services::run::TaskRun>,
    next: u64,
}

impl Docker {
    fn compose_file(&self, host: &dyn Host) -> Option<PathBuf> {
        host.project_root().and_then(|r| crate::docker::compose_file(&r))
    }

    fn shown(&self) -> bool {
        self.shown_at.is_some_and(|t| t.elapsed() < Duration::from_millis(500))
    }

    /// Ask docker again in the background (now, or when it is time).
    fn refresh(&mut self, host: &dyn Host, now: bool) {
        if self.refreshing.is_some() {
            return;
        }
        let file = self.compose_file(host);
        if file != self.file {
            self.file = file.clone();
            self.containers.clear();
            self.services.clear();
            self.services_of = None;
            self.engine = None;
            self.error = None;
            self.selected = None;
            self.logs.clear();
            self.logs_of = None;
        }
        let Some(file) = file else { return };
        if !*self.here.get_or_insert_with(docker_here) {
            return;
        }
        let every = if self.shown() { Duration::from_secs(3) } else { Duration::from_secs(15) };
        if !now && self.refreshed.is_some_and(|t| t.elapsed() < every) {
            return;
        }
        self.refreshed = Some(Instant::now());
        let stamp = (file.clone(), mtime(&file));
        let read_services = self.services_of.as_ref() != Some(&stamp);
        if read_services {
            self.services_of = Some(stamp);
        }
        let (tx, rx) = mpsc::channel();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let services = read_services.then(|| crate::docker::services(&file));
            let containers = crate::docker::ps(Some(&file)).map(|l| l.iter().map(Container::from_ps).collect());
            let _ = tx.send(Refresh { file, services, containers });
            ctx.request_repaint();
        });
        self.refreshing = Some(rx);
    }

    fn take_refresh(&mut self) {
        let Some(r) = self.refreshing.as_ref().and_then(|rx| rx.try_recv().ok()) else { return };
        self.refreshing = None;
        if Some(&r.file) != self.file.as_ref() {
            return;
        }
        let mut error = None;
        match r.services {
            Some(Ok(s)) => self.services = s,
            Some(Err(e)) => error = Some(e),
            None => {}
        }
        match r.containers {
            Ok(c) => {
                self.containers = c;
                self.engine = Some(true);
            }
            Err(e) => {
                // Engine down: no containers to show (the old list is stale).
                if engine_down(&e) {
                    self.engine = Some(false);
                    self.containers.clear();
                } else {
                    self.engine = Some(true);
                }
                error = error.or(Some(e));
            }
        }
        self.error = error;
    }

    /// Fetch the selected service's logs in the background.
    fn fetch_logs(&mut self, host: &dyn Host) {
        let (Some(file), Some(svc)) = (self.file.clone(), self.selected.clone()) else { return };
        if self.logs_rx.is_some() {
            return;
        }
        let fresh = self.logs_of.as_ref() == Some(&svc) && self.logs_at.is_some_and(|t| t.elapsed() < Duration::from_secs(3));
        if fresh {
            return;
        }
        self.logs_at = Some(Instant::now());
        let (tx, rx) = mpsc::channel();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let r = crate::docker::logs(Some(&file), &svc, LOG_LINES, None);
            let _ = tx.send((svc, r));
            ctx.request_repaint();
        });
        self.logs_rx = Some(rx);
    }

    fn take_logs(&mut self) {
        let Some((svc, r)) = self.logs_rx.as_ref().and_then(|rx| rx.try_recv().ok()) else { return };
        self.logs_rx = None;
        if self.selected.as_ref() == Some(&svc) {
            self.logs = r.unwrap_or_else(|e| e);
            self.logs_of = Some(svc);
        }
    }

    /// Every service, with its container when there is one (compose file order,
    /// then containers of services it no longer has).
    fn rows(&self) -> Vec<(String, Option<&Container>)> {
        let mut rows: Vec<(String, Option<&Container>)> = self.services.iter().map(|s| (s.clone(), self.containers.iter().find(|c| &c.service == s))).collect();
        for c in &self.containers {
            if !rows.iter().any(|(s, _)| s == &c.service) {
                rows.push((c.service.clone(), Some(c)));
            }
        }
        rows
    }

    fn running(&self) -> usize {
        self.containers.iter().filter(|c| c.state == "running").count()
    }

    fn state_json(&self) -> J {
        json!({
            // Asked now when nothing has needed it yet (no compose file):
            // "not looked" must not read as "not installed".
            "docker": self.here.unwrap_or_else(docker_here),
            "compose_file": self.file,
            "services": self.rows().iter().map(|(s, c)| json!({ "service": s, "container": c.map(|c| c.json()) })).collect::<Vec<_>>(),
            "running": self.running(),
            "engine_running": self.engine,
            "error": self.error,
            "selected": self.selected,
            "window": self.shown(),
        })
    }

    /// `docker compose <action>` in the Run console.
    fn compose(&mut self, host: &mut dyn Host, action: &str, services: &[String]) -> Result<u64, String> {
        let file = self.compose_file(host).ok_or("no compose file in the open project (compose.yaml, docker-compose.yml…)")?;
        // Docker missing or stopped: say so, instead of a failed command in the console.
        if self.here.is_none() {
            self.here = Some(docker_here());
        }
        // Not asked here: `docker ps` can take seconds to give up on a stopped
        // engine (a named pipe on Windows) and this is the UI thread. Not known
        // yet (the project was opened a moment ago): the command runs, and says
        // itself that the engine is stopped — an agent's `up` was refused.
        if let Some(why) = not_ready(self.here, Some(self.engine.unwrap_or(true))) {
            return Err(why.into());
        }
        let cmd = crate::docker::compose_command(&file, action, services)?;
        let run = crate::module::services::run::task(host, &cmd)?;
        self.next += 1;
        self.tasks.insert(self.next, run);
        Ok(self.next)
    }

    fn window(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.shown_at = Some(Instant::now());
        let pal = crate::theme::palette();
        let mut run: Option<(&'static str, Vec<String>)> = None;
        ui.horizontal(|ui| {
            if let Some(f) = &self.file {
                ui.label(RichText::new(f.file_name().unwrap_or_default().to_string_lossy()).color(pal.muted));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let have = self.file.is_some();
                let ready = have && not_ready(self.here, self.engine).is_none();
                if chrome::icon_button(ui, Icon::Refresh, "Refresh", have).clicked() {
                    self.refresh(host, true);
                    self.logs_at = None;
                }
                if chrome::icon_button(ui, Icon::Stop, "Compose Down — stop and remove the stack's containers", ready).clicked() {
                    run = Some(("down", vec![]));
                }
                if chrome::icon_button(ui, Icon::Run, "Compose Up — build and start every service", ready).clicked() {
                    run = Some(("up", vec![]));
                }
            });
        });
        ui.separator();
        if self.file.is_none() {
            ui.label(RichText::new("This project has no compose file (compose.yaml, docker-compose.yml…).").color(pal.muted));
            return;
        }
        if self.here == Some(false) || self.engine == Some(false) {
            ui.label(RichText::new(not_ready(self.here, self.engine).unwrap_or_default()).color(pal.muted));
            if let Some(e) = self.error.as_ref().filter(|_| self.engine == Some(false)) {
                ui.label(RichText::new(e).color(pal.muted).small());
            }
            return;
        }
        if let Some(e) = &self.error {
            ui.label(RichText::new(e).color(pal.danger));
        }
        let rows: Vec<(String, Option<Container>)> = self.rows().into_iter().map(|(s, c)| (s, c.cloned())).collect();
        let list_w = (ui.available_width() * 0.38).clamp(200.0, 420.0);
        // The services left (resizable), the selected one's logs right.
        crate::theme::splitter_panel(ui, egui::Panel::left("docker-services-list").resizable(true).default_size(list_w).frame(egui::Frame::new()), |ui| {
            {
                egui::ScrollArea::vertical().id_salt("docker-services").auto_shrink([false, false]).show(ui, |ui| {
                    for (svc, c) in &rows {
                        let (color, state) = match c {
                            Some(c) if c.state == "running" && c.health == "unhealthy" => (pal.danger, "unhealthy".to_string()),
                            Some(c) if c.state == "running" => (pal.ok, if c.health.is_empty() { "running".into() } else { c.health.clone() }),
                            Some(c) if c.state == "exited" || c.state == "dead" => (pal.danger.gamma_multiply(0.8), c.status.clone()),
                            Some(c) => (pal.attention, c.state.clone()),
                            None => (pal.muted, "not created".into()),
                        };
                        let ports = c.as_ref().map(|c| c.ports.clone()).unwrap_or_default();
                        let selected = self.selected.as_ref() == Some(svc);
                        let text = if ports.is_empty() { format!("      {svc}") } else { format!("      {svc}    {ports}") };
                        let r = ui.add(egui::Button::selectable(selected, text).right_text("").min_size(egui::vec2(ui.available_width(), 22.0)));
                        ui.painter().circle_filled(egui::pos2(r.rect.left() + 10.0, r.rect.center().y), 4.0, color);
                        let r = r.on_hover_text(format!("{svc}: {state}{}", c.as_ref().map(|c| format!("\n{}\n{}", c.name, c.image)).unwrap_or_default()));
                        if r.clicked() {
                            self.selected = Some(svc.clone());
                            self.logs.clear();
                            self.logs_at = None;
                        }
                        r.context_menu(|ui| {
                            for (label, action) in [("Restart", "restart"), ("Stop", "stop"), ("Start", "start"), ("Rebuild and Start", "up")] {
                                if crate::module::nav_tree::plain(ui, label) {
                                    run = Some((action, vec![svc.clone()]));
                                    ui.close();
                                }
                            }
                        });
                    }
                });
            }
        });
        egui::CentralPanel::no_frame().show(ui, |ui| match &self.selected {
                None => {
                    ui.label(RichText::new("Select a service to see its logs.").color(pal.muted));
                }
                Some(svc) => {
                    ui.label(RichText::new(format!("{svc} — last {LOG_LINES} lines")).color(pal.muted));
                    egui::ScrollArea::both().id_salt("docker-logs").stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                        let text = if self.logs.is_empty() && self.logs_of.as_ref() != Some(svc) { "…" } else { self.logs.as_str() };
                        ui.add(egui::Label::new(RichText::new(text).monospace()).wrap_mode(egui::TextWrapMode::Extend).selectable(true));
                    });
                }
        });
        if let Some((action, services)) = run
            && let Err(e) = self.compose(host, action, &services)
        {
            host.set_status(&format!("docker compose {action}: {e}"));
        }
    }
}

fn compose_cmd(action: &str, label: &str) -> Command {
    Command::new("docker_compose", json!({ "action": action }), label).menu(Menu::Own("Docker"))
}

impl Module for Docker {
    fn id(&self) -> &'static str {
        ID
    }

    fn requires(&self) -> Vec<&'static str> {
        // Its commands run as tasks in the Run window.
        vec!["run"]
    }

    fn description(&self) -> &'static str {
        "Docker Compose: the project's services with their state, ports and logs; up, down, restart, stop… in the Run console."
    }

    fn commands(&self) -> Vec<Command> {
        // Compose actions need the project's compose file and a running Docker:
        // greyed otherwise (they used to do nothing, or fail on click while the
        // Services window looked fine). Show Services says why.
        let has = self.file.is_some() && not_ready(self.here, self.engine).is_none();
        vec![
            compose_cmd("up", "Compose Up").icon(Icon::Run).enabled(has),
            compose_cmd("up-no-build", "Compose Up Without Building").enabled(has),
            compose_cmd("down", "Compose Down").icon(Icon::Stop).enabled(has),
            compose_cmd("restart", "Restart Services").enabled(has),
            compose_cmd("stop", "Stop Services").enabled(has),
            compose_cmd("pull", "Pull Images").icon(Icon::Download).enabled(has),
            Command::new("docker_show", json!({}), "Show Services").icon(Icon::Container).menu(Menu::Own("Docker")),
        ]
    }

    fn status_items(&self, _host: &dyn Host) -> Vec<StatusItem> {
        if self.file.is_none() || not_ready(self.here, self.engine).is_some() || (self.services.is_empty() && self.containers.is_empty()) {
            return vec![];
        }
        let total = self.rows().len();
        vec![StatusItem {
            text: format!("{}/{} running", self.running(), total),
            icon: Some(Icon::Container),
            tip: "Docker Compose services running — click to show them".into(),
            command: Some(Command::new("docker_show", json!({}), "Show Services")),
        }]
    }

    fn tool_windows(&self) -> Vec<ToolWindow> {
        vec![ToolWindow { id: ID, side: Side::Bottom, icon: Icon::Container, tip: TIP.into(), order: 50 }]
    }

    fn tool_window_ui(&mut self, _id: &str, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.window(ui, host);
    }

    fn tool_window_opened(&mut self, _id: &str, host: &mut dyn Host) {
        self.shown_at = Some(Instant::now());
        self.refresh(host, true);
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        vec![
            McpTool {
                name: "docker_state",
                group: "docker",
                risk: Risk::Read,
                screen: false,
                description: "The docker module: whether docker is here, the project's compose file, its services with their container (state, health, ports, image) as last seen (refreshed every few seconds while the Services window shows), errors, and the service whose logs are shown.",
                params: json!({ "type": "object", "properties": {}, "required": [] }),
            },
            McpTool {
                name: "docker_ps",
                group: "docker",
                risk: Risk::Read,
                screen: false,
                description: "Containers of the project's compose stack (or all containers) with state, health and ports, asked from docker now.",
                params: json!({ "type": "object", "properties": { "all": { "type": "boolean", "description": "every container, not only this project's" } }, "required": [] }),
            },
            McpTool {
                name: "docker_compose",
                group: "docker",
                risk: Risk::Run,
                screen: false,
                description: "Run a docker compose action on the project's stack: up (build + start, detached), up-no-build, build, down, stop, start, restart, pull, ps. Optional services list. Runs in the Run console, waits for it to finish and returns its output tail.",
                params: json!({ "type": "object", "properties": {
                    "action": { "type": "string", "enum": ["up", "up-no-build", "build", "down", "stop", "start", "restart", "pull", "ps"] },
                    "services": { "type": "array", "items": { "type": "string" } },
                    "timeout_ms": { "type": "integer", "description": "default 900000" } }, "required": ["action"] }),
            },
            McpTool {
                name: "docker_logs",
                group: "docker",
                risk: Risk::Read,
                screen: false,
                description: "Recent logs of a compose service (or container name).",
                params: json!({ "type": "object", "properties": {
                    "service": { "type": "string" }, "tail": { "type": "integer", "description": "default 100" },
                    "since": { "type": "string", "description": "e.g. 2m, 2026-01-01T10:00:00" } }, "required": ["service"] }),
            },
            McpTool {
                name: "docker_show",
                group: "docker",
                risk: Risk::Read,
                screen: true,
                description: "Show the Services tool window, with a service's logs when `service` is given.",
                params: json!({ "type": "object", "properties": { "service": { "type": "string" } }, "required": [] }),
            },
        ]
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        let r = match tool {
            "docker_state" => {
                self.refresh(host, false);
                // Asked before the first look finished: the compose file's
                // services now (a file read), not an empty list.
                if self.services.is_empty()
                    && let Some(file) = self.file.clone()
                    && let Ok(s) = crate::docker::services(&file)
                {
                    self.services = s;
                }
                Ok(self.state_json())
            }
            "docker_ps" => {
                let file = self.compose_file(host);
                crate::docker::ps(if a["all"].as_bool() == Some(true) { None } else { file.as_deref() }).map(|l| json!({ "containers": l.iter().map(|c| Container::from_ps(c).json()).collect::<Vec<_>>() }))
            }
            "docker_compose" => {
                let services: Vec<String> = a["services"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect();
                let Some(action) = a["action"].as_str() else { return Some(McpReply::Done(Err("`action` is needed".into()))) };
                return Some(match self.compose(host, action, &services) {
                    Ok(token) => McpReply::Later { token, timeout: Duration::from_millis(a["timeout_ms"].as_u64().unwrap_or(900_000)) },
                    Err(e) => McpReply::Done(Err(e)),
                });
            }
            "docker_logs" => (|| {
                let svc = a["service"].as_str().ok_or("`service` is needed")?;
                let tail = a["tail"].as_u64().unwrap_or(100).clamp(1, 5000) as usize;
                let text = crate::docker::logs(self.compose_file(host).as_deref(), svc, tail, a["since"].as_str())?;
                Ok(json!({ "service": svc, "logs": text }))
            })(),
            "docker_show" => {
                if let Some(s) = a["service"].as_str() {
                    self.selected = Some(s.to_string());
                    self.logs.clear();
                    self.logs_at = None;
                }
                host.show_tool_window(ID);
                Ok(json!({ "shown": "Services" }))
            }
            _ => return None,
        };
        Some(McpReply::Done(r))
    }

    fn mcp_wait(&mut self, token: u64, host: &mut dyn Host) -> Option<Result<J, String>> {
        let run = self.tasks.get(&token)?;
        let end = crate::module::services::run::result(host, run)?;
        self.tasks.remove(&token);
        // The stack changed: look again now.
        self.refresh(host, true);
        self.logs_at = None;
        Some(Ok(json!({ "command": end.command, "success": end.success(), "exit_code": end.exit_code, "output_tail": end.tail(40) })))
    }

    fn poll(&mut self, host: &mut dyn Host) {
        self.take_refresh();
        self.take_logs();
        self.refresh(host, false);
        if self.shown() {
            self.fetch_logs(host);
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_and_rows() {
        let c = json!({ "Name": "shop-order-1", "Service": "order", "State": "running", "Health": "healthy", "Image": "shop-order",
                        "Publishers": [ { "PublishedPort": 18081, "TargetPort": 8080 }, { "PublishedPort": 18081, "TargetPort": 8080 }, { "PublishedPort": 0, "TargetPort": 5005 } ] });
        let c = Container::from_ps(&c);
        assert_eq!(c.ports, "18081→8080, 5005");
        let mut d = Docker { services: vec!["db".into(), "order".into()], ..Default::default() };
        d.containers = vec![c, Container { service: "old".into(), state: "exited".into(), ..Container::from_ps(&json!({})) }];
        let rows: Vec<_> = d.rows().into_iter().map(|(s, c)| (s, c.map(|c| c.state.clone()))).collect();
        assert_eq!(rows, [("db".to_string(), None), ("order".into(), Some("running".into())), ("old".into(), Some("exited".into()))]);
        assert_eq!(d.running(), 1);
    }
}
