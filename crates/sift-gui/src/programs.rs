//! Programs tab: the list of installed programs.

use crate::theme::{self, Column, cell, font, pal};
use eframe::egui::{self, Ui};
use sift_core::human_size;
use sift_core::programs::Program;
use std::collections::HashMap;

/// Icons are read in this size and shown at 20 points, so they stay sharp up to 240 % scaling.
pub const ICON_PX: u32 = 48;

#[derive(Default)]
pub struct Programs {
    pub icons: HashMap<String, egui::TextureHandle>,
    /// Put the cursor into the field in the next frame.
    pub focus: bool,
    /// `None` until the list was read.
    pub all: Option<Result<Vec<Program>, String>>,
    pub loading: bool,
    filter: String,
    /// Column and direction.
    sort: (usize, bool),
    /// Registry id of the selected program.
    selected: Option<String>,
}

impl Programs {
    pub fn selected(&self) -> Option<&Program> {
        let id = self.selected.as_ref()?;
        self.all.as_ref()?.as_ref().ok()?.iter().find(|p| p.id == *id)
    }

    /// Returns true when the selected program should be uninstalled.
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        let field = ui.add(
            egui::TextEdit::singleline(&mut self.filter)
                .hint_text("Filter programs")
                .desired_width(f32::INFINITY)
                .font(font(18.0))
                .margin(egui::vec2(12.0, 9.0)),
        );
        if std::mem::take(&mut self.focus) {
            field.request_focus();
        }
        ui.add_space(4.0);
        let all = match &self.all {
            None => {
                theme::empty(ui, "Reading installed programs", "");
                return false;
            }
            Some(Err(e)) => {
                theme::empty(ui, "No program list", e);
                return false;
            }
            Some(Ok(all)) => all,
        };
        let q = self.filter.to_lowercase();
        let hit = |p: &&Program| p.name.to_lowercase().contains(&q) || p.publisher.to_lowercase().contains(&q);
        let mut rows: Vec<&Program> = all.iter().filter(hit).collect();
        match self.sort.0 {
            1 => rows.sort_by_key(|p| p.publisher.to_lowercase()),
            2 => rows.sort_by(|a, b| a.installed.cmp(&b.installed)),
            3 => rows.sort_by_key(|p| p.size),
            _ => {} // The list comes sorted by name.
        }
        if self.sort.1 {
            rows.reverse();
        }

        let w = ui.available_width() - ui.spacing().scroll.allocated_width();
        let (size_w, date_w) = (90.0, 110.0);
        let name = (0.0, w * 0.5);
        let publisher = (name.1, w - size_w - date_w);
        let (date, size) = ((publisher.1, publisher.1 + date_w), (w - size_w, w));
        let col = |i, label, x, right| Column { label, x, right, sorted: (self.sort.0 == i).then_some(self.sort.1) };
        let cols = [col(0, "Name", name, false), col(1, "Publisher", publisher, false), col(2, "Installed", date, true), col(3, "Size", size, true)];
        if let Some(i) = theme::header(ui, &cols) {
            self.sort = if self.sort.0 == i { (i, !self.sort.1) } else { (i, i >= 2) };
        }
        if rows.is_empty() {
            theme::empty(ui, "No program with that name", "Store apps are not listed here.");
            return false;
        }
        let (p, mut open) = (pal(ui), false);
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, theme::ROW_H, rows.len(), |ui, range| {
            for prog in &rows[range] {
                let selected = self.selected.as_ref() == Some(&prog.id);
                let (rect, resp) = theme::row(ui, theme::ROW_H, selected, &prog.name);
                logo(ui, rect, self.icons.get(&prog.id), &prog.name);
                cell(ui, rect, (28.0, name.1), &prog.name, font(14.0), p.text, false);
                cell(ui, rect, publisher, &prog.publisher, font(13.0), p.weak, false);
                cell(ui, rect, date, &prog.installed, font(13.0), p.weak, true);
                let bytes = if prog.size > 0 { human_size(prog.size) } else { String::new() };
                cell(ui, rect, size, &bytes, font(13.0), p.text, true);
                if resp.clicked() || resp.secondary_clicked() {
                    self.selected = Some(prog.id.clone());
                }
                open |= resp.double_clicked();
                resp.context_menu(|ui| {
                    if let Some(dir) = prog.location.as_ref().filter(|d| d.is_dir())
                        && ui.button("Open folder").clicked()
                    {
                        sift_core::open(dir);
                        ui.close();
                    }
                    if ui.button("Copy name").clicked() {
                        ui.ctx().copy_text(prog.name.clone());
                        ui.close();
                    }
                    if ui.button(if prog.broken { "Find leftovers…" } else { "Uninstall…" }).clicked() {
                        open = true;
                        ui.close();
                    }
                });
            }
        });
        open
    }
}

/// The program's icon, or a tile with its first letter.
fn logo(ui: &Ui, row: egui::Rect, icon: Option<&egui::TextureHandle>, name: &str) {
    let at = egui::Rect::from_center_size(egui::pos2(row.left() + 16.0, row.center().y), egui::vec2(20.0, 20.0));
    if let Some(t) = icon {
        let whole = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().image(t.id(), at, whole, egui::Color32::WHITE);
        return;
    }
    let p = pal(ui);
    ui.painter().rect_filled(at, 4.0, p.line);
    let letter = name.chars().next().unwrap_or('?').to_uppercase().to_string();
    ui.painter().text(at.center(), egui::Align2::CENTER_CENTER, letter, theme::semibold(12.0), p.weak);
}
