//! cargo run --release --example bench_open -- <file> [needle]
use kernway::buffer::{find, Document, Storage};
use std::time::Instant;

fn main() {
    let mut a = std::env::args().skip(1);
    let path = a.next().expect("file");
    let needle = a.next().unwrap_or_else(|| "NEEDLE".into());
    let t = Instant::now();
    let doc = Document::open(path.as_ref(), || {}).unwrap();
    println!("open (first line visible): {:?} -> {:?}", t.elapsed(), doc.line(0).chars().take(60).collect::<String>());
    if let Storage::Mapped(m) = &doc.storage {
        while !m.done.load(std::sync::atomic::Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        println!("full line index: {:?}, {} lines", t.elapsed(), doc.line_count());
        let t2 = Instant::now();
        let mid = doc.line_count() / 2;
        let _ = doc.line(mid);
        println!("random line {mid}: {:?}", t2.elapsed());
    }
    let t3 = Instant::now();
    println!("find {needle:?}: {:?} in {:?}", find(&doc, &needle, (0, 0), true), t3.elapsed());
}
