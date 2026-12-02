//! The icon set: one place for every glyph kernway draws besides the chrome's
//! hand-drawn toolbar icons (`chrome::Icon`).
//!
//! * [`Glyph`] — UI and database-object icons from **Lucide** (ISC), monochrome:
//!   the SVGs are stored with a white stroke and tinted with the theme colour,
//!   so they follow light / dark mode like text;
//! * [`Logo`] — language, database and tool logos from **Devicon** (MIT), in
//!   their own colours (project tree, tabs, connections).
//!
//! The SVG files live in `assets/icons` (fetched by `scripts/fetch-icons.sh`)
//! and are compiled in; [`install`] registers them with egui once.

use eframe::egui::{self, Color32, Context, Painter, Rect, Response, Ui};

macro_rules! glyphs {
    ($($v:ident => $f:literal),* $(,)?) => {
        /// Monochrome UI / object glyphs (Lucide).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Glyph { $($v),* }
        impl Glyph {
            pub const ALL: &'static [Glyph] = &[$(Glyph::$v),*];
            fn file(self) -> (&'static str, &'static [u8]) {
                match self { $(Glyph::$v => (concat!("bytes://icons/ui/", $f, ".svg"), include_bytes!(concat!("../assets/icons/ui/", $f, ".svg")))),* }
            }
        }
    };
}

macro_rules! logos {
    ($($v:ident => $f:literal),* $(,)?) => {
        /// Coloured logos (Devicon).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Logo { $($v),* }
        impl Logo {
            pub const ALL: &'static [Logo] = &[$(Logo::$v),*];
            fn file(self) -> (&'static str, &'static [u8]) {
                match self { $(Logo::$v => (concat!("bytes://icons/lang/", $f, ".svg"), include_bytes!(concat!("../assets/icons/lang/", $f, ".svg")))),* }
            }
        }
    };
}

glyphs! {
    Database => "database", Connection => "plug", Disconnected => "unplug", Folder => "folder", FolderOpen => "folder-open",
    Table => "table", View => "eye", MatView => "layers", Package => "package", Procedure => "square-play",
    Function => "square-function", Trigger => "zap", Sequence => "hash", Synonym => "corner-down-right", Type => "shapes",
    Column => "rectangle-horizontal", PrimaryKey => "key-round", ForeignKey => "link", Index => "list-tree", Diagram => "network",
    Run => "play", RunScript => "fast-forward", Explain => "route", Measure => "gauge", Compile => "hammer", Commit => "check",
    Rollback => "undo-2", Usages => "file-search", Hierarchy => "git-fork", Callers => "arrow-down-left", Callees => "arrow-up-right",
    Refresh => "refresh-cw", Plus => "plus", Copy => "copy", Code => "file-code", Script => "scroll-text",
    Git => "git-branch", Commit2 => "git-commit-horizontal", History => "history", Diff => "file-diff",
    Export => "download", Import => "upload",
    // Diagrams of steps (a module draws a block per step with its kind's glyph).
    Browser => "globe", Pointer => "mouse-pointer-click", Camera => "camera", Repeat => "repeat", Timer => "timer",
    CheckCircle => "circle-check", Terminal => "terminal", Container => "container", Server => "server",
    Braces => "braces", Message => "message-square-text", Bug => "bug", Flow => "workflow", Branch => "split",
}

logos! {
    Java => "java", Kotlin => "kotlin", CSharp => "csharp", Python => "python", Go => "go", Rust => "rust",
    JavaScript => "javascript", TypeScript => "typescript", Html => "html5", Css => "css3", Json => "json", Xml => "xml",
    Yaml => "yaml", Markdown => "markdown", Shell => "bash", Docker => "docker", MySql => "mysql", Oracle => "oracle",
    Postgres => "postgresql", Sqlite => "sqlite", Maven => "maven", Gradle => "gradle", DotNet => "dotnetcore",
    Spring => "spring", Kafka => "apachekafka", Redis => "redis", MongoDb => "mongodb", SqlServer => "microsoftsqlserver",
    Swift => "swift", C => "c", Cpp => "cplusplus", ObjC => "objectivec", Asm => "nasm", Sass => "sass", Less => "less",
}

/// Register the SVG loader and every icon's bytes (once, at startup).
pub fn install(ctx: &Context) {
    egui_extras::install_image_loaders(ctx);
    for g in Glyph::ALL {
        let (uri, bytes) = g.file();
        ctx.include_bytes(uri, bytes);
    }
    for l in Logo::ALL {
        let (uri, bytes) = l.file();
        if l.monochrome() {
            ctx.include_bytes(uri, white(bytes));
        } else {
            ctx.include_bytes(uri, bytes);
        }
    }
}

impl Logo {
    /// Logos drawn in one dark colour (Rust's gear, Markdown's mark, Kafka,
    /// Gradle's elephant): on a dark theme they vanish. They are drawn like the
    /// UI glyphs instead — white in the file, tinted with the theme's text
    /// colour — so they read on every theme. Coloured logos keep their colours.
    pub fn monochrome(self) -> bool {
        matches!(self, Logo::Rust | Logo::Markdown | Logo::Kafka | Logo::Gradle)
    }
}

/// A one-colour SVG made white (every fill / stroke colour, and the default
/// black of shapes with none), to be tinted when drawn.
fn white(svg: &[u8]) -> Vec<u8> {
    let s = String::from_utf8_lossy(svg);
    let mut out = String::with_capacity(s.len() + 16);
    let mut rest: &str = &s;
    // Colours in attributes and styles: fill="#231f20", fill:#02303a, stroke="…".
    while let Some(i) = rest.find('#') {
        let before = &rest[..i];
        let hex = rest[i + 1..].chars().take_while(|c| c.is_ascii_hexdigit()).count();
        let is_colour = (hex == 3 || hex == 6) && (before.ends_with("fill=\"") || before.ends_with("fill:") || before.ends_with("stroke=\"") || before.ends_with("stroke:") || before.ends_with("stop-color=\""));
        out.push_str(before);
        if is_colour {
            out.push_str("#ffffff");
        } else {
            out.push_str(&rest[i..i + 1 + hex]);
        }
        rest = &rest[i + 1 + hex..];
    }
    out.push_str(rest);
    // Shapes without a colour are black: white by default on the root.
    out.replacen("<svg ", "<svg fill=\"#ffffff\" ", 1).into_bytes()
}

/// The colour a logo is drawn with: its own (white = untouched), or the
/// theme's text colour for a monochrome one.
fn logo_tint(l: Logo) -> Color32 {
    if l.monochrome() { crate::theme::palette().tok(crate::highlight::Tok::Text) } else { Color32::WHITE }
}

fn paint_uri(p: &Painter, rect: Rect, uri: &str, tint: Color32) {
    let ctx = p.ctx();
    let ppp = ctx.pixels_per_point();
    let hint = egui::SizeHint::Size { width: (rect.width() * ppp * 2.0) as u32, height: (rect.height() * ppp * 2.0) as u32, maintain_aspect_ratio: true };
    if let Ok(egui::load::TexturePoll::Ready { texture }) = ctx.try_load_texture(uri, egui::TextureOptions::LINEAR, hint) {
        // Keep the aspect ratio inside `rect`.
        let size = texture.size;
        let s = (rect.width() / size.x).min(rect.height() / size.y);
        let r = Rect::from_center_size(rect.center(), size * s);
        p.image(texture.id, r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), tint);
    }
}

/// Paint a monochrome glyph in `color`.
pub fn paint_glyph(p: &Painter, rect: Rect, g: Glyph, color: Color32) {
    paint_uri(p, rect, g.file().0, color);
}

/// Paint a coloured logo.
pub fn paint_logo(p: &Painter, rect: Rect, l: Logo) {
    paint_uri(p, rect, l.file().0, logo_tint(l));
}

/// A glyph as an egui image source (for buttons and menu items).
pub fn image(g: Glyph, color: Color32, size: f32) -> egui::Image<'static> {
    egui::Image::new(egui::ImageSource::Uri(g.file().0.into())).tint(color).fit_to_exact_size(egui::vec2(size, size))
}

pub fn logo_image(l: Logo, size: f32) -> egui::Image<'static> {
    egui::Image::new(egui::ImageSource::Uri(l.file().0.into())).tint(logo_tint(l)).fit_to_exact_size(egui::vec2(size, size))
}

/// A menu / toolbar button with a glyph (tinted like the text).
pub fn button(ui: &mut Ui, g: Glyph, text: &str) -> Response {
    let c = ui.visuals().text_color();
    ui.add(egui::Button::image_and_text(image(g, c, 14.0), text))
}

/// A frameless menu item with a glyph in the icon column: its text lines up
/// with every other menu row's (chrome items, text items, submenus).
pub fn menu_item(ui: &mut Ui, g: Glyph, text: &str, enabled: bool) -> Response {
    let c = ui.visuals().text_color();
    let r = ui.add_enabled(enabled, egui::Button::new(format!("      {text}")).frame(false));
    let at = Rect::from_min_size(r.rect.min + egui::vec2(2.0, (r.rect.height() - 14.0) / 2.0), egui::vec2(14.0, 14.0));
    paint_glyph(ui.painter(), at, g, if enabled { c } else { c.gamma_multiply(0.4) });
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, text));
    r
}

/// The logo for a file name (by extension / well-known names).
pub fn logo_for_file(name: &str) -> Option<Logo> {
    let lower = name.to_ascii_lowercase();
    if lower == "pom.xml" {
        return Some(Logo::Maven);
    }
    if lower.starts_with("build.gradle") || lower.starts_with("settings.gradle") {
        return Some(Logo::Gradle);
    }
    if lower == "package.swift" {
        return Some(Logo::Swift);
    }
    if lower == "dockerfile" || lower.starts_with("docker-compose") || lower == "compose.yaml" || lower == "compose.yml" {
        return Some(Logo::Docker);
    }
    let ext = lower.rsplit('.').next().unwrap_or("");
    Some(match ext {
        // Sources and what Java builds (jar / war / ear / class files).
        "java" | "jar" | "war" | "ear" | "class" => Logo::Java,
        "kt" | "kts" => Logo::Kotlin,
        "cs" | "csx" | "csproj" | "sln" => Logo::CSharp,
        "py" => Logo::Python,
        "go" => Logo::Go,
        "rs" => Logo::Rust,
        "swift" => Logo::Swift,
        "c" | "h" => Logo::C,
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => Logo::Cpp,
        "m" | "mm" => Logo::ObjC,
        // Assembly (Devicon's only assembly logo is NASM's).
        "s" | "asm" | "nasm" | "yasm" => Logo::Asm,
        "js" | "mjs" | "cjs" | "jsx" => Logo::JavaScript,
        "ts" | "tsx" | "mts" | "cts" => Logo::TypeScript,
        "html" | "htm" => Logo::Html,
        "css" | "pcss" | "postcss" => Logo::Css,
        "scss" | "sass" => Logo::Sass,
        "less" => Logo::Less,
        "json" => Logo::Json,
        "xml" | "xsd" | "xsl" | "xslt" | "wsdl" => Logo::Xml,
        "yml" | "yaml" => Logo::Yaml,
        "md" => Logo::Markdown,
        "sh" | "bash" | "zsh" => Logo::Shell,
        // Query consoles of Redis / MongoDB connections.
        "redis" => Logo::Redis,
        "mongo" => Logo::MongoDb,
        _ => return None,
    })
}

/// The logo of a database type.
pub fn logo_for_db(kind: crate::db::Kind) -> Logo {
    match kind {
        crate::db::Kind::MySql => Logo::MySql,
        crate::db::Kind::Postgres => Logo::Postgres,
        crate::db::Kind::Oracle => Logo::Oracle,
        crate::db::Kind::SqlServer => Logo::SqlServer,
        crate::db::Kind::MongoDb => Logo::MongoDb,
        crate::db::Kind::Sqlite => Logo::Sqlite,
        crate::db::Kind::Redis => Logo::Redis,
    }
}

/// The brand colour of a database type (for its connection glyph).
pub fn db_color(kind: crate::db::Kind) -> Color32 {
    match kind {
        crate::db::Kind::Oracle => Color32::from_rgb(0xE0, 0x3E, 0x2D),
        crate::db::Kind::MySql => Color32::from_rgb(0x00, 0x75, 0x8F),
        crate::db::Kind::Postgres => Color32::from_rgb(0x33, 0x67, 0x91),
        crate::db::Kind::SqlServer => Color32::from_rgb(0xA9, 0x1D, 0x22),
        crate::db::Kind::Sqlite => Color32::from_rgb(0x0F, 0x80, 0xCC),
        crate::db::Kind::Redis => Color32::from_rgb(0xD8, 0x2C, 0x20),
        crate::db::Kind::MongoDb => Color32::from_rgb(0x47, 0xA2, 0x48),
    }
}

/// The glyph of a database object kind (`table`, `package`, …).
pub fn glyph_for_object(kind: &str) -> Glyph {
    match kind {
        "table" => Glyph::Table,
        "view" => Glyph::View,
        "materialized view" | "collection" => Glyph::MatView,
        "package" | "package spec" | "package body" => Glyph::Package,
        "procedure" => Glyph::Procedure,
        "function" => Glyph::Function,
        "trigger" => Glyph::Trigger,
        "sequence" => Glyph::Sequence,
        "synonym" => Glyph::Synonym,
        "type" => Glyph::Type,
        "column" => Glyph::Column,
        "index" => Glyph::Index,
        // Redis key types.
        "string" => Glyph::Script,
        "hash" => Glyph::Sequence,
        "list" => Glyph::Index,
        "set" | "zset" => Glyph::Type,
        "stream" => Glyph::Usages,
        _ => Glyph::Code,
    }
}

/// The accent colour of an object kind (like DataGrip: tables blue, code purple…).
pub fn object_color(kind: &str, dark: bool) -> Color32 {
    let (l, d) = match kind {
        "table" | "column" => ([0x2F, 0x7F, 0xD8], [0x6A, 0xA9, 0xF0]),
        "view" | "materialized view" | "collection" => ([0x1F, 0x9E, 0x8C], [0x4C, 0xC4, 0xB0]),
        "package" | "package spec" | "package body" | "type" => ([0x8E, 0x5C, 0xD9], [0xB3, 0x8C, 0xF0]),
        "procedure" | "function" => ([0xC2, 0x6A, 0x1C], [0xE6, 0x9A, 0x52]),
        "trigger" => ([0xC9, 0xA2, 0x27], [0xE6, 0xC4, 0x55]),
        "sequence" | "synonym" | "index" => ([0x6B, 0x72, 0x80], [0x9C, 0xA3, 0xAF]),
        _ => ([0x6B, 0x72, 0x80], [0x9C, 0xA3, 0xAF]),
    };
    let [r, g, b] = if dark { d } else { l };
    Color32::from_rgb(r, g, b)
}

#[cfg(test)]
mod tests {
    /// Purpose: no logo disappears on a dark theme. Input: every logo's SVG.
    /// Expected: a logo whose colours are all very dark (or none: black) is
    /// one we tint with the theme's text colour; once made white, it holds
    /// no dark colour any more.
    #[test]
    fn dark_logos_follow_the_theme() {
        let lum = |h: &str| {
            let h = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect::<String>() } else { h.to_string() };
            let v = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0) as f32 / 255.0;
            0.2126 * v(0) + 0.7152 * v(2) + 0.0722 * v(4)
        };
        let colours = |svg: &str| -> Vec<f32> {
            svg.match_indices('#')
                .filter(|(i, _)| ["fill=\"", "fill:", "stroke=\"", "stroke:", "stop-color=\""].iter().any(|p| svg[..*i].ends_with(p)))
                .map(|(i, _)| svg[i + 1..].chars().take_while(|c| c.is_ascii_hexdigit()).collect::<String>())
                .filter(|h| h.len() == 3 || h.len() == 6)
                .map(|h| lum(&h))
                .collect()
        };
        for l in Logo::ALL {
            let svg = String::from_utf8_lossy(l.file().1).to_string();
            let c = colours(&svg);
            let dark = c.is_empty() && !svg.contains("fill") || !c.is_empty() && c.iter().all(|&x| x < 0.13);
            assert!(!dark || l.monochrome(), "{:?} is dark: it must be tinted with the theme (Logo::monochrome)", l.file().0);
            if l.monochrome() {
                let w = String::from_utf8(white(l.file().1)).unwrap();
                assert!(colours(&w).iter().all(|&x| x > 0.99), "{:?} still has a dark colour", l.file().0);
            }
        }
    }

    use super::*;

    #[test]
    fn every_icon_is_a_real_svg() {
        for g in Glyph::ALL {
            let (_, b) = g.file();
            let s = std::str::from_utf8(b).unwrap();
            assert!(s.contains("<svg") && !s.contains("currentColor"), "{g:?}: white stroke, tintable");
        }
        for l in Logo::ALL {
            let (_, b) = l.file();
            assert!(std::str::from_utf8(b).unwrap().contains("<svg"), "{l:?}");
        }
        assert_eq!(logo_for_file("OrderService.java"), Some(Logo::Java));
        assert_eq!(logo_for_file("pom.xml"), Some(Logo::Maven));
        assert_eq!(logo_for_file("notes.txt"), None);
    }
}
