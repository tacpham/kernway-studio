use kernway::buffer::{find, Document, Storage};
use std::time::Instant;
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let doc = Document::open(path.as_ref(), || {}).unwrap();
    if let Storage::Mapped(m) = &doc.storage {
        while !m.done.load(std::sync::atomic::Ordering::Acquire) { std::thread::sleep(std::time::Duration::from_millis(5)); }
    }
    let n = doc.line_count();
    let t = Instant::now();
    for i in 0..60 { let _ = doc.line(n - 61 + i); }
    println!("lines: {n}; render 60 lines at end: {:?}", t.elapsed());
    for (q, cs) in [("NEEDLE-AT-THE-END", true), ("needle-at-the-end", false), ("zzzz-not-found", true), ("zzzz-not-found", false), ("e-not-found", false), ("2026-not-found", true)] {
        let t = Instant::now();
        let r = find(&doc, q, (0, 0), cs);
        println!("find {q:?} case={cs}: {:?} {:?}", r.map(|x| x.0), t.elapsed());
    }
}
