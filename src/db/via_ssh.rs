//! Database connections through an SSH host: the database sits behind a
//! server (a bastion, the app server) and is reached with a local forward
//! (`ssh -L 127.0.0.1:<any>:db-host:db-port`) on a login to that host.
//!
//! A connection names its Remote Host in `ssh` (`connections.json`, and the
//! form's "Through SSH host"); the db module asks the Remote Hosts module
//! for that host's login over the `ssh-hosts` service and puts it in
//! [`ConnConfig::ssh_login`] (in memory only). [`reachable`] turns the
//! connection into one to `127.0.0.1:<the tunnel's port>` — every way of
//! opening a database (the session, the simulator, backups) goes through it.
//! A tunnel is shared by every connection to the same database through the
//! same login, and opened again when its login is gone.

use super::ConnConfig;
use crate::ssh::{Conn, Event, Target, Tunnel, TunnelKind};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

/// (login, database host, database port) → the login and the tunnel's port.
type Open = HashMap<(String, String, u16), (Conn, u16)>;

fn tunnels() -> &'static Mutex<Open> {
    static T: std::sync::OnceLock<Mutex<Open>> = std::sync::OnceLock::new();
    T.get_or_init(Default::default)
}

/// The login still up (no Closed / Failed among its events).
fn alive(c: &Conn) -> bool {
    !c.events.try_iter().any(|e| matches!(e, Event::Closed(_) | Event::Failed(_)))
}

/// `cfg` as the database is reached: unchanged without `ssh`; else through
/// a local forward on the SSH host's login (opened now when needed).
pub fn reachable(cfg: &ConnConfig) -> Result<ConnConfig, String> {
    if cfg.ssh.trim().is_empty() {
        return Ok(cfg.clone());
    }
    let login = cfg.ssh_login.as_ref().ok_or_else(|| format!("{} connects through the SSH host {}, whose login is not known (open the project's settings, or add {} in Remote Hosts)", cfg.name, cfg.ssh, cfg.ssh))?;
    // Why the Remote Hosts module could not give it.
    if let Some(why) = login["error"].as_str() {
        return Err(format!("{}: SSH host {}: {why}", cfg.name, cfg.ssh));
    }
    let target = Target::from_json(login).ok_or_else(|| format!("the login of SSH host {} is not complete", cfg.ssh))?;
    let key = (format!("{}@{}:{}", target.user, target.host, target.port), cfg.host.clone(), cfg.port);
    let mut open = tunnels().lock().map_err(|_| "the SSH tunnels are unavailable".to_string())?;
    let port = match open.get(&key) {
        Some((c, port)) if alive(c) => *port,
        _ => {
            let conn = Conn::open_blocking(target, Duration::from_secs(20)).map_err(|e| format!("SSH host {}: {e}", cfg.ssh))?;
            let to = Tunnel { kind: TunnelKind::Local, bind: "127.0.0.1".into(), listen_port: 0, to_host: cfg.host.clone(), to_port: cfg.port, auto: false };
            let at = conn.forward_blocking(1, &to, Duration::from_secs(20)).map_err(|e| format!("SSH host {}: the tunnel to {}:{} did not open: {e}", cfg.ssh, cfg.host, cfg.port))?;
            let port: u16 = at.rsplit(':').next().and_then(|p| p.parse().ok()).ok_or_else(|| format!("the tunnel listens on {at}?"))?;
            open.insert(key, (conn, port));
            port
        }
    };
    let mut c = cfg.clone();
    c.host = "127.0.0.1".into();
    c.port = port;
    // Reached: opening it again does not tunnel twice.
    c.ssh.clear();
    c.ssh_login = None;
    Ok(c)
}
