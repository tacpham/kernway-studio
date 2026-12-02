//! The simulated writes: files and folders the script would have created,
//! changed or deleted. Kept here so that what the script does next sees
//! them (`[ -f out.txt ]`, `cat out.txt`, `Test-Path`), while the real file
//! system is never touched. Paths are absolute, `/`-separated.

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    File(String),
    Dir,
    Deleted,
}

#[derive(Clone, Debug, Default)]
pub struct Vfs {
    entries: BTreeMap<String, Entry>,
}

/// `path` made absolute against `cwd`, `.` and `..` resolved.
pub fn absolute(cwd: &str, path: &str) -> String {
    let joined = if path.starts_with('/') || is_windows_abs(path) { path.to_string() } else { format!("{}/{path}", cwd.trim_end_matches('/')) };
    let joined = joined.replace('\\', "/");
    let (prefix, rest) = if is_windows_abs(&joined) { (joined[..2].to_string(), joined[2..].to_string()) } else { (String::new(), joined) };
    let mut parts: Vec<&str> = vec![];
    for p in rest.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    format!("{prefix}/{}", parts.join("/"))
}

fn is_windows_abs(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

impl Vfs {
    /// What the simulation knows about `path`: None = ask the real system.
    pub fn get(&self, path: &str) -> Option<&Entry> {
        if let Some(e) = self.entries.get(path) {
            return Some(e);
        }
        // Inside a deleted folder: deleted.
        if let Some(e) = self.entries.iter().find(|(p, e)| **e == Entry::Deleted && path.starts_with(&format!("{p}/"))).map(|(_, e)| e) {
            return Some(e);
        }
        // The parent of something created (`mkdir -p a/b` makes `a`).
        static DIR: Entry = Entry::Dir;
        let inside = format!("{}/", path.trim_end_matches('/'));
        self.entries.iter().any(|(p, e)| *e != Entry::Deleted && p.starts_with(&inside)).then_some(&DIR)
    }

    pub fn write(&mut self, path: &str, text: String, append: bool) {
        let old = match (append, self.get(path)) {
            (true, Some(Entry::File(t))) => t.clone(),
            _ => String::new(),
        };
        self.entries.insert(path.to_string(), Entry::File(old + &text));
    }

    /// Append to a file the simulation does not know yet: `real` is its
    /// current content on the target.
    pub fn append_to_real(&mut self, path: &str, real: String, text: &str) {
        self.entries.insert(path.to_string(), Entry::File(real + text));
    }

    pub fn mkdir(&mut self, path: &str) {
        self.entries.insert(path.to_string(), Entry::Dir);
    }

    pub fn delete(&mut self, path: &str) {
        let inside = format!("{path}/");
        self.entries.retain(|p, _| !p.starts_with(&inside));
        self.entries.insert(path.to_string(), Entry::Deleted);
    }

    /// Simulated entries directly inside `dir` (for listings): name → entry.
    pub fn children(&self, dir: &str) -> Vec<(String, &Entry)> {
        let prefix = format!("{}/", dir.trim_end_matches('/'));
        self.entries.iter().filter_map(|(p, e)| p.strip_prefix(&prefix).filter(|r| !r.contains('/')).map(|r| (r.to_string(), e))).collect()
    }

    /// Every simulated change, for the Variables view ("Simulated files").
    pub fn summary(&self) -> Vec<(String, String)> {
        self.entries
            .iter()
            .map(|(p, e)| {
                let what = match e {
                    Entry::File(t) => format!("file, {} bytes: {}", t.len(), crate::core::clip(t.lines().next().unwrap_or(""), 60)),
                    Entry::Dir => "folder (created)".into(),
                    Entry::Deleted => "deleted".into(),
                };
                (p.clone(), what)
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_overlay() {
        assert_eq!(absolute("/home/a", "b/../c/./d"), "/home/a/c/d");
        assert_eq!(absolute("/home/a", "/etc/x"), "/etc/x");
        assert_eq!(absolute("C:\\Users\\a", "b\\c"), "C:/Users/a/b/c");
        let mut v = Vfs::default();
        v.write("/t/a.txt", "x\n".into(), false);
        v.write("/t/a.txt", "y\n".into(), true);
        assert_eq!(v.get("/t/a.txt"), Some(&Entry::File("x\ny\n".into())));
        v.mkdir("/t/out");
        v.write("/t/out/f", "1".into(), false);
        assert_eq!(v.children("/t").len(), 2);
        v.delete("/t");
        assert_eq!(v.get("/t/a.txt"), Some(&Entry::Deleted));
        assert_eq!(v.get("/t/out/f"), Some(&Entry::Deleted));
        assert_eq!(v.get("/elsewhere"), None);
    }
}
