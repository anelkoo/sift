//! Search tab: query field, type filters and the result list.

use crate::files::{Act, Picked, menu};
use crate::theme::{self, Column, cell, font, pal};
use eframe::egui::{self, Key, Ui};
use sift_core::{Index, SortKey, human_size};
use std::sync::{Arc, RwLock, mpsc};
use std::time::{Duration, Instant};

/// Sort choice: `None` keeps the relevance order from the search.
pub type Sort = Option<(SortKey, bool)>;

type Query = (u64, String, Sort);
type Found = (u64, Vec<u32>, Duration);

/// Quick filters: label and what they add to the query.
const FILTERS: [(&str, &str); 8] = [
    ("Everything", ""),
    ("Folders", "folder:"),
    ("Documents", "ext:pdf,doc,docx,xls,xlsx,ppt,pptx,odt,ods,odp,txt,md,rtf,csv,epub"),
    ("Pictures", "ext:jpg,jpeg,png,gif,webp,bmp,svg,heic,tif,tiff,psd,raw"),
    ("Videos", "ext:mp4,mkv,mov,avi,webm,wmv,m4v"),
    ("Music", "ext:mp3,flac,wav,m4a,ogg,opus,aac,wma"),
    ("Archives", "ext:zip,rar,7z,tar,gz,xz,iso"),
    ("Over 100 MB", "size:>100mb"),
];

#[derive(Default)]
pub struct Search {
    pub query: String,
    filter: usize,
    sort: Sort,
    hits: Vec<u32>,
    took: Duration,
    pub picked: Picked,
    /// Queries go to the search thread; results come back tagged with the query's number.
    link: Option<(mpsc::Sender<Query>, mpsc::Receiver<Found>)>,
    sent: u64,
    /// Put the cursor into the field in the next frame.
    pub focus: bool,
}

pub fn format_date(secs: u32) -> String {
    use chrono::{DateTime, Local};
    match DateTime::from_timestamp(secs as i64, 0) {
        Some(t) if secs > 0 => t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string(),
        _ => String::new(),
    }
}

impl Search {
    pub fn start(&mut self, ix: Arc<RwLock<Index>>, ctx: egui::Context) {
        let (query_tx, query_rx) = mpsc::channel::<Query>();
        let (result_tx, result_rx) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(mut q) = query_rx.recv() {
                // Skip queries that were already replaced by newer keystrokes.
                while let Ok(newer) = query_rx.try_recv() {
                    q = newer;
                }
                let t = Instant::now();
                let ix = ix.read().unwrap();
                let mut hits = ix.search(&q.1, usize::MAX);
                if let Some((key, desc)) = q.2 {
                    ix.sort(&mut hits, key, desc);
                }
                drop(ix);
                if result_tx.send((q.0, hits, t.elapsed())).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        self.link = Some((query_tx, result_rx));
        // Ids from the old index mean nothing in the new one.
        self.hits.clear();
        self.run();
    }

    /// Send the current query to the search thread. Typing never waits for it.
    pub fn run(&mut self) {
        self.picked.clear();
        if let Some((tx, _)) = &self.link {
            self.sent += 1;
            // The filter goes first, or a quote still open in the query would swallow it.
            let _ = tx.send((self.sent, format!("{} {}", FILTERS[self.filter].1, self.query), self.sort));
        }
    }

    /// Show all files of one type, biggest first.
    pub fn by_type(&mut self, ext: &str) {
        self.query = format!("ext:{ext}");
        self.filter = 0;
        self.sort = Some((SortKey::Size, true));
        self.focus = true;
        self.run();
    }

    /// `keys` is false while a dialog is open.
    pub fn show(&mut self, ui: &mut Ui, ix: Option<&Index>, keys: bool) -> Option<Act> {
        if let Some((_, rx)) = &self.link {
            while let Ok((id, hits, took)) = rx.try_recv() {
                // Drop results of replaced queries.
                if id == self.sent {
                    (self.hits, self.took) = (hits, took);
                    self.picked.clear();
                    if let Some(&first) = self.hits.first() {
                        self.picked.only(0, Some(first));
                    }
                }
            }
        }
        let mut act = None;
        let id = egui::Id::unique("search-field");
        let focused = ui.memory(|m| m.focused());
        let mut changed = false;
        if keys {
            // Typing goes to the field even after a click into the list.
            if focused.is_none() {
                let typed: String = ui.input(|i| {
                    i.events.iter().filter_map(|e| if let egui::Event::Text(t) = e { Some(t.as_str()) } else { None }).collect()
                });
                if !typed.is_empty() {
                    self.query.push_str(&typed);
                    (self.focus, changed) = (true, true);
                }
                if ui.input(|i| i.key_pressed(Key::Delete)) && !self.picked.ids.is_empty() {
                    act = Some(Act::Delete);
                }
            }
            if focused.is_none_or(|f| f == id) {
                let hits = &self.hits;
                self.picked.keys(ui, hits.len(), |i| hits.get(i).copied());
                if ui.input(|i| i.key_pressed(Key::Enter)) && self.picked.ids.len() == 1 {
                    act = Some(Act::Reveal);
                }
            }
            if ui.input(|i| i.key_pressed(Key::Escape)) && !self.query.is_empty() {
                self.query.clear();
                changed = true;
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F)) {
                self.focus = true;
            }
        }

        let edit = egui::TextEdit::singleline(&mut self.query)
            .id(id)
            .hint_text("Search files and folders")
            .desired_width(f32::INFINITY)
            .font(font(18.0))
            .margin(egui::vec2(12.0, 9.0));
        let field = ui.add(edit);
        if std::mem::take(&mut self.focus) {
            field.request_focus();
            // Keep the cursor behind text that was put in from outside.
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let end = egui::text::CCursor::new(self.query.chars().count());
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
            egui::TextEdit::store_state(ui.ctx(), id, state);
        }
        changed |= field.changed();
        ui.horizontal_wrapped(|ui| {
            for (i, (label, _)) in FILTERS.iter().enumerate() {
                if theme::choice(ui, self.filter == i, label) {
                    self.filter = i;
                    changed = true;
                }
            }
        });
        if changed {
            self.run();
        }
        ui.add_space(4.0);

        let Some(ix) = ix else {
            theme::empty(ui, "Reading your drives", "Results appear as soon as the first scan is done.");
            return act;
        };
        if self.query.trim().is_empty() && self.filter == 0 {
            theme::empty(ui, "Type a name to search all drives", "Also works: a*x.zip   a_.zip   \"exact name\"   !exclude   ext:jpg,png   size:>1gb   folder:");
            return act;
        }
        if self.hits.is_empty() {
            theme::empty(ui, "Nothing found", "Try fewer letters or another filter.");
            return act;
        }

        let total = ui.available_width() - ui.spacing().scroll.allocated_width();
        let (size_w, date_w) = (90.0, 140.0);
        let name = (0.0, (total * 0.38).max(180.0));
        let path = (name.1, (total - size_w - date_w).max(name.1 + 60.0));
        let (size, date) = ((path.1, path.1 + size_w), (path.1 + size_w, path.1 + size_w + date_w));
        let keys = [SortKey::Name, SortKey::Path, SortKey::Size, SortKey::Modified];
        let col = |i: usize, label, x, right| Column {
            label,
            x,
            right,
            sorted: self.sort.filter(|s| s.0 == keys[i]).map(|s| s.1),
        };
        let cols = [col(0, "Name", name, false), col(1, "Folder", path, false), col(2, "Size", size, true), col(3, "Modified", date, true)];
        if let Some(i) = theme::header(ui, &cols) {
            // Sizes and dates start with the biggest; the third click goes back to relevance.
            let first = i >= 2;
            self.sort = match self.sort {
                Some((k, d)) if k == keys[i] => (d == first).then_some((k, !first)),
                _ => Some((keys[i], first)),
            };
            self.run();
        }

        let (hits, p) = (&self.hits, pal(ui));
        self.picked.rows(ui, hits.len(), |picked, ui, i| {
            let id = hits[i];
            let h = ix.hit(id);
            let (rect, resp) = theme::row(ui, theme::ROW_H, picked.ids.contains(&id), h.name);
            theme::icon(ui, rect, 6.0, h.is_dir);
            let folder = h.path.parent().map(|d| d.display().to_string()).unwrap_or_default();
            let bytes = ix.info(id).total;
            cell(ui, rect, (22.0, name.1), h.name, font(14.0), p.text, false);
            cell(ui, rect, path, &folder, font(13.0), p.weak, false);
            cell(ui, rect, size, &if bytes > 0 { human_size(bytes) } else { String::new() }, font(13.0), p.text, true);
            cell(ui, rect, date, &format_date(h.modified), font(13.0), p.weak, true);
            if resp.clicked() {
                picked.click(i, Some(id), ui.input(|i| i.modifiers), |i| hits.get(i).copied());
            }
            if resp.double_clicked() {
                act = Some(Act::Reveal);
            }
            act = menu(&resp, picked, i, id).or(act);
            resp.on_hover_text(h.path.display().to_string());
        });
        act
    }

    pub fn status(&self) -> String {
        if self.hits.is_empty() { String::new() } else { format!("{} found in {:.0} ms", self.hits.len(), self.took.as_secs_f64() * 1e3) }
    }
}
