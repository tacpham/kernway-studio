//! Reformat Code on big files: how long each built-in formatter takes.
//!
//! `cargo run --release --example bench_format [MB]` (default 40 MB per file,
//! just under the 48 MB editable limit).

use kernway::format;
use kernway::sqlsim::lex::Dialect;
use std::time::Instant;

fn main() {
    let mb: usize = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(40);
    let size = mb * 1024 * 1024;
    let cases: Vec<(&str, String, Box<dyn Fn(&str) -> Result<String, String>>)> = vec![
        ("JSON (minified)", json(size), Box::new(format::json)),
        ("XML (one line)", xml(size), Box::new(format::xml)),
        ("SQL (INSERT dump)", sql(size), Box::new(|t| format::sql::sql(t, Dialect::MySql))),
        ("CSS (minified)", css(size), Box::new(format::css::css)),
        ("Groovy", groovy(size), Box::new(format::braces::groovy)),
    ];
    for (name, text, f) in cases {
        let t = Instant::now();
        let out = f(&text);
        let took = t.elapsed();
        match out {
            Ok(o) => println!("{name:<20} {:>6.1} MB → {:>6.1} MB  {:>8.0} ms", text.len() as f64 / 1048576.0, o.len() as f64 / 1048576.0, took.as_secs_f64() * 1000.0),
            Err(e) => println!("{name:<20} error: {e}"),
        }
    }
}

fn json(size: usize) -> String {
    let mut s = String::from("[");
    let mut i = 0;
    while s.len() < size {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!(r#"{{"id":{i},"name":"customer {i} \"vip\"","tags":["a","b"],"price":12345678901234567890.125,"addr":{{"city":"Hà Nội","zip":null}}}}"#));
        i += 1;
    }
    s.push(']');
    s
}

fn xml(size: usize) -> String {
    let mut s = String::from("<?xml version=\"1.0\"?><rows>");
    let mut i = 0;
    while s.len() < size {
        s.push_str(&format!("<row id=\"{i}\"><name>Khách {i} &amp; co</name><note><![CDATA[<b>x</b>]]></note><empty/></row>"));
        i += 1;
    }
    s.push_str("</rows>");
    s
}

fn sql(size: usize) -> String {
    let mut s = String::new();
    let mut i = 0;
    while s.len() < size {
        s.push_str(&format!("insert into orders (id, customer, total, note) values ({i}, 'c{i}', {i}.5, 'it''s -- not a comment');\n"));
        if i % 100 == 0 {
            s.push_str("select o.id, c.name from orders o join customers c on c.id = o.customer where o.total > 10 and c.active = 1 order by o.id;\n");
        }
        i += 1;
    }
    s
}

fn css(size: usize) -> String {
    let mut s = String::new();
    let mut i = 0;
    while s.len() < size {
        s.push_str(&format!(".c{i} a:hover{{color:red;background:url(data:image/png;base64,AAA//);margin:0 auto}}@media (max-width:600px){{.d{i}{{padding:1px}}}}"));
        i += 1;
    }
    s
}

fn groovy(size: usize) -> String {
    let mut s = String::new();
    let mut i = 0;
    while s.len() < size {
        s.push_str(&format!("class C{i} {{\ndef run() {{\nif (x) {{\nprintln \"x {i}}}\"\n}}\n}}\n}}\n"));
        i += 1;
    }
    s
}
