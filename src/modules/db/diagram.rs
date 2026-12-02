//! ER diagrams: tables as boxes (columns, primary / foreign keys), foreign
//! keys as lines — for one table and its neighbours, or a whole schema.
//! Opens as an editor tab (like IntelliJ's diagrams).
//!
//! * drag a table to move it, drag the background to pan, wheel / pinch to zoom;
//! * double-click a table: add the tables it is related to;
//! * Fit, Re-layout, and Export: PNG / SVG (for documents), a `.kwdiagram`
//!   file (tables, columns, positions, relations — another kernway studio opens
//!   it, no database needed) and Mermaid `erDiagram` text.
//!
//! Data: `table_details` (columns, PK, FKs out and in) per table, asked of the
//! connection's session as the diagram needs them.

use super::Cx;
use crate::module::TabId;
use crate::chrome::{self, Icon};
use crate::db::{ForeignKey, Req, TableDetails};
use crate::icons::{self, Glyph};
use crate::theme::palette;
use eframe::egui::{self, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2, pos2, vec2};
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub(super) struct DTable {
    pub name: String,
    /// name, type, primary key, foreign key
    pub cols: Vec<(String, String, bool, bool)>,
    pub pos: Pos2,
    pub loaded: bool,
}

pub(super) struct Diagram {
    pub conn: String,
    pub title: String,
    pub tables: Vec<DTable>,
    pub edges: Vec<ForeignKey>,
    pan: Vec2,
    zoom: f32,
    drag: Option<usize>,
    /// Tables whose details were asked for.
    pub pending: HashSet<String>,
    /// The table the diagram was opened for.
    pub focus: Option<String>,
    /// Tables whose related tables are shown (the focus, and double-clicked
    /// ones); others only get lines to tables already on the diagram.
    pub expanded: HashSet<String>,
    pub fit: bool,
    /// The user moved a table: no automatic re-layout any more.
    moved: bool,
    /// Where the canvas was last drawn (zoom keys zoom around its centre).
    view: Rect,
    /// The last export (the app reports it in the status bar).
    pub exported: Option<Result<std::path::PathBuf, String>>,
    /// Opened from a `.kwdiagram` file (no database behind it).
    pub file: Option<std::path::PathBuf>,
    /// Export ▸ Entity Code… was chosen.
    pub want_codegen: bool,
}

/// Fit does not zoom out further: column names stay readable.
const READABLE: f32 = 0.55;
/// The narrowest table box (world units).
const MIN_W: f32 = 170.0;
const ROW_H: f32 = 18.0;
const HEAD_H: f32 = 24.0;

impl Diagram {
    pub fn new(conn: &str, title: &str, focus: Option<String>) -> Self {
        let expanded = focus.iter().map(|f| f.to_ascii_uppercase()).collect();
        Self { conn: conn.into(), title: title.into(), tables: vec![], edges: vec![], pan: Vec2::ZERO, zoom: 1.0, drag: None, pending: HashSet::new(), focus, expanded, fit: true, moved: false, view: Rect::NOTHING, exported: None, file: None, want_codegen: false }
    }

    fn index(&self, name: &str) -> Option<usize> {
        self.tables.iter().position(|t| t.name.eq_ignore_ascii_case(name))
    }

    /// Add (or complete) a table, without details yet.
    pub fn ensure(&mut self, name: &str) -> usize {
        if let Some(i) = self.index(name) {
            return i;
        }
        // New tables appear right of the existing ones until laid out.
        let n = self.tables.len();
        self.tables.push(DTable { name: name.to_string(), cols: vec![], pos: pos2(40.0 + (n % 5) as f32 * (MIN_W + 90.0), 40.0 + (n / 5) as f32 * 260.0), loaded: false });
        n
    }

    /// Details of a table arrived: its columns and keys, its relations (and
    /// the related tables as boxes).
    pub fn add_details(&mut self, d: &TableDetails) {
        self.pending.remove(&d.name.to_ascii_uppercase());
        let i = self.ensure(&d.name);
        let fk_cols: HashSet<String> = d.fks.iter().flat_map(|f| f.columns.iter().map(|c| c.to_ascii_uppercase())).collect();
        self.tables[i].cols = d.columns.iter().map(|c| (c.name.clone(), c.type_name.clone(), d.pk.iter().any(|p| p.eq_ignore_ascii_case(&c.name)), fk_cols.contains(&c.name.to_ascii_uppercase()))).collect();
        self.tables[i].loaded = true;
        // An expanded table (or a whole-schema diagram) brings its neighbours;
        // any other table only links to what is already shown.
        let grow = self.focus.is_none() || self.expanded.contains(&d.name.to_ascii_uppercase());
        for f in d.fks.iter().chain(d.referenced_by.iter()) {
            let other = if f.table.eq_ignore_ascii_case(&d.name) { &f.ref_table } else { &f.table };
            if !grow && self.index(other).is_none() {
                continue;
            }
            if !self.edges.iter().any(|e| e.name == f.name && e.table.eq_ignore_ascii_case(&f.table)) {
                self.edges.push(f.clone());
            }
        }
    }

    pub fn add_fks(&mut self, fks: &[ForeignKey]) {
        for f in fks {
            if !self.edges.iter().any(|e| e.name == f.name && e.table.eq_ignore_ascii_case(&f.table)) {
                self.edges.push(f.clone());
            }
        }
    }

    /// Tables mentioned by edges but not boxes yet.
    pub fn missing(&self) -> Vec<String> {
        let mut v = vec![];
        for e in &self.edges {
            for t in [&e.table, &e.ref_table] {
                if self.index(t).is_none() && !v.iter().any(|x: &String| x.eq_ignore_ascii_case(t)) {
                    v.push(t.clone());
                }
            }
        }
        v
    }

    /// A table's width: its longest column name plus its longest type, with
    /// room between them (monospace: about 0.6 em per character).
    fn width(t: &DTable) -> f32 {
        let name = t.cols.iter().map(|c| c.0.chars().count()).max().unwrap_or(0) as f32;
        let ty = t.cols.iter().map(|c| c.1.split(' ').next().unwrap_or("").chars().count()).max().unwrap_or(0) as f32;
        let cols = 24.0 + name * 0.6 * 11.5 + 20.0 + ty * 0.6 * 10.0 + 10.0;
        let head = 26.0 + t.name.chars().count() as f32 * 0.58 * 12.5 + 12.0;
        cols.max(head).max(MIN_W)
    }

    fn height(t: &DTable) -> f32 {
        HEAD_H + (t.cols.len().max(1)) as f32 * ROW_H + 6.0
    }

    /// Layered layout, like DataGrip / dbdiagram: referenced (parent) tables
    /// on the left, the tables pointing at them to the right, one column per
    /// level; inside a column, tables are ordered next to their neighbours
    /// (barycenter sweeps) so the lines cross as little as possible.
    pub fn layout(&mut self) {
        let n = self.tables.len();
        if n == 0 {
            return;
        }
        // child → parents (FK table → referenced table), within the diagram.
        let mut parents: Vec<Vec<usize>> = vec![vec![]; n];
        let mut children: Vec<Vec<usize>> = vec![vec![]; n];
        for e in &self.edges {
            if let (Some(c), Some(p)) = (self.index(&e.table), self.index(&e.ref_table))
                && c != p
            {
                if !parents[c].contains(&p) {
                    parents[c].push(p);
                }
                if !children[p].contains(&c) {
                    children[p].push(c);
                }
            }
        }
        // rank = longest path to a table that references nothing (cycles cut by depth).
        let mut rank = vec![usize::MAX; n];
        fn rank_of(i: usize, parents: &[Vec<usize>], rank: &mut Vec<usize>, depth: usize) -> usize {
            if rank[i] != usize::MAX {
                return rank[i];
            }
            if depth > parents.len() {
                return 0;
            }
            let r = parents[i].iter().map(|&p| rank_of(p, parents, rank, depth + 1) + 1).max().unwrap_or(0);
            rank[i] = r;
            r
        }
        for i in 0..n {
            rank_of(i, &parents, &mut rank, 0);
        }
        // Tables without any relation are laid out apart, in a grid.
        let lonely: Vec<usize> = (0..n).filter(|&i| parents[i].is_empty() && children[i].is_empty()).collect();
        let linked: Vec<usize> = (0..n).filter(|i| !lonely.contains(i)).collect();
        let cols = linked.iter().map(|&i| rank[i]).max().map(|m| m + 1).unwrap_or(0);
        let mut column: Vec<Vec<usize>> = vec![vec![]; cols];
        for &i in &linked {
            column[rank[i]].push(i);
        }
        // Order inside columns: average position of the neighbours, a few sweeps.
        let mut pos = vec![0.0f32; n];
        for col in &column {
            for (k, &i) in col.iter().enumerate() {
                pos[i] = k as f32;
            }
        }
        for sweep in 0..6 {
            let order: Vec<usize> = if sweep % 2 == 0 { (1..cols).collect() } else { (0..cols.saturating_sub(1)).rev().collect() };
            for c in order {
                let mut col = column[c].clone();
                let key = |i: usize| {
                    let nb: Vec<f32> = parents[i].iter().chain(children[i].iter()).map(|&j| pos[j]).collect();
                    if nb.is_empty() { pos[i] } else { nb.iter().sum::<f32>() / nb.len() as f32 }
                };
                col.sort_by(|&x, &y| key(x).partial_cmp(&key(y)).unwrap_or(std::cmp::Ordering::Equal));
                for (k, &i) in col.iter().enumerate() {
                    pos[i] = k as f32;
                }
                column[c] = col;
            }
        }
        // Columns side by side; the gap leaves room for one lane per line crossing it.
        let mut x = 0.0f32;
        let heights: Vec<f32> = column.iter().map(|col| col.iter().map(|&i| Self::height(&self.tables[i]) + 48.0).sum::<f32>()).collect();
        let tallest = heights.iter().copied().fold(0.0, f32::max);
        for (c, col) in column.iter().enumerate() {
            let col_w = col.iter().map(|&i| Self::width(&self.tables[i])).fold(MIN_W, f32::max);
            let lanes = self.edges.iter().filter(|e| self.index(&e.table).is_some_and(|i| rank[i] == c + 1)).count() as f32;
            let mut y = (tallest - heights[c]) / 2.0;
            for &i in col {
                self.tables[i].pos = pos2(x, y);
                y += Self::height(&self.tables[i]) + 48.0;
            }
            x += col_w + 90.0 + lanes * 10.0;
        }
        // The unrelated tables: a grid to the right (below when there is no graph).
        if !lonely.is_empty() {
            let per_row = ((lonely.len() as f32).sqrt().ceil() as usize).max(1);
            let (x0, mut y) = if linked.is_empty() { (0.0, 0.0) } else { (x + 40.0, 0.0) };
            // Grid columns as wide as their widest table.
            let mut widths = vec![MIN_W; per_row];
            for chunk in lonely.chunks(per_row) {
                for (k, &i) in chunk.iter().enumerate() {
                    widths[k] = widths[k].max(Self::width(&self.tables[i]));
                }
            }
            for chunk in lonely.chunks(per_row) {
                let mut row_h = 0.0f32;
                let mut gx = x0;
                for (k, &i) in chunk.iter().enumerate() {
                    self.tables[i].pos = pos2(gx, y);
                    gx += widths[k] + 40.0;
                    row_h = row_h.max(Self::height(&self.tables[i]));
                }
                y += row_h + 40.0;
            }
        }
        self.fit = true;
    }

    /// Zoom by `f` keeping the point `at` (screen) still.
    fn zoom_at(&mut self, f: f32, at: Pos2) {
        let nz = (self.zoom * f).clamp(0.1, 4.0);
        let world = (at.to_vec2() - self.pan) / self.zoom;
        self.zoom = nz;
        self.pan = at.to_vec2() - world * nz;
    }

    /// Zoom keys / buttons: around the middle of the canvas.
    pub fn zoom_step(&mut self, f: f32) {
        let c = if self.view.is_positive() { self.view.center() } else { Pos2::ZERO };
        self.zoom_at(f, c);
    }

    /// 100 %, keeping the middle of the view where it is.
    pub fn zoom_reset(&mut self) {
        let f = 1.0 / self.zoom;
        self.zoom_step(f);
    }

    /// The y of a column's row inside a table (header when not found).
    fn row_y(t: &DTable, col: &str) -> f32 {
        match t.cols.iter().position(|c| c.0.eq_ignore_ascii_case(col)) {
            Some(i) => t.pos.y + HEAD_H + (i as f32 + 0.5) * ROW_H,
            None => t.pos.y + HEAD_H * 0.5,
        }
    }

    /// Orthogonal routes (world coordinates) for every edge: out of the FK
    /// column's row, across the gap on its own lane, into the referenced
    /// column's row. Returns (points, index of the FK table, index of the parent).
    fn routes(&self) -> Vec<(Vec<Pos2>, usize, usize)> {
        let mut out = vec![];
        // Lanes: edges sharing a gap (same parent / same pair of columns) get distinct x.
        let mut lane_count: std::collections::HashMap<i32, usize> = std::collections::HashMap::new();
        for e in &self.edges {
            let (Some(a), Some(b)) = (self.index(&e.table), self.index(&e.ref_table)) else { continue };
            let (ta, tb) = (&self.tables[a], &self.tables[b]);
            let ya = Self::row_y(ta, e.columns.first().map(String::as_str).unwrap_or(""));
            let yb = Self::row_y(tb, e.ref_columns.first().map(String::as_str).unwrap_or(""));
            let (al, ar) = (ta.pos.x, ta.pos.x + Self::width(ta));
            let (bl, br) = (tb.pos.x, tb.pos.x + Self::width(tb));
            let pts = if a == b {
                // Self reference: a loop on the right side.
                let k = lane_count.entry(i32::MAX).or_default();
                *k += 1;
                let x = ar + 18.0 + *k as f32 * 8.0;
                vec![pos2(ar, ya), pos2(x, ya), pos2(x, yb), pos2(ar, yb)]
            } else if al >= br + 20.0 || bl >= ar + 20.0 {
                // Side by side: through the gap between them.
                let (x0, x1) = if al >= br { (al, br) } else { (ar, bl) };
                let gap_key = ((x0.min(x1) + x0.max(x1)) / 2.0) as i32;
                let k = lane_count.entry(gap_key).or_default();
                let lane = *k as f32;
                *k += 1;
                // Lanes spread from the middle of the gap: 0, +1, -1, +2, -2 …
                let off = if (lane as usize).is_multiple_of(2) { lane / 2.0 } else { -(lane + 1.0) / 2.0 } * 10.0;
                let cx = (x0 + x1) / 2.0 + off;
                if (ya - yb).abs() < 1.0 { vec![pos2(x0, ya), pos2(x1, yb)] } else { vec![pos2(x0, ya), pos2(cx, ya), pos2(cx, yb), pos2(x1, yb)] }
            } else {
                // Overlapping columns (stacked): around the right side.
                let k = lane_count.entry(i32::MIN + (ar.max(br) as i32)).or_default();
                *k += 1;
                let x = ar.max(br) + 18.0 + *k as f32 * 10.0;
                vec![pos2(ar, ya), pos2(x, ya), pos2(x, yb), pos2(br, yb)]
            };
            out.push((pts, a, b));
        }
        out
    }

    // ------------------------------------------------------------ export

    /// The diagram as a `.kwdiagram` document (JSON).
    pub fn to_kwdiagram(&self) -> serde_json::Value {
        serde_json::json!({
            "kernway": "diagram",
            "version": 1,
            "title": self.title,
            "connection": self.conn,
            "focus": self.focus,
            "tables": self.tables.iter().map(|t| serde_json::json!({
                "name": t.name,
                "x": t.pos.x.round(),
                "y": t.pos.y.round(),
                "columns": t.cols.iter().map(|(n, ty, pk, fk)| serde_json::json!({ "name": n, "type": ty, "pk": pk, "fk": fk })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "relations": self.edges.iter().map(|e| serde_json::json!({
                "name": e.name, "table": e.table, "columns": e.columns, "ref_table": e.ref_table, "ref_columns": e.ref_columns,
            })).collect::<Vec<_>>(),
        })
    }

    /// A diagram read from a `.kwdiagram` document (positions kept).
    pub fn from_kwdiagram(v: &serde_json::Value) -> Result<Self, String> {
        if v["kernway"] != "diagram" {
            return Err("not a kernway diagram (.kwdiagram)".into());
        }
        let s = |x: &serde_json::Value| x.as_str().unwrap_or("").to_string();
        let mut d = Diagram::new(&s(&v["connection"]), &s(&v["title"]), v["focus"].as_str().map(str::to_string));
        for t in v["tables"].as_array().ok_or("no tables")? {
            d.tables.push(DTable {
                name: s(&t["name"]),
                cols: t["columns"].as_array().map(|c| c.iter().map(|c| (s(&c["name"]), s(&c["type"]), c["pk"].as_bool().unwrap_or(false), c["fk"].as_bool().unwrap_or(false))).collect()).unwrap_or_default(),
                pos: pos2(t["x"].as_f64().unwrap_or(0.0) as f32, t["y"].as_f64().unwrap_or(0.0) as f32),
                loaded: true,
            });
        }
        let strs = |x: &serde_json::Value| x.as_array().map(|a| a.iter().map(s).collect()).unwrap_or_default();
        for e in v["relations"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
            d.edges.push(ForeignKey { name: s(&e["name"]), table: s(&e["table"]), columns: strs(&e["columns"]), ref_table: s(&e["ref_table"]), ref_columns: strs(&e["ref_columns"]) });
        }
        // Positions come from the file: keep them.
        d.moved = true;
        Ok(d)
    }

    /// The diagram as SVG (light colours, for documents), in world units.
    pub fn to_svg(&self) -> String {
        let mut bb = Rect::NOTHING;
        for t in &self.tables {
            bb = bb.union(Rect::from_min_size(t.pos, vec2(Self::width(t), Self::height(t))));
        }
        for (pts, _, _) in self.routes() {
            for p in pts {
                bb = bb.union(Rect::from_min_size(p, Vec2::ZERO));
            }
        }
        if !bb.is_positive() {
            bb = Rect::from_min_size(Pos2::ZERO, vec2(200.0, 100.0));
        }
        let m = 24.0;
        let (ox, oy) = (bb.min.x - m, bb.min.y - m);
        let (w, h) = (bb.width() + 2.0 * m, bb.height() + 2.0 * m);
        let esc = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
        let mut out = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.0}\" height=\"{h:.0}\" viewBox=\"{ox:.1} {oy:.1} {w:.1} {h:.1}\" font-family=\"JetBrains Mono, Menlo, Consolas, monospace\">\n\
             <rect x=\"{ox:.1}\" y=\"{oy:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" fill=\"#ffffff\"/>\n"
        );
        // Relations: orthogonal lines, crow's foot at the many side, a bar at the one side.
        for (pts, _, _) in self.routes() {
            let pts = rounded(&pts, 6.0);
            let d: String = pts.iter().enumerate().map(|(i, p)| format!("{}{:.1},{:.1}", if i == 0 { "M" } else { " L" }, p.x, p.y)).collect();
            out.push_str(&format!("<path d=\"{d}\" fill=\"none\" stroke=\"#7a8499\" stroke-width=\"1.3\"/>\n"));
            let f = 8.0;
            let (p0, p1) = (pts[0], pts[1]);
            let d0 = if p1.x >= p0.x { 1.0 } else { -1.0 };
            out.push_str(&format!(
                "<path d=\"M{:.1},{:.1} L{:.1},{:.1} L{:.1},{:.1}\" fill=\"none\" stroke=\"#7a8499\" stroke-width=\"1.3\"/>\n",
                p0.x, p0.y - f * 0.7, p0.x + f * d0, p0.y, p0.x, p0.y + f * 0.7
            ));
            let (q0, q1) = (pts[pts.len() - 2], pts[pts.len() - 1]);
            let d1 = if q0.x >= q1.x { 1.0 } else { -1.0 };
            out.push_str(&format!(
                "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#7a8499\" stroke-width=\"1.3\"/>\n",
                q1.x + f * d1, q1.y - f * 0.7, q1.x + f * d1, q1.y + f * 0.7
            ));
        }
        for t in &self.tables {
            let (x, y, w, h) = (t.pos.x, t.pos.y, Self::width(t), Self::height(t));
            let focus = self.focus.as_deref().is_some_and(|f| f.eq_ignore_ascii_case(&t.name));
            out.push_str(&format!("<g>\n<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" rx=\"6\" fill=\"#ffffff\" stroke=\"{}\" stroke-width=\"{}\"/>\n", if focus { "#3574f0" } else { "#c9ccd3" }, if focus { 2 } else { 1 }));
            out.push_str(&format!("<path d=\"M{x:.1},{:.1} a6,6 0 0 1 6,-6 h{:.1} a6,6 0 0 1 6,6 v{:.1} h-{w:.1} z\" fill=\"#e3ecfa\"/>\n", y + 6.0, w - 12.0, HEAD_H - 6.0));
            out.push_str(&format!("<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"12\" font-weight=\"bold\" fill=\"#1f2329\">{}</text>\n", x + 10.0, y + HEAD_H / 2.0 + 4.0, esc(&t.name)));
            for (k, (n, ty, pk, fk)) in t.cols.iter().enumerate() {
                let cy = y + HEAD_H + (k as f32 + 0.5) * ROW_H;
                if *pk {
                    out.push_str(&format!("<circle cx=\"{:.1}\" cy=\"{cy:.1}\" r=\"3.2\" fill=\"#d4a017\"/>\n", x + 12.0));
                } else if *fk {
                    out.push_str(&format!("<rect x=\"{:.1}\" y=\"{:.1}\" width=\"6\" height=\"6\" transform=\"rotate(45 {:.1} {cy:.1})\" fill=\"#3574f0\"/>\n", x + 9.0, cy - 3.0, x + 12.0));
                }
                out.push_str(&format!("<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11.5\" fill=\"#1f2329\">{}</text>\n", x + 24.0, cy + 4.0, esc(n)));
                let short = ty.split(' ').next().unwrap_or("").to_ascii_lowercase();
                out.push_str(&format!("<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"10\" fill=\"#8a909c\" text-anchor=\"end\">{}</text>\n", x + w - 8.0, cy + 3.5, esc(&short)));
            }
            out.push_str("</g>\n");
        }
        out.push_str("</svg>\n");
        out
    }

    /// The diagram as a PNG (2× for sharp text), rendered from the SVG with
    /// the bundled JetBrains Mono — the same picture on every machine.
    pub fn to_png(&self) -> Result<Vec<u8>, String> {
        let mut opt = resvg::usvg::Options::default();
        let db = opt.fontdb_mut();
        db.load_font_data(include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf").to_vec());
        db.set_monospace_family("JetBrains Mono");
        db.set_sans_serif_family("JetBrains Mono");
        let tree = resvg::usvg::Tree::from_str(&self.to_svg(), &opt).map_err(|e| e.to_string())?;
        let size = tree.size();
        let scale = 2.0;
        let (w, h) = ((size.width() * scale).ceil() as u32, (size.height() * scale).ceil() as u32);
        if w as u64 * h as u64 > 400_000_000 {
            return Err(format!("the picture would be {w}×{h} pixels — export SVG instead"));
        }
        let mut pix = resvg::tiny_skia::Pixmap::new(w.max(1), h.max(1)).ok_or("cannot allocate the picture")?;
        resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pix.as_mut());
        pix.encode_png().map_err(|e| e.to_string())
    }

    /// Write the diagram to `path` in the format of its extension
    /// (`.png`, `.svg`, `.kwdiagram`, `.mmd` / `.md` = Mermaid).
    pub fn export_to(&self, path: &std::path::Path) -> Result<(), String> {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let bytes = match ext.as_str() {
            "png" => self.to_png()?,
            "svg" => self.to_svg().into_bytes(),
            "kwdiagram" | "json" => serde_json::to_vec_pretty(&self.to_kwdiagram()).map_err(|e| e.to_string())?,
            "mmd" | "md" | "mermaid" => self.mermaid().into_bytes(),
            other => return Err(format!("unknown diagram format .{other} (png, svg, kwdiagram, mmd)")),
        };
        std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// `erDiagram` text for Mermaid (Markdown, docs).
    pub fn mermaid(&self) -> String {
        let id = |s: &str| s.replace(['.', ' ', '"', '`'], "_");
        let mut out = String::from("erDiagram\n");
        for t in &self.tables {
            out.push_str(&format!("    {} {{\n", id(&t.name)));
            for (n, ty, pk, fk) in &t.cols {
                let ty = ty.split(['(', ' ']).next().unwrap_or("").to_ascii_lowercase();
                let key = match (pk, fk) {
                    (true, true) => " PK, FK",
                    (true, false) => " PK",
                    (false, true) => " FK",
                    _ => "",
                };
                out.push_str(&format!("        {} {}{key}\n", if ty.is_empty() { "col" } else { &ty }, id(n)));
            }
            out.push_str("    }\n");
        }
        for e in &self.edges {
            out.push_str(&format!("    {} }}o--|| {} : \"{}\"\n", id(&e.table), id(&e.ref_table), e.columns.join(", ")));
        }
        out
    }

    /// Draw; returns a table to expand (double-clicked).
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let pal = palette();
        let mut expand = None;
        let mut relayout = false;
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.add(icons::image(Glyph::Diagram, pal.accent, 16.0));
            ui.label(RichText::new(&self.title).strong());
            ui.label(RichText::new(format!("{} tables · {} relations", self.tables.len(), self.edges.len())).small().color(pal.muted));
            if !self.pending.is_empty() {
                ui.spinner();
            }
            ui.separator();
            if chrome::framed_icon_button(ui, Icon::Minus, &zoom_tip("Zoom Out", "-"), true).clicked() {
                self.zoom_step(1.0 / 1.25);
            }
            if ui.add(egui::Button::new(format!("{:.0}%", self.zoom * 100.0)).min_size(vec2(48.0, 0.0))).on_hover_text("Actual size (100%)").clicked() {
                self.zoom_reset();
            }
            if chrome::framed_icon_button(ui, Icon::Plus, &zoom_tip("Zoom In", "+"), true).clicked() {
                self.zoom_step(1.25);
            }
            if ui.button("Fit").on_hover_text(zoom_tip("Fit Everything", "0")).clicked() {
                self.fit = true;
            }
            ui.separator();
            if ui.button("Re-layout").clicked() {
                relayout = true;
            }
            ui.menu_button(("Export", chrome::atom(Icon::ChevronDown, None, 10.0)), |ui| {
                for (label, ext, filter) in [("PNG image…", "png", "PNG image"), ("SVG image…", "svg", "SVG image"), ("kernway diagram (.kwdiagram)…", "kwdiagram", "kernway diagram"), ("Mermaid (.mmd)…", "mmd", "Mermaid")] {
                    if crate::menu_items::text_row(ui, label, true).clicked() {
                        ui.close();
                        let name = format!("{}.{ext}", self.title.split(" — ").next().unwrap_or("diagram").trim().replace(['/', '\\', ' '], "_"));
                        if let Some(p) = rfd::FileDialog::new().set_file_name(&name).add_filter(filter, &[ext]).save_file() {
                            self.exported = Some(self.export_to(&p).map(|_| p));
                        }
                    }
                }
                ui.separator();
                if icons::menu_item(ui, Glyph::Code, "Entity Code…", true).on_hover_text("Java, C#, Python, Go, Rust classes for these tables").clicked() {
                    self.want_codegen = true;
                    ui.close();
                }
                if icons::menu_item(ui, Glyph::Copy, "Copy as Mermaid", true).on_hover_text("erDiagram text — paste into Markdown / docs").clicked() {
                    ui.ctx().copy_text(self.mermaid());
                    ui.close();
                }
            });
            // Truncated: a long hint must not widen the canvas past the window.
            let hint = "scroll / two-finger swipe or drag the background to move · pinch or ⌘/Ctrl + wheel to zoom · arrows move · double-click a table to add its related tables";
            ui.add(egui::Label::new(RichText::new(hint).small().color(pal.muted)).truncate()).on_hover_text(hint);
        });
        if relayout {
            self.moved = false;
            self.layout();
        }
        let (area, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0.0, pal.editor_bg);
        // Fit all boxes in view.
        if self.fit && !self.tables.is_empty() {
            self.fit = false;
            let mut bb = Rect::NOTHING;
            for t in &self.tables {
                bb = bb.union(Rect::from_min_size(t.pos, vec2(Self::width(t), Self::height(t))));
            }
            // Never smaller than readable: a big schema starts at its top-left
            // corner and the rest is a swipe away.
            let whole = ((area.width() - 40.0) / bb.width()).min((area.height() - 40.0) / bb.height());
            let z = whole.clamp(READABLE, 1.2);
            self.zoom = z;
            self.pan = if whole >= READABLE {
                area.center().to_vec2() - bb.center().to_vec2() * z
            } else {
                (area.min + vec2(20.0, 20.0)).to_vec2() - bb.min.to_vec2() * z
            };
        }
        self.view = area;
        // Like Figma / draw.io: scroll (two-finger swipe, wheel, Shift+wheel)
        // moves the canvas, pinch or ⌘/Ctrl + wheel zooms around the pointer.
        if resp.hovered() {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));

            if (pinch - 1.0).abs() > 1e-4
                && let Some(p) = ui.input(|i| i.pointer.hover_pos())
            {
                self.zoom_at(pinch, p);
            } else if scroll != Vec2::ZERO {
                self.pan += scroll;
            }
        }
        // Arrow keys move the canvas (when no text field has focus).
        if ui.memory(|m| m.focused().is_none()) {
            let step = 60.0;
            let d = ui.input(|i| {
                let mut d = Vec2::ZERO;
                if i.key_down(egui::Key::ArrowLeft) { d.x += step; }
                if i.key_down(egui::Key::ArrowRight) { d.x -= step; }
                if i.key_down(egui::Key::ArrowUp) { d.y += step; }
                if i.key_down(egui::Key::ArrowDown) { d.y -= step; }
                d * i.stable_dt.min(0.1) * 8.0
            });
            if d != Vec2::ZERO {
                self.pan += d;
                ui.ctx().request_repaint();
            }
        }
        let to_screen = |p: Pos2, pan: Vec2, z: f32| pos2(p.x * z + pan.x, p.y * z + pan.y);
        let z = self.zoom;
        let rects: Vec<Rect> = self.tables.iter().map(|t| Rect::from_min_size(to_screen(t.pos, self.pan, z), vec2(Self::width(t), Self::height(t)) * z)).collect();
        // Dragging: a table, or the background.
        if resp.drag_started()
            && let Some(p) = resp.interact_pointer_pos()
        {
            self.drag = rects.iter().rposition(|r| r.contains(p));
        }
        if resp.dragged() {
            let d = resp.drag_delta();
            match self.drag {
                Some(i) => {
                    self.tables[i].pos += d / z;
                    self.moved = true;
                }
                None => self.pan += d,
            }
        }
        if resp.drag_stopped() {
            self.drag = None;
        }
        if resp.double_clicked()
            && let Some(p) = resp.interact_pointer_pos()
            && let Some(i) = rects.iter().rposition(|r| r.contains(p))
        {
            expand = Some(self.tables[i].name.clone());
        }
        // Edges first (under the boxes): orthogonal, rounded corners; crow's
        // foot ("many") at the FK side, a bar ("one") at the referenced side.
        let edge_col = if pal.dark { Color32::from_rgb(0x8A, 0x93, 0xA6) } else { Color32::from_rgb(0x7A, 0x84, 0x99) };
        let hover = ui.input(|i| i.pointer.hover_pos());
        for (pts, a, b) in self.routes() {
            let sp: Vec<Pos2> = pts.iter().map(|p| to_screen(*p, self.pan, z)).collect();
            // Lines of the table under the pointer stand out.
            let hot = hover.is_some_and(|h| rects[a].contains(h) || rects[b].contains(h)) || self.drag.is_some_and(|d| d == a || d == b);
            let col = if hot { pal.accent } else { edge_col };
            let stroke = Stroke::new(if hot { 2.0 } else { 1.3 }, col);
            painter.add(egui::Shape::line(rounded(&sp, 6.0 * z), stroke));
            let f = 8.0 * z;
            // Direction of the first / last segment.
            let dir = |p: Pos2, q: Pos2| if q.x >= p.x { 1.0 } else { -1.0 };
            let (p0, p1) = (sp[0], sp[1]);
            let d0 = dir(p0, p1);
            painter.line_segment([pos2(p0.x + f * d0, p0.y), pos2(p0.x, p0.y - f * 0.7)], stroke);
            painter.line_segment([pos2(p0.x + f * d0, p0.y), pos2(p0.x, p0.y + f * 0.7)], stroke);
            let (q0, q1) = (sp[sp.len() - 2], sp[sp.len() - 1]);
            let d1 = dir(q1, q0);
            painter.line_segment([pos2(q1.x + f * d1, q1.y - f * 0.7), pos2(q1.x + f * d1, q1.y + f * 0.7)], stroke);
        }
        // Boxes.
        let head = icons::object_color("table", pal.dark);
        let body = if pal.dark { Color32::from_rgb(0x2B, 0x2D, 0x30) } else { Color32::WHITE };
        let border = if pal.dark { Color32::from_rgb(0x4E, 0x52, 0x5A) } else { Color32::from_rgb(0xC9, 0xCC, 0xD3) };
        // Level of detail: text that would be unreadable (or overflow its box)
        // is not drawn — far out, tables show as outlines with their name.
        let fs = (12.5 * z).min(30.0);
        let show_name = fs >= 4.0;
        let show_cols = fs >= 6.5;
        for (i, t) in self.tables.iter().enumerate() {
            let r = rects[i];
            if !r.intersects(area) {
                continue;
            }
            let focus = self.focus.as_deref().is_some_and(|f| f.eq_ignore_ascii_case(&t.name));
            painter.rect_filled(r, 6.0 * z, body);
            painter.rect_stroke(r, 6.0 * z, Stroke::new(if focus { 2.0 } else { 1.0 }, if focus { pal.accent } else { border }), egui::StrokeKind::Inside);
            let hr = Rect::from_min_size(r.min, vec2(r.width(), HEAD_H * z));
            painter.rect_filled(hr, egui::CornerRadius { nw: (6.0 * z) as u8, ne: (6.0 * z) as u8, sw: 0, se: 0 }, head.gamma_multiply(0.18));
            icons::paint_glyph(&painter, Rect::from_center_size(pos2(hr.min.x + 13.0 * z, hr.center().y), vec2(13.0, 13.0) * z), Glyph::Table, head);
            if show_name {
                painter.with_clip_rect(hr).text(pos2(hr.min.x + 24.0 * z, hr.center().y), egui::Align2::LEFT_CENTER, &t.name, FontId::proportional(fs), ui.visuals().text_color());
            }
            if !show_cols {
                // Column rows as faint bars.
                for k in 0..t.cols.len() {
                    let y = hr.max.y + (k as f32 + 0.5) * ROW_H * z;
                    let w = (r.width() * 0.55).max(1.0);
                    painter.line_segment([pos2(r.min.x + 6.0 * z, y), pos2(r.min.x + 6.0 * z + w, y)], Stroke::new((ROW_H * z * 0.35).max(0.5), border));
                }
                continue;
            }
            if !t.loaded {
                painter.text(pos2(r.min.x + 10.0 * z, hr.max.y + ROW_H * 0.5 * z), egui::Align2::LEFT_CENTER, "…", FontId::proportional(fs), pal.muted);
            }
            for (k, (n, ty, pk, fk)) in t.cols.iter().enumerate() {
                let y = hr.max.y + (k as f32 + 0.5) * ROW_H * z;
                let ix = Rect::from_center_size(pos2(r.min.x + 12.0 * z, y), vec2(11.0, 11.0) * z);
                if *pk {
                    icons::paint_glyph(&painter, ix, Glyph::PrimaryKey, Color32::from_rgb(0xD4, 0xA0, 0x17));
                } else if *fk {
                    icons::paint_glyph(&painter, ix, Glyph::ForeignKey, pal.accent);
                }
                painter.text(pos2(r.min.x + 24.0 * z, y), egui::Align2::LEFT_CENTER, n, FontId::monospace(fs * 0.92), ui.visuals().text_color());
                let short = ty.split(' ').next().unwrap_or("");
                painter.text(pos2(r.max.x - 8.0 * z, y), egui::Align2::RIGHT_CENTER, short.to_ascii_lowercase(), FontId::monospace(fs * 0.8), pal.muted);
            }
        }
        expand
    }
}

fn zoom_tip(what: &str, key: &str) -> String {
    let m = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };
    format!("{what}   {m}{key}")
}

/// A polyline with its corners rounded (radius `r`), for orthogonal routes.
fn rounded(pts: &[Pos2], r: f32) -> Vec<Pos2> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let mut out = vec![pts[0]];
    for w in pts.windows(3) {
        let (a, b, c) = (w[0], w[1], w[2]);
        let (d1, d2) = ((b - a).length(), (c - b).length());
        let rr = r.min(d1 / 2.0).min(d2 / 2.0);
        if rr < 0.5 {
            out.push(b);
            continue;
        }
        let p = b - (b - a).normalized() * rr;
        let q = b + (c - b).normalized() * rr;
        // Quadratic curve through the corner.
        for k in 0..=6 {
            let t = k as f32 / 6.0;
            let u = 1.0 - t;
            out.push(pos2(u * u * p.x + 2.0 * u * t * b.x + t * t * q.x, u * u * p.y + 2.0 * u * t * b.y + t * t * q.y));
        }
    }
    out.push(*pts.last().unwrap());
    out
}

impl Cx<'_> {
    /// A diagram of `table` and the tables it is related to.
    pub(super) fn er_open_table(&mut self, conn: &str, table: &str) {
        self.db_open(conn);
        let d = Diagram::new(conn, &format!("{table} — relations ({conn})"), Some(table.to_string()));
        self.er_new_tab(d, &[table.to_string()]);
    }

    /// A diagram of the whole schema (tables and every foreign key).
    pub(super) fn er_open_schema(&mut self, conn: &str) {
        self.db_open(conn);
        let mut d = Diagram::new(conn, &format!("{conn} — schema"), None);
        let tables: Vec<String> = self
            .db
            .rt
            .get(conn)
            .and_then(|r| r.objects.as_ref())
            .and_then(|o| o.as_ref().ok())
            .map(|o| o.iter().filter(|x| x.kind == "table").map(|x| x.name.clone()).take(120).collect())
            .unwrap_or_default();
        for t in &tables {
            d.ensure(t);
        }
        let id = self.db.take_id();
        if let Some(rt) = self.db.rt.get(conn) {
            rt.session.send(Req::SchemaFks { id });
        }
        self.er_new_tab(d, &tables);
    }

    fn er_new_tab(&mut self, mut d: Diagram, load: &[String]) {
        for t in load {
            let id = self.db.take_id();
            d.pending.insert(t.to_ascii_uppercase());
            if let Some(rt) = self.db.rt.get(&d.conn) {
                rt.session.send(Req::TableDetails { id, table: t.clone() });
            }
        }
        d.layout();
        // A tab of this module's (`Module::tab_ui` draws it).
        let tab = self.host.open_module_tab(super::ID);
        self.diagrams.insert(tab, Box::new(d));
    }

    /// Details of a table arrived: give them to the diagrams waiting for them,
    /// and ask for the related tables of a single-table diagram.
    pub(super) fn er_details(&mut self, conn: &str, d: &TableDetails) {
        let mut more: Vec<(TabId, String)> = vec![];
        for (tab, g) in self.diagrams.iter_mut() {
            if g.conn != conn || !(g.pending.contains(&d.name.to_ascii_uppercase()) || g.tables.iter().any(|x| x.name.eq_ignore_ascii_case(&d.name))) {
                continue;
            }
            let before = g.tables.len();
            g.add_details(d);
            for m in g.missing() {
                g.ensure(&m);
                if !g.pending.contains(&m.to_ascii_uppercase()) {
                    more.push((*tab, m));
                }
            }
            // Boxes grow when their columns arrive: lay out again (until the user arranges by hand).
            if g.tables.len() != before || !g.moved {
                g.layout();
            }
        }
        for (tab, m) in more {
            let id = self.db.take_id();
            if let Some(g) = self.diagrams.get_mut(&tab) {
                g.pending.insert(m.to_ascii_uppercase());
            }
            if let Some(rt) = self.db.rt.get(conn) {
                rt.session.send(Req::TableDetails { id, table: m });
            }
        }
    }

    pub(super) fn er_schema_fks(&mut self, conn: &str, fks: &[ForeignKey]) {
        for g in self.diagrams.values_mut() {
            if g.conn == conn && g.focus.is_none() {
                g.add_fks(fks);
                g.layout();
            }
        }
    }

    /// A `.kwdiagram` file open in tab `tab`: its diagram, read once (false:
    /// it could not be read — the status bar says why).
    pub(super) fn er_load_file(&mut self, tab: TabId) -> bool {
        if self.diagrams.contains_key(&tab) {
            return true;
        }
        let Some(path) = self.host.tab_path(tab) else { return false };
        let d = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())).and_then(|v| Diagram::from_kwdiagram(&v));
        match d {
            Ok(mut d) => {
                d.file = Some(path);
                d.fit = true;
                self.diagrams.insert(tab, Box::new(d));
                true
            }
            Err(e) => {
                self.host.set_status(&format!("{}: {e}", path.display()));
                false
            }
        }
    }

    /// Draw a diagram tab; a double-clicked table brings its relations. Its
    /// zoom keys are its own (the core leaves them: `Module::tab_takes_keys`).
    pub(super) fn er_ui(&mut self, tab: TabId, ui: &mut egui::Ui) {
        let Some(g) = self.diagrams.get_mut(&tab) else { return };
        {
            use egui::{Key, KeyboardShortcut as K, Modifiers as M};
            let cmd = M::COMMAND;
            let sc = |m, k| ui.input_mut(|i| i.consume_shortcut(&K::new(m, k)));
            if sc(cmd, Key::Plus) || sc(cmd, Key::Equals) || sc(cmd | M::SHIFT, Key::Equals) {
                g.zoom_step(1.25);
            }
            if sc(cmd, Key::Minus) {
                g.zoom_step(1.0 / 1.25);
            }
            if sc(cmd, Key::Num0) {
                g.fit = true;
            }
        }
        let expanded = g.ui(ui);
        let exported = g.exported.take();
        let want = std::mem::take(&mut g.want_codegen);
        if let Some(r) = exported {
            self.host.set_status(&match r {
                Ok(p) => format!("Diagram exported to {}", p.display()),
                Err(e) => format!("Export failed: {e}"),
            });
        }
        if want {
            self.codegen_from_diagram(tab);
        }
        let Some(g) = self.diagrams.get_mut(&tab) else { return };
        // A diagram from a file has no connection to ask.
        if g.file.is_some() {
            return;
        }
        if let Some(t) = expanded {
            let conn = g.conn.clone();
            g.expanded.insert(t.to_ascii_uppercase());
            g.pending.insert(t.to_ascii_uppercase());
            let id = self.db.take_id();
            if let Some(rt) = self.db.rt.get(&conn) {
                rt.session.send(Req::TableDetails { id, table: t });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{ColumnInfo, TableDetails};

    #[test]
    fn zoom_keeps_the_point_under_the_pointer_and_resets_to_100() {
        let mut d = Diagram::new("c", "t", None);
        d.view = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        d.pan = vec2(30.0, -20.0);
        let at = pos2(250.0, 140.0);
        let world = (at.to_vec2() - d.pan) / d.zoom;
        d.zoom_at(1.5, at);
        assert!((d.zoom - 1.5).abs() < 1e-5);
        let back = world * d.zoom + d.pan;
        assert!((back - at.to_vec2()).length() < 1e-3, "the point stays under the pointer");
        d.zoom_step(0.5);
        d.zoom_reset();
        assert!((d.zoom - 1.0).abs() < 1e-5);
    }

    fn shop() -> Diagram {
        let mut d = Diagram::new("ABC-dev", "ORDERS — relations (ABC-dev)", Some("ORDERS".into()));
        let col = |n: &str, t: &str| ColumnInfo { name: n.into(), type_name: t.into(), nullable: false };
        let fk = |t: &str, c: &str, r: &str| ForeignKey { name: format!("FK_{t}"), table: t.into(), columns: vec![c.into()], ref_table: r.into(), ref_columns: vec!["ID".into()] };
        for (name, cols, pk, fks) in [
            ("CUSTOMERS", vec![col("ID", "NUMBER"), col("NAME", "VARCHAR2(100)"), col("TIER", "VARCHAR2(10)")], vec!["ID"], vec![]),
            ("ORDERS", vec![col("ID", "NUMBER"), col("CUSTOMER_ID", "NUMBER"), col("STATUS", "VARCHAR2(20)"), col("TOTAL", "NUMBER(12,2)"), col("CREATED", "DATE")], vec!["ID"], vec![fk("ORDERS", "CUSTOMER_ID", "CUSTOMERS")]),
            ("ORDER_LINES", vec![col("ORDER_ID", "NUMBER"), col("PRODUCT_ID", "NUMBER"), col("QTY", "NUMBER")], vec!["ORDER_ID", "PRODUCT_ID"], vec![fk("ORDER_LINES", "ORDER_ID", "ORDERS")]),
        ] {
            d.add_details(&TableDetails { name: name.into(), columns: cols, pk: pk.into_iter().map(String::from).collect(), fks, referenced_by: vec![], indexes: vec![] });
        }
        d.layout();
        d
    }

    #[test]
    fn kwdiagram_round_trips_and_images_render() {
        let d = shop();
        let v = d.to_kwdiagram();
        let back = Diagram::from_kwdiagram(&serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap()).unwrap();
        assert_eq!(back.tables.len(), 3);
        assert_eq!(back.edges, d.edges);
        for (a, b) in d.tables.iter().zip(&back.tables) {
            assert_eq!((&a.name, &a.cols), (&b.name, &b.cols));
            assert!((a.pos - b.pos).length() < 1.0, "positions kept");
        }
        assert!(Diagram::from_kwdiagram(&serde_json::json!({ "x": 1 })).is_err(), "other JSON refused");
        let svg = d.to_svg();
        assert!(svg.starts_with("<svg") && svg.contains(">ORDER_LINES<") && svg.contains(">varchar2(100)<"), "{svg}");
        let png = d.to_png().unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        if let Ok(dir) = std::env::var("KW_DIAGRAM_OUT") {
            d.export_to(&std::path::Path::new(&dir).join("shop.png")).unwrap();
            d.export_to(&std::path::Path::new(&dir).join("shop.svg")).unwrap();
        }
        let p = std::env::temp_dir().join(format!("kw-{}.kwdiagram", std::process::id()));
        d.export_to(&p).unwrap();
        assert!(d.export_to(&p.with_extension("pdf")).is_err());
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn details_add_boxes_relations_and_mermaid() {
        let mut d = Diagram::new("c", "t", Some("ORDERS".into()));
        let col = |n: &str| ColumnInfo { name: n.into(), type_name: "NUMBER".into(), nullable: false };
        d.add_details(&TableDetails {
            name: "ORDERS".into(),
            columns: vec![col("ID"), col("CUSTOMER_ID")],
            pk: vec!["ID".into()],
            fks: vec![ForeignKey { name: "FK1".into(), table: "ORDERS".into(), columns: vec!["CUSTOMER_ID".into()], ref_table: "CUSTOMERS".into(), ref_columns: vec!["ID".into()] }],
            referenced_by: vec![ForeignKey { name: "FK2".into(), table: "ORDER_LINES".into(), columns: vec!["ORDER_ID".into()], ref_table: "ORDERS".into(), ref_columns: vec!["ID".into()] }],
            indexes: vec![],
        });
        assert_eq!(d.missing(), ["CUSTOMERS", "ORDER_LINES"]);
        for m in d.missing() {
            d.ensure(&m);
        }
        d.layout();
        assert_eq!(d.tables.len(), 3);
        assert_eq!(d.tables[0].cols[0], ("ID".into(), "NUMBER".into(), true, false));
        assert!(d.tables[0].cols[1].3, "FK column marked");
        let m = d.mermaid();
        assert!(m.contains("ORDERS }o--|| CUSTOMERS : \"CUSTOMER_ID\""), "{m}");
        assert!(m.contains("number ID PK"), "{m}");
        // A neighbour's own relations do not pull more tables in (only lines between shown ones).
        d.add_details(&TableDetails {
            name: "CUSTOMERS".into(),
            columns: vec![col("ID")],
            pk: vec!["ID".into()],
            fks: vec![ForeignKey { name: "FK9".into(), table: "CUSTOMERS".into(), columns: vec!["REGION_ID".into()], ref_table: "REGIONS".into(), ref_columns: vec!["ID".into()] }],
            referenced_by: vec![],
            indexes: vec![],
        });
        assert!(d.missing().is_empty(), "REGIONS not added");
        assert_eq!(d.tables.len(), 3);
        // Layered: CUSTOMERS (referenced) left of ORDERS, left of ORDER_LINES.
        d.layout();
        let x = |n: &str| d.tables[d.index(n).unwrap()].pos.x;
        assert!(x("CUSTOMERS") < x("ORDERS") && x("ORDERS") < x("ORDER_LINES"));
        // Every route is made of horizontal and vertical segments only.
        for (pts, _, _) in d.routes() {
            for w in pts.windows(2) {
                assert!((w[0].x - w[1].x).abs() < 0.01 || (w[0].y - w[1].y).abs() < 0.01, "{pts:?}");
            }
        }
    }
}
