//! Language servers on `samples/code-nav`, end to end: install (into kernway's
//! tools folder) when missing, then Go to Declaration, Find Usages and Call
//! Hierarchy through the same client the editor uses.
//!
//! Slow (servers index the project) and needs the network the first time:
//! runs only with `KERNWAY_LSP_LIVE=1`; a language whose toolchain is missing
//! (no Node.js, no Go, Java < 21…) is reported and skipped.

use kernway::lsp::{self, Client, servers::Server};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn sample(p: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/code-nav").join(p).canonicalize().unwrap()
}

fn live() -> bool {
    std::env::var("KERNWAY_LSP_LIVE").is_ok()
}

/// (line, col) of the first `word` on a line containing `marker`.
fn find(text: &str, marker: &str, word: &str) -> (usize, usize) {
    for (i, l) in text.lines().enumerate() {
        if l.contains(marker)
            && let Some(b) = l.find(word)
        {
            return (i, l[..b].chars().count());
        }
    }
    panic!("{marker} / {word} not found");
}

fn ask(c: &mut Client, method: &str, params: serde_json::Value, wait: Duration) -> serde_json::Value {
    c.send(method, params).unwrap().recv_timeout(wait).expect("timeout").unwrap_or_else(|e| panic!("{method}: {e}"))
}

/// Ask until the answer is non-empty (servers answer empty while indexing).
fn ask_until(c: &mut Client, method: &str, params: serde_json::Value, ok: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
    let t0 = Instant::now();
    loop {
        // "content modified" / "waiting for cargo metadata": the server is still indexing.
        let v = match c.send(method, params.clone()).unwrap().recv_timeout(Duration::from_secs(120)).expect("timeout") {
            Ok(v) => v,
            Err(e) if t0.elapsed() < Duration::from_secs(240) => {
                eprintln!("  retry {method}: {e}");
                std::thread::sleep(Duration::from_millis(700));
                continue;
            }
            Err(e) => panic!("{method}: {e}"),
        };
        if ok(&v) || t0.elapsed() > Duration::from_secs(240) {
            return v;
        }
        std::thread::sleep(Duration::from_millis(700));
    }
}

/// Navigation in one language: definition of the call to `price` in
/// `line_total`, its usages, and its callers' callers.
fn check(server: Server, def_file: &str, use_file: &str, price: &str, line_total: &str, order_total: &str) {
    if !server.installed() {
        match server.install(&|l| eprintln!("[{}] {l}", server.name())) {
            Ok(_) => {}
            Err(e) => {
                eprintln!("SKIP {}: {e}", server.name());
                return;
            }
        }
    }
    let def = sample(def_file);
    let root = server.root(&def, Some(&sample(".")));
    let (cmd, args) = server.command(&root).expect("command");
    let mut c = Client::start(server.name(), &cmd, &args, &root, &kernway::lsp::servers::server_env(server, &root), server.init_options()).unwrap_or_else(|e| panic!("{e}"));
    let text = std::fs::read_to_string(&def).unwrap();
    c.sync(&def, &text, 1).unwrap();
    let other = sample(use_file);
    let other_text = std::fs::read_to_string(&other).unwrap();
    c.sync(&other, &other_text, 1).unwrap();
    // Go to Declaration: the call `price(...)` inside the line total → its definition.
    let call = find(&text, &format!("{price}("), price);
    let call = {
        // The second occurrence (the call), not the definition.
        let mut it = text.lines().enumerate().filter_map(|(i, l)| l.find(&format!("{price}(")).map(|b| (i, l[..b].chars().count())));
        let first = it.next().unwrap();
        it.next().unwrap_or(first).max(call)
    };
    let v = ask_until(&mut c, "textDocument/definition", lsp::position_params(&def, &text, call.0, call.1), |v| !lsp::locations(v).is_empty());
    let locs = lsp::locations(&v);
    if locs.is_empty() {
        // What the server said: diagnostics and log messages, then its stderr.
        for n in c.notes.try_iter() {
            eprintln!("  note: {}", &n.to_string()[..n.to_string().len().min(400)]);
        }
        panic!("{}: no definition\n{}", server.name(), c.stderr_tail(30));
    }
    let decl_line = text.lines().position(|l| l.contains(price) && !l.contains(&format!("{price}(line")) && !l.contains(&format!("{price}(l.")) && !l.contains(&format!("{price}(&")) && !l.contains("return") && !l.contains("=>  ")).unwrap();
    assert_eq!(locs[0].path, def, "{}", server.name());
    assert!(locs[0].line as usize <= call.0, "{}: definition line {} (call at {})", server.name(), locs[0].line, call.0);
    let _ = decl_line;
    // Find Usages of line_total: the definition file and the orders file.
    let lt = find(&text, line_total, line_total);
    let mut p = lsp::position_params(&def, &text, lt.0, lt.1);
    p["context"] = serde_json::json!({ "includeDeclaration": true });
    let v = ask_until(&mut c, "textDocument/references", p, |v| lsp::locations(v).iter().any(|l| l.path == other));
    let refs = lsp::locations(&v);
    assert!(refs.iter().any(|l| l.path == other), "{}: usage in {use_file} missing: {refs:?}", server.name());
    // Call Hierarchy: price ← line_total ← order_total (when the server has it).
    if c.capabilities.get("callHierarchyProvider").is_none_or(|v| v.is_null() || v == &serde_json::json!(false)) {
        eprintln!("OK {} (no call hierarchy in this server)", server.name());
        return c.shutdown();
    }
    let pd = text.lines().enumerate().find_map(|(i, l)| {
        let b = l.find(price)?;
        let is_decl = ["fn ", "fun ", "def ", "function ", "func ", "static double ", "double "].iter().any(|k| l.contains(&format!("{k}{price}")));
        is_decl.then(|| (i, l[..b].chars().count()))
    });
    let Some(pd) = pd else { panic!("{}: declaration of {price} not found", server.name()) };
    let v = ask_until(&mut c, "textDocument/prepareCallHierarchy", lsp::position_params(&def, &text, pd.0, pd.1), |v| !lsp::call_items(v).is_empty());
    let items = lsp::call_items(&v);
    if items.is_empty() {
        eprintln!("NOTE {}: no call hierarchy support", server.name());
    } else {
        let v = ask(&mut c, "callHierarchy/incomingCalls", serde_json::json!({ "item": items[0].raw }), Duration::from_secs(60));
        let callers = lsp::calls(&v, true);
        assert!(callers.iter().any(|(it, _)| it.name.contains(line_total)), "{}: callers of {price}: {:?}", server.name(), callers.iter().map(|c| &c.0.name).collect::<Vec<_>>());
        let lt_item = callers.iter().find(|(it, _)| it.name.contains(line_total)).unwrap().0.raw.clone();
        let v = ask(&mut c, "callHierarchy/incomingCalls", serde_json::json!({ "item": lt_item }), Duration::from_secs(60));
        let up = lsp::calls(&v, true);
        assert!(up.iter().any(|(it, _)| it.name.contains(order_total)), "{}: callers of {line_total}: {:?}", server.name(), up.iter().map(|c| &c.0.name).collect::<Vec<_>>());
    }
    eprintln!("OK {}", server.name());
    c.shutdown();
}

#[test]
fn rust_analyzer() {
    if live() {
        check(Server::RustAnalyzer, "rust/src/pricing.rs", "rust/src/lib.rs", "price_of", "line_total", "order_total");
    }
}

#[test]
fn pyright() {
    if live() {
        check(Server::Pyright, "python/shop/pricing.py", "python/shop/orders.py", "price_of", "line_total", "order_total");
    }
}

#[test]
fn typescript() {
    if live() {
        check(Server::TypeScript, "typescript/src/pricing.ts", "typescript/src/orders.ts", "priceOf", "lineTotal", "orderTotal");
    }
}

#[test]
fn jdtls() {
    if live() {
        check(Server::Jdtls, "java/src/main/java/shop/Pricing.java", "java/src/main/java/shop/Orders.java", "priceOf", "lineTotal", "orderTotal");
    }
}

#[test]
fn csharp_ls() {
    if live() {
        check(Server::CSharpLs, "csharp/Pricing.cs", "csharp/Orders.cs", "PriceOf", "LineTotal", "OrderTotal");
    }
}

#[test]
fn gopls() {
    if live() {
        check(Server::Gopls, "go/pricing.go", "go/orders.go", "PriceOf", "LineTotal", "OrderTotal");
    }
}

#[test]
fn sourcekit_lsp() {
    if live() {
        check(Server::SourceKit, "swift/Sources/Shop/Pricing.swift", "swift/Sources/Shop/Orders.swift", "priceOf", "lineTotal", "orderTotal");
    }
}

#[test]
fn kotlin_lsp() {
    if live() {
        check(Server::KotlinLsp, "kotlin/src/main/kotlin/shop/Pricing.kt", "kotlin/src/main/kotlin/shop/Orders.kt", "priceOf", "lineTotal", "orderTotal");
    }
}

/// groovy-language-server resolves less than the others: qualified calls
/// (`Pricing.priceOf`), usages from a call site, hover; no call hierarchy.
#[test]
fn groovy_language_server() {
    if !live() {
        return;
    }
    let server = Server::GroovyLs;
    if !server.installed()
        && let Err(e) = server.install(&|l| eprintln!("[groovy] {l}"))
    {
        return eprintln!("SKIP groovy-language-server: {e}");
    }
    let def = sample("groovy/src/main/groovy/shop/Pricing.groovy");
    let other = sample("groovy/src/main/groovy/shop/Orders.groovy");
    let root = server.root(&def, Some(&sample(".")));
    assert_eq!(root, sample("groovy"), "settings.gradle marks the project");
    let (cmd, args) = server.command(&root).expect("command");
    let mut c = Client::start(server.name(), &cmd, &args, &root, &[], server.init_options()).unwrap_or_else(|e| panic!("{e}"));
    let (text, other_text) = (std::fs::read_to_string(&def).unwrap(), std::fs::read_to_string(&other).unwrap());
    c.sync(&def, &text, 1).unwrap();
    c.sync(&other, &other_text, 1).unwrap();
    // Orders → Pricing.lineTotal (another file)
    let call = find(&other_text, "Pricing.lineTotal(", "lineTotal");
    let v = ask_until(&mut c, "textDocument/definition", lsp::position_params(&other, &other_text, call.0, call.1), |v| !lsp::locations(v).is_empty());
    let decl = text.lines().position(|l| l.contains("static double lineTotal")).unwrap();
    assert_eq!(lsp::locations(&v).first().map(|l| (l.path.clone(), l.line as usize)), Some((def.clone(), decl)), "{v}");
    // Pricing.priceOf → its declaration (same file)
    let pc = find(&text, "Pricing.priceOf(", "priceOf");
    let v = ask_until(&mut c, "textDocument/definition", lsp::position_params(&def, &text, pc.0, pc.1), |v| !lsp::locations(v).is_empty());
    let pdecl = text.lines().position(|l| l.contains("static double priceOf")).unwrap();
    assert_eq!(lsp::locations(&v).first().map(|l| l.line as usize), Some(pdecl), "{v}");
    // Find Usages from the call: the declaration and the call
    let mut p = lsp::position_params(&other, &other_text, call.0, call.1);
    p["context"] = serde_json::json!({ "includeDeclaration": true });
    let v = ask_until(&mut c, "textDocument/references", p, |v| lsp::locations(v).len() >= 2);
    let refs = lsp::locations(&v);
    assert!(refs.iter().any(|l| l.path == def) && refs.iter().any(|l| l.path == other), "{refs:?}");
    // Hover: signature and doc comment
    let v = ask_until(&mut c, "textDocument/hover", lsp::position_params(&def, &text, pc.0, pc.1), |v| !v.is_null());
    assert!(v.to_string().contains("static double priceOf(String sku)"), "{v}");
    eprintln!("OK groovy-language-server");
    c.shutdown();
}

/// asm-lsp: Go to Declaration of a label, and the instruction reference on
/// hover (no call hierarchy in assembly).
#[test]
fn asm_lsp() {
    if !live() {
        return;
    }
    let server = Server::AsmLsp;
    if !server.installed()
        && let Err(e) = server.install(&|l| eprintln!("[asm-lsp] {l}"))
    {
        return eprintln!("SKIP asm-lsp: {e}");
    }
    // ARM64 (GNU as) and x86-64 (NASM): same checks.
    for (file, call_line, label, instr_line, instr) in [
        ("asm/pricing.s", "bl      _price_of", "_price_of:", "mul     x0, x0, x1", "mul"),
        ("asm-x86/pricing.asm", "call    price_of", "price_of:", "imul    rax, rdi, 25", "imul"),
    ] {
        let def = sample(file);
        let root = server.root(&def, Some(&sample(".")));
        assert_eq!(root, def.parent().unwrap(), "the Makefile marks the project");
        eprintln!("{file}: {:?}", kernway::lsp::servers::asm_dialect(&root));
        let (cmd, args) = server.command(&root).expect("command");
        let mut c = Client::start(server.name(), &cmd, &args, &root, &kernway::lsp::servers::server_env(server, &root), server.init_options()).unwrap_or_else(|e| panic!("{e}"));
        let text = std::fs::read_to_string(&def).unwrap();
        c.sync(&def, &text, 1).unwrap();
        // the call → the label
        let word = label.trim_end_matches(':');
        let call = find(&text, call_line, word);
        let v = ask_until(&mut c, "textDocument/definition", lsp::position_params(&def, &text, call.0, call.1), |v| !lsp::locations(v).is_empty());
        let locs = lsp::locations(&v);
        let at = text.lines().position(|l| l.starts_with(label)).unwrap();
        assert_eq!((locs.first().map(|l| l.path.clone()), locs.first().map(|l| l.line as usize)), (Some(def.clone()), Some(at)), "{file}: {v}");
        // hover on the instruction: its reference
        let p = find(&text, instr_line, instr);
        let v = ask_until(&mut c, "textDocument/hover", lsp::position_params(&def, &text, p.0, p.1), |v| !v.is_null());
        let hover = v.to_string().to_lowercase();
        assert!(hover.contains("multiply"), "{file}: hover of {instr}: {v}");
        eprintln!("OK asm-lsp {file}: definition + hover: {}", &v.to_string()[..120.min(v.to_string().len())]);
        c.shutdown();
    }
}

/// Code insight on every installed server: an undefined name is reported
/// (pushed, or asked with textDocument/diagnostic), hover on a function gives
/// its docs, and completion after its first letters offers it.
#[test]
fn insight_on_every_server() {
    if !live() {
        return;
    }
    // (server, file, the line to break, the call to hover / complete)
    let only = std::env::var("KERNWAY_LSP_ONLY").ok();
    let cases: &[(Server, &str, &str, &str)] = &[
        (Server::RustAnalyzer, "rust/src/pricing.rs", "price_of(&line.sku) * line.qty as f64", "price_of"),
        (Server::Pyright, "python/shop/pricing.py", "return price_of(", "price_of"),
        (Server::TypeScript, "typescript/src/pricing.ts", "return priceOf(", "priceOf"),
        (Server::Jdtls, "java/src/main/java/shop/Pricing.java", "return priceOf(", "priceOf"),
        (Server::CSharpLs, "csharp/Pricing.cs", "=> PriceOf(", "PriceOf"),
        (Server::SourceKit, "swift/Sources/Shop/Pricing.swift", "priceOf(l.sku)", "priceOf"),
        (Server::KotlinLsp, "kotlin/src/main/kotlin/shop/Pricing.kt", "fun lineTotal", "priceOf"),
        (Server::GroovyLs, "groovy/src/main/groovy/shop/Pricing.groovy", "return Pricing.priceOf(", "priceOf"),
    ];
    let mut failures = vec![];
    for &(server, file, marker, name) in cases {
        if only.as_deref().is_some_and(|o| o != server.name()) {
            continue;
        }
        if !server.installed() {
            eprintln!("SKIP {}: not installed", server.name());
            continue;
        }
        let path = sample(file);
        let root = server.root(&path, Some(&sample(".")));
        let (cmd, args) = server.command(&root).expect("command");
        let mut c = Client::start(server.name(), &cmd, &args, &root, &kernway::lsp::servers::server_env(server, &root), server.init_options()).unwrap_or_else(|e| panic!("{e}"));
        let text = std::fs::read_to_string(&path).unwrap();
        c.sync(&path, &text, 1).unwrap();
        // Hover and completion on the clean file.
        let (cl, cc) = {
            let i = text.lines().position(|l| l.contains(marker) && l.contains(&format!("{name}("))).unwrap_or_else(|| panic!("{file}: {marker}"));
            let l = text.lines().nth(i).unwrap();
            (i, l[..l.find(&format!("{name}(")).unwrap()].chars().count())
        };
        // Servers answer an empty hover while they load the project.
        let said = |v: &serde_json::Value| match &v["contents"] {
            serde_json::Value::String(s) => !s.is_empty(),
            serde_json::Value::Array(a) => !a.is_empty(),
            serde_json::Value::Object(o) => o.get("value").and_then(|x| x.as_str()).is_some_and(|x| !x.is_empty()),
            _ => false,
        };
        let hover = ask_until(&mut c, "textDocument/hover", lsp::position_params(&path, &text, cl, cc + 1), said);
        let hover_ok = hover.to_string().contains(name);
        let mut p = lsp::position_params(&path, &text, cl, cc + 3);
        p["context"] = serde_json::json!({ "triggerKind": 1 });
        let comp = ask_until(&mut c, "textDocument/completion", p, |v| v.to_string().contains(name));
        let comp_ok = comp.to_string().contains(name);
        // An undefined name on that line.
        let broken: String = text.lines().enumerate().map(|(i, l)| if i == cl { format!("{l} undefinedThing42") } else { l.to_string() }).collect::<Vec<_>>().join("\n");
        c.sync(&path, &broken, 2).unwrap();
        let pull = c.capabilities.get("diagnosticProvider").is_some_and(|v| !v.is_null());
        // On the broken line, or the next (C# reports the token after it).
        let near = |d: &serde_json::Value| d["range"]["start"]["line"].as_u64().is_some_and(|l| l as usize == cl || l as usize == cl + 1);
        let t0 = Instant::now();
        let mut diag_ok = false;
        while t0.elapsed() < Duration::from_secs(90) && !diag_ok {
            if pull {
                let v = c.send("textDocument/diagnostic", serde_json::json!({ "textDocument": { "uri": lsp::uri(&path) } })).unwrap().recv_timeout(Duration::from_secs(60)).ok().and_then(|r| r.ok()).unwrap_or_default();
                diag_ok = v["items"].as_array().is_some_and(|a| a.iter().any(near));
                std::thread::sleep(Duration::from_millis(500));
            } else if let Ok(n) = c.notes.recv_timeout(Duration::from_millis(500))
                && n["method"] == "textDocument/publishDiagnostics"
                && lsp::path_of(n["params"]["uri"].as_str().unwrap_or("")).as_deref() == Some(path.as_path())
            {
                diag_ok = n["params"]["diagnostics"].as_array().is_some_and(|a| a.iter().any(near));
            }
        }
        eprintln!("{:<28} problems: {:<5} ({})  hover: {:<5}  completion: {:<5}", server.name(), diag_ok, if pull { "asked" } else { "pushed" }, hover_ok, comp_ok);
        if !(diag_ok && hover_ok && comp_ok) {
            failures.push(format!("{}: problems {diag_ok}, hover {hover_ok} ({}), completion {comp_ok}", server.name(), &hover.to_string()[..hover.to_string().len().min(200)]));
        }
        c.shutdown();
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// kernway-lang's `kwl lsp`, when it is installed (on PATH or named by
/// KERNWAY_LSP_KWL; it is fast, so no KERNWAY_LSP_LIVE): lambdas nested more
/// than 2 levels deep are a warning (DESIGN 7.5) at each too-deep lambda, a
/// broken statement an error, and the outline lists the functions.
#[test]
fn kwl_lsp() {
    let server = Server::Kwl;
    if !server.installed() {
        return eprintln!("SKIP kwl: {}", server.install_note());
    }
    let d = std::env::temp_dir().join(format!("kw-kwl-lsp-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let d = d.canonicalize().unwrap();
    let f = d.join("warnings.kwl");
    let text = "// DESIGN 7.5\nvoid ok() {\n    var f = x -> y -> x + y\n    run(() -> items.map(i -> i * 2))\n}\n\nvoid tooDeep() {\n    var g = a -> b -> c -> a + b + c\n    spawn(() -> {\n        items.forEach(i -> {\n            check(i, ok -> {\n                retry(() -> log(ok))\n            })\n        })\n    })\n}\n\nvoid broken() {\n    var a = 1 var b = 2\n}\n";
    std::fs::write(&f, text).unwrap();
    assert_eq!(server.root(&f, Some(&d)), d, "no project file: the opened folder");
    let (cmd, args) = server.command(&d).expect("command");
    assert_eq!(args, ["lsp"]);
    let mut c = Client::start(server.name(), &cmd, &args, &d, &[], server.init_options()).unwrap_or_else(|e| panic!("{e}"));
    c.sync(&f, text, 1).unwrap();
    let t0 = Instant::now();
    let diags = loop {
        let n = c.notes.recv_timeout(Duration::from_secs(20)).expect("no diagnostics");
        if n["method"] == "textDocument/publishDiagnostics" && n["params"]["diagnostics"].as_array().is_some_and(|a| !a.is_empty()) {
            break n["params"]["diagnostics"].as_array().unwrap().clone();
        }
        assert!(t0.elapsed() < Duration::from_secs(20));
    };
    let at = |sev: u64| -> Vec<(u64, u64)> { diags.iter().filter(|x| x["severity"] == sev).map(|x| (x["range"]["start"]["line"].as_u64().unwrap() + 1, x["range"]["start"]["character"].as_u64().unwrap() + 1)).collect() };
    assert_eq!(at(2), [(8, 23), (11, 22)], "the two too-deep lambdas are warnings: {diags:?}");
    assert!(at(1).iter().any(|(l, _)| *l == 19), "the broken statement is an error: {diags:?}");
    let v = ask(&mut c, "textDocument/documentSymbol", serde_json::json!({ "textDocument": { "uri": lsp::uri(&f) } }), Duration::from_secs(20));
    let names = v.to_string();
    for fun in ["ok", "tooDeep", "broken"] {
        assert!(names.contains(&format!("\"{fun}\"")), "{fun} in the outline: {v}");
    }
    c.shutdown();
    let _ = std::fs::remove_dir_all(&d);
}

/// `kwl lsp` type checking (kernway-lang bb4cdeb): a type error in the open
/// file, a type error in a file never opened (the whole folder is checked),
/// Go to Declaration of a call, and hover with an expression's type and a
/// declared name's inferred one.
#[test]
fn kwl_lsp_types() {
    let server = Server::Kwl;
    if !server.installed() {
        return eprintln!("SKIP kwl: {}", server.install_note());
    }
    let d = std::env::temp_dir().join(format!("kw-kwl-types-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let d = d.canonicalize().unwrap();
    let f = d.join("main.kwl");
    let text = "i32 add(i32 a, i32 b) {\n    return a + b\n}\n\nvoid main() {\n    var x = add(1, 2)\n    bool y = add(1, 2)\n}\n";
    std::fs::write(&f, text).unwrap();
    let closed = d.join("other.kwl");
    std::fs::write(&closed, "void other() {\n    bool z = 1\n}\n").unwrap();
    let (cmd, args) = server.command(&d).expect("command");
    let mut c = Client::start(server.name(), &cmd, &args, &d, &[], server.init_options()).unwrap_or_else(|e| panic!("{e}"));
    c.sync(&f, text, 1).unwrap();
    let mut errors: std::collections::HashMap<String, Vec<u64>> = Default::default();
    let t0 = Instant::now();
    while !(errors.contains_key(&lsp::uri(&f)) && errors.contains_key(&lsp::uri(&closed))) {
        let Ok(n) = c.notes.recv_timeout(Duration::from_secs(20)) else { break };
        if n["method"] == "textDocument/publishDiagnostics" {
            let lines: Vec<u64> = n["params"]["diagnostics"].as_array().into_iter().flatten().filter(|x| x["severity"] == 1).map(|x| x["range"]["start"]["line"].as_u64().unwrap() + 1).collect();
            if !lines.is_empty() {
                errors.insert(n["params"]["uri"].as_str().unwrap_or("").to_string(), lines);
            }
        }
        if t0.elapsed() > Duration::from_secs(20) {
            break;
        }
    }
    assert_eq!(errors.get(&lsp::uri(&f)), Some(&vec![7]), "bool = i32 in the open file: {errors:?}");
    assert_eq!(errors.get(&lsp::uri(&closed)), Some(&vec![2]), "and in the file never opened: {errors:?}");
    let call = find(text, "var x = add(", "add");
    let v = ask(&mut c, "textDocument/definition", lsp::position_params(&f, text, call.0, call.1), Duration::from_secs(20));
    let locs = lsp::locations(&v);
    assert_eq!(locs.first().map(|l| (l.path.clone(), l.line)), Some((f.clone(), 0)), "add is declared on line 1: {v}");
    // (An expression's type: hover on a use, not on a declaration's name.)
    let a = find(text, "return a + b", "a");
    let v = ask(&mut c, "textDocument/hover", lsp::position_params(&f, text, a.0, a.1), Duration::from_secs(20));
    assert!(v.to_string().contains("i32"), "a is an i32: {v}");
    // And on a declared name, its inferred type (kernway-lang 5fee3a9).
    let x = find(text, "var x", "x");
    let v = ask(&mut c, "textDocument/hover", lsp::position_params(&f, text, x.0, x.1), Duration::from_secs(20));
    assert!(v.to_string().contains("x: i32"), "x is inferred an i32: {v}");
    c.shutdown();
    let _ = std::fs::remove_dir_all(&d);
}
