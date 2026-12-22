//! Disk usage tab: folder tree by size and the top lists.

use crate::files::{Act, Picked, menu};
use crate::theme::{self, ROW_H, bar, cell, font, pal};
use eframe::egui::{Key as K, Rect, Ui, pos2};
use sift_core::{Index, human_size};
use std::collections::HashSet;

const SIZE_W: f32 = 90.0;
const TOP_N: usize = 1000;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Root(u16),
    Node(u32),
}

impl Key {
    fn id(self) -> Option<u32> {
        if let Key::Node(i) = self { Some(i) } else { None }
    }
}

struct Row {
    key: Key,
    depth: usize,
    /// Total of the parent folder, for the bar and the percentage.
    parent_total: u64,
}

#[derive(Default, PartialEq, Clone, Copy)]
enum View {
    #[default]
    Tree,
    Files,
    Folders,
    Types,
}

pub enum Out {
    Act(Act),
    /// Search for this file type.
    Type(String),
}

#[derive(Default)]
pub struct Disk {
    expanded: HashSet<Key>,
    rows: Vec<Row>,
    view: View,
    pub picked: Picked,
    /// Top lists are computed once per index, the first time they are shown.
    files: Option<Vec<(u32, u64)>>,
    folders: Option<Vec<(u32, u64)>>,
    types: Option<Vec<(String, u64, u64)>>,
}

impl Disk {
    /// Forget computed lists after files were deleted. Open folders stay open.
    pub fn refresh(&mut self) {
        (self.files, self.folders, self.types) = (None, None, None);
        self.rows.clear();
        self.picked.clear();
    }

    fn rebuild(&mut self, ix: &Index) {
        self.rows.clear();
        for r in 0..ix.roots().len() as u16 {
            let total = ix.root_total(r);
            self.rows.push(Row { key: Key::Root(r), depth: 0, parent_total: total });
            self.add_children(ix, Key::Root(r), 0, total);
        }
    }

    fn add_children(&mut self, ix: &Index, key: Key, depth: usize, total: u64) {
        if !self.expanded.contains(&key) {
            return;
        }
        let kids = match key {
            Key::Root(r) => ix.top_by_size(r),
            Key::Node(i) => ix.children_by_size(i),
        };
        for k in kids {
            self.rows.push(Row { key: Key::Node(k), depth: depth + 1, parent_total: total });
            self.add_children(ix, Key::Node(k), depth + 1, ix.info(k).total);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, ix: &Index, keys: bool) -> Option<Out> {
        ui.horizontal(|ui| {
            for (view, label) in [
                (View::Tree, "Folders"),
                (View::Files, "Largest files"),
                (View::Folders, "Largest folders"),
                (View::Types, "File types"),
            ] {
                if theme::choice(ui, self.view == view, label) {
                    self.view = view;
                    self.picked.clear();
                }
            }
        });
        ui.add_space(4.0);
        let keys = keys && ui.memory(|m| m.focused()).is_none();
        let act = match self.view {
            View::Tree => self.tree(ui, ix, keys),
            View::Files => {
                let items = self.files.get_or_insert_with(|| ix.largest_files(TOP_N));
                list(ui, ix, items, &mut self.picked, keys)
            }
            View::Folders => {
                let items = self.folders.get_or_insert_with(|| ix.largest_folders(TOP_N));
                list(ui, ix, items, &mut self.picked, keys)
            }
            View::Types => {
                let items = self.types.get_or_insert_with(|| ix.by_extension(TOP_N));
                return types(ui, items, &mut self.picked).map(Out::Type);
            }
        };
        let delete = keys && !self.picked.ids.is_empty() && ui.input(|i| i.key_pressed(K::Delete));
        act.or(delete.then_some(Act::Delete)).map(Out::Act)
    }

    fn tree(&mut self, ui: &mut Ui, ix: &Index, keys: bool) -> Option<Act> {
        if self.rows.is_empty() {
            if self.expanded.is_empty() {
                // Open the drives so the first view already shows something.
                self.expanded.extend((0..ix.roots().len() as u16).map(Key::Root));
            }
            self.rebuild(ix);
        }
        let (mut act, mut toggle) = (None, None);
        let Disk { rows, picked, expanded, .. } = self;
        if keys {
            picked.keys(ui, rows.len(), |i| rows[i].key.id());
            if let Some(row) = picked.cursor.and_then(|c| rows.get(c)) {
                let open = expanded.contains(&row.key);
                if ui.input(|i| i.key_pressed(if open { K::ArrowLeft } else { K::ArrowRight })) {
                    toggle = Some(row.key);
                }
            }
        }
        let p = pal(ui);
        picked.rows(ui, rows.len(), |picked, ui, i| {
            let row = &rows[i];
            let (name, total, is_dir, has_kids) = match row.key {
                Key::Root(r) => (ix.roots()[r as usize].0.display().to_string(), ix.root_total(r), true, true),
                Key::Node(id) => {
                    let info = ix.info(id);
                    (info.name.to_string(), info.total, info.is_dir, ix.has_children(id))
                }
            };
            let id = row.key.id();
            let selected = id.map_or(picked.cursor == Some(i), |id| picked.ids.contains(&id));
            let (rect, resp) = theme::row(ui, ROW_H, selected, &name);
            let (w, x) = (rect.width(), row.depth as f32 * 18.0);
            let bar_x = w - SIZE_W - 60.0 - 170.0;
            let arrow = pos2(rect.left() + x + 12.0, rect.center().y);
            if has_kids {
                theme::chevron(ui, arrow, expanded.contains(&row.key));
            }
            theme::icon(ui, rect, x + 22.0, is_dir);
            cell(ui, rect, (x + 38.0, bar_x), &name, font(14.0), p.text, false);
            let frac = if row.parent_total > 0 { total as f32 / row.parent_total as f32 } else { 0.0 };
            size_bar(ui, rect, bar_x, 160.0, frac);
            cell(ui, rect, (w - SIZE_W - 60.0, w - 60.0), &human_size(total), font(13.0), p.text, true);
            cell(ui, rect, (w - 60.0, w), &format!("{:.0} %", frac * 100.0), font(13.0), p.weak, true);
            if resp.clicked() {
                let keys = ui.input(|i| i.modifiers);
                picked.click(i, id, keys, |i| rows[i].key.id());
                // The arrow opens with one click, the rest of the row with a double-click.
                let on_arrow = resp.interact_pointer_pos().is_some_and(|m| (m.x - arrow.x).abs() < 12.0);
                if has_kids && (on_arrow || resp.double_clicked()) {
                    toggle = Some(row.key);
                } else if resp.double_clicked() {
                    act = Some(Act::Reveal);
                }
            }
            if let Some(id) = id {
                act = menu(&resp, picked, i, id).or(act);
            resp.on_hover_text(ix.path(id).display().to_string());
            }
        });
        if let Some(key) = toggle {
            if !expanded.remove(&key) {
                expanded.insert(key);
            }
            // Rows move, so the cursor follows the folder and not its old position.
            self.rebuild(ix);
            let at = self.rows.iter().position(|r| r.key == key);
            self.picked.only(at.unwrap_or(0), key.id());
        }
        act
    }
}

fn size_bar(ui: &Ui, row: Rect, x: f32, width: f32, fraction: f32) {
    let min = pos2(row.left() + x, row.center().y - 4.0);
    bar(ui, Rect::from_min_max(min, pos2(min.x + width.max(0.0), min.y + 8.0)), fraction);
}

/// Rows of `(id, bytes)`: name, folder, bar and size.
fn list(ui: &mut Ui, ix: &Index, items: &[(u32, u64)], picked: &mut Picked, keys: bool) -> Option<Act> {
    let id_at = |i: usize| items.get(i).map(|e| e.0);
    let mut act = None;
    if keys {
        picked.keys(ui, items.len(), id_at);
        if picked.ids.len() == 1 && ui.input(|i| i.key_pressed(K::Enter)) {
            act = Some(Act::Reveal);
        }
    }
    if items.is_empty() {
        theme::empty(ui, "No file sizes known", "Scan again as administrator, or pick a folder you can read.");
    }
    let (p, max) = (pal(ui), items.first().map_or(1, |e| e.1.max(1)));
    picked.rows(ui, items.len(), |picked, ui, i| {
        let (id, bytes) = items[i];
        let info = ix.info(id);
        let (rect, resp) = theme::row(ui, ROW_H, picked.ids.contains(&id), info.name);
        let w = rect.width();
        let (name_end, bar_x) = ((w * 0.38).max(180.0), w - SIZE_W - 110.0);
        let folder = ix.path(id).parent().map(|d| d.display().to_string()).unwrap_or_default();
        theme::icon(ui, rect, 6.0, info.is_dir);
        cell(ui, rect, (22.0, name_end), info.name, font(14.0), p.text, false);
        cell(ui, rect, (name_end, bar_x), &folder, font(13.0), p.weak, false);
        size_bar(ui, rect, bar_x, 100.0, bytes as f32 / max as f32);
        cell(ui, rect, (w - SIZE_W, w), &human_size(bytes), font(13.0), p.text, true);
        if resp.clicked() {
            picked.click(i, Some(id), ui.input(|i| i.modifiers), id_at);
        }
        if resp.double_clicked() {
            act = Some(Act::Reveal);
        }
        act = menu(&resp, picked, i, id).or(act);
            resp.on_hover_text(ix.path(id).display().to_string());
    });
    act
}

/// One row per extension. Returns the one that was clicked.
fn types(ui: &mut Ui, items: &[(String, u64, u64)], picked: &mut Picked) -> Option<String> {
    let (p, max) = (pal(ui), items.first().map_or(1, |e| e.1.max(1)));
    let mut open = None;
    picked.rows(ui, items.len(), |_, ui, i| {
        let (ext, bytes, count) = &items[i];
        let label = if ext.is_empty() { "No extension".to_string() } else { format!(".{ext}") };
        let (rect, resp) = theme::row(ui, ROW_H, false, &label);
        let w = rect.width();
        cell(ui, rect, (6.0, 170.0), &label, font(14.0), p.text, false);
        size_bar(ui, rect, 176.0, w - 176.0 - SIZE_W - 130.0, *bytes as f32 / max as f32);
        cell(ui, rect, (w - SIZE_W - 120.0, w - SIZE_W), &if *count == 1 { "1 file".into() } else { format!("{count} files") }, font(13.0), p.weak, true);
        cell(ui, rect, (w - SIZE_W, w), &human_size(*bytes), font(13.0), p.text, true);
        if !ext.is_empty() && resp.on_hover_text("Click to list these files").clicked() {
            open = Some(ext.clone());
        }
    });
    open
}
