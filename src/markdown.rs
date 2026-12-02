//! Markdown, read for the preview (IntelliJ's Markdown editor: the source
//! and its rendering side by side): CommonMark + GitHub's tables, task
//! lists and strikethrough (`pulldown-cmark`), turned into blocks the
//! preview draws. Each block knows its source line, so the preview can
//! follow the caret.

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// A piece of inline text and how it looks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
    pub link: Option<String>,
    /// An image's alt text (shown as such).
    pub image: bool,
}

pub type Inline = Vec<Run>;

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// A task list item: ticked or not.
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Heading(u8, Inline),
    Para(Inline),
    Code { lang: String, text: String },
    Quote(Vec<Block>),
    List { start: Option<u64>, items: Vec<Item> },
    Table { aligns: Vec<Alignment>, head: Vec<Inline>, rows: Vec<Vec<Inline>> },
    Rule,
    Html(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// 0-based line in the source where it starts.
    pub line: usize,
    pub kind: Kind,
}

enum Frame {
    Root(Vec<Block>),
    Quote(usize, Vec<Block>),
    List(usize, Option<u64>, Vec<Item>),
    Item(Option<bool>, Vec<Block>),
    Table { line: usize, aligns: Vec<Alignment>, head: Vec<Inline>, rows: Vec<Vec<Inline>>, row: Vec<Inline>, in_head: bool },
}

/// Parse `text` into blocks.
pub fn parse(text: &str) -> Vec<Block> {
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let line_of = |off: usize| starts.partition_point(|&s| s <= off).saturating_sub(1);
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH);
    let mut stack: Vec<Frame> = vec![Frame::Root(vec![])];
    let mut inl: Inline = vec![];
    let mut inl_line = 0usize;
    let (mut bold, mut italic, mut strike, mut image) = (0, 0, 0, 0);
    let mut links: Vec<String> = vec![];
    let mut code: Option<(String, String, usize)> = None;
    let mut heading: Option<(u8, usize)> = None;
    fn push(stack: &mut [Frame], b: Block) {
        match stack.last_mut() {
            Some(Frame::Root(v) | Frame::Quote(_, v) | Frame::Item(_, v)) => v.push(b),
            _ => {}
        }
    }
    // Text gathered in a tight list item (no paragraph around it) becomes one.
    let flush = |stack: &mut Vec<Frame>, inl: &mut Inline, line: usize| {
        if !inl.is_empty() {
            push(stack, Block { line, kind: Kind::Para(std::mem::take(inl)) });
        }
    };
    for (ev, range) in Parser::new_ext(text, opts).into_offset_iter() {
        let line = line_of(range.start);
        match ev {
            Event::Start(t) => match t {
                Tag::Paragraph => {
                    flush(&mut stack, &mut inl, inl_line);
                    inl_line = line;
                }
                Tag::Heading { level, .. } => {
                    let n = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    heading = Some((n, line));
                    inl.clear();
                }
                Tag::CodeBlock(k) => {
                    let lang = match k {
                        CodeBlockKind::Fenced(l) => l.split_whitespace().next().unwrap_or("").to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    code = Some((lang, String::new(), line));
                }
                Tag::BlockQuote(_) => stack.push(Frame::Quote(line, vec![])),
                Tag::List(start) => {
                    flush(&mut stack, &mut inl, inl_line);
                    stack.push(Frame::List(line, start, vec![]));
                }
                Tag::Item => {
                    stack.push(Frame::Item(None, vec![]));
                    inl_line = line;
                }
                Tag::Table(aligns) => stack.push(Frame::Table { line, aligns, head: vec![], rows: vec![], row: vec![], in_head: false }),
                Tag::TableHead => {
                    if let Some(Frame::Table { in_head, row, .. }) = stack.last_mut() {
                        *in_head = true;
                        row.clear();
                    }
                }
                Tag::TableRow => {
                    if let Some(Frame::Table { row, .. }) = stack.last_mut() {
                        row.clear();
                    }
                }
                Tag::TableCell => inl.clear(),
                Tag::Emphasis => italic += 1,
                Tag::Strong => bold += 1,
                Tag::Strikethrough => strike += 1,
                Tag::Link { dest_url, .. } => links.push(dest_url.to_string()),
                Tag::Image { .. } => image += 1,
                _ => {}
            },
            Event::End(t) => match t {
                TagEnd::Paragraph => flush(&mut stack, &mut inl, inl_line),
                TagEnd::Heading(_) => {
                    if let Some((n, l)) = heading.take() {
                        push(&mut stack, Block { line: l, kind: Kind::Heading(n, std::mem::take(&mut inl)) });
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some((lang, text, l)) = code.take() {
                        push(&mut stack, Block { line: l, kind: Kind::Code { lang, text: text.trim_end_matches('\n').to_string() } });
                    }
                }
                TagEnd::BlockQuote(_) => {
                    flush(&mut stack, &mut inl, inl_line);
                    if let Some(Frame::Quote(l, v)) = stack.pop() {
                        push(&mut stack, Block { line: l, kind: Kind::Quote(v) });
                    }
                }
                TagEnd::Item => {
                    flush(&mut stack, &mut inl, inl_line);
                    if let Some(Frame::Item(task, blocks)) = stack.pop()
                        && let Some(Frame::List(_, _, items)) = stack.last_mut()
                    {
                        items.push(Item { task, blocks });
                    }
                }
                TagEnd::List(_) => {
                    if let Some(Frame::List(l, start, items)) = stack.pop() {
                        push(&mut stack, Block { line: l, kind: Kind::List { start, items } });
                    }
                }
                TagEnd::TableCell => {
                    if let Some(Frame::Table { row, .. }) = stack.last_mut() {
                        row.push(std::mem::take(&mut inl));
                    }
                }
                TagEnd::TableHead => {
                    if let Some(Frame::Table { in_head, row, head, .. }) = stack.last_mut() {
                        *in_head = false;
                        *head = std::mem::take(row);
                    }
                }
                TagEnd::TableRow => {
                    if let Some(Frame::Table { row, rows, .. }) = stack.last_mut() {
                        rows.push(std::mem::take(row));
                    }
                }
                TagEnd::Table => {
                    if let Some(Frame::Table { line: l, aligns, head, rows, .. }) = stack.pop() {
                        push(&mut stack, Block { line: l, kind: Kind::Table { aligns, head, rows } });
                    }
                }
                TagEnd::Emphasis => italic -= 1,
                TagEnd::Strong => bold -= 1,
                TagEnd::Strikethrough => strike -= 1,
                TagEnd::Link => {
                    links.pop();
                }
                TagEnd::Image => image -= 1,
                _ => {}
            },
            Event::Text(t) => {
                if let Some((_, text, _)) = &mut code {
                    text.push_str(&t);
                } else {
                    inl.push(Run { text: t.to_string(), bold: bold > 0, italic: italic > 0, strike: strike > 0, link: links.last().cloned(), image: image > 0, code: false });
                }
            }
            Event::Code(t) => inl.push(Run { text: t.to_string(), code: true, link: links.last().cloned(), ..Default::default() }),
            Event::SoftBreak => inl.push(Run { text: " ".into(), ..Default::default() }),
            Event::HardBreak => inl.push(Run { text: "\n".into(), ..Default::default() }),
            Event::Rule => push(&mut stack, Block { line, kind: Kind::Rule }),
            Event::TaskListMarker(done) => {
                if let Some(Frame::Item(task, _)) = stack.last_mut() {
                    *task = Some(done);
                }
            }
            Event::Html(h) => push(&mut stack, Block { line, kind: Kind::Html(h.trim_end().to_string()) }),
            Event::InlineHtml(h) => inl.push(Run { text: h.to_string(), code: true, ..Default::default() }),
            _ => {}
        }
    }
    flush(&mut stack, &mut inl, inl_line);
    // Close what the text left open (it cannot, but never lose blocks).
    while stack.len() > 1 {
        match stack.pop() {
            Some(Frame::Quote(l, v)) => push(&mut stack, Block { line: l, kind: Kind::Quote(v) }),
            Some(Frame::Item(task, blocks)) => {
                if let Some(Frame::List(_, _, items)) = stack.last_mut() {
                    items.push(Item { task, blocks });
                }
            }
            Some(Frame::List(l, start, items)) => push(&mut stack, Block { line: l, kind: Kind::List { start, items } }),
            _ => {}
        }
    }
    match stack.pop() {
        Some(Frame::Root(v)) => v,
        _ => vec![],
    }
}

/// The plain text of some inline runs.
pub fn plain(inl: &Inline) -> String {
    inl.iter().map(|r| r.text.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_inline_styles_and_lines() {
        let md = "# Shop\n\nA *small* **demo** with `code` and [docs](http://x).\n\n```sh\nmvn install\n```\n\n- one\n- [x] done\n  - nested\n\n> quoted\n\n| a | b |\n|---|--:|\n| 1 | 2 |\n\n---\n";
        let b = parse(md);
        let kinds: Vec<String> = b.iter().map(|x| format!("{}:{}", x.line, match &x.kind {
            Kind::Heading(n, i) => format!("h{n} {}", plain(i)),
            Kind::Para(i) => format!("p {}", plain(i)),
            Kind::Code { lang, text } => format!("code {lang} {text}"),
            Kind::List { items, .. } => format!("list {}", items.len()),
            Kind::Quote(v) => format!("quote {}", v.len()),
            Kind::Table { head, rows, .. } => format!("table {}x{}", head.len(), rows.len()),
            Kind::Rule => "rule".into(),
            Kind::Html(h) => format!("html {h}"),
        })).collect();
        assert_eq!(kinds, ["0:h1 Shop", "2:p A small demo with code and docs.", "4:code sh mvn install", "8:list 2", "12:quote 1", "14:table 2x1", "18:rule"]);
        let Kind::Para(runs) = &b[1].kind else { panic!() };
        assert!(runs.iter().any(|r| r.text == "small" && r.italic) && runs.iter().any(|r| r.text == "demo" && r.bold));
        assert!(runs.iter().any(|r| r.text == "code" && r.code) && runs.iter().any(|r| r.text == "docs" && r.link.as_deref() == Some("http://x")));
        let Kind::List { items, .. } = &b[3].kind else { panic!() };
        assert_eq!(items[1].task, Some(true));
        assert!(matches!(&items[1].blocks[1].kind, Kind::List { items, .. } if items.len() == 1), "{:?}", items[1].blocks);
    }
}
