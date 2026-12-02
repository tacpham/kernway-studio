//! Form view of a debug configuration (IntelliJ's "Run/Debug Configurations"
//! dialog), generic over languages.
//!
//! A configuration is always a JSON object (VS Code `launch.json` format) —
//! that is what gets saved, pasted and sent to the adapter. A *form* is just a
//! list of [`Field`]s describing how to edit some of its keys with proper
//! widgets (folder pickers, numbers, choices, env tables…). Each provider
//! describes its own form ([`super::providers::DebuggerProvider::form`]);
//! the UI renders it and every edit writes straight back into the JSON, so the
//! Form and JSON tabs can never disagree.
//!
//! Text conversion lives here (and is unit-tested) so the UI stays dumb:
//! [`Field::get`] renders a key as editable text, [`Field::set`] parses the
//! text back (empty text removes the key, so defaults apply).

use serde_json::{Map, Value as J, json};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Text,
    /// Unsigned number (ports, offsets).
    Number,
    /// Path to a folder (folder picker).
    Dir,
    /// Path to a file (file picker).
    File,
    /// One of `(value, label)`; the empty value means "key absent".
    Choice(Vec<(&'static str, &'static str)>),
    /// `"env": {"K": "V"}` edited as `K=V` lines.
    Env,
    /// Array of strings edited one per line.
    List,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub kind: Kind,
    /// Empty value is an error (shown in red).
    pub required: bool,
    /// Placeholder shown while empty.
    pub hint: String,
    /// Tooltip / explanation.
    pub help: String,
}

impl Field {
    pub fn new(key: &str, label: &str, kind: Kind) -> Self {
        Self { key: key.into(), label: label.into(), kind, required: false, hint: String::new(), help: String::new() }
    }
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }
    pub fn hint(mut self, h: &str) -> Self {
        self.hint = h.into();
        self
    }
    pub fn help(mut self, h: &str) -> Self {
        self.help = h.into();
        self
    }

    /// The key's current value as editable text.
    pub fn get(&self, raw: &J) -> String {
        let v = &raw[&self.key];
        match self.kind {
            Kind::Env => v
                .as_object()
                .map(|o| o.iter().map(|(k, v)| format!("{k}={}", v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))).collect::<Vec<_>>().join("\n"))
                .unwrap_or_default(),
            Kind::List => match v {
                J::Array(a) => a.iter().map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).collect::<Vec<_>>().join("\n"),
                J::String(s) => s.clone(),
                _ => String::new(),
            },
            _ => match v {
                J::Null => String::new(),
                J::String(s) => s.clone(),
                other => other.to_string(),
            },
        }
    }

    /// Write edited text back. Empty text removes the key. Returns an error
    /// message for invalid input (the key is left unchanged then).
    pub fn set(&self, raw: &mut J, text: &str) -> Result<(), String> {
        let Some(obj) = raw.as_object_mut() else { return Err("configuration is not an object".into()) };
        let t = text.trim();
        if t.is_empty() && self.key != "name" {
            obj.remove(&self.key);
            return Ok(());
        }
        let v = match &self.kind {
            Kind::Number => json!(t.parse::<u64>().map_err(|_| format!("{}: a number is expected", self.label))?),
            Kind::Env => {
                let mut m = Map::new();
                for line in t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
                    let (k, v) = line.split_once('=').ok_or_else(|| format!("{}: `{line}` is not NAME=value", self.label))?;
                    m.insert(k.trim().to_string(), json!(v.trim()));
                }
                J::Object(m)
            }
            Kind::List => J::Array(t.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| json!(l)).collect()),
            Kind::Choice(opts) if !opts.iter().any(|(v, _)| *v == t) => return Err(format!("{}: unknown option `{t}`", self.label)),
            _ => json!(text), // keep inner spaces of text exactly as typed
        };
        obj.insert(self.key.clone(), v);
        Ok(())
    }
}

/// A problem with a configuration, attached to a field (`key`) or to the
/// whole configuration (`key` empty). Errors disable "Debug"; warnings don't.
#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub key: String,
    pub message: String,
    pub error: bool,
}

impl Issue {
    pub fn error(key: &str, message: impl Into<String>) -> Self {
        Self { key: key.into(), message: message.into(), error: true }
    }
    pub fn warning(key: &str, message: impl Into<String>) -> Self {
        Self { key: key.into(), message: message.into(), error: false }
    }
}

/// A value offered in a field's drop-down (detected JDKs, server installs…).
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub value: String,
    pub label: String,
}

/// Generic checks every form gets: required fields must not be empty.
pub fn check_required(fields: &[Field], raw: &J) -> Vec<Issue> {
    fields
        .iter()
        .filter(|f| f.required && f.get(raw).trim().is_empty())
        .map(|f| Issue::error(&f.key, format!("{} is required", f.label)))
        .collect()
}

/// Fallback form for providers without a dedicated one: name plus every
/// scalar key already present in the configuration.
pub fn generic_form(raw: &J) -> Vec<Field> {
    let mut out = vec![Field::new("name", "Name", Kind::Text)];
    if let Some(o) = raw.as_object() {
        for (k, v) in o {
            if k == "name" || k == "type" {
                continue;
            }
            let kind = match v {
                J::Number(_) => Kind::Number,
                J::String(_) => Kind::Text,
                J::Array(a) if a.iter().all(|x| x.is_string()) => Kind::List,
                J::Object(m) if k == "env" && m.values().all(|x| x.is_string()) => Kind::Env,
                _ => continue, // nested structures: JSON tab
            };
            out.push(Field::new(k, k, kind));
        }
    }
    out
}

/// Parse what the user pasted into the JSON tab: one configuration object,
/// an array of them, or a whole `launch.json` (`{"configurations": […]}`,
/// comments and trailing commas allowed).
pub fn parse_pasted(text: &str) -> Result<Vec<J>, String> {
    let v: J = serde_json::from_str(&super::config::strip_jsonc(text)).map_err(|e| format!("invalid JSON: {e}"))?;
    let list = match v {
        J::Object(ref o) if o.contains_key("configurations") => o["configurations"].as_array().cloned().unwrap_or_default(),
        J::Array(a) => a,
        J::Object(_) => vec![v],
        _ => return Err("expected a configuration object, an array, or a launch.json".into()),
    };
    if list.is_empty() {
        return Err("no configurations found".into());
    }
    for c in &list {
        if !c.is_object() {
            return Err("every configuration must be a JSON object".into());
        }
        if c["name"].as_str().is_none_or(|s| s.trim().is_empty()) {
            return Err("\"name\" is required".into());
        }
        if c["type"].as_str().is_none() {
            return Err(format!("\"{}\": \"type\" is required (java, coreclr, debugpy, go, lldb-dap, …)", c["name"].as_str().unwrap_or("")));
        }
    }
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let mut raw = json!({ "name": "T", "type": "java", "port": 5005, "env": { "A": "1" }, "sourceRoots": ["/a", "/b"] });
        let port = Field::new("port", "Port", Kind::Number);
        assert_eq!(port.get(&raw), "5005");
        port.set(&mut raw, "8787").unwrap();
        assert_eq!(raw["port"], 8787);
        assert!(port.set(&mut raw, "abc").is_err());
        assert_eq!(raw["port"], 8787, "invalid input leaves the value");
        port.set(&mut raw, "").unwrap();
        assert!(raw.get("port").is_none(), "empty removes the key");

        let env = Field::new("env", "Env", Kind::Env);
        assert_eq!(env.get(&raw), "A=1");
        env.set(&mut raw, "JAVA_OPTS=-Xmx1g -Da=b\n\n# comment\nB = 2").unwrap();
        assert_eq!(raw["env"], json!({ "JAVA_OPTS": "-Xmx1g -Da=b", "B": "2" }));
        assert!(env.set(&mut raw, "oops").is_err());

        let roots = Field::new("sourceRoots", "Roots", Kind::List);
        assert_eq!(roots.get(&raw), "/a\n/b");
        roots.set(&mut raw, "/x\n  /y  \n").unwrap();
        assert_eq!(raw["sourceRoots"], json!(["/x", "/y"]));

        let srv = Field::new("server", "Server", Kind::Choice(vec![("", "None"), ("tomcat", "Tomcat")]));
        srv.set(&mut raw, "tomcat").unwrap();
        assert_eq!(raw["server"], "tomcat");
        assert!(srv.set(&mut raw, "jetty").is_err());
        srv.set(&mut raw, "").unwrap();
        assert!(raw.get("server").is_none());
    }

    #[test]
    fn pasting() {
        assert_eq!(parse_pasted(r#"{"name":"a","type":"java"}"#).unwrap().len(), 1);
        let launch = r#"{ // VS Code file
            "version": "0.2.0",
            "configurations": [ {"name":"a","type":"java"}, {"name":"b","type":"debugpy",}, ] }"#;
        assert_eq!(parse_pasted(launch).unwrap().len(), 2);
        assert!(parse_pasted(r#"{"name":"a"}"#).unwrap_err().contains("type"));
        assert!(parse_pasted("nope").is_err());
        let g = generic_form(&json!({ "name": "x", "type": "debugpy", "program": "a.py", "args": ["1"], "justMyCode": true }));
        // The file's own order (JSON objects keep their key order).
        assert_eq!(g.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["name", "program", "args"]);
    }
}
