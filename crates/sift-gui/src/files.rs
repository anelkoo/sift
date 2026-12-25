//! Selection and actions shared by the search results and the disk view.

use crate::theme::ROW_H;
use eframe::egui::{self, Key, Modifiers, Response, Ui};
use std::collections::HashSet;

/// What to do with the selected files.
#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Open,
    Reveal,
    CopyPath,
    CopyName,
    #[cfg(windows)]
    Properties,
    Delete,
}

/// shortcut: a Shift-click takes at most this many rows, raise it if someone needs more.
const MAX_RANGE: usize = 1000;

#[derive(Default)]
pub struct Picked {
    pub ids: HashSet<u32>,
    /// Row the keyboard moves from and Shift-click counts from.
    pub cursor: Option<usize>,
    scroll_y: f32,
    scroll_to_cursor: bool,
}

impl Picked {
    pub fn clear(&mut self) {
        self.ids.clear();
        self.cursor = None;
    }

    pub fn only(&mut self, row: usize, id: Option<u32>) {
        self.ids = id.into_iter().collect();
        self.cursor = Some(row);
    }

    pub fn click(&mut self, row: usize, id: Option<u32>, keys: Modifiers, id_at: impl Fn(usize) -> Option<u32>) {
        match (self.cursor, id) {
            (Some(from), _) if keys.shift => {
                let (a, b) = (from.min(row), from.max(row));
                self.ids = (a..=b).take(MAX_RANGE).filter_map(id_at).collect();
            }
            (_, Some(id)) if keys.command => {
                if !self.ids.remove(&id) {
                    self.ids.insert(id);
                }
                self.cursor = Some(row);
            }
            _ => self.only(row, id),
        }
    }

    /// Arrow and page keys. `n` is the number of rows.
    pub fn keys(&mut self, ui: &Ui, n: usize, id_at: impl Fn(usize) -> Option<u32>) {
        let step = ui.input(|i| {
            let k = |k| i.num_presses(k) as i64;
            k(Key::ArrowDown) - k(Key::ArrowUp) + 20 * (k(Key::PageDown) - k(Key::PageUp))
        });
        if step != 0 && n > 0 {
            let row = self.cursor.map_or(0, |c| (c as i64 + step).clamp(0, n as i64 - 1) as usize);
            self.only(row, id_at(row));
            self.scroll_to_cursor = true;
        }
    }

    /// Scrolling list of equal rows that keeps the cursor on screen.
    pub fn rows(&mut self, ui: &mut Ui, n: usize, mut add: impl FnMut(&mut Self, &mut Ui, usize)) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut area = egui::ScrollArea::vertical().auto_shrink(false);
        if std::mem::take(&mut self.scroll_to_cursor)
            && let Some(c) = self.cursor
        {
            let (y, view) = (c as f32 * ROW_H, ui.available_height());
            if y < self.scroll_y {
                area = area.vertical_scroll_offset(y);
            } else if y + ROW_H > self.scroll_y + view {
                area = area.vertical_scroll_offset(y + ROW_H - view);
            }
        }
        let out = area.show_rows(ui, ROW_H, n, |ui, range| range.for_each(|i| add(self, ui, i)));
        self.scroll_y = out.state.clamped_offset().y;
    }
}

/// Right-click menu of a row. A row outside the selection gets selected first.
pub fn menu(resp: &Response, picked: &mut Picked, row: usize, id: u32) -> Option<Act> {
    if resp.secondary_clicked() && !picked.ids.contains(&id) {
        picked.only(row, Some(id));
    }
    let mut act = None;
    let n = picked.ids.len();
    resp.context_menu(|ui| {
        let mut item = |text: &str, a| {
            if ui.button(text).clicked() {
                act = Some(a);
                ui.close();
            }
        };
        if n == 1 {
            item("Open", Act::Open);
            item(REVEAL, Act::Reveal);
        }
        item(if n == 1 { "Copy path" } else { "Copy paths" }, Act::CopyPath);
        item(if n == 1 { "Copy name" } else { "Copy names" }, Act::CopyName);
        #[cfg(windows)]
        if n == 1 {
            item("Properties", Act::Properties);
        }
        item(TRASH, Act::Delete);
    });
    act
}

pub const REVEAL: &str = if cfg!(windows) { "Show in Explorer" } else { "Show in file manager" };
pub const TRASH: &str = if cfg!(windows) { "Move to Recycle Bin…" } else { "Move to Trash…" };
