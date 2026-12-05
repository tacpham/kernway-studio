//! kernway-ui in an app's HTML: its custom elements (`<ui-shell>`), their
//! attributes and values, the commands they answer to (`command="--toggle-nav"`)
//! and the `data-ui-*` attributes its manifest lists (`globalAttributes`) —
//! offered as you type.
//!
//! Where kernway-ui is: the page's import map (`"kernway-ui":
//! "/vendor/kernway-ui/index.js"`, a `/` path served from a folder above the
//! page), else `node_modules/kernway-ui`, else the kernway-ui repository itself.
//! What it has: its Custom Elements Manifest (`custom-elements.json`, beside
//! the entry or in its package), else read from its built JS
//! (`customElements.define`, `static observedAttributes`, `static commands`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

/// An attribute and the values it takes (none known: any text).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attr {
    pub name: String,
    pub values: Vec<String>,
    pub doc: String,
}

/// A custom element.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Element {
    pub tag: String,
    pub doc: String,
    pub attrs: Vec<Attr>,
    /// `--name` values of `command="--name"` it answers to (without the dashes).
    pub commands: Vec<String>,
    /// Its module, when known.
    pub module: Option<PathBuf>,
}

/// What a kernway-ui has.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    pub elements: Vec<Element>,
    /// Attributes read on any element (`data-ui-slot`…).
    pub globals: Vec<Attr>,
    /// Where it was read from (the manifest, or the folder of its JS).
    pub from: PathBuf,
}

impl Catalog {
    pub fn element(&self, tag: &str) -> Option<&Element> {
        self.elements.iter().find(|e| e.tag == tag)
    }
}

/// The string literals in `s` ("a" or 'a').
fn literals(s: &str) -> Vec<String> {
    let mut out = vec![];
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let q = b[i];
        if q == b'"' || q == b'\'' {
            if let Some(j) = s[i + 1..].find(q as char) {
                out.push(s[i + 1..i + 1 + j].to_string());
                i += j + 2;
                continue;
            }
            break;
        }
        i += 1;
    }
    out
}

/// The first sentence of a description, without its leading `<tag>: `.
fn short(doc: &str, tag: &str) -> String {
    let d = doc.trim();
    let d = d.strip_prefix(&format!("<{tag}>:")).unwrap_or(d).trim();
    let end = d.find(". ").map(|i| i + 1).unwrap_or(d.len());
    d[..end].chars().take(140).collect()
}

/// A manifest's attribute list: name, values (a union of string literals, or `values`), description and default.
fn attrs_of(list: &serde_json::Value) -> Vec<Attr> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let name = a["name"].as_str()?.to_string();
            let ty = a["type"]["text"].as_str().unwrap_or("");
            let mut values = if ty.split('|').all(|p| p.trim().starts_with(['"', '\''])) { literals(ty) } else { vec![] };
            values.extend(a["values"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)));
            let mut doc = a["description"].as_str().unwrap_or("").to_string();
            if let Some(def) = a["default"].as_str() {
                doc = if doc.is_empty() { format!("default {def}") } else { format!("{doc} (default {def})") };
            }
            Some(Attr { name, values, doc })
        })
        .collect()
}

/// A manifest's attributes read on any element (`globalAttributes`, kernway-ui's own addition: `data-ui-slot`…).
pub fn globals_of(json: &serde_json::Value) -> Vec<Attr> {
    attrs_of(&json["globalAttributes"])
}

/// A Custom Elements Manifest (schema 1.x / 2.x): its elements. `base`: the folder module paths are relative to.
pub fn from_manifest(json: &serde_json::Value, base: &Path) -> Vec<Element> {
    let mut out = vec![];
    for m in json["modules"].as_array().into_iter().flatten() {
        for d in m["declarations"].as_array().into_iter().flatten() {
            let Some(tag) = d["tagName"].as_str() else { continue };
            let attrs = attrs_of(&d["attributes"]);
            let commands = d["commands"].as_array().into_iter().flatten().filter_map(|c| c["name"].as_str().map(|n| n.trim_start_matches('-').to_string())).collect();
            let module = m["path"].as_str().map(|p| base.join(p));
            out.push(Element { tag: tag.to_string(), doc: d["description"].as_str().unwrap_or("").to_string(), attrs, commands, module });
        }
    }
    out.sort_by(|a, b| a.tag.cmp(&b.tag));
    out
}

/// `static <name> = [ "a", "b" ]` in a JS text.
fn static_list(js: &str, name: &str) -> Vec<String> {
    let Some(at) = js.find(&format!("static {name} = [")) else { return vec![] };
    let rest = &js[at..];
    let Some(end) = rest.find(']') else { return vec![] };
    literals(&rest[..end])
}

fn js_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n != "node_modules") {
                js_files(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "js") {
            out.push(p);
        }
    }
}

/// What a built kernway-ui's JS says: its elements, their attributes and commands.
pub fn from_dist(dir: &Path) -> Catalog {
    let mut files = vec![];
    js_files(dir, &mut files);
    files.sort();
    let mut elements = vec![];
    for f in files {
        let Ok(js) = std::fs::read_to_string(&f) else { continue };
        let mut from = 0;
        while let Some(i) = js[from..].find("customElements.define(") {
            let s = from + i + "customElements.define(".len();
            from = s;
            let Some(tag) = literals(&js[s..(s + 80).min(js.len())]).into_iter().next() else { continue };
            if !tag.contains('-') || elements.iter().any(|e: &Element| e.tag == tag) {
                continue;
            }
            let attrs = static_list(&js, "observedAttributes").into_iter().map(|name| Attr { name, ..Default::default() }).collect();
            elements.push(Element { tag, doc: String::new(), attrs, commands: static_list(&js, "commands"), module: Some(f.clone()) });
        }
    }
    elements.sort_by(|a, b| a.tag.cmp(&b.tag));
    Catalog { elements, globals: vec![], from: dir.to_path_buf() }
}

/// The page's import map: specifier → address.
pub fn import_map(html: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    let mut from = 0;
    while let Some(i) = html[from..].find("importmap") {
        let at = from + i;
        let Some(open) = html[at..].find('>').map(|n| at + n + 1) else { break };
        let Some(close) = html[open..].find("</script").map(|n| open + n) else { break };
        if let Ok(j) = serde_json::from_str::<serde_json::Value>(&html[open..close])
            && let Some(m) = j["imports"].as_object()
        {
            out.extend(m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))));
        }
        from = close;
    }
    out
}

/// The file an import-map address names, for a page at `page`: a `/` path is
/// served from a folder above the page (the first one holding it).
pub fn resolve(page: &Path, address: &str) -> Option<PathBuf> {
    if address.contains("://") {
        return None;
    }
    let dir = page.parent()?;
    if let Some(rel) = address.strip_prefix('/') {
        return dir.ancestors().map(|a| a.join(rel)).find(|p| p.exists());
    }
    let p = dir.join(address);
    p.exists().then_some(p)
}

/// The folder of the kernway-ui a page uses.
pub fn locate(page: &Path, html: &str) -> Option<PathBuf> {
    let map = import_map(html);
    if let Some((_, addr)) = map.iter().find(|(k, _)| k == "kernway-ui")
        && let Some(f) = resolve(page, addr)
    {
        return if f.is_dir() { Some(f) } else { f.parent().map(Path::to_path_buf) };
    }
    for a in page.parent()?.ancestors() {
        let nm = a.join("node_modules/kernway-ui");
        if nm.is_dir() {
            return Some(nm);
        }
        if let Ok(t) = std::fs::read_to_string(a.join("package.json"))
            && serde_json::from_str::<serde_json::Value>(&t).is_ok_and(|j| j["name"] == "kernway-ui")
        {
            return Some(a.to_path_buf());
        }
    }
    None
}

/// The manifest of a kernway-ui folder (its own, its package's, or `package.json`'s `customElements`).
fn manifest_of(dir: &Path) -> Option<PathBuf> {
    for d in dir.ancestors().take(3) {
        let named = std::fs::read_to_string(d.join("package.json")).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|j| j["customElements"].as_str().map(|s| d.join(s)));
        for m in named.into_iter().chain([d.join("custom-elements.json")]) {
            if m.is_file() {
                return Some(m);
            }
        }
        // Only the folder itself, or the package it is the dist/ of.
        if d.join("package.json").is_file() {
            break;
        }
    }
    None
}

/// The catalog of a kernway-ui folder: its manifest, with the `data-ui-*`
/// attributes from its JS; else all from its JS. Cached until the entry changes.
pub fn catalog(dir: &Path) -> Arc<Catalog> {
    type Cache = Mutex<BTreeMap<PathBuf, (Option<SystemTime>, Arc<Catalog>)>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let manifest = manifest_of(dir);
    let stamp = manifest.as_ref().map(|m| m.to_path_buf()).unwrap_or_else(|| dir.join("index.js"));
    let mtime = std::fs::metadata(&stamp).and_then(|m| m.modified()).ok();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((t, c)) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(dir)
        && *t == mtime
    {
        return c.clone();
    }
    let js_dir = if dir.join("dist").is_dir() { dir.join("dist") } else { dir.to_path_buf() };
    let mut c = from_dist(&js_dir);
    if let Some(m) = &manifest
        && let Some(j) = std::fs::read_to_string(m).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
    {
        let els = from_manifest(&j, m.parent().unwrap_or(dir));
        if !els.is_empty() {
            c.elements = els;
            c.globals = globals_of(&j);
            c.from = m.clone();
        }
    }
    let c = Arc::new(c);
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(dir.to_path_buf(), (mtime, c.clone()));
    c
}

/// Where the caret is in the HTML.
#[derive(Clone, Debug, PartialEq)]
pub enum Spot {
    /// Typing a tag's name after `<`.
    Tag { typed: String },
    /// An attribute's name inside a tag.
    Attr { tag: String, typed: String },
    /// An attribute's value, inside its quotes.
    Value { tag: String, attr: String, typed: String },
}

/// The spot of a caret at byte `at` of `html`.
pub fn spot(html: &str, at: usize) -> Option<Spot> {
    let before = &html[..at.min(html.len())];
    let lt = before.rfind('<')?;
    let inside = &before[lt + 1..];
    if inside.contains('>') || inside.starts_with(['/', '!']) {
        return None;
    }
    let name_len = inside.find(|c: char| c.is_whitespace()).unwrap_or(inside.len());
    let tag = &inside[..name_len];
    if name_len == inside.len() {
        return tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-').then(|| Spot::Tag { typed: tag.to_string() });
    }
    // In the attributes: inside quotes or not.
    let rest = &inside[name_len..];
    let mut quote: Option<(char, usize)> = None;
    for (i, c) in rest.char_indices() {
        match quote {
            Some((q, _)) if c == q => quote = None,
            None if c == '"' || c == '\'' => quote = Some((c, i)),
            _ => {}
        }
    }
    let tag = tag.to_ascii_lowercase();
    if let Some((_, q)) = quote {
        let head = rest[..q].trim_end().strip_suffix('=')?.trim_end();
        let attr = head.rsplit(|c: char| c.is_whitespace()).next().unwrap_or("").to_string();
        return Some(Spot::Value { tag, attr, typed: rest[q + 1..].to_string() });
    }
    let typed: String = rest.chars().rev().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == ':').collect::<Vec<_>>().into_iter().rev().collect();
    if rest[..rest.len() - typed.len()].trim_end().ends_with('=') {
        return None;
    }
    Some(Spot::Attr { tag, typed })
}

/// What to offer at a spot: (label, insert, kind, detail).
pub fn offer(c: &Catalog, s: &Spot) -> Vec<(String, String, &'static str, String)> {
    let typed = match s {
        Spot::Tag { typed } | Spot::Attr { typed, .. } | Spot::Value { typed, .. } => typed.trim_start_matches('-'),
    };
    let mut out = offer_all(c, s);
    // What begins with the typed text first.
    out.sort_by_key(|(l, ..)| !l.trim_start_matches('-').starts_with(typed));
    out
}

fn offer_all(c: &Catalog, s: &Spot) -> Vec<(String, String, &'static str, String)> {
    let starts = |name: &str, typed: &str| typed.is_empty() || name.starts_with(typed) || name.contains(typed);
    match s {
        Spot::Tag { typed } => c.elements.iter().filter(|e| starts(&e.tag, typed)).map(|e| (e.tag.clone(), e.tag.clone(), "class", short(&e.doc, &e.tag))).collect(),
        Spot::Attr { tag, typed } => {
            let mut out: Vec<_> = vec![];
            if let Some(e) = c.element(tag) {
                for a in &e.attrs {
                    let d = if a.values.is_empty() { a.doc.clone() } else { format!("{}{}", a.values.join(" | "), if a.doc.is_empty() { String::new() } else { format!(" — {}", a.doc) }) };
                    out.push((a.name.clone(), format!("{}=\"\"", a.name), "property", d));
                }
            }
            for a in &c.globals {
                out.push((a.name.clone(), format!("{}=\"\"", a.name), "property", if a.values.is_empty() { "kernway-ui".into() } else { a.values.join(" | ") }));
            }
            if !c.elements.iter().all(|e| e.commands.is_empty()) && matches!(tag.as_str(), "button" | "a" | "ui-button" | "ui-icon-button") {
                out.push(("command".into(), "command=\"--\"".into(), "property", "a command of the element named by commandfor".into()));
                out.push(("commandfor".into(), "commandfor=\"\"".into(), "property", "the id of the element the command goes to".into()));
            }
            out.retain(|(n, ..)| starts(n, typed));
            out
        }
        Spot::Value { tag, attr, typed } => {
            if attr == "command" {
                let t = typed.trim_start_matches('-');
                let mut out: Vec<_> = vec![];
                for e in &c.elements {
                    for cmd in &e.commands {
                        if starts(cmd, t) && !out.iter().any(|(l, ..): &(String, String, &str, String)| l == &format!("--{cmd}")) {
                            out.push((format!("--{cmd}"), format!("--{cmd}"), "value", e.tag.clone()));
                        }
                    }
                }
                return out;
            }
            let vals = c.element(tag).and_then(|e| e.attrs.iter().find(|a| &a.name == attr)).or_else(|| c.globals.iter().find(|a| &a.name == attr)).map(|a| a.values.clone()).unwrap_or_default();
            vals.into_iter().filter(|v| starts(v, typed)).map(|v| (v.clone(), v, "value", attr.clone())).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> serde_json::Value {
        serde_json::json!({ "schemaVersion": "2.1.0", "modules": [
            { "kind": "javascript-module", "path": "dist/components/shell/ui-shell.js", "declarations": [
                { "kind": "class", "name": "UiShell", "tagName": "ui-shell", "customElement": true,
                  "description": "<ui-shell>: the app frame. A header across the top.",
                  "attributes": [ { "name": "nav", "type": { "text": "\"full\" | \"rail\" | \"drawer\"" }, "default": "\"full\"" }, { "name": "label", "type": { "text": "\"none\" | string" } } ],
                  "commands": [ { "name": "close-nav" }, { "name": "toggle-nav" } ] } ] },
            { "kind": "javascript-module", "path": "dist/components/tabs/ui-tabs.js", "declarations": [
                { "kind": "class", "name": "UiTabs", "tagName": "ui-tabs", "customElement": true, "description": "<ui-tabs>: tabs.", "attributes": [] },
                { "kind": "function", "name": "helper" } ] } ],
            "globalAttributes": [ { "name": "data-ui-slot", "values": ["brand", "actions"], "description": "Where a child goes" } ] })
    }

    #[test]
    fn a_manifests_elements_attributes_values_and_commands() {
        let els = from_manifest(&manifest(), Path::new("/k"));
        assert_eq!(els.iter().map(|e| e.tag.as_str()).collect::<Vec<_>>(), ["ui-shell", "ui-tabs"]);
        let shell = &els[0];
        assert_eq!(shell.attrs[0].values, ["full", "rail", "drawer"]);
        assert_eq!(shell.attrs[0].doc, "default \"full\"");
        assert!(shell.attrs[1].values.is_empty(), "\"none\" | string: any text, nothing to pick from");
        assert_eq!(shell.commands, ["close-nav", "toggle-nav"]);
        assert_eq!(shell.module.as_deref(), Some(Path::new("/k/dist/components/shell/ui-shell.js")));
        assert_eq!(short(&shell.doc, "ui-shell"), "the app frame.");
    }

    #[test]
    fn the_caret_says_tag_attribute_or_value() {
        let at = |s: &str| spot(&s.replace('|', ""), s.find('|').unwrap());
        assert_eq!(at("<div><ui-sh|"), Some(Spot::Tag { typed: "ui-sh".into() }));
        assert_eq!(at("<ui-shell id=\"s\" na|"), Some(Spot::Attr { tag: "ui-shell".into(), typed: "na".into() }));
        assert_eq!(at("<ui-shell id=\"s\" |"), Some(Spot::Attr { tag: "ui-shell".into(), typed: "".into() }));
        assert_eq!(at("<ui-shell nav=\"dr|"), Some(Spot::Value { tag: "ui-shell".into(), attr: "nav".into(), typed: "dr".into() }));
        assert_eq!(at("<button command='--tog|"), Some(Spot::Value { tag: "button".into(), attr: "command".into(), typed: "--tog".into() }));
        assert_eq!(at("<ui-shell nav=\"drawer\">te|"), None, "text, not a tag");
        assert_eq!(at("</ui-sh|"), None);
        assert_eq!(at("<ui-shell nav=|"), None, "no quote yet");
        assert_eq!(at("<ui-shell title=\"it's\" na|"), Some(Spot::Attr { tag: "ui-shell".into(), typed: "na".into() }), "a ' inside \"…\" opens nothing");
        assert_eq!(at("<!-- ui-sh|"), None, "a comment");
        assert_eq!(at("<ui-shell nav='rail' la|"), Some(Spot::Attr { tag: "ui-shell".into(), typed: "la".into() }), "'…' closed by '");
    }

    #[test]
    fn what_is_offered_where() {
        let c = Catalog { elements: from_manifest(&manifest(), Path::new("/k")), globals: vec![Attr { name: "data-ui-slot".into(), values: vec!["brand".into()], doc: String::new() }], from: PathBuf::new() };
        let labels = |s: Spot| offer(&c, &s).into_iter().map(|o| o.0).collect::<Vec<_>>();
        assert_eq!(labels(Spot::Tag { typed: "ui-t".into() }), ["ui-tabs"]);
        assert_eq!(labels(Spot::Attr { tag: "ui-shell".into(), typed: String::new() }), ["nav", "label", "data-ui-slot"]);
        assert_eq!(labels(Spot::Attr { tag: "a".into(), typed: "data".into() }), ["data-ui-slot"], "a plain element: the global ones");
        assert_eq!(labels(Spot::Attr { tag: "button".into(), typed: "comm".into() }), ["command", "commandfor"]);
        assert_eq!(labels(Spot::Value { tag: "ui-shell".into(), attr: "nav".into(), typed: "r".into() }), ["rail", "drawer"]);
        assert_eq!(labels(Spot::Value { tag: "ui-shell".into(), attr: "nav".into(), typed: "l".into() }), ["full", "rail"]);
        let mode = Catalog { elements: vec![Element { tag: "ui-x".into(), attrs: vec![Attr { name: "mode".into(), values: vec!["drawer".into(), "rail".into()], doc: String::new() }], ..Default::default() }], ..Default::default() };
        let v: Vec<String> = offer(&mode, &Spot::Value { tag: "ui-x".into(), attr: "mode".into(), typed: "r".into() }).into_iter().map(|o| o.0).collect();
        assert_eq!(v, ["rail", "drawer"], "beginning with it first");
        assert_eq!(labels(Spot::Value { tag: "a".into(), attr: "data-ui-slot".into(), typed: String::new() }), ["brand"]);
        assert_eq!(labels(Spot::Value { tag: "button".into(), attr: "command".into(), typed: "--t".into() }), ["--toggle-nav"]);
        let nav = offer(&c, &Spot::Attr { tag: "ui-shell".into(), typed: "nav".into() });
        assert_eq!((nav[0].1.as_str(), nav[0].3.as_str()), ("nav=\"\"", "full | rail | drawer — default \"full\""));
    }

    #[test]
    fn a_vendored_copy_is_found_through_the_import_map_and_read_from_its_js() {
        let root = std::env::temp_dir().join(format!("kw-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let k = root.join("static/vendor/kernway-ui");
        std::fs::create_dir_all(k.join("components/shell")).unwrap();
        std::fs::create_dir_all(root.join("static/v2")).unwrap();
        std::fs::write(k.join("index.js"), "export * from './components/shell/ui-shell.js';\n").unwrap();
        std::fs::write(
            k.join("components/shell/ui-shell.js"),
            "class UiShell extends HTMLElement {\n    static observedAttributes = [\"nav\"];\n    static commands = [\"toggle-nav\", \"close-nav\"];\n    x() { this.querySelector('[data-ui-slot=\"brand\"]'); }\n}\ncustomElements.define(\"ui-shell\", UiShell);\n",
        )
        .unwrap();
        let page = root.join("static/v2/index.html");
        let html = "<script type=\"importmap\">{ \"imports\": { \"kernway-ui\": \"/vendor/kernway-ui/index.js\", \"kernway-ui/\": \"/vendor/kernway-ui/\" } }</script>\n<ui-shell nav=\"drawer\">";
        std::fs::write(&page, html).unwrap();
        assert_eq!(import_map(html)[0], ("kernway-ui".to_string(), "/vendor/kernway-ui/index.js".to_string()));
        let dir = locate(&page, html).unwrap();
        assert_eq!(dir, k);
        let c = catalog(&dir);
        assert_eq!(c.elements.len(), 1);
        assert_eq!(c.elements[0].tag, "ui-shell");
        assert_eq!(c.elements[0].attrs[0].name, "nav");
        assert_eq!(c.elements[0].commands, ["toggle-nav", "close-nav"]);
        assert!(c.globals.is_empty(), "data-ui-* only from a manifest: the JS sets as many as it reads");
        // With a manifest beside it, the manifest's elements (and still the JS's data-ui-*).
        std::fs::write(k.join("custom-elements.json"), manifest().to_string()).unwrap();
        let c = catalog(&dir);
        assert_eq!(c.elements.len(), 2);
        assert_eq!(c.elements[0].attrs[0].values, ["full", "rail", "drawer"]);
        assert_eq!(c.globals, [Attr { name: "data-ui-slot".into(), values: vec!["brand".into(), "actions".into()], doc: "Where a child goes".into() }]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}

