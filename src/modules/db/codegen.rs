//! Generate Entity Code… — entity classes for tables (src/db/codegen.rs), from
//! the navigator (a table, or a connection's tables) or from an ER diagram:
//! a language (Java, C#, Python, Go, Rust), a package / namespace, the tables,
//! a preview of each file, Copy, and Save to Folder.

use super::Cx;
use crate::db::codegen::{self, Col, File, Lang, Table};
use crate::db::{Kind, TableDetails};
use crate::dialog::{self, Outcome, Role, Size};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use std::path::PathBuf;

/// Where the tables' definitions come from.
pub(super) enum Source {
    /// A connection: details asked of the database (cached per table).
    Conn(String),
    /// An ER diagram (no database needed).
    Diagram(Vec<Table>),
}

pub(super) struct CodegenForm {
    pub source: Source,
    pub oracle: bool,
    /// (table, chosen)
    pub tables: Vec<(String, bool)>,
    pub lang: Lang,
    pub package: String,
    /// The file shown in the preview.
    pub shown: usize,
}

/// A table of the details the navigator loaded.
pub(super) fn table_of(d: &TableDetails) -> Table {
    Table {
        name: d.name.clone(),
        cols: d.columns.iter().map(|c| Col { name: c.name.clone(), type_name: c.type_name.clone(), nullable: c.nullable, pk: d.pk.iter().any(|p| p.eq_ignore_ascii_case(&c.name)) }).collect(),
        fks: d.fks.clone(),
    }
}

impl Cx<'_> {
    /// Generate Entity Code… for a connection's tables (`chosen` ticked; none = all).
    pub(super) fn codegen_form(&mut self, conn: &str, chosen: &[String]) {
        let all: Vec<String> = self.db.rt.get(conn).and_then(|r| r.objects.as_ref()).and_then(|o| o.as_ref().ok()).map(|o| o.iter().filter(|x| x.kind == "table").map(|x| x.name.clone()).collect()).unwrap_or_else(|| chosen.to_vec());
        let tables: Vec<(String, bool)> = all.iter().map(|t| (t.clone(), chosen.is_empty() || chosen.iter().any(|c| c.eq_ignore_ascii_case(t)))).collect();
        for (t, on) in &tables {
            if *on {
                self.db_want_details(conn, t);
            }
        }
        let oracle = self.db.conns.iter().find(|c| c.name == conn).is_some_and(|c| c.kind == Kind::Oracle);
        *self.codegen = Some(CodegenForm { source: Source::Conn(conn.into()), oracle, tables, lang: Lang::Java, package: Lang::Java.default_package().into(), shown: 0 });
    }

    /// Generate Entity Code… for the active diagram's tables.
    pub(super) fn codegen_from_diagram(&mut self, tab: crate::module::TabId) {
        let Some(g) = self.diagrams.get(&tab) else { return };
        let oracle = self.db.conns.iter().find(|c| c.name == g.conn).is_some_and(|c| c.kind == Kind::Oracle);
        let tables: Vec<Table> = g
            .tables
            .iter()
            .map(|t| Table {
                name: t.name.clone(),
                // A diagram knows keys, not nullability: keys are required, the rest optional.
                cols: t.cols.iter().map(|(n, ty, pk, _)| Col { name: n.clone(), type_name: ty.clone(), nullable: !pk, pk: *pk }).collect(),
                fks: g.edges.iter().filter(|e| e.table.eq_ignore_ascii_case(&t.name)).cloned().collect(),
            })
            .collect();
        let names = tables.iter().map(|t| (t.name.clone(), true)).collect();
        *self.codegen = Some(CodegenForm { source: Source::Diagram(tables), oracle, tables: names, lang: Lang::Java, package: Lang::Java.default_package().into(), shown: 0 });
    }

    /// The chosen tables' definitions; `Err(waiting for…)` while some load.
    pub(super) fn codegen_tables(&self, f: &CodegenForm) -> Result<Vec<Table>, String> {
        let chosen: Vec<&String> = f.tables.iter().filter(|t| t.1).map(|t| &t.0).collect();
        match &f.source {
            Source::Diagram(all) => Ok(all.iter().filter(|t| chosen.iter().any(|c| c.eq_ignore_ascii_case(&t.name))).cloned().collect()),
            Source::Conn(conn) => {
                let rt = self.db.rt.get(conn).ok_or_else(|| format!("{conn} is not connected"))?;
                let mut out = vec![];
                for c in chosen {
                    match rt.details.get(&c.to_ascii_uppercase()) {
                        Some(d) => out.push(table_of(d)),
                        None => return Err(format!("reading {c}…")),
                    }
                }
                Ok(out)
            }
        }
    }

    pub(super) fn codegen_window(&mut self, ctx: &egui::Context) {
        let Some(mut f) = self.codegen.take() else { return };
        let pal = palette();
        let tables = self.codegen_tables(&f);
        let files: Vec<File> = tables.as_ref().map(|t| codegen::generate(t, f.lang, f.package.trim(), f.oracle)).unwrap_or_default();
        let mut copy: Option<String> = None;
        let mut newly: Vec<String> = vec![];
        let title = "Generate Entity Code";
        let out = dialog::show(ctx, "codegen", title, Size::Large, &[("Cancel", Role::Normal), ("Save to Folder…", Role::Primary)], &[true, !files.is_empty()], |_| {}, |ui| {
            egui::Grid::new("codegen-opts").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label("Language");
                let before = f.lang;
                egui::ComboBox::from_id_salt("codegen-lang").selected_text(f.lang.label()).show_ui(ui, |ui| {
                    for l in Lang::ALL {
                        ui.selectable_value(&mut f.lang, l, l.label());
                    }
                });
                if f.lang != before {
                    // The default package follows the language unless it was edited.
                    if f.package == before.default_package() {
                        f.package = f.lang.default_package().into();
                    }
                    f.shown = 0;
                }
                ui.end_row();
                ui.label(match f.lang {
                    Lang::Java => "Package",
                    Lang::CSharp => "Namespace",
                    _ => "Module",
                });
                ui.add(egui::TextEdit::singleline(&mut f.package).desired_width(320.0));
                ui.end_row();
            });
            ui.add_space(4.0);
            ui.columns(2, |cols| {
                let ui = &mut cols[0];
                ui.label(RichText::new(format!("Tables ({} of {})", f.tables.iter().filter(|t| t.1).count(), f.tables.len())).strong());
                egui::ScrollArea::vertical().id_salt("codegen-tables").max_height(360.0).show(ui, |ui| {
                    for (t, on) in f.tables.iter_mut() {
                        if ui.checkbox(on, t.as_str()).changed() && *on {
                            newly.push(t.clone());
                        }
                    }
                });
                let ui = &mut cols[1];
                match &tables {
                    Err(w) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(w);
                        });
                    }
                    Ok(_) if files.is_empty() => {
                        ui.label(RichText::new("Tick a table.").color(pal.muted));
                    }
                    Ok(_) => {
                        f.shown = f.shown.min(files.len() - 1);
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("codegen-file").selected_text(&files[f.shown].name).show_ui(ui, |ui| {
                                for (i, file) in files.iter().enumerate() {
                                    ui.selectable_value(&mut f.shown, i, &file.name);
                                }
                            });
                            ui.label(RichText::new(format!("{} file(s)", files.len())).small().color(pal.muted));
                            if crate::icons::button(ui, crate::icons::Glyph::Copy, "Copy").clicked() {
                                copy = Some(files[f.shown].text.clone());
                            }
                        });
                        egui::ScrollArea::both().id_salt("codegen-preview").max_height(360.0).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(&files[f.shown].text).monospace().size(11.5)).extend());
                        });
                    }
                }
            });
        });
        if let Source::Conn(conn) = &f.source {
            let conn = conn.clone();
            for t in newly {
                self.db_want_details(&conn, &t);
            }
        }
        if let Some(t) = copy {
            ctx.copy_text(t);
            self.host.set_status("Copied");
        }
        match out {
            Outcome::Clicked(1) => {
                let start = self.host.project_root();
                let mut dlg = rfd::FileDialog::new();
                if let Some(s) = start {
                    dlg = dlg.set_directory(s);
                }
                match dlg.pick_folder() {
                    Some(dir) => match write_files(&dir, &files) {
                        Ok(n) => {
                            self.host.set_status(&format!("Wrote {n} file(s) to {}", dir.display()));
                            if let Some(first) = files.first() {
                                self.host.open_file(&dir.join(&first.name));
                            }
                        }
                        Err(e) => {
                            self.host.set_status(&e);
                            *self.codegen = Some(f);
                        }
                    },
                    None => *self.codegen = Some(f),
                }
            }
            Outcome::None => *self.codegen = Some(f),
            _ => {}
        }
    }
}

/// Write generated files into `dir` (existing files are replaced).
pub(super) fn write_files(dir: &std::path::Path, files: &[File]) -> Result<usize, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for f in files {
        let p: PathBuf = dir.join(&f.name);
        std::fs::write(&p, &f.text).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(files.len())
}
