//! The app shell's state, in parts. Each part is one concern of the window,
//! so a change to it is made in one place and the code that touches it is
//! easy to find (`self.layout.…`, `self.mods.…`). The parts that need nothing
//! else of the app have their own methods here.

use super::host::{Links, ModuleEvent};
use super::secrets::VaultState;
use crate::module::SecretsAsk;
use crate::vault::Vault;
use super::{BottomTab, host, scratch, secrets};
use crate::module::ToolWindow;
use serde_json::Value as J;
use std::path::{Path, PathBuf};

/// The loaded modules and what the core keeps to run them: lent out during a
/// hook, their events, the commands waiting for an answer.
pub(super) struct ModuleRuntime {
    /// The features built as modules (src/modules), asked in order.
    pub list: Vec<Box<dyn crate::module::Module>>,
    /// How many hook calls are running (the modules are out of the app meanwhile).
    pub out: u32,
    /// The pass in which a module's widget last had the keyboard (`Host::claim_keyboard`).
    pub keys_claimed_at: Option<u64>,
    /// The modules' tool windows (they don't change while a module is loaded),
    /// known even while a module hook runs and `modules` is lent out.
    pub specs: std::cell::OnceCell<Vec<crate::module::ToolWindow>>,
    /// Who provides which service, and what modules contribute to extension points.
    pub links: std::cell::OnceCell<host::Links>,
    /// What happened that modules hear about at the next frame (a hook cannot reach the other modules).
    pub events: Vec<host::ModuleEvent>,
    /// Commands run from a menu / key whose tool answers later: (module, token, until, label).
    pub cmd_waits: Vec<(&'static str, u64, std::time::Instant, String)>,
    /// The tab shown last frame (modules hear when it changes).
    pub last_tab: Option<crate::module::TabId>,
    /// What the command line asked of the modules (`--bp`, `--debug`,
    /// `--attach`, `--configurations`): service calls made once they are there.
    pub pending_cli: Vec<(&'static str, serde_json::Value)>,
    /// Every module there is, loaded or not (the Modules dialog turns them on
    /// and off): id, version, description, the modules it needs, who signed it.
    pub available: Vec<ModuleInfo>,
    /// The modules turned off when kernway started: the Modules dialog offers
    /// Restart now only while the choice differs from it.
    pub disabled_at_start: Vec<String>,
    /// Restart now was chosen: start kernway again on this project once it has quit.
    pub restart: bool,
}

/// A module as the Modules dialog lists it, loaded or not.
#[derive(Clone)]
pub(super) struct ModuleInfo {
    pub id: &'static str,
    pub version: &'static str,
    pub description: &'static str,
    pub requires: Vec<&'static str>,
    pub trust: crate::module::sign::Trust,
}

/// Which tool windows are open where (left, bottom, right) — the window's
/// arrangement, core and module windows alike.
pub(super) struct Layout {
    pub show_project: bool,
    /// Last frame's Project flag: one left panel at a time.
    pub side_prev: bool,
    pub show_bottom: bool,
    /// The user opened a bottom tool window themselves: show it even on the
    /// welcome screen (which otherwise hides empty tool windows).
    pub bottom_by_user: bool,
    pub bottom: BottomTab,
    /// The module tool window open on the left (its id), sharing the side with the core's.
    pub module_window: Option<String>,
    /// The module tool window open under the editor (shown when `bottom` is `Module`).
    pub module_bottom: Option<String>,
    /// The module tool window open right of the editor (Agent…).
    pub module_right: Option<String>,
    /// The Modules dialog (what is loaded, who signed it) is open.
    pub modules_dialog: bool,
    /// A tool window filling the whole window (its title bar's Expand),
    /// until Collapse or Hide.
    pub maximized: Option<Area>,
    /// A tool window put back to its default size this frame (Collapse).
    pub reset_size: Option<Area>,
}

/// The tool windows that can be expanded / collapsed.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Area {
    Bottom,
    Project,
    /// A module's window on the left (Database, HTTP, Remote Hosts, Commit…):
    /// its navigator header has the buttons (`nav_tree::header`).
    ModuleLeft,
}

/// The Project tool window's tree: expanded folders, selection, scrolling.
#[derive(Default)]
pub(super) struct ProjectTree {
    pub expanded: std::collections::HashSet<PathBuf>,
    pub selected: Option<PathBuf>,
    /// The Project tree was the last thing clicked (⌘N opens its New menu then).
    pub active: bool,
    pub scroll_to: Option<PathBuf>,
    pub followed: Option<PathBuf>,
}

/// A quick (scratch) session — work with no project open — and the
/// questions asked when leaving it.
#[derive(Default)]
pub(super) struct QuickSession {
    /// The open project is a quick (scratch) session in this folder.
    pub dir: Option<PathBuf>,
    /// "Save quick session?" is showing; then do this.
    pub prompt: Option<scratch::AfterScratch>,
    /// Saving the session waits for a real master password (vault dialog).
    pub save_to: Option<(PathBuf, scratch::AfterScratch)>,
    /// "Save…" clicked: open the folder picker once the dialog is gone (pass nr).
    pub pick: Option<(scratch::AfterScratch, u64)>,
    /// The scratch question is answered: let the window close.
    pub allow_close: bool,
}

/// The project's encrypted settings as the core keeps them (`.kernway/secrets.json`).
#[derive(Default)]
pub(super) struct SecretStore {
    /// The project's encrypted settings (master password).
    pub vault: secrets::VaultState,
    /// What the core asks the person about the encrypted settings (the vault module shows it).
    pub ask: Option<crate::module::SecretsAsk>,
    /// Settings waiting for a master password to be set: (key, value).
    pub pending: Vec<(String, serde_json::Value)>,
    /// This computer remembers the project's key (read from the OS store
    /// when the project opens and kept up to date — not asked every frame).
    pub remembered: bool,
}

impl ModuleRuntime {
    pub fn new(list: Vec<Box<dyn crate::module::Module>>) -> Self {
        ModuleRuntime { list, out: 0, keys_claimed_at: None, specs: Default::default(), links: Default::default(), events: vec![], cmd_waits: vec![], last_tab: None, pending_cli: vec![], available: vec![], disabled_at_start: vec![], restart: false }
    }
}

impl Default for Layout {
    fn default() -> Self {
        Layout {
            // The Project window is open at first; the bottom tool window opens
            // when something needs it (debug, a run, a click on its icon) —
            // not as an empty panel (IntelliJ).
            show_project: true,
            side_prev: true,
            show_bottom: false,
            bottom_by_user: false,
            bottom: BottomTab::Module,
            module_window: None,
            module_bottom: None,
            module_right: None,
            modules_dialog: false,
            maximized: None,
            reset_size: None,
        }
    }
}

impl ModuleRuntime {
    /// Who provides which service, and the contributions (they never change
    /// while a module is loaded).
    pub fn links(&self) -> &Links {
        self.links.get_or_init(|| Links {
            services: self.list.iter().flat_map(|m| m.services().into_iter().map(|s| (s, m.id()))).collect(),
            contributions: self.list.iter().flat_map(|m| m.contributes().into_iter().map(|c| (m.id(), c))).collect(),
        })
    }

    /// Every module's tool windows (read once, while the modules are here).
    pub fn specs(&self) -> &[ToolWindow] {
        self.specs.get_or_init(|| self.list.iter().flat_map(|m| m.tool_windows()).collect())
    }

    /// Keep the modules' state in the workspace of the project at `root`.
    /// From inside a hook (a module opened another project) the modules are
    /// out of the app: done at the next frame, in order, once they are back.
    pub fn save_state(&mut self, root: &Path) {
        if self.out > 0 {
            self.events.push(ModuleEvent::SaveState(root.to_path_buf()));
            return;
        }
        let pd = crate::workspace::ProjectDir::new(root);
        let states: serde_json::Map<String, J> = self.list.iter().filter_map(|m| Some((m.id().to_string(), m.save_state(root)?))).collect();
        let _ = pd.set_key(crate::workspace::WORKSPACE, "modules", J::Object(states));
    }
}

impl SecretStore {
    /// Called when a project is opened.
    pub fn on_open(&mut self, root: &std::path::Path) {
        let dir = root.join(crate::workspace::DIR);
        self.remembered = false;
        if Vault::exists(&dir) {
            self.vault = VaultState::Locked;
            self.ask = Some(SecretsAsk::Unlock);
        } else {
            self.vault = VaultState::None;
            self.ask = None;
        }
    }

    /// The secret settings document, if unlocked.
    pub fn doc(&self) -> Option<&serde_json::Value> {
        match &self.vault {
            VaultState::Unlocked(v) => Some(&v.doc),
            _ => None,
        }
    }

    /// Why secret settings are unavailable (for tools and the UI), if they are.
    pub fn blocked(&self) -> Option<&'static str> {
        match self.vault {
            VaultState::Locked | VaultState::Skipped => Some("this project's settings are encrypted and locked — the user must enter the master password in kernway (File ▸ Unlock project settings)"),
            _ => None,
        }
    }
}

impl Layout {
    /// Project shares the left side with Commit and
    /// the modules' windows (HTTP…), one at a time (as in IntelliJ): the one
    /// just opened closes the others, so the centre keeps its width. Works for
    /// every way a panel is opened (stripe, menu, agent).
    pub fn one_side_panel(&mut self) {
        // The Project window just opened: a module's window makes room.
        if self.show_project && !self.side_prev {
            self.module_window = None;
        }
        self.side_prev = self.show_project;
    }

    pub fn show_usages(&mut self) {
        self.show_bottom = true;
        self.bottom = BottomTab::Usages;
    }
}
