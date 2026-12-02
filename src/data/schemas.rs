//! JSON Schemas for data files, as VS Code and IntelliJ find them:
//!
//! 1. the schema a file names (`"$schema"` in JSON, the
//!    `# yaml-language-server: $schema=…` comment in YAML) — a file or a URL;
//! 2. else the SchemaStore catalog (schemastore.org): a schema by file name —
//!    package.json, tsconfig.json, docker-compose.yml, GitHub workflows…;
//! 3. else, for YAML, a Kubernetes object by its `apiVersion` and `kind`.
//!
//! Schemas from the web are downloaded once and kept in
//! `<config>/kernway/schemas/` (fresh for a week; an older copy is used when
//! the network is not there). `$ref`s to other URLs are fetched the same way.
//! `KERNWAY_OFFLINE=1`: nothing is downloaded, only kept copies are used.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

/// SchemaStore's catalog: every schema with the file names it is for.
pub const CATALOG: &str = "https://www.schemastore.org/api/json/catalog.json";

/// Kubernetes schemas (standalone: no `$ref` to fetch), by version.
const KUBERNETES: &str = "https://raw.githubusercontent.com/yannh/kubernetes-json-schema/master/v1.31.0-standalone-strict";

/// How long a downloaded schema is used before it is fetched again.
const FRESH: Duration = Duration::from_secs(7 * 24 * 3600);

/// Where a schema is.
#[derive(Clone, Debug, PartialEq)]
pub enum SchemaRef {
    File(PathBuf),
    Url(String),
}

impl SchemaRef {
    /// A schema named in a file (`$schema`, a modeline): a URL, `file://…`,
    /// or a path relative to that file.
    pub fn named(s: &str, file: &Path) -> SchemaRef {
        if s.starts_with("http://") || s.starts_with("https://") {
            return SchemaRef::Url(s.to_string());
        }
        let s = s.strip_prefix("file://").unwrap_or(s);
        let p = Path::new(s);
        SchemaRef::File(if p.is_absolute() { p.to_path_buf() } else { file.parent().unwrap_or(Path::new(".")).join(p) })
    }

    pub fn text(&self) -> String {
        match self {
            SchemaRef::File(p) => p.display().to_string(),
            SchemaRef::Url(u) => u.clone(),
        }
    }

    /// The schema itself.
    pub fn load(&self) -> Result<Value, String> {
        match self {
            SchemaRef::File(p) => {
                let t = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
                serde_json::from_str(&t).map_err(|e| format!("{}: {e}", p.display()))
            }
            SchemaRef::Url(u) => get(u),
        }
    }
}

/// No downloads (`KERNWAY_OFFLINE=1`).
pub fn offline() -> bool {
    std::env::var("KERNWAY_OFFLINE").is_ok_and(|v| !v.is_empty() && v != "0")
}

fn cache_dir() -> Option<PathBuf> {
    crate::settings::config_dir().map(|d| d.join("schemas"))
}

fn cache_file(url: &str) -> Option<PathBuf> {
    Some(cache_dir()?.join(format!("{}.json", &crate::tools::sha256_hex(url.as_bytes())[..32])))
}

/// A schema (or the catalog) from the web: the kept copy while it is fresh,
/// else downloaded again — the older copy when that fails.
pub fn get(url: &str) -> Result<Value, String> {
    let kept = cache_file(url);
    let read = |p: &Path| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let age = kept.as_ref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok()).and_then(|m| SystemTime::now().duration_since(m).ok());
    if let (Some(p), Some(age)) = (&kept, age)
        && (age < FRESH || offline())
        && let Some(v) = read(p)
    {
        return Ok(v);
    }
    if offline() {
        return Err(format!("{url}: not downloaded (KERNWAY_OFFLINE)"));
    }
    let dir = cache_dir().ok_or("no config folder to keep schemas in")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("download-{}-{:?}.tmp", std::process::id(), std::thread::current().id()));
    let fetched = crate::tools::curl(url, &tmp).and_then(|_| {
        let t = std::fs::read_to_string(&tmp).map_err(|e| e.to_string())?;
        serde_json::from_str::<Value>(&t).map(|v| (v, t)).map_err(|e| format!("{url} is not JSON: {e}"))
    });
    match fetched {
        Ok((v, _)) => {
            if let Some(p) = &kept {
                let _ = std::fs::rename(&tmp, p);
            }
            let _ = std::fs::remove_file(&tmp);
            Ok(v)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            // Stale is better than nothing (no network now).
            kept.as_deref().and_then(read).ok_or(e)
        }
    }
}

/// Fetches the schemas a schema refers to (`$ref` to another URL).
struct Retriever;

impl jsonschema::Retrieve for Retriever {
    fn retrieve(&self, uri: &jsonschema::Uri<String>) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        let u = uri.as_str();
        if u.starts_with("http://") || u.starts_with("https://") {
            // A fragment is resolved inside the document fetched.
            return get(u.split('#').next().unwrap_or(u)).map_err(Into::into);
        }
        if let Some(p) = u.strip_prefix("file://") {
            return SchemaRef::File(PathBuf::from(p)).load().map_err(Into::into);
        }
        Err(format!("cannot fetch {u}").into())
    }
}

/// A validator for `schema`, its `$ref`s fetched as needed.
pub fn validator(schema: &Value) -> Result<jsonschema::Validator, String> {
    jsonschema::options().with_retriever(Retriever).build(schema).map_err(|e| format!("the schema is not valid: {e}"))
}

/// A validator kept: (schema, the file's modified time, the validator).
type Built = (String, Option<SystemTime>, std::sync::Arc<jsonschema::Validator>);

/// The validator of a schema, built once and kept (building one is the slow
/// part: a file is checked again on every pause in typing). A file schema is
/// built again when the file changes.
pub fn validator_of(r: &SchemaRef) -> Result<std::sync::Arc<jsonschema::Validator>, String> {
    static BUILT: Mutex<Vec<Built>> = Mutex::new(vec![]);
    let key = r.text();
    let stamp = match r {
        SchemaRef::File(p) => std::fs::metadata(p).and_then(|m| m.modified()).ok(),
        SchemaRef::Url(_) => None,
    };
    if let Some(v) = BUILT.lock().ok().and_then(|b| b.iter().find(|(k, s, _)| *k == key && *s == stamp).map(|(_, _, v)| v.clone())) {
        return Ok(v);
    }
    let v = std::sync::Arc::new(validator(&r.load()?)?);
    if let Ok(mut b) = BUILT.lock() {
        b.retain(|(k, _, _)| *k != key);
        b.push((key, stamp, v.clone()));
    }
    Ok(v)
}

/// The schema a file was checked against, and what happened to it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SchemaUse {
    /// Where it came from: the file's own (`$schema`, a modeline), SchemaStore's, Kubernetes'.
    pub schema: Option<String>,
    pub from_catalog: bool,
    /// It could not be had (no network and no kept copy, not JSON…).
    pub error: Option<String>,
}

/// Check `doc` against `schema`: (JSON pointer of the value, message).
pub fn errors(schema: &Value, doc: &Value) -> Result<Vec<(String, String)>, String> {
    let v = validator(schema)?;
    Ok(v.iter_errors(doc).map(|e| (e.instance_path().to_string(), e.to_string())).collect())
}

/// The catalog as matchers: (patterns, schema URL), most specific first.
struct Catalog {
    set: globset::GlobSet,
    /// For each glob of `set`: its schema URL and how specific it is.
    urls: Vec<(String, usize)>,
}

fn catalog() -> Option<&'static Catalog> {
    // Built once per run (a failed load is tried again next time).
    static C: OnceLock<Catalog> = OnceLock::new();
    static TRYING: Mutex<()> = Mutex::new(());
    if let Some(c) = C.get() {
        return Some(c);
    }
    let _one = TRYING.lock().ok()?;
    if let Some(c) = C.get() {
        return Some(c);
    }
    let v = get(CATALOG).ok()?;
    let mut b = globset::GlobSetBuilder::new();
    let mut urls = vec![];
    for s in v["schemas"].as_array()? {
        let Some(url) = s["url"].as_str() else { continue };
        for m in s["fileMatch"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            // Negations ("!…") narrow other patterns: left out (rare).
            if m.starts_with('!') {
                continue;
            }
            let m = m.trim_start_matches("./");
            // A bare name matches that name in any folder; a path, its tail.
            let pat = if m.contains('/') { format!("**/{}", m.trim_start_matches("**/")) } else { format!("**/{m}") };
            if let Ok(g) = globset::GlobBuilder::new(&pat).literal_separator(true).build() {
                b.add(g);
                // More literal characters = more specific (package.json over *.json).
                urls.push((url.to_string(), m.chars().filter(|c| !matches!(c, '*' | '?' | '[' | ']' | '{' | '}')).count()));
            }
        }
    }
    let set = b.build().ok()?;
    let _ = C.set(Catalog { set, urls });
    C.get()
}

/// The schema SchemaStore has for a file, by its path (None: none, or the
/// catalog cannot be had).
pub fn for_file(path: &Path) -> Option<String> {
    let c = catalog()?;
    let p = path.to_string_lossy().replace('\\', "/");
    c.set.matches(&p).into_iter().map(|i| &c.urls[i]).max_by_key(|(_, n)| *n).map(|(u, _)| u.clone())
}

/// The schema of a Kubernetes object (`apiVersion: apps/v1`, `kind: Deployment`).
pub fn kubernetes(doc: &Value) -> Option<String> {
    let api = doc.get("apiVersion")?.as_str()?;
    let kind = doc.get("kind")?.as_str()?.to_ascii_lowercase();
    if kind.is_empty() || !kind.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let file = match api.split_once('/') {
        // "apps/v1" → deployment-apps-v1; "networking.k8s.io/v1" → ingress-networking-v1.
        Some((group, version)) => format!("{kind}-{}-{version}", group.split('.').next().unwrap_or(group)),
        None => format!("{kind}-{api}"),
    };
    Some(format!("{KUBERNETES}/{file}.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_schemas() {
        let f = Path::new("/p/a/b.json");
        assert_eq!(SchemaRef::named("s.json", f), SchemaRef::File("/p/a/s.json".into()));
        assert_eq!(SchemaRef::named("file:///x/s.json", f), SchemaRef::File("/x/s.json".into()));
        assert_eq!(SchemaRef::named("https://json.schemastore.org/package", f), SchemaRef::Url("https://json.schemastore.org/package".into()));
    }

    #[test]
    fn kubernetes_kinds() {
        let d = serde_json::json!({ "apiVersion": "apps/v1", "kind": "Deployment" });
        assert_eq!(kubernetes(&d).unwrap(), format!("{KUBERNETES}/deployment-apps-v1.json"));
        let d = serde_json::json!({ "apiVersion": "v1", "kind": "Service" });
        assert!(kubernetes(&d).unwrap().ends_with("/service-v1.json"));
        let d = serde_json::json!({ "apiVersion": "networking.k8s.io/v1", "kind": "Ingress" });
        assert!(kubernetes(&d).unwrap().ends_with("/ingress-networking-v1.json"));
        assert_eq!(kubernetes(&serde_json::json!({ "name": "x" })), None);
    }

    /// Needs the network once (then the kept copy): skipped offline.
    #[test]
    fn the_catalog_knows_common_files() {
        if offline() || get(CATALOG).is_err() {
            return eprintln!("no network and no kept catalog — skipping");
        }
        assert!(for_file(Path::new("/p/package.json")).is_some_and(|u| u.contains("package")));
        assert!(for_file(Path::new("/p/.github/workflows/ci.yml")).is_some_and(|u| u.contains("github-workflow")));
        assert!(for_file(Path::new("/p/docker-compose.yml")).is_some());
        assert_eq!(for_file(Path::new("/p/random-data-1234.json")), None);
    }
}
