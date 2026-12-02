//! Docker / Docker Compose integration, through the `docker` CLI.
//!
//! * **Understand the stack**: [`compose_model`] asks `docker compose config
//!   --format json` for the *normalised* compose model (all files, overrides
//!   and `.env` applied; ports and environment in canonical form) — no YAML
//!   parser needed, and exactly what Docker will run.
//! * **Debug what runs in containers**: [`jdwp_services`] finds services whose
//!   JVM starts with a JDWP agent (`-agentlib:jdwp=…address=*:5005` in
//!   `JAVA_TOOL_OPTIONS`, `JAVA_OPTS`, `JDK_JAVA_OPTIONS` or the command) and
//!   the host port that publishes it. kernway turns them into "Docker: <service>"
//!   attach configurations plus one compound "Docker: all services".
//! * **Drive it**: [`compose_command`] / [`logs_command`] build the commands the
//!   MCP tools and the UI run (`up -d --build`, `down`, `restart`, `logs`…);
//!   [`ps`] lists containers with their state and ports.
//!
//! The model is cached in `.kernway/project.json` (`"project"."compose"`)
//! together with the compose file's modification time, so opening the project
//! again is instant and `docker` is only asked when the file changed.

use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};

pub fn available() -> bool {
    crate::dap::providers::which(&["docker"], "KERNWAY_DOCKER").is_some()
}

fn docker() -> String {
    crate::dap::providers::which(&["docker"], "KERNWAY_DOCKER")
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "docker".into())
}

/// Normalised compose model (`services`, `networks`, …) of `file`.
pub fn compose_model(file: &Path) -> Result<J, String> {
    let dir = file.parent().unwrap_or(Path::new("."));
    let out = studio_sys::process::command(docker())
        .args(["compose", "-f"])
        .arg(file)
        .args(["config", "--format", "json"])
        .current_dir(dir)
        .output()
        .map_err(|e| format!("cannot run docker: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("unexpected `docker compose config` output: {e}"))
}

/// The JDWP port inside a JVM option string (`address=*:5005`, `address=5005`).
pub fn jdwp_port(opts: &str) -> Option<u16> {
    let i = opts.find("agentlib:jdwp")?;
    let rest = &opts[i..];
    let a = rest.find("address=")? + "address=".len();
    let addr: String = rest[a..].chars().take_while(|c| !c.is_whitespace() && *c != ',' && *c != '"').collect();
    addr.rsplit(':').next()?.parse().ok()
}

/// A compose service the debugger can attach to.
#[derive(Clone, Debug, PartialEq)]
pub struct JdwpService {
    pub service: String,
    /// Port published on the host.
    pub host_port: u16,
    /// Build context relative to the project (to pick its sources), if any.
    pub context: Option<String>,
}

pub fn jdwp_services(model: &J, root: &Path) -> Vec<JdwpService> {
    let mut out = vec![];
    for (name, svc) in model["services"].as_object().into_iter().flatten() {
        let mut texts: Vec<String> = svc["environment"].as_object().into_iter().flatten().filter_map(|(_, v)| v.as_str().map(String::from)).collect();
        for k in ["command", "entrypoint"] {
            if let Some(a) = svc[k].as_array() {
                texts.push(a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" "));
            }
        }
        let Some(port) = texts.iter().find_map(|t| jdwp_port(t)) else { continue };
        let host = svc["ports"].as_array().into_iter().flatten().find_map(|p| {
            let target = p["target"].as_u64()?;
            (target == port as u64).then(|| p["published"].as_str().and_then(|s| s.parse().ok()).or(p["published"].as_u64().map(|n| n as u16)))?
        });
        let Some(host_port) = host else { continue };
        let context = svc["build"]["context"].as_str().map(|c| {
            let p = Path::new(c);
            p.strip_prefix(root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| c.to_string())
        });
        out.push(JdwpService { service: name.clone(), host_port, context });
    }
    out.sort_by(|a, b| a.service.cmp(&b.service));
    out
}

/// Attach configurations for the JDWP-enabled services, plus a compound.
pub fn attach_configs(services: &[JdwpService]) -> Vec<J> {
    let mut v: Vec<J> = services
        .iter()
        .map(|s| {
            json!({ "name": format!("Docker: {}", s.service), "type": "java", "request": "attach",
                    "hostName": "localhost", "port": s.host_port, "sourceRoots": ["${workspaceFolder}"] })
        })
        .collect();
    if services.len() > 1 {
        v.push(json!({ "name": "Docker: all services", "type": "compound",
                       "configurations": services.iter().map(|s| format!("Docker: {}", s.service)).collect::<Vec<_>>() }));
    }
    v
}

fn mtime(p: &Path) -> u64 {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)
}

/// Compose model of the project, from the `.kernway` cache when the compose
/// file did not change (`cache` = previous `"project"."compose"` value).
pub fn cached_model(file: &Path, cache: Option<&J>) -> Option<J> {
    let m = mtime(file);
    if let Some(c) = cache
        && c["mtime"].as_u64() == Some(m)
        && c["file"].as_str() == Some(&file.display().to_string())
    {
        return Some(c["model"].clone());
    }
    compose_model(file).ok()
}

pub fn cache_entry(file: &Path, model: &J) -> J {
    json!({ "file": file, "mtime": mtime(file), "model": model })
}

// ---------------------------------------------------------------- commands (run as console tasks)

/// `docker compose` command for an action on some (or all) services.
pub fn compose_command(file: &Path, action: &str, services: &[String]) -> Result<String, String> {
    let base = format!("\"{}\" compose -f \"{}\"", docker(), file.display());
    let svc = services.iter().map(|s| format!(" {s}")).collect::<String>();
    Ok(match action {
        "up" => format!("{base} up -d --build{svc}"),
        "up-no-build" => format!("{base} up -d{svc}"),
        "build" => format!("{base} build{svc}"),
        "down" => format!("{base} down"),
        "stop" | "start" | "restart" | "pull" => format!("{base} {action}{svc}"),
        "ps" => format!("{base} ps"),
        other => return Err(format!("unknown compose action `{other}` (up, up-no-build, build, down, stop, start, restart, pull, ps)")),
    })
}

/// Containers (of the compose project when `file` is given) as JSON.
pub fn ps(file: Option<&Path>) -> Result<Vec<J>, String> {
    let mut c = studio_sys::process::command(docker());
    match file {
        Some(f) => {
            c.args(["compose", "-f"]).arg(f).args(["ps", "-a", "--format", "json"]);
            if let Some(d) = f.parent() {
                c.current_dir(d);
            }
        }
        None => {
            c.args(["ps", "-a", "--format", "{{json .}}"]);
        }
    }
    let out = c.output().map_err(|e| format!("cannot run docker: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    // Newer compose prints one JSON object per line, older ones a JSON array.
    if let Ok(J::Array(a)) = serde_json::from_str::<J>(text.trim()) {
        return Ok(a);
    }
    Ok(text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
}

/// Last lines of a service's (or container's) logs.
pub fn logs(file: Option<&Path>, service: &str, tail: usize, since: Option<&str>) -> Result<String, String> {
    let mut c = studio_sys::process::command(docker());
    match file {
        Some(f) => {
            c.args(["compose", "-f"]).arg(f).args(["logs", "--no-color", "--tail"]).arg(tail.to_string());
            if let Some(s) = since {
                c.args(["--since", s]);
            }
            c.arg(service);
            if let Some(d) = f.parent() {
                c.current_dir(d);
            }
        }
        None => {
            c.args(["logs", "--tail"]).arg(tail.to_string());
            if let Some(s) = since {
                c.args(["--since", s]);
            }
            c.arg(service);
        }
    }
    let out = c.output().map_err(|e| format!("cannot run docker: {e}"))?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    if !out.status.success() && s.trim().is_empty() {
        return Err(format!("docker logs failed ({})", out.status));
    }
    Ok(s)
}

/// The services a compose file defines, in its order (`docker compose config --services`).
pub fn services(file: &Path) -> Result<Vec<String>, String> {
    let out = studio_sys::process::command(docker())
        .args(["compose", "-f"])
        .arg(file)
        .args(["config", "--services"])
        .current_dir(file.parent().unwrap_or(Path::new(".")))
        .output()
        .map_err(|e| format!("cannot run docker: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
}

/// The project's compose file (compose.yaml, docker-compose.yml…) in `root`.
pub fn compose_file(root: &Path) -> Option<PathBuf> {
    ["compose.yaml", "compose.yml", "docker-compose.yml", "docker-compose.yaml"].iter().map(|f| root.join(f)).find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jdwp_detection() {
        assert_eq!(jdwp_port("-Xmx512m -agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005"), Some(5005));
        assert_eq!(jdwp_port("-agentlib:jdwp=transport=dt_socket,address=8787,server=y"), Some(8787));
        assert_eq!(jdwp_port("-Xmx1g"), None);
        let model = json!({ "services": {
            "order": { "environment": { "JAVA_TOOL_OPTIONS": "-agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005" },
                       "ports": [ { "target": 8080, "published": "18081" }, { "target": 5005, "published": "5103" } ],
                       "build": { "context": "/w/shop" } },
            "db": { "image": "postgres", "ports": [ { "target": 5432, "published": "5432" } ] },
            "pay": { "command": ["java", "-agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005", "-jar", "app.jar"],
                     "ports": [ { "target": 5005, "published": 5104 } ] }
        }});
        let s = jdwp_services(&model, Path::new("/w/shop"));
        assert_eq!(s, vec![
            JdwpService { service: "order".into(), host_port: 5103, context: Some("".into()) },
            JdwpService { service: "pay".into(), host_port: 5104, context: None },
        ]);
        let c = attach_configs(&s);
        assert_eq!(c[0]["name"], "Docker: order");
        assert_eq!(c[2]["type"], "compound");
        assert!(compose_command(Path::new("/w/compose.yaml"), "up", &["order".into()]).unwrap().ends_with("up -d --build order"));
        assert!(compose_command(Path::new("/w/compose.yaml"), "explode", &[]).is_err());
    }
}
