#![windows_subsystem = "windows"]

use eframe::egui;
use sift_core::{Index, SortKey};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const ROW_H: f32 = 24.0;
const SIZE_W: f32 = 90.0;
const DATE_W: f32 = 140.0;

/// Sort choice: `None` keeps the relevance order from the search.
type Sort = Option<(SortKey, bool)>;

fn format_date(secs: u32) -> String {
    use chrono::{DateTime, Local};
    match DateTime::from_timestamp(secs as i64, 0) {
        Some(t) if secs > 0 => t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string(),
        _ => String::new(),
    }
}

fn main() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Sift")
            .with_inner_size([960.0, 640.0])
            .with_min_inner_size([480.0, 320.0]),
        ..Default::default()
    };
    eframe::run_native("Sift", opts, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))))
}

struct App {
    rx: Option<mpsc::Receiver<Index>>,
    ix: Option<Arc<Index>>,
    /// Queries go to the search thread; results come back tagged with the query's number.
    query_tx: Option<mpsc::Sender<(u64, String, Sort)>>,
    result_rx: Option<mpsc::Receiver<(u64, Vec<u32>, Duration)>>,
    sent: u64,
    sort: Sort,
    started: Instant,
    index_time: Duration,
    query: String,
    hits: Vec<u32>,
    selected: Option<usize>,
    search_time: Duration,
    frame_time: Duration,
    scroll_y: f32,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Index::build(&sift_core::default_roots()));
            ctx.request_repaint();
        });
        App {
            rx: Some(rx),
            ix: None,
            query_tx: None,
            result_rx: None,
            sent: 0,
            sort: None,
            started: Instant::now(),
            index_time: Duration::ZERO,
            query: String::new(),
            hits: Vec::new(),
            selected: None,
            search_time: Duration::ZERO,
            frame_time: Duration::ZERO,
            scroll_y: 0.0,
        }
    }

    /// Send the current query to the search thread. Typing never waits for it.
    fn search(&mut self) {
        if let Some(tx) = &self.query_tx {
            self.sent += 1;
            let _ = tx.send((self.sent, self.query.clone(), self.sort));
        }
    }

    fn start_search_thread(&mut self, ix: Arc<Index>, ctx: egui::Context) {
        let (query_tx, query_rx) = mpsc::channel::<(u64, String, Sort)>();
        let (result_tx, result_rx) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(mut q) = query_rx.recv() {
                // Skip queries that were already replaced by newer keystrokes.
                while let Ok(newer) = query_rx.try_recv() {
                    q = newer;
                }
                let t = Instant::now();
                let mut hits = ix.search(&q.1, usize::MAX);
                if let Some((key, desc)) = q.2 {
                    ix.sort(&mut hits, key, desc);
                }
                if result_tx.send((q.0, hits, t.elapsed())).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        self.query_tx = Some(query_tx);
        self.result_rx = Some(result_rx);
    }

    fn reveal_selected(&self) {
        if let (Some(ix), Some(i)) = (&self.ix, self.selected)
            && let Some(&id) = self.hits.get(i)
        {
            sift_core::reveal(&ix.hit(id).path);
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let frame_start = Instant::now();

        if let Some(rx) = &self.rx
            && let Ok(ix) = rx.try_recv()
        {
            self.index_time = self.started.elapsed();
            let ix = Arc::new(ix);
            self.ix = Some(ix.clone());
            self.rx = None;
            self.start_search_thread(ix, ui.ctx().clone());
            self.search();
        }

        // Take the newest finished search; drop results of replaced queries.
        if let Some(rx) = &self.result_rx {
            while let Ok((id, hits, took)) = rx.try_recv() {
                if id == self.sent {
                    self.hits = hits;
                    self.search_time = took;
                    self.selected = (!self.hits.is_empty()).then_some(0);
                }
            }
        }

        // Keyboard: arrows move the selection, Enter reveals, Esc clears.
        let (down, up, enter, esc, page) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::PageDown) as i32 - i.key_pressed(egui::Key::PageUp) as i32,
            )
        });
        let n = self.hits.len();
        let mut moved = false;
        if n > 0 {
            let cur = self.selected.unwrap_or(0) as i64;
            let step = down as i64 - up as i64 + page as i64 * 20;
            if step != 0 {
                self.selected = Some((cur + step).clamp(0, n as i64 - 1) as usize);
                moved = true;
            }
        }
        if enter {
            self.reveal_selected();
        }
        if esc && !self.query.is_empty() {
            self.query.clear();
            self.search();
        }

        egui::Panel::top("search").show(ui, |ui| {
            ui.add_space(10.0);
            let edit = egui::TextEdit::singleline(&mut self.query)
                .hint_text("Search files and folders")
                .desired_width(f32::INFINITY)
                .font(egui::TextStyle::Heading)
                .margin(egui::vec2(10.0, 8.0));
            let r = ui.add(edit);
            // The search field keeps focus: typing always searches.
            r.request_focus();
            if r.changed() {
                self.search();
            }
            ui.add_space(10.0);
        });

        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                let status = match &self.ix {
                    None => format!("Indexing… {:.0} s", self.started.elapsed().as_secs_f32()),
                    Some(ix) => {
                        let method = ix.roots().iter().map(|(r, m)| format!("{} {:?}", r.display(), m));
                        format!(
                            "{} items indexed in {:.1} s ({})",
                            ix.len(),
                            self.index_time.as_secs_f32(),
                            method.collect::<Vec<_>>().join(", ")
                        )
                    }
                };
                ui.weak(status);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(format!(
                        "search {:.0} ms · frame {:.1} ms",
                        self.search_time.as_secs_f64() * 1e3,
                        self.frame_time.as_secs_f64() * 1e3
                    ));
                });
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            let Some(ix) = &self.ix else {
                ui.centered_and_justified(|ui| ui.spinner());
                return;
            };
            if self.query.trim().is_empty() {
                ui.centered_and_justified(|ui| ui.weak("Type to search all drives"));
                return;
            }
            ui.weak(format!("{} results", n));
            ui.add_space(4.0);

            // Rows sit inside the scroll area, which reserves room for its bar.
            let cols = Cols::new(ui.available_width() - ui.spacing().scroll.allocated_width());
            let (hrect, _) = ui.allocate_exact_size(egui::vec2(cols.total, ROW_H), egui::Sense::hover());
            let mut sort_click = None;
            for (key, label, x0, x1, right) in [
                (SortKey::Name, "Name", cols.name.0, cols.name.1, false),
                (SortKey::Path, "Path", cols.path.0, cols.path.1, false),
                (SortKey::Size, "Size", cols.size.0, cols.size.1, true),
                (SortKey::Modified, "Modified", cols.date.0, cols.date.1, false),
            ] {
                let cell = egui::Rect::from_min_max(
                    egui::pos2(hrect.left() + x0, hrect.top()),
                    egui::pos2(hrect.left() + x1, hrect.bottom()),
                );
                let resp = ui.interact(cell, ui.scope_id().with(label), egui::Sense::click());
                let arrow = match self.sort {
                    Some((k, desc)) if k == key => if desc { " ↓" } else { " ↑" },
                    _ => "",
                };
                let color = if resp.hovered() { ui.visuals().text_color() } else { ui.visuals().strong_text_color() };
                let (pos, align) = if right {
                    (egui::pos2(cell.right() - 4.0, cell.center().y), egui::Align2::RIGHT_CENTER)
                } else {
                    (egui::pos2(cell.left() + 8.0, cell.center().y), egui::Align2::LEFT_CENTER)
                };
                ui.painter().text(pos, align, format!("{label}{arrow}"), egui::FontId::proportional(12.5), color);
                if resp.clicked() {
                    sort_click = Some(key);
                }
            }
            ui.separator();

            let mut area = egui::ScrollArea::vertical().auto_shrink(false);
            if moved && let Some(sel) = self.selected {
                // Keep the selected row on screen when the keyboard moves it.
                let spacing = ui.spacing().item_spacing.y;
                let y = sel as f32 * (ROW_H + spacing);
                let view = ui.available_height();
                let off = self.scroll_y;
                if y < off {
                    area = area.vertical_scroll_offset(y);
                } else if y + ROW_H > off + view {
                    area = area.vertical_scroll_offset(y + ROW_H - view);
                }
            }
            let mut clicked = None;
            let mut double = false;
            let out = area.show_rows(ui, ROW_H, n, |ui, range| {
                for i in range {
                    let h = ix.hit(self.hits[i]);
                    let selected = self.selected == Some(i);
                    let (rect, resp) =
                        ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_H), egui::Sense::click());
                    let v = ui.visuals();
                    if selected {
                        ui.painter().rect_filled(rect, 4.0, v.selection.bg_fill);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 4.0, v.widgets.hovered.weak_bg_fill);
                    }
                    let text = if selected { v.selection.stroke.color } else { v.text_color() };
                    let weak = if selected { text } else { v.weak_text_color() };
                    let cols = Cols::new(rect.width());
                    let name = if h.is_dir { format!("{}\\", h.name) } else { h.name.to_string() };
                    let dir = h.path.parent().map(|d| d.display().to_string()).unwrap_or_default();
                    let size = if !h.is_dir && h.size > 0 { sift_core::human_size(h.size) } else { String::new() };
                    let date = format_date(h.modified);
                    let cell = |(x0, x1): (f32, f32)| {
                        egui::Rect::from_min_max(
                            egui::pos2(rect.left() + x0, rect.top()),
                            egui::pos2(rect.left() + x1 - 6.0, rect.bottom()),
                        )
                    };
                    let put = |c: (f32, f32), text: String, color, right: bool, font: egui::FontId| {
                        let r = cell(c);
                        let p = ui.painter().with_clip_rect(r);
                        let (pos, align) = if right {
                            (egui::pos2(r.right(), r.center().y), egui::Align2::RIGHT_CENTER)
                        } else {
                            (egui::pos2(r.left() + 8.0, r.center().y), egui::Align2::LEFT_CENTER)
                        };
                        p.text(pos, align, text, font, color);
                    };
                    put(cols.name, name, text, false, egui::FontId::proportional(14.0));
                    put(cols.path, dir, weak, false, egui::FontId::proportional(12.5));
                    put(cols.size, size, weak, true, egui::FontId::monospace(12.5));
                    put(cols.date, date, weak, false, egui::FontId::proportional(12.5));
                    if resp.clicked() {
                        clicked = Some(i);
                    }
                    if resp.double_clicked() {
                        clicked = Some(i);
                        double = true;
                    }
                }
            });
            self.scroll_y = out.state.clamped_offset().y;
            if let Some(key) = sort_click {
                // Same column again: ascending, descending, then back to relevance.
                self.sort = match self.sort {
                    Some((k, false)) if k == key => Some((key, true)),
                    Some((k, true)) if k == key => None,
                    _ => Some((key, false)),
                };
                self.search();
            }
            if let Some(i) = clicked {
                self.selected = Some(i);
                if double {
                    self.reveal_selected();
                }
            }
        });

        self.frame_time = frame_start.elapsed();
        if self.ix.is_none() {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
    }
}

/// Column x-ranges inside a row: name 30 %, path takes the rest, then size and date.
struct Cols {
    total: f32,
    name: (f32, f32),
    path: (f32, f32),
    size: (f32, f32),
    date: (f32, f32),
}

impl Cols {
    fn new(total: f32) -> Self {
        let name_w = (total * 0.3).max(160.0);
        let path_end = (total - SIZE_W - DATE_W).max(name_w + 80.0);
        Cols {
            total,
            name: (0.0, name_w),
            path: (name_w, path_end),
            size: (path_end, path_end + SIZE_W),
            date: (path_end + SIZE_W, path_end + SIZE_W + DATE_W),
        }
    }
}
