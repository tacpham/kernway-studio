//! The SFTP file manager of a Remote Host (a centre tab): this computer on
//! the left, the server on the right, transfers under them; upload / download
//! with the buttons, by dragging between the panes or files from the desktop;
//! a server file opens in the editor, and saving it uploads it.

use super::Ssh;
use crate::chrome::{self, Icon};
use crate::menu_items::text_item;
use crate::module::{Host, TabId};
use crate::ssh::{FsCmd, FsHandle, FsReply, RemoteEntry, join};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Side {
    Local,
    Remote,
}

/// A row dragged from one pane to the other.
#[derive(Clone)]
struct Dragged {
    from: Side,
    names: Vec<String>,
    tab: u64,
}

#[derive(Clone, Debug)]
pub(super) struct LocalEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: u64,
}

pub(super) enum XState {
    Running,
    Done,
    Failed(String),
}

pub(super) struct Xfer {
    pub id: u64,
    pub label: String,
    pub up: bool,
    pub done: u64,
    pub total: Option<u64>,
    pub state: XState,
}

/// A question of the file manager (a dialog).
enum Ask {
    NewFolder(Side, String),
    NewFile(Side, String),
    /// The selected names, and the new names one per line.
    Rename(Side, Vec<String>, String),
    Delete(Side, Vec<String>),
}

pub(super) struct SftpTab {
    pub tab: TabId,
    pub host: String,
    pub id: u64,
    pub local_dir: PathBuf,
    pub local: Vec<LocalEntry>,
    /// Selected names (several with ⌘/Ctrl or ⇧), and the row a ⇧-click extends from.
    pub local_sel: Vec<String>,
    local_anchor: Option<String>,
    local_edit: String,
    pub remote_dir: String,
    pub remote: Vec<RemoteEntry>,
    pub remote_sel: Vec<String>,
    remote_anchor: Option<String>,
    remote_edit: String,
    /// The pane the keys and the bottom bar act on.
    pub active: Side,
    /// A listing / the home folder was asked and not answered yet.
    pub loading: bool,
    asked_home: bool,
    pub error: Option<String>,
    pub transfers: Vec<Xfer>,
    ask: Option<Ask>,
}

impl SftpTab {
    /// (tests) its folders, their names, the transfers' states.
    pub fn state_json(&self) -> J {
        let xs: Vec<String> = self
            .transfers
            .iter()
            .map(|x| match &x.state {
                XState::Running => "running".to_string(),
                XState::Done => "done".to_string(),
                XState::Failed(e) => format!("failed: {e}"),
            })
            .collect();
        json!({ "local_dir": self.local_dir, "local": self.local.iter().map(|e| &e.name).collect::<Vec<_>>(), "remote_dir": self.remote_dir, "remote": self.remote.iter().map(|e| &e.name).collect::<Vec<_>>(), "transfers": xs })
    }
}

/// Who waits for an answer of a host's file browser.
pub(super) enum Owner {
    Home(u64),
    List(u64),
    /// A change made from a tab: list again.
    Change(u64),
    /// Opening a server file in the editor.
    Open(String),
    /// Uploading an edited server file (its local copy).
    Save(PathBuf),
    /// An MCP tool's question.
    Tool(u64),
    /// An MCP sftp_open: open the file in the editor, then answer.
    ToolOpen(u64),
}

#[derive(Default)]
/// A save that found the server's file changed.
pub(super) struct Conflict {
    pub host: String,
    pub remote: String,
    pub local: PathBuf,
    pub server: Option<Vec<u8>>,
    /// Compare: the differences, server → this computer.
    pub diff: Option<String>,
}

#[derive(Default)]
pub(super) struct Files {
    /// Each host's file browser.
    pub handles: HashMap<String, FsHandle>,
    pub owners: HashMap<u64, Owner>,
    /// Transfer → the tab showing it (0: an MCP tool).
    pub xfers: HashMap<u64, u64>,
    next: u64,
    /// Local copies of server files open in the editor → (host, server path).
    pub remote_files: HashMap<PathBuf, (String, String)>,
    /// Each local copy's server contents (hash) when last read or written:
    /// a save checks the server still has them.
    pub bases: HashMap<PathBuf, u64>,
    /// Saves on their way: request → the hash of what is being written.
    pub saving: HashMap<u64, u64>,
    /// The server's file changed since it was opened: what to do?
    pub conflict: Option<Conflict>,
    /// MCP answers by id, and questions waiting for their host's login.
    pub replies: HashMap<u64, Result<J, String>>,
    pub queued: Vec<(u64, String, FsCmd)>,
    /// MCP transfers: their id → the tool call.
    pub tool_xfers: HashMap<u64, u64>,
}

fn list_local(dir: &Path) -> Result<Vec<LocalEntry>, String> {
    let mut v: Vec<LocalEntry> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|e| {
            let m = e.metadata().ok();
            LocalEntry {
                name: e.file_name().to_string_lossy().into_owned(),
                is_dir: m.as_ref().is_some_and(|m| m.is_dir()),
                size: m.as_ref().map(|m| m.len()).unwrap_or(0),
                mtime: m.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0),
            }
        })
        .collect();
    v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(v)
}

pub(super) fn human(n: u64) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1_048_575 => format!("{:.1} KB", n as f64 / 1024.0),
        1_048_576..=1_073_741_823 => format!("{:.1} MB", n as f64 / 1_048_576.0),
        _ => format!("{:.1} GB", n as f64 / 1_073_741_824.0),
    }
}

fn perms(mode: u32, dir: bool) -> String {
    let mut s = String::from(if dir { "d" } else { "-" });
    for shift in [6, 3, 0] {
        let b = (mode >> shift) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        s.push(if b & 1 != 0 { 'x' } else { '-' });
    }
    s
}

fn date(t: u64) -> String {
    if t == 0 {
        return String::new();
    }
    crate::git::short_date(&chrono_like(t))
}

/// Unix seconds → `2026-11-28T05:40:00+00:00` (UTC), for short_date.
fn chrono_like(t: u64) -> String {
    let days = (t / 86_400) as i64;
    let secs = t % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:00+00:00", if m <= 2 { y + 1 } else { y }, m, d, secs / 3600, (secs / 60) % 60)
}

fn parent_remote(p: &str) -> String {
    let t = p.trim_end_matches('/');
    match t.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => t[..i].to_string(),
    }
}

impl Ssh {
    fn fs_req(&mut self, owner: Owner) -> u64 {
        self.files.next += 1;
        let id = self.files.next;
        self.files.owners.insert(id, owner);
        id
    }

    /// The host's file browser, when it is logged in.
    fn fs_handle(&mut self, host: &str) -> Option<FsHandle> {
        if let Some(h) = self.files.handles.get(host) {
            return Some(h.clone());
        }
        let h = self.conn(host)?.files()?;
        self.files.handles.insert(host.to_string(), h.clone());
        Some(h)
    }

    fn sftp_tab_mut(&mut self, id: u64) -> Option<&mut SftpTab> {
        self.sftps.iter_mut().find(|t| t.id == id)
    }

    fn sftp_tab(&self, id: u64) -> Option<&SftpTab> {
        self.sftps.iter().find(|t| t.id == id)
    }

    /// Open the file manager of a host (logging in first when needed).
    pub(super) fn sftp_open(&mut self, name: &str, host: &mut dyn Host) -> Option<u64> {
        self.reload(host, false);
        self.hosts.iter().find(|h| h.name == name)?;
        self.selected = Some(name.to_string());
        if let Some(t) = self.sftps.iter().find(|t| t.host == name) {
            host.focus_tab(t.tab);
            return Some(t.id);
        }
        let id = self.next_id();
        // The project folder; in a quick session (a temporary folder) the home folder.
        let local_dir = host.project_root().filter(|_| !host.in_quick_session()).unwrap_or_else(|| crate::ssh::expand_home("~/"));
        let local = list_local(&local_dir).unwrap_or_default();
        let tab = host.open_module_tab(super::ID);
        self.sftps.push(SftpTab {
            tab,
            host: name.to_string(),
            id,
            local_edit: local_dir.display().to_string(),
            local_dir,
            local,
            local_sel: vec![],
            local_anchor: None,
            remote_dir: String::new(),
            remote: vec![],
            remote_sel: vec![],
            remote_anchor: None,
            active: Side::Remote,
            remote_edit: String::new(),
            loading: false,
            asked_home: false,
            error: None,
            transfers: vec![],
            ask: None,
        });
        self.connect(name, host);
        Some(id)
    }

    fn sftp_send(&mut self, host: &str, cmd: FsCmd) -> bool {
        match self.fs_handle(host) {
            Some(h) => h.send(cmd),
            None => false,
        }
    }

    fn sftp_list(&mut self, tab: u64, host: &str, path: &str) {
        let req = self.fs_req(Owner::List(tab));
        if let Some(t) = self.sftp_tab_mut(tab) {
            t.loading = true;
            t.error = None;
        }
        self.sftp_send(host, FsCmd::List { req, path: path.to_string() });
    }

    /// An answer of a host's file browser.
    pub(super) fn sftp_reply(&mut self, name: &str, r: FsReply, host: &mut dyn Host) {
        let owner = match &r {
            FsReply::Home { req, .. } | FsReply::Listed { req, .. } | FsReply::Done { req } | FsReply::Data { req, .. } | FsReply::Failed { req, .. } | FsReply::Conflict { req, .. } => self.files.owners.remove(req),
            _ => None,
        };
        match (r, owner) {
            (FsReply::Home { path, .. }, Some(Owner::Home(tab))) => self.sftp_list(tab, name, &path),
            (FsReply::Listed { path, entries, .. }, Some(Owner::List(tab))) => {
                if let Some(t) = self.sftp_tab_mut(tab) {
                    t.loading = false;
                    t.remote_edit = path.clone();
                    t.remote_dir = path;
                    t.remote = entries;
                    let names: Vec<String> = t.remote.iter().map(|e| e.name.clone()).collect();
                    t.remote_sel.retain(|s| names.contains(s));
                }
            }
            (FsReply::Done { .. }, Some(Owner::Change(tab))) => {
                let dir = self.sftp_tab(tab).map(|t| t.remote_dir.clone()).unwrap_or_default();
                self.sftp_list(tab, name, &dir);
            }
            (FsReply::Data { path, data, .. }, Some(Owner::Open(_))) => self.sftp_opened(name, &path, &data, host),
            (FsReply::Done { req }, Some(Owner::Save(local))) => {
                let remote = self.files.remote_files.get(&local).map(|r| r.1.clone()).unwrap_or_default();
                if let Some(h) = self.files.saving.remove(&req) {
                    self.files.bases.insert(local.clone(), h);
                }
                host.set_status(&format!("Uploaded to {name}:{remote}"));
            }
            (FsReply::Conflict { req, path, server }, Some(Owner::Save(local))) => {
                self.files.saving.remove(&req);
                host.set_status(&format!("Not uploaded: {name}:{path} changed on the server since you opened it"));
                self.files.conflict = Some(Conflict { host: name.to_string(), remote: path, local, server, diff: None });
            }
            (FsReply::Failed { error, .. }, Some(Owner::Save(local))) => {
                host.set_status(&format!("Upload of {} failed: {error} (kept on this computer: {})", local.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), local.display()));
            }
            (FsReply::Failed { error, .. }, Some(Owner::Home(tab) | Owner::List(tab) | Owner::Change(tab))) => {
                if let Some(t) = self.sftp_tab_mut(tab) {
                    t.loading = false;
                    t.error = Some(error);
                }
            }
            (FsReply::Failed { error, .. }, Some(Owner::Open(p))) => host.set_status(&format!("Cannot open {name}:{p}: {error}")),
            (FsReply::Data { path, data, .. }, Some(Owner::ToolOpen(id))) => {
                self.sftp_opened(name, &path, &data, host);
                let local = remote_copy(name, &path).map(|p| p.canonicalize().unwrap_or(p));
                self.files.replies.insert(id, Ok(json!({ "opened": format!("{name}:{path}"), "local_copy": local, "bytes": data.len(), "note": "saving the tab uploads it to the server" })));
            }
            (FsReply::Failed { error, .. }, Some(Owner::ToolOpen(id))) => {
                self.files.replies.insert(id, Err(error));
            }
            (r, Some(Owner::Tool(id))) => {
                let v = match r {
                    FsReply::Listed { path, entries, .. } => Ok(json!({ "path": path, "entries": entries.iter().map(|e| json!({ "name": e.name, "dir": e.is_dir, "size": e.size, "modified": chrono_like(e.mtime), "mode": format!("{:o}", e.mode) })).collect::<Vec<_>>() })),
                    FsReply::Home { path, .. } => Ok(json!({ "path": path })),
                    FsReply::Done { .. } => Ok(json!({ "done": true })),
                    FsReply::Data { path, data, .. } => Ok(json!({ "path": path, "bytes": data.len() })),
                    FsReply::Failed { error, .. } => Err(error),
                    _ => Err("unexpected answer".into()),
                };
                self.files.replies.insert(id, v);
            }
            (FsReply::Progress { xfer, done, total }, _) => {
                if let Some(x) = self.sftp_xfer(xfer) {
                    x.done = done;
                    x.total = total.or(x.total);
                }
            }
            (FsReply::XferDone { xfer, bytes }, _) => {
                if let Some(call) = self.files.tool_xfers.remove(&xfer) {
                    self.files.replies.insert(call, Ok(json!({ "bytes": bytes })));
                }
                let mut refresh = None;
                if let Some(x) = self.sftp_xfer(xfer) {
                    x.done = bytes.max(x.done);
                    x.total = Some(bytes.max(x.total.unwrap_or(0)));
                    x.state = XState::Done;
                    refresh = Some(x.up);
                }
                let tab = self.files.xfers.get(&xfer).copied().unwrap_or(0);
                match refresh {
                    Some(true) => {
                        let dir = self.sftp_tab(tab).map(|t| t.remote_dir.clone()).unwrap_or_default();
                        self.sftp_list(tab, name, &dir);
                    }
                    Some(false) => {
                        if let Some(t) = self.sftp_tab_mut(tab) {
                            t.local = list_local(&t.local_dir).unwrap_or_default();
                        }
                    }
                    None => {}
                }
            }
            (FsReply::XferFailed { xfer, error }, _) => {
                if let Some(call) = self.files.tool_xfers.remove(&xfer) {
                    self.files.replies.insert(call, Err(error.clone()));
                }
                if let Some(x) = self.sftp_xfer(xfer) {
                    x.state = XState::Failed(error);
                }
            }
            (FsReply::Unavailable(e), _) => {
                self.files.handles.remove(name);
                for t in self.sftps.iter_mut().filter(|t| t.host == name) {
                    t.loading = false;
                    t.error = Some(format!("SFTP is not available on this server: {e}"));
                }
            }
            _ => {}
        }
    }

    fn sftp_xfer(&mut self, xfer: u64) -> Option<&mut Xfer> {
        let tab = *self.files.xfers.get(&xfer)?;
        self.sftp_tab_mut(tab)?.transfers.iter_mut().find(|x| x.id == xfer)
    }

    /// A transfer from a tab (`up`: this computer → the server).
    fn sftp_transfer(&mut self, tab: u64, up: bool, name: &str) {
        let Some(t) = self.sftp_tab(tab) else { return };
        let host = t.host.clone();
        let (local, remote, dir) = if up {
            let p = t.local_dir.join(name);
            let dir = p.is_dir();
            (p, join(&t.remote_dir, name), dir)
        } else {
            let dir = t.remote.iter().find(|e| e.name == name).is_some_and(|e| e.is_dir);
            (t.local_dir.join(name), join(&t.remote_dir, name), dir)
        };
        if t.remote_dir.is_empty() {
            return;
        }
        self.files.next += 1;
        let xfer = self.files.next;
        self.files.xfers.insert(xfer, tab);
        let label = if up { format!("{name} → {host}:{remote}") } else { format!("{host}:{remote} → {}", local.display()) };
        let cmd = if up { FsCmd::Upload { xfer, local, remote, dir } } else { FsCmd::Download { xfer, remote, local, dir } };
        let ok = self.sftp_send(&host, cmd);
        if let Some(t) = self.sftp_tab_mut(tab) {
            t.transfers.push(Xfer { id: xfer, label, up, done: 0, total: None, state: if ok { XState::Running } else { XState::Failed("not connected".into()) } });
        }
    }

    /// Upload files from elsewhere (dropped from the desktop) into the server folder.
    fn sftp_upload_paths(&mut self, tab: u64, paths: Vec<PathBuf>) {
        for p in paths {
            let Some(t) = self.sftp_tab_mut(tab) else { return };
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let (host, remote, dir) = (t.host.clone(), join(&t.remote_dir, &name), p.is_dir());
            self.files.next += 1;
            let xfer = self.files.next;
            self.files.xfers.insert(xfer, tab);
            let ok = self.sftp_send(&host, FsCmd::Upload { xfer, local: p.clone(), remote: remote.clone(), dir });
            if let Some(t) = self.sftp_tab_mut(tab) {
                t.transfers.push(Xfer { id: xfer, label: format!("{} → {host}:{remote}", p.display()), up: true, done: 0, total: None, state: if ok { XState::Running } else { XState::Failed("not connected".into()) } });
            }
        }
    }

    // ------------------------------------------------- server files in the editor

    /// Open a server file in the editor (read through SFTP).
    fn sftp_edit(&mut self, name: &str, path: &str, host: &mut dyn Host) {
        let req = self.fs_req(Owner::Open(path.to_string()));
        if !self.sftp_send(name, FsCmd::Read { req, path: path.to_string() }) {
            host.set_status(&format!("{name} is not connected"));
        }
    }

    fn sftp_opened(&mut self, name: &str, path: &str, data: &[u8], host: &mut dyn Host) {
        let Some(local) = remote_copy(name, path) else { return };
        if let Some(d) = local.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Err(e) = std::fs::write(&local, data) {
            host.set_status(&format!("{}: {e}", local.display()));
            return;
        }
        let local = local.canonicalize().unwrap_or(local);
        // An open copy without edits follows the server's file.
        host.reload_open_files();
        self.files.remote_files.insert(local.clone(), (name.to_string(), path.to_string()));
        self.files.bases.insert(local.clone(), crate::ssh::content_hash(data));
        if let Some(t) = host.open_file(&local) {
            host.focus_tab(t);
            host.set_status(&format!("Opened {name}:{path} — saving uploads it"));
        }
    }

    /// After a save: a server file's copy goes back to the server.
    pub(super) fn sftp_saved(&mut self, local: &Path, host: &mut dyn Host) {
        let local = local.canonicalize().unwrap_or_else(|_| local.to_path_buf());
        let Some((name, remote)) = self.files.remote_files.get(&local).cloned() else { return };
        let Ok(data) = std::fs::read(&local) else { return };
        self.sftp_upload_copy(&name, &remote, &local, data, true, host);
    }

    /// Upload a local copy; `check`: only if the server still has what was read.
    fn sftp_upload_copy(&mut self, name: &str, remote: &str, local: &Path, data: Vec<u8>, check: bool, host: &mut dyn Host) {
        let (name, remote, local) = (name.to_string(), remote.to_string(), local.to_path_buf());
        let req = self.fs_req(Owner::Save(local.clone()));
        self.files.saving.insert(req, crate::ssh::content_hash(&data));
        let cmd = match self.files.bases.get(&local) {
            Some(&expect) if check => FsCmd::WriteIf { req, path: remote.clone(), data, expect },
            _ => FsCmd::Write { req, path: remote.clone(), data },
        };
        if !self.sftp_send(&name, cmd) {
            self.files.owners.remove(&req);
            host.set_status(&format!("{name} is not connected: the change is kept on this computer ({}); connect and save again to upload it", local.display()));
        }
    }

    /// The server's file changed since it was opened (IntelliJ's question).
    pub(super) fn sftp_conflict_dialog(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some(mut c) = self.files.conflict.take() else { return };
        let pal = palette();
        let name = c.remote.rsplit('/').next().unwrap_or(&c.remote).to_string();
        let gone = c.server.is_none();
        let size = if c.diff.is_some() { crate::dialog::Size::Large } else { crate::dialog::Size::Small };
        let out = crate::dialog::show(
            ctx,
            "sftp-conflict",
            "File Changed on the Server",
            size,
            &[("Cancel", crate::dialog::Role::Normal), ("Use Server's Version", crate::dialog::Role::Normal), ("Compare", crate::dialog::Role::Normal), ("Overwrite", crate::dialog::Role::Primary)],
            &[true, !gone, !gone && c.diff.is_none(), true],
            |_| {},
            |ui| {
                if gone {
                    ui.label(format!("{name} was deleted on {} since you opened it.", c.host));
                } else {
                    ui.label(format!("{name} was changed on {} since you opened it — by someone else, or another program.", c.host));
                }
                ui.label(RichText::new(format!("{}:{}", c.host, c.remote)).monospace().color(pal.muted));
                ui.label(RichText::new("Overwrite replaces it with your version; Use Server's Version puts theirs in the editor (yours stays in Local History).").small().color(pal.muted));
                if let Some(d) = &c.diff {
                    ui.add_space(6.0);
                    ui.label(RichText::new("Server's version → yours").strong());
                    egui::ScrollArea::vertical().max_height(360.0).id_salt("sftp-conflict-diff").show(ui, |ui| crate::chrome::diff_view(ui, d));
                }
            },
        );
        match out {
            crate::dialog::Outcome::Clicked(0) | crate::dialog::Outcome::Closed => {
                host.set_status(&format!("Not uploaded: your version of {name} is kept on this computer ({})", c.local.display()));
            }
            crate::dialog::Outcome::Clicked(1) => {
                let server = c.server.clone().unwrap_or_default();
                // Yours stays in Local History.
                host.history_checkpoint(std::slice::from_ref(&c.local), "Before the server's version (SFTP)");
                if std::fs::write(&c.local, &server).is_ok() {
                    self.files.bases.insert(c.local.clone(), crate::ssh::content_hash(&server));
                    host.reload_open_files();
                    host.set_status(&format!("{name}: the server's version is in the editor"));
                }
            }
            crate::dialog::Outcome::Clicked(2) => {
                let mine = std::fs::read(&c.local).unwrap_or_default();
                c.diff = Some(crate::history::unified(&name, c.server.as_deref().unwrap_or_default(), &mine).unwrap_or_else(|e| e));
                self.files.conflict = Some(c);
            }
            crate::dialog::Outcome::Clicked(3) => {
                let data = std::fs::read(&c.local).unwrap_or_default();
                self.sftp_upload_copy(&c.host, &c.remote, &c.local, data, false, host);
            }
            _ => self.files.conflict = Some(c),
        }
    }

    // ------------------------------------------------------------- the tab

    pub(super) fn sftp_tab_ui(&mut self, i: usize, ui: &mut egui::Ui, host: &mut dyn Host) {
        let tab_id = self.sftps[i].id;
        let name = self.sftps[i].host.clone();
        let connected = self.connected(&name);
        // Logged in: the home folder first.
        if connected && !self.sftps[i].asked_home {
            self.sftps[i].asked_home = true;
            let req = self.fs_req(Owner::Home(tab_id));
            if let Some(t) = self.sftp_tab_mut(tab_id) {
                t.loading = true;
            }
            self.sftp_send(&name, FsCmd::Home { req });
        }
        let pal = palette();
        let address = self.address(&name);
        let mut act: Vec<Act> = vec![];
        let t = &mut self.sftps[i];
        // One thin line: who, and what went wrong.
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.label(RichText::new(&address).strong());
            ui.label(RichText::new(if connected { "connected" } else { "not connected" }).small().color(pal.muted));
            if !connected && ui.small_button("Connect").clicked() {
                act.push(Act::Connect);
            }
            if let Some(e) = &t.error {
                ui.colored_label(pal.danger, e);
            }
        });
        let full = ui.available_rect_before_wrap();
        let bar_h = 30.0;
        let xfers_h = if t.transfers.is_empty() { 0.0 } else { (t.transfers.len().min(4) as f32) * 22.0 + 28.0 };
        let panes = egui::Rect::from_min_max(full.min, egui::pos2(full.max.x, full.max.y - xfers_h - bar_h));
        let mid = 40.0;
        let w = (panes.width() - mid) / 2.0;
        let left = egui::Rect::from_min_size(panes.min, egui::vec2(w, panes.height()));
        let middle = egui::Rect::from_min_size(egui::pos2(left.max.x, panes.min.y), egui::vec2(mid, panes.height()));
        let right = egui::Rect::from_min_size(egui::pos2(middle.max.x, panes.min.y), egui::vec2(w, panes.height()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| pane(ui, t, Side::Local, &mut act));
        ui.scope_builder(egui::UiBuilder::new().max_rect(middle), |ui| {
            ui.add_space(panes.height() / 2.0 - 30.0);
            ui.vertical_centered(|ui| {
                let up = t.local_sel.len();
                if chrome::framed_icon_button(ui, Icon::ArrowRight, &format!("Upload {} to the server folder (F5)", count(up)), up > 0 && !t.remote_dir.is_empty()).clicked() {
                    act.push(Act::Transfer(Side::Local, t.local_sel.clone()));
                }
                ui.add_space(8.0);
                let down = t.remote_sel.len();
                if chrome::framed_icon_button(ui, Icon::ArrowLeft, &format!("Download {} to this computer's folder (F5)", count(down)), down > 0).clicked() {
                    act.push(Act::Transfer(Side::Remote, t.remote_sel.clone()));
                }
            });
        });
        ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| pane(ui, t, Side::Remote, &mut act));
        // Files dropped from the desktop onto the server pane: uploaded.
        let dropped: Vec<PathBuf> = ui.input(|inp| inp.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() && ui.input(|inp| inp.pointer.hover_pos()).is_some_and(|p| right.contains(p)) {
            act.push(Act::UploadPaths(dropped));
        }
        // The command bar (a commander's function keys), on the active pane.
        let bar = egui::Rect::from_min_max(egui::pos2(full.min.x, panes.max.y), egui::pos2(full.max.x, panes.max.y + bar_h));
        ui.scope_builder(egui::UiBuilder::new().max_rect(bar), |ui| {
            ui.separator();
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                let (sel, side) = (t.sel(t.active).to_vec(), t.active);
                let one_file = sel.len() == 1 && !t.is_dir(side, &sel[0]);
                let any = !sel.is_empty();
                let other = if side == Side::Local { "→ server" } else { "← this computer" };
                for (label, enabled, a) in [
                    ("F3 Open", sel.len() == 1, Act::Open(side, sel.first().cloned().unwrap_or_default())),
                    ("F4 Edit", one_file, Act::Open(side, sel.first().cloned().unwrap_or_default())),
                    (if side == Side::Local { "F5 Upload" } else { "F5 Download" }, any, Act::Transfer(side, sel.clone())),
                    ("F6 Rename", any, Act::Ask(rename_ask(side, &sel))),
                    ("F7 New Folder", true, Act::Ask(Ask::NewFolder(side, String::new()))),
                    ("⇧F4 New File", true, Act::Ask(Ask::NewFile(side, String::new()))),
                    ("F8 Delete", any, Act::Ask(Ask::Delete(side, sel.clone()))),
                ] {
                    let tip = if label.starts_with("F5") { format!("Copy {} {other}", count(sel.len())) } else { label.to_string() };
                    if ui.add_enabled(enabled, egui::Button::new(label).small()).on_hover_text(tip).clicked() {
                        act.push(a);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let size: u64 = sel.iter().filter_map(|n| t.size_of(side, n)).sum();
                    let where_ = if side == Side::Local { "this computer" } else { "server" };
                    let txt = if sel.is_empty() { format!("{where_}: nothing selected") } else { format!("{where_}: {} selected · {}", sel.len(), human(size)) };
                    ui.label(RichText::new(txt).small().color(pal.muted));
                });
            });
        });
        // The keys of a commander (when no text field has the keyboard).
        if !ui.ctx().egui_wants_keyboard_input() && ui.ctx().memory(|m| m.focused().is_none()) {
            act.extend(keys(ui, t));
        }
        if !t.transfers.is_empty() {
            let r = egui::Rect::from_min_max(egui::pos2(full.min.x, bar.max.y), full.max);
            ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Transfers").strong());
                    if ui.small_button("Clear finished").clicked() {
                        t.transfers.retain(|x| matches!(x.state, XState::Running));
                    }
                });
                egui::ScrollArea::vertical().id_salt("xfers").show(ui, |ui| {
                    for x in t.transfers.iter().rev() {
                        ui.horizontal(|ui| {
                            let fg = ui.visuals().text_color();
                            chrome::icon(ui, if x.up { Icon::ArrowUp } else { Icon::ArrowDown }, fg, 13.0, if x.up { "upload" } else { "download" });
                            let frac = x.total.filter(|t| *t > 0).map(|t| x.done as f32 / t as f32);
                            match &x.state {
                                XState::Running => {
                                    ui.add(egui::ProgressBar::new(frac.unwrap_or(0.0)).desired_width(160.0).text(match x.total {
                                        Some(t) => format!("{} / {}", human(x.done), human(t)),
                                        None => human(x.done),
                                    }));
                                    if ui.small_button("Cancel").clicked() {
                                        act.push(Act::Cancel(x.id));
                                    }
                                }
                                XState::Done => {
                                    ui.label(RichText::new(format!("done · {}", human(x.done))).color(egui::Color32::from_rgb(0x59, 0xA8, 0x69)));
                                }
                                XState::Failed(e) => {
                                    ui.label(RichText::new(e).color(pal.danger));
                                }
                            }
                            ui.label(RichText::new(&x.label).small().color(pal.muted));
                        });
                    }
                });
            });
        }
        self.sftp_dialogs(ui.ctx(), tab_id);
        for a in act {
            self.sftp_act(tab_id, &name, a, host);
        }
    }

    fn sftp_act(&mut self, tab: u64, name: &str, a: Act, host: &mut dyn Host) {
        match a {
            Act::Connect => self.connect(name, host),
            Act::Transfer(from, names) => {
                for n in names {
                    self.sftp_transfer(tab, from == Side::Local, &n);
                }
            }
            Act::UploadPaths(p) => self.sftp_upload_paths(tab, p),
            Act::Cancel(x) => {
                self.sftp_send(name, FsCmd::Cancel { xfer: x });
            }
            Act::Cd(Side::Local, p) => {
                if let Some(t) = self.sftp_tab_mut(tab) {
                    let p = PathBuf::from(p);
                    match list_local(&p) {
                        Ok(v) => {
                            t.local = v;
                            t.local_edit = p.display().to_string();
                            t.local_dir = p;
                            t.local_sel.clear();
                            t.error = None;
                        }
                        Err(e) => t.error = Some(e),
                    }
                }
            }
            Act::Cd(Side::Remote, p) => {
                if let Some(t) = self.sftp_tab_mut(tab) {
                    t.remote_sel.clear();
                }
                self.sftp_list(tab, name, &p);
            }
            Act::Refresh(side) => {
                let Some(t) = self.sftp_tab_mut(tab) else { return };
                match side {
                    Side::Local => t.local = list_local(&t.local_dir).unwrap_or_default(),
                    Side::Remote => {
                        let d = t.remote_dir.clone();
                        self.sftp_list(tab, name, &d);
                    }
                }
            }
            // A folder opens in its pane; a file in the editor (a server file: a copy, saved back).
            Act::Open(side, file) => {
                let Some(t) = self.sftp_tab(tab) else { return };
                let dir = t.is_dir(side, &file);
                match side {
                    Side::Local => {
                        let p = t.local_dir.join(&file);
                        if dir {
                            self.sftp_act(tab, name, Act::Cd(Side::Local, p.display().to_string()), host);
                        } else if let Some(id) = host.open_file(&p) {
                            host.focus_tab(id);
                        }
                    }
                    Side::Remote => {
                        let p = join(&t.remote_dir, &file);
                        if dir {
                            self.sftp_act(tab, name, Act::Cd(Side::Remote, p), host);
                        } else {
                            self.sftp_edit(name, &p, host);
                        }
                    }
                }
            }
            Act::CopyPaths(side, names) => {
                let Some(t) = self.sftp_tab(tab) else { return };
                let paths: Vec<String> = names
                    .iter()
                    .map(|n| match side {
                        Side::Local => t.local_dir.join(n).display().to_string(),
                        Side::Remote => format!("{name}:{}", join(&t.remote_dir, n)),
                    })
                    .collect();
                host.ctx().copy_text(paths.join("\n"));
                host.set_status(&format!("Copied {}", count(paths.len())));
            }
            Act::Ask(q) => {
                if let Some(t) = self.sftp_tab_mut(tab) {
                    t.ask = Some(q);
                }
            }
        }
    }

    fn sftp_dialogs(&mut self, ctx: &egui::Context, tab: u64) {
        use crate::dialog::{self, Outcome, Role, Size};
        let Some(t) = self.sftp_tab_mut(tab) else { return };
        let Some(mut q) = t.ask.take() else { return };
        let pal = palette();
        let where_ = |s: &Side| if *s == Side::Remote { " on the server" } else { "" };
        let (title, button) = match &q {
            Ask::NewFolder(..) => ("New Folder", "Create"),
            Ask::NewFile(..) => ("New File", "Create"),
            Ask::Rename(..) => ("Rename", "Rename"),
            Ask::Delete(..) => ("Delete", "Delete"),
        };
        let out = dialog::show(ctx, "sftp-ask", title, Size::Small, &[("Cancel", Role::Normal), (button, Role::Primary)], &[true, true], |_| {}, |ui| match &mut q {
            Ask::NewFolder(side, name) | Ask::NewFile(side, name) => {
                ui.label(format!("Name{}:", where_(side)));
                let r = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                r.request_focus();
            }
            Ask::Rename(side, old, new) if old.len() == 1 => {
                ui.label(format!("New name of {}{}:", old[0], where_(side)));
                let r = ui.add(egui::TextEdit::singleline(new).desired_width(f32::INFINITY));
                r.request_focus();
            }
            Ask::Rename(side, old, new) => {
                ui.label(format!("New names of {} items{}, one per line, in this order:", old.len(), where_(side)));
                let r = ui.add(egui::TextEdit::multiline(new).code_editor().desired_rows(old.len().min(12)).desired_width(f32::INFINITY));
                r.request_focus();
            }
            Ask::Delete(side, names) => {
                if names.len() == 1 {
                    ui.label(format!("Delete {}{}?", names[0], where_(side)));
                } else {
                    ui.label(format!("Delete {} items{}?", names.len(), where_(side)));
                    ui.label(RichText::new(names.iter().take(8).cloned().collect::<Vec<_>>().join(", ") + if names.len() > 8 { ", …" } else { "" }).small().color(pal.muted));
                }
                ui.label(RichText::new("Folders are deleted with everything in them. This cannot be undone.").color(pal.danger));
            }
        });
        let multi = matches!(&q, Ask::Rename(_, old, _) if old.len() > 1);
        let enter = ctx.input(|i| i.key_pressed(egui::Key::Enter)) && !matches!(q, Ask::Delete(..)) && !multi;
        match out {
            Outcome::Clicked(1) => self.sftp_apply(tab, q),
            Outcome::None if enter => self.sftp_apply(tab, q),
            Outcome::None => {
                if let Some(t) = self.sftp_tab_mut(tab) {
                    t.ask = Some(q);
                }
            }
            _ => {}
        }
    }

    fn sftp_apply(&mut self, tab: u64, q: Ask) {
        let Some(t) = self.sftp_tab(tab) else { return };
        let (host, rdir, ldir) = (t.host.clone(), t.remote_dir.clone(), t.local_dir.clone());
        let mut remote: Vec<FsCmd> = vec![];
        let mut local: Vec<std::io::Result<()>> = vec![];
        match q {
            Ask::NewFolder(_, name) | Ask::NewFile(_, name) if name.trim().is_empty() => return,
            Ask::NewFolder(Side::Remote, name) => remote.push(FsCmd::Mkdir { req: 0, path: join(&rdir, name.trim()) }),
            Ask::NewFile(Side::Remote, name) => remote.push(FsCmd::Write { req: 0, path: join(&rdir, name.trim()), data: vec![] }),
            Ask::NewFolder(Side::Local, name) => local.push(std::fs::create_dir_all(ldir.join(name.trim()))),
            Ask::NewFile(Side::Local, name) => local.push(std::fs::OpenOptions::new().write(true).create_new(true).open(ldir.join(name.trim())).map(|_| ())),
            Ask::Rename(side, old, new) => {
                for (o, n) in old.iter().zip(new.lines().map(str::trim)) {
                    if n.is_empty() || n == o {
                        continue;
                    }
                    match side {
                        Side::Remote => remote.push(FsCmd::Rename { req: 0, from: join(&rdir, o), to: join(&rdir, n) }),
                        Side::Local => local.push(std::fs::rename(ldir.join(o), ldir.join(n))),
                    }
                }
            }
            Ask::Delete(side, names) => {
                for n in names {
                    match side {
                        Side::Remote => remote.push(FsCmd::Remove { req: 0, path: join(&rdir, &n) }),
                        Side::Local => {
                            let p = ldir.join(&n);
                            local.push(if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) });
                        }
                    }
                }
            }
        }
        // Each server change lists the folder again when it is done.
        for mut c in remote {
            let req = self.fs_req(Owner::Change(tab));
            match &mut c {
                FsCmd::Mkdir { req: r, .. } | FsCmd::Write { req: r, .. } | FsCmd::Rename { req: r, .. } | FsCmd::Remove { req: r, .. } => *r = req,
                _ => {}
            }
            self.sftp_send(&host, c);
        }
        if !local.is_empty() {
            let err = local.into_iter().filter_map(|r| r.err()).map(|e| e.to_string()).next();
            if let Some(t) = self.sftp_tab_mut(tab) {
                t.error = err;
                t.local = list_local(&t.local_dir).unwrap_or_default();
                let names: Vec<String> = t.local.iter().map(|e| e.name.clone()).collect();
                t.local_sel.retain(|s| names.contains(s));
            }
        }
    }

    /// Show folders (and a selection) in a file manager tab (agents).
    pub(super) fn sftp_goto(&mut self, tab: u64, remote: Option<&str>, local: Option<PathBuf>, select: Vec<String>, host: &mut dyn Host) {
        let Some(t) = self.sftp_tab_mut(tab) else { return };
        let name = t.host.clone();
        if let Some(l) = local
            && let Ok(v) = list_local(&l)
        {
            t.local = v;
            t.local_edit = l.display().to_string();
            t.local_dir = l;
            t.local_sel.clear();
        }
        if let Some(r) = remote {
            // Instead of the home folder.
            t.asked_home = true;
            t.remote_sel = select;
            t.active = Side::Remote;
            self.connect(&name, host);
            let req = self.fs_req(Owner::List(tab));
            if let Some(t) = self.sftp_tab_mut(tab) {
                t.loading = true;
            }
            let cmd = FsCmd::List { req, path: r.to_string() };
            if !self.sftp_send(&name, cmd) {
                // Not logged in yet: listed when it is.
                self.files.owners.remove(&req);
                let r = r.to_string();
                let req = self.fs_req(Owner::List(tab));
                self.files.queued.push((req, name, FsCmd::List { req, path: r }));
            }
        }
    }

    // ------------------------------------------------------------------ MCP

    /// An MCP question to a host's file browser (asked once it is logged in).
    pub(super) fn sftp_tool(&mut self, name: &str, open: bool, make: impl FnOnce(u64) -> FsCmd, host: &mut dyn Host) -> u64 {
        let req = self.fs_req(Owner::Tool(0));
        self.files.owners.insert(req, if open { Owner::ToolOpen(req) } else { Owner::Tool(req) });
        let cmd = make(req);
        self.connect(name, host);
        self.files.queued.push((req, name.to_string(), cmd));
        req
    }

    /// An MCP transfer (answered in `replies[call]` when it ends).
    pub(super) fn sftp_tool_transfer(&mut self, name: &str, up: bool, local: PathBuf, remote: String, host: &mut dyn Host) -> u64 {
        self.files.next += 1;
        let call = self.files.next;
        self.files.next += 1;
        let xfer = self.files.next;
        self.files.tool_xfers.insert(xfer, call);
        let dir = up && local.is_dir();
        let cmd = if up { FsCmd::Upload { xfer, local, remote, dir } } else { FsCmd::Download { xfer, remote, local, dir: false } };
        self.connect(name, host);
        self.files.queued.push((call, name.to_string(), cmd));
        call
    }

    /// Queued tool questions whose host is now logged in.
    pub(super) fn sftp_poll(&mut self, _host: &mut dyn Host) {
        let queued = std::mem::take(&mut self.files.queued);
        for (req, name, cmd) in queued {
            if self.connected(&name) {
                self.sftp_send(&name, cmd);
            } else if self.live.contains_key(&name) || self.waiting_for_user(&name).is_some() {
                self.files.queued.push((req, name, cmd));
            } else {
                let why = if self.last_error.is_empty() { "the login did not start" } else { self.last_error.as_str() };
                self.files.replies.insert(req, Err(format!("{name}: could not log in ({why})")));
            }
        }
    }
}

/// The local copy of a server file: `<config>/remote/<host>/<path>`.
fn remote_copy(host: &str, path: &str) -> Option<PathBuf> {
    let safe: String = host.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect();
    Some(crate::settings::config_dir()?.join("remote").join(safe).join(path.trim_start_matches('/')))
}

/// What the panes, the bar and the keys ask for.
enum Act {
    Connect,
    /// Copy these names from this side to the other.
    Transfer(Side, Vec<String>),
    UploadPaths(Vec<PathBuf>),
    Cancel(u64),
    Cd(Side, String),
    Refresh(Side),
    Open(Side, String),
    CopyPaths(Side, Vec<String>),
    Ask(Ask),
}

fn count(n: usize) -> String {
    if n == 1 { "1 item".into() } else { format!("{n} items") }
}

fn rename_ask(side: Side, sel: &[String]) -> Ask {
    Ask::Rename(side, sel.to_vec(), sel.join("\n"))
}

impl SftpTab {
    pub fn sel(&self, side: Side) -> &[String] {
        if side == Side::Local { &self.local_sel } else { &self.remote_sel }
    }

    fn names(&self, side: Side) -> Vec<String> {
        if side == Side::Local { self.local.iter().map(|e| e.name.clone()).collect() } else { self.remote.iter().map(|e| e.name.clone()).collect() }
    }

    fn is_dir(&self, side: Side, name: &str) -> bool {
        if side == Side::Local { self.local.iter().any(|e| e.name == name && e.is_dir) } else { self.remote.iter().any(|e| e.name == name && e.is_dir) }
    }

    fn size_of(&self, side: Side, name: &str) -> Option<u64> {
        if side == Side::Local { self.local.iter().find(|e| e.name == name && !e.is_dir).map(|e| e.size) } else { self.remote.iter().find(|e| e.name == name && !e.is_dir).map(|e| e.size) }
    }

    /// A click on a row: select it; ⌘/Ctrl toggles it, ⇧ extends from the last one.
    fn click(&mut self, side: Side, name: &str, m: egui::Modifiers) {
        self.active = side;
        let names = self.names(side);
        let (sel, anchor) = if side == Side::Local { (&mut self.local_sel, &mut self.local_anchor) } else { (&mut self.remote_sel, &mut self.remote_anchor) };
        if m.shift
            && let Some(a) = anchor.as_ref().and_then(|a| names.iter().position(|n| n == a))
            && let Some(b) = names.iter().position(|n| n == name)
        {
            let (lo, hi) = (a.min(b), a.max(b));
            *sel = names[lo..=hi].to_vec();
            return;
        }
        if m.command {
            match sel.iter().position(|n| n == name) {
                Some(i) => {
                    sel.remove(i);
                }
                None => sel.push(name.to_string()),
            }
        } else {
            *sel = vec![name.to_string()];
        }
        *anchor = Some(name.to_string());
    }
}

/// A commander's keys on the active pane: ↑ ↓ move, Enter opens, ⌫ goes up,
/// F3 / F4 open, F5 copies to the other side, F6 renames, F7 / ⇧F4 create, F8 / Delete delete, ⌘A selects all.
fn keys(ui: &egui::Ui, t: &mut SftpTab) -> Vec<Act> {
    use egui::{Key, Modifiers};
    let side = t.active;
    let names = t.names(side);
    let sel = t.sel(side).to_vec();
    let mut out = vec![];
    let pressed = |m: Modifiers, k: Key| ui.input_mut(|i| i.consume_key(m, k));
    let mv = if pressed(Modifiers::NONE, Key::ArrowDown) {
        1
    } else if pressed(Modifiers::NONE, Key::ArrowUp) {
        -1
    } else {
        0
    };
    if mv != 0 && !names.is_empty() {
        let cur = sel.last().and_then(|n| names.iter().position(|x| x == n));
        let next = match cur {
            Some(c) => (c as i64 + mv).clamp(0, names.len() as i64 - 1) as usize,
            None => 0,
        };
        t.click(side, &names[next].clone(), Modifiers::NONE);
    }
    // Tab: the other pane.
    if pressed(Modifiers::NONE, Key::Tab) {
        t.active = if side == Side::Local { Side::Remote } else { Side::Local };
    }
    if pressed(Modifiers::COMMAND, Key::A) {
        if side == Side::Local {
            t.local_sel = names.clone();
        } else {
            t.remote_sel = names.clone();
        }
    }
    if (pressed(Modifiers::NONE, Key::Enter) || pressed(Modifiers::NONE, Key::F3) || pressed(Modifiers::NONE, Key::F4)) && sel.len() == 1 {
        out.push(Act::Open(side, sel[0].clone()));
    }
    if pressed(Modifiers::NONE, Key::Backspace) {
        let up = match side {
            Side::Local => t.local_dir.parent().map(|p| p.display().to_string()),
            Side::Remote => Some(parent_remote(&t.remote_dir)),
        };
        if let Some(u) = up {
            out.push(Act::Cd(side, u));
        }
    }
    if pressed(Modifiers::NONE, Key::F5) && !sel.is_empty() {
        out.push(Act::Transfer(side, sel.clone()));
    }
    if (pressed(Modifiers::NONE, Key::F6) || pressed(Modifiers::NONE, Key::F2)) && !sel.is_empty() {
        out.push(Act::Ask(rename_ask(side, &sel)));
    }
    if pressed(Modifiers::NONE, Key::F7) {
        out.push(Act::Ask(Ask::NewFolder(side, String::new())));
    }
    if pressed(Modifiers::SHIFT, Key::F4) {
        out.push(Act::Ask(Ask::NewFile(side, String::new())));
    }
    if (pressed(Modifiers::NONE, Key::F8) || pressed(Modifiers::NONE, Key::Delete)) && !sel.is_empty() {
        out.push(Act::Ask(Ask::Delete(side, sel)));
    }
    out
}

/// One pane: a path line (parent, the folder, refresh) and the list, filling the rest.
fn pane(ui: &mut egui::Ui, t: &mut SftpTab, side: Side, act: &mut Vec<Act>) {
    let pal = palette();
    let remote = side == Side::Remote;
    let active = t.active == side;
    ui.horizontal(|ui| {
        if chrome::icon_button_sized(ui, Icon::ArrowUp, "Parent folder (⌫)", true, false, 20.0).clicked() {
            match side {
                Side::Local => {
                    if let Some(p) = t.local_dir.parent() {
                        act.push(Act::Cd(side, p.display().to_string()));
                    }
                }
                Side::Remote => act.push(Act::Cd(side, parent_remote(&t.remote_dir))),
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if chrome::icon_button_sized(ui, Icon::Refresh, "Refresh", true, false, 20.0).clicked() {
                act.push(Act::Refresh(side));
            }
            if remote && t.loading {
                ui.spinner();
            }
            let edit = if remote { &mut t.remote_edit } else { &mut t.local_edit };
            let r = ui.add(egui::TextEdit::singleline(edit).desired_width(ui.available_width()).id_salt((t.id, remote, "path")).hint_text(if remote { "server folder" } else { "folder on this computer" }));
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                act.push(Act::Cd(side, edit.clone()));
            }
        });
    });
    // The list fills the pane: header, then the rows (icon + name, size, modified, permissions).
    let rows: Vec<(String, bool, u64, u64, String)> = if remote {
        t.remote.iter().map(|e| (e.name.clone(), e.is_dir, e.size, e.mtime, perms(e.mode, e.is_dir))).collect()
    } else {
        t.local.iter().map(|e| (e.name.clone(), e.is_dir, e.size, e.mtime, String::new())).collect()
    };
    let area = ui.available_rect_before_wrap();
    // The active pane has an accent edge.
    if active {
        ui.painter().rect_stroke(area, 2.0, egui::Stroke::new(1.0, pal.accent.gamma_multiply(0.6)), egui::StrokeKind::Inside);
    }
    let zone = ui.interact(area, ui.scope_id().with((t.id, remote, "drop")), egui::Sense::click());
    let tab_id = t.id;
    if let Some(d) = zone.dnd_hover_payload::<Dragged>()
        && d.from != side
        && d.tab == tab_id
    {
        ui.painter().rect_stroke(area.shrink(1.0), 4.0, egui::Stroke::new(2.0, pal.accent), egui::StrokeKind::Inside);
    }
    if let Some(d) = zone.dnd_release_payload::<Dragged>()
        && d.from != side
        && d.tab == tab_id
    {
        act.push(Act::Transfer(d.from, d.names.clone()));
    }
    if zone.clicked() {
        t.active = side;
        if side == Side::Local {
            t.local_sel.clear();
        } else {
            t.remote_sel.clear();
        }
    }
    // Right-click on empty space: create / refresh.
    zone.context_menu(|ui| {
        t.active = side;
        if text_item(ui, "New Folder…  F7", true) {
            act.push(Act::Ask(Ask::NewFolder(side, String::new())));
            ui.close();
        }
        if text_item(ui, "New File…  ⇧F4", true) {
            act.push(Act::Ask(Ask::NewFile(side, String::new())));
            ui.close();
        }
        if text_item(ui, "Refresh", true) {
            act.push(Act::Refresh(side));
            ui.close();
        }
    });
    let w = area.width();
    let (c_perm, c_date, c_size) = (if remote { 92.0 } else { 0.0 }, 128.0, 76.0);
    let name_w = (w - c_perm - c_date - c_size - 12.0).max(80.0);
    let row_h = 20.0;
    let font = egui::FontId::proportional(13.0);
    let small = egui::FontId::proportional(12.0);
    let header = |ui: &mut egui::Ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(w, row_h), egui::Sense::hover());
        let y = r.center().y;
        let p = ui.painter();
        p.text(egui::pos2(r.min.x + 26.0, y), egui::Align2::LEFT_CENTER, "Name", small.clone(), pal.muted);
        p.text(egui::pos2(r.min.x + name_w + c_size, y), egui::Align2::RIGHT_CENTER, "Size", small.clone(), pal.muted);
        p.text(egui::pos2(r.min.x + name_w + c_size + 12.0, y), egui::Align2::LEFT_CENTER, "Modified", small.clone(), pal.muted);
        if remote {
            p.text(egui::pos2(r.min.x + name_w + c_size + 12.0 + c_date, y), egui::Align2::LEFT_CENTER, "Permissions", small.clone(), pal.muted);
        }
    };
    header(ui);
    let sel_now = t.sel(side).to_vec();
    egui::ScrollArea::vertical().id_salt((t.id, remote, "list")).auto_shrink([false, false]).show_rows(ui, row_h, rows.len(), |ui, range| {
        for (name, is_dir, size, mtime, mode) in &rows[range] {
            let selected = sel_now.contains(name);
            let (rect, r) = ui.allocate_exact_size(egui::vec2(w, row_h), egui::Sense::click_and_drag());
            if selected {
                ui.painter().rect_filled(rect, 3.0, if active { pal.selection } else { pal.selection.gamma_multiply(0.5) });
            } else if r.hovered() {
                ui.painter().rect_filled(rect, 3.0, pal.current_line);
            }
            let y = rect.center().y;
            let icon = egui::Rect::from_center_size(egui::pos2(rect.min.x + 13.0, y), egui::vec2(15.0, 15.0));
            if *is_dir {
                crate::chrome::paint(ui.painter(), icon, crate::chrome::Icon::Folder, ui.visuals().text_color());
            } else {
                crate::chrome::file_badge(ui.painter(), icon.shrink(0.5), name);
            }
            let p = ui.painter_at(rect);
            p.text(egui::pos2(rect.min.x + 26.0, y), egui::Align2::LEFT_CENTER, name, font.clone(), ui.visuals().text_color());
            if !*is_dir {
                p.text(egui::pos2(rect.min.x + name_w + c_size, y), egui::Align2::RIGHT_CENTER, human(*size), small.clone(), pal.muted);
            }
            p.text(egui::pos2(rect.min.x + name_w + c_size + 12.0, y), egui::Align2::LEFT_CENTER, date(*mtime), small.clone(), pal.muted);
            if remote {
                p.text(egui::pos2(rect.min.x + name_w + c_size + 12.0 + c_date, y), egui::Align2::LEFT_CENTER, mode, egui::FontId::monospace(11.0), pal.muted);
            }
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, name));
            if r.drag_started() {
                // Dragging a selected row takes the whole selection.
                let names = if selected { sel_now.clone() } else { vec![name.clone()] };
                r.dnd_set_drag_payload(Dragged { from: side, names, tab: tab_id });
            }
            if r.clicked() {
                let m = ui.input(|i| i.modifiers);
                t.click(side, name, m);
            }
            if r.secondary_clicked() && !selected {
                t.click(side, name, egui::Modifiers::NONE);
            }
            if r.double_clicked() {
                act.push(Act::Open(side, name.clone()));
            }
            let sel = if selected { sel_now.clone() } else { vec![name.clone()] };
            let n = sel.len();
            r.context_menu(|ui| {
                if n == 1 {
                    if *is_dir {
                        if text_item(ui, "Open  ↵", true) {
                            act.push(Act::Open(side, name.clone()));
                            ui.close();
                        }
                    } else if text_item(ui, if remote { "Edit in kernway  F4" } else { "Open in the editor  F4" }, true) {
                        act.push(Act::Open(side, name.clone()));
                        ui.close();
                    }
                }
                let what = if remote { format!("Download {}  F5", count(n)) } else { format!("Upload {}  F5", count(n)) };
                if text_item(ui, &what, true) {
                    act.push(Act::Transfer(side, sel.clone()));
                    ui.close();
                }
                ui.separator();
                if text_item(ui, &if n == 1 { "Rename…  F6".to_string() } else { format!("Rename {}…  F6", count(n)) }, true) {
                    act.push(Act::Ask(rename_ask(side, &sel)));
                    ui.close();
                }
                if text_item(ui, &if n == 1 { "Delete…  F8".to_string() } else { format!("Delete {}…  F8", count(n)) }, true) {
                    act.push(Act::Ask(Ask::Delete(side, sel.clone())));
                    ui.close();
                }
                ui.separator();
                if text_item(ui, "New Folder…  F7", true) {
                    act.push(Act::Ask(Ask::NewFolder(side, String::new())));
                    ui.close();
                }
                if text_item(ui, "New File…  ⇧F4", true) {
                    act.push(Act::Ask(Ask::NewFile(side, String::new())));
                    ui.close();
                }
                ui.separator();
                if text_item(ui, &if n == 1 { "Copy Path".to_string() } else { format!("Copy {} Paths", n) }, true) {
                    act.push(Act::CopyPaths(side, sel.clone()));
                    ui.close();
                }
                if text_item(ui, "Refresh", true) {
                    act.push(Act::Refresh(side));
                    ui.close();
                }
            });
        }
    });
}
