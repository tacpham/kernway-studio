//! Build script: embed the icon and version info into kernway.exe on Windows,
//! so Explorer, the taskbar and Alt-Tab show the K logo even before a window
//! exists (the runtime window icon alone does not cover the file or pinned
//! shortcuts). Other platforms: nothing to do here — macOS gets its icon from
//! the .app bundle (scripts/build.sh), Linux from the .desktop file.
//!
//! Also: the built-in code templates (`assets/templates/<language>.json`,
//! src/templates.rs) are embedded as a list generated here, so a new
//! language's file needs no code change.
//!
//! And: the built-in modules' digests (`src/modules/<id>.rs` or
//! `src/modules/<id>/`) with their signatures (`assets/module-signatures/<id>.json`),
//! so kernway can tell who signed each one and whether it changed since
//! (src/module/sign.rs computes the digest the same way).

fn main() {
    println!("cargo:rerun-if-changed=assets/brand/kernway.ico");
    templates();
    modules();
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/brand/kernway.ico");
        res.set("ProductName", "kernway studio");
        res.set("FileDescription", "kernway studio");
        res.compile().expect("embed the Windows icon resource");
    }
}

/// `$OUT_DIR/templates.rs`: `BUILTIN = &[("java", include_str!(…)), …]`.
fn templates() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/templates");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect()).unwrap_or_default();
    files.sort();
    let mut out = String::from("/// Built-in templates: (language id, JSON).\npub const BUILTIN: &[(&str, &str)] = &[\n");
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
        let id = f.file_stem().unwrap().to_string_lossy();
        out.push_str(&format!("    ({id:?}, include_str!({:?})),\n", f.display().to_string()));
    }
    out.push_str("];\n");
    let dst = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("templates.rs");
    std::fs::write(dst, out).unwrap();
}

/// `$OUT_DIR/modules.rs`: `SOURCES = &[(source, digest), …]` and `SIGNATURES = &[(module id, JSON), …]`.
fn modules() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = root.join("src/modules");
    let sigs = root.join("assets/module-signatures");
    println!("cargo:rerun-if-changed={}", src.display());
    println!("cargo:rerun-if-changed={}", sigs.display());
    let mut ids: Vec<(String, std::path::PathBuf)> = std::fs::read_dir(&src)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir() || (p.extension().is_some_and(|x| x == "rs") && p.file_stem().is_some_and(|s| s != "mod")))
                .map(|p| (p.file_stem().unwrap().to_string_lossy().into_owned(), p))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    let mut out = String::from("/// Built-in modules' sources: (name under src/modules, digest of its files).\npub const SOURCES: &[(&str, &str)] = &[\n");
    for (id, path) in &ids {
        let mut files = vec![];
        if path.is_dir() {
            collect(path, path, &mut files);
        } else {
            files.push((path.file_name().unwrap().to_string_lossy().into_owned(), path.clone()));
        }
        files.sort();
        let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
        for (rel, p) in &files {
            println!("cargo:rerun-if-changed={}", p.display());
            let bytes = std::fs::read(p).unwrap();
            ctx.update(rel.as_bytes());
            ctx.update(&[0]);
            ctx.update(&(bytes.len() as u64).to_le_bytes());
            ctx.update(&bytes);
        }
        let digest: String = ctx.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
        out.push_str(&format!("    ({id:?}, \"sha256:{digest}\"),\n"));
    }
    out.push_str("];\n");
    // The signatures, by module id (several modules may share one source).
    out.push_str("/// Built-in modules' signatures: (module id, signature JSON).\npub const SIGNATURES: &[(&str, &str)] = &[\n");
    let mut sig_files: Vec<std::path::PathBuf> = std::fs::read_dir(&sigs).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect()).unwrap_or_default();
    sig_files.sort();
    for f in &sig_files {
        println!("cargo:rerun-if-changed={}", f.display());
        let id = f.file_stem().unwrap().to_string_lossy();
        out.push_str(&format!("    ({id:?}, include_str!({:?})),\n", f.display().to_string()));
    }
    out.push_str("];\n");
    std::fs::write(std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("modules.rs"), out).unwrap();
}

fn collect(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, std::path::PathBuf)>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(root, &p, out);
        } else {
            let rel = p.strip_prefix(root).unwrap().components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
            out.push((rel, p));
        }
    }
}
