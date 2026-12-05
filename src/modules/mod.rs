//! The modules built into kernway studio: features on top of the core,
//! written against the module API (src/module) like any other module.

pub mod agent;
pub mod coverage;
pub mod csv;
pub mod db;
pub mod debug;
pub mod docker;
pub mod formats;
pub mod git;
pub mod http;
pub mod json;
pub mod kernway;
pub mod markdown;
pub mod run;
pub mod shell;
pub mod ssh;
pub mod terminal;
pub mod vault;
pub mod xml;

use crate::module::Module;

/// The built-in modules, in the order they are asked (the first that takes a tab wins).
pub fn builtin() -> Vec<Box<dyn Module>> {
    vec![Box::new(run::Run::default()), Box::new(debug::Debug::default()), Box::new(markdown::Markdown::default()), Box::new(db::Db::default()), Box::new(http::Http::default()), Box::new(xml::Xml::default()), Box::new(json::Json::default()), Box::new(csv::Csv::default()), Box::new(formats::yaml()), Box::new(formats::toml()), Box::new(formats::properties()), Box::new(formats::ini()), Box::new(kernway::Kernway::default()), Box::new(vault::VaultModule::default()), Box::new(docker::Docker::default()), Box::new(shell::Shell::default()), Box::new(coverage::Coverage::default()), Box::new(terminal::Terminal::default()), Box::new(git::Git::default()), Box::new(ssh::Ssh::default()), Box::new(agent::Agent::default())]
}

/// Modules a program built on kernway adds to the built-in ones.
static EXTRA: std::sync::OnceLock<fn() -> Vec<Box<dyn Module>>> = std::sync::OnceLock::new();

/// Add modules of one's own to the built-in ones: a program built on the
/// `kernway` library calls this once, then [`crate::cli::main`].
pub fn extend(modules: fn() -> Vec<Box<dyn Module>>) {
    let _ = EXTRA.set(modules);
}

/// Every module this program has: the built-in ones, then the added ones.
pub fn all() -> Vec<Box<dyn Module>> {
    let mut v = builtin();
    if let Some(f) = EXTRA.get() {
        v.extend(f());
    }
    v
}

/// List the built-in modules' MCP tools with the core's
/// ([`crate::automation::registry`]) where no app loads them: the
/// `kernway mcp` bridge and tests. Registering twice is harmless.
pub fn register_builtin_tools() {
    crate::automation::register_module_tools(all().iter().flat_map(|m| m.mcp_tools()).collect());
}

/// The built-in modules for the signing commands (`kernway module …`,
/// [`crate::module::sign::cli`]), their code looked for under `root`.
pub fn builtin_for_signing(root: &std::path::Path) -> Vec<crate::module::sign::Builtin> {
    builtin()
        .iter()
        .map(|m| crate::module::sign::Builtin {
            id: m.id(),
            version: m.version(),
            source: builtin_source(root, m.source()),
            trust: builtin_trust(m.id(), m.source(), m.version()).unwrap_or(crate::module::sign::Trust::Unsigned),
        })
        .collect()
}

/// The built-in modules' files as built: (id, digest, signature JSON) — build.rs.
mod built {
    include!(concat!(env!("OUT_DIR"), "/modules.rs"));
}

/// Who signed a built-in module, and whether it is still what they signed.
/// `None`: not a built-in module.
/// `source`: where its code is ([`crate::module::Module::source`]).
pub fn builtin_trust(id: &str, source: &str, version: &str) -> Option<crate::module::sign::Trust> {
    use crate::module::sign;
    let (_, digest) = built::SOURCES.iter().find(|(s, _)| *s == source)?;
    let json = built::SIGNATURES.iter().find(|(i, _)| *i == id).map(|(_, j)| *j);
    let sig: Option<sign::Signature> = json.and_then(|j| serde_json::from_str(j).ok());
    if json.is_some() && sig.is_none() {
        return Some(sign::Trust::BadSignature);
    }
    Some(sign::check(sig.as_ref(), id, version, digest, sign::PUBLISHERS, local_keys()))
}

/// This computer's signing keys, read once.
fn local_keys() -> &'static [String] {
    static KEYS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    KEYS.get_or_init(crate::module::sign::local_keys)
}

/// The code of a built-in module whose [`source`](crate::module::Module::source)
/// is `source` (`src/modules/<source>.rs` or `<source>/`) under the repository `root`.
pub fn builtin_source(root: &std::path::Path, source: &str) -> Option<std::path::PathBuf> {
    let dir = root.join("src/modules").join(source);
    let file = root.join("src/modules").join(format!("{source}.rs"));
    if dir.is_dir() {
        Some(dir)
    } else if file.is_file() {
        Some(file)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use crate::module::{McpReply, McpTool, Module, Risk, conformance};
    use serde_json::{Value as J, json};

    /// Every built-in module meets the module standard; ids and tool names are unique.
    #[test]
    fn built_in_modules_meet_the_standard() {
        let mods = super::builtin();
        let mut ids = std::collections::HashSet::new();
        let mut tools = std::collections::HashSet::new();
        let mut services = std::collections::HashSet::new();
        for m in &mods {
            assert_eq!(conformance(m.as_ref()), Vec::<String>::new(), "module {}", m.id());
            assert!(m.requires().iter().all(|r| mods.iter().any(|x| x.id() == *r)), "{} needs a module that is not built in", m.id());
            assert!(ids.insert(m.id()), "id {} twice", m.id());
            for t in m.mcp_tools() {
                assert!(tools.insert(t.name), "tool {} twice", t.name);
            }
            for sv in m.services() {
                assert!(services.insert(sv), "service {sv} offered twice");
            }
            for c in m.contributes() {
                assert!(mods.iter().any(|x| x.extension_points().contains(&c.point)), "{} contributes to `{}`, which no module offers", m.id(), c.point);
            }
        }
    }

    /// No module's shortcut is one of the core's or another module's
    /// (module standard, rule 5). Checked here, where the built-in modules
    /// are put together, so the core's own tests never name a module.
    #[test]
    fn module_shortcuts_clash_with_no_one() {
        let core = crate::app::search_keys::core_shortcuts();
        let mut taken: Vec<((eframe::egui::Modifiers, eframe::egui::Key), String)> = Vec::new();
        for m in super::builtin() {
            for c in m.commands() {
                let Some(k) = c.keys else { continue };
                assert!(!core.contains(&k), "{}: `{}` uses a core shortcut {k:?}", m.id(), c.label);
                if let Some((_, who)) = taken.iter().find(|(x, who)| *x == k && !who.starts_with(&format!("{}:", m.id()))) {
                    panic!("{}: `{}` {k:?} is already {who}", m.id(), c.label);
                }
                taken.push((k, format!("{}: {}", m.id(), c.label)));
            }
        }
    }

    /// build.rs and the signer compute a module's digest the same way, and
    /// every built-in module's files are in the build's list.
    #[test]
    fn built_in_digests_match_the_signer() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for m in super::builtin() {
            let (_, digest) = super::built::SOURCES.iter().find(|(s, _)| *s == m.source()).unwrap_or_else(|| panic!("{}: its source `{}` is not in the build's list", m.id(), m.source()));
            let src = super::builtin_source(root, m.source()).unwrap();
            assert_eq!(crate::module::sign::digest_path(&src).unwrap(), *digest, "{}", m.id());
            // A signature that is there must at least be well formed.
            assert_ne!(super::builtin_trust(m.id(), m.source(), m.version()), Some(crate::module::sign::Trust::BadSignature), "{}", m.id());
        }
    }

    /// What the check catches.
    #[test]
    fn the_standard_check_names_what_is_wrong() {
        struct Bad;
        impl Module for Bad {
            fn id(&self) -> &'static str {
                "Bad_Mod"
            }
            fn description(&self) -> &'static str {
                ""
            }
            fn mcp_tools(&self) -> Vec<McpTool> {
                vec![McpTool { screen: false, name: "do_it", group: "x", description: "", params: json!({}), risk: Risk::Run }]
            }
            fn mcp_call(&mut self, _: &str, _: &J, _: &mut dyn crate::module::Host) -> Option<McpReply> {
                None
            }
            fn commands(&self) -> Vec<crate::module::Command> {
                let k = (eframe::egui::Modifiers::ALT, eframe::egui::Key::F1);
                vec![
                    crate::module::Command::new("save_file", json!({}), "Not mine").keys(k.0, k.1),
                    crate::module::Command::new("do_it", json!({}), " ").keys(k.0, k.1),
                ]
            }
            fn requires(&self) -> Vec<&'static str> {
                vec!["Bad_Mod"]
            }
            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }
        }
        let p = conformance(&Bad).join("\n");
        for want in ["lowercase", "no description", "no `Bad_Mod_state`", "`do_it` must be named Bad_Mod_", "has no description", "type object", "`save_file`, which is not one of its tools", "has no label", "used twice", "requires itself"] {
            assert!(p.contains(want), "{want}: {p}");
        }
    }
}
