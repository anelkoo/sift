#![windows_subsystem = "windows"]

mod disk;
mod files;
mod programs;
mod search;
mod theme;

use eframe::egui::{self, Key, Modifiers, RichText, Ui};
use files::{Act, REVEAL, TRASH};
use sift_core::programs::{Kind, Leftover, Program};
use sift_core::{Index, human_size};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, mpsc};
use std::time::{Duration, Instant};
use theme::{pal, primary, semibold};

fn main() -> eframe::Result {
    #[cfg(windows)]
    sift_core::mark_running();
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Sift")
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/sift.png")).expect("valid png"),
            )
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([760.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native("Sift", opts, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))))
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Search,
    Disk,
    Programs,
}

/// Results of background work.
enum Msg {
    Indexed(Index),
    Deleted { done: usize, failed: Vec<String> },
    Programs(Result<Vec<Program>, String>),
    /// Pixels by program id.
    Icons(Vec<(String, Vec<u8>)>),
    /// The uninstaller finished or was given up on. `Ok(None)`: still installed.
    Uninstalled(Program, Result<Option<Vec<Leftover>>, String>),
    Cleaned { done: usize, failed: Vec<String> },
}

enum Dialog {
    /// Keeps the index its ids belong to: a scan may bring a new one while the dialog is open.
    Delete { ix: Arc<RwLock<Index>>, ids: Vec<u32>, paths: Vec<PathBuf>, size: u64 },
    Uninstall { program: Program, quiet: bool },
    Waiting { name: String, stop: Arc<AtomicBool> },
    Leftovers { program: Program, items: Vec<(Leftover, bool)> },
    Info { title: String, lines: Vec<String> },
}

struct App {
    /// Folders to index: the command line arguments, or all drives.
    roots: Vec<PathBuf>,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    ix: Option<Arc<RwLock<Index>>>,
    /// Set while a scan runs.
    scanning: Option<Instant>,
    scan_time: Duration,
    tab: Tab,
    search: search::Search,
    disk: disk::Disk,
    programs: programs::Programs,
    dialog: Option<Dialog>,
    /// Line at the bottom of the window.
    notice: String,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        theme::setup(ctx);
        let roots: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
        let (tx, rx) = mpsc::channel();
        let mut app = App {
            roots: if roots.is_empty() { sift_core::default_roots() } else { roots },
            tx,
            rx,
            ix: None,
            scanning: None,
            scan_time: Duration::ZERO,
            tab: Tab::Search,
            search: Default::default(),
            disk: Default::default(),
            programs: Default::default(),
            dialog: None,
            notice: String::new(),
        };
        app.search.focus = true;
        app.scan(ctx);
        app
    }

    /// Run `work` on its own thread and hand its result to `receive`.
    fn spawn(&self, ctx: &egui::Context, work: impl FnOnce() -> Msg + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }

    fn scan(&mut self, ctx: &egui::Context) {
        if self.scanning.is_none() {
            self.scanning = Some(Instant::now());
            let roots = self.roots.clone();
            self.spawn(ctx, move || Msg::Indexed(Index::build(&roots)));
        }
    }

    fn load_programs(&mut self, ctx: &egui::Context) {
        if !self.programs.loading {
            self.programs.loading = true;
            self.spawn(ctx, || Msg::Programs(sift_core::programs::list()));
        }
    }

    fn receive(&mut self, ctx: &egui::Context, msg: Msg) {
        match msg {
            Msg::Indexed(ix) => {
                self.scan_time = self.scanning.take().map_or(Duration::ZERO, |t| t.elapsed());
                let ix = Arc::new(RwLock::new(ix));
                self.ix = Some(ix.clone());
                self.disk = Default::default();
                self.search.start(ix, ctx.clone());
            }
            Msg::Deleted { done, failed } => {
                self.disk.refresh();
                self.search.run();
                self.finished(done, failed);
            }
            Msg::Programs(list) => {
                if let Ok(all) = &list {
                    let new: Vec<Program> = all.iter().filter(|p| !self.programs.icons.contains_key(&p.id)).cloned().collect();
                    self.spawn(ctx, move || {
                        let read = |p: Program| Some((sift_core::programs::icon(&p, programs::ICON_PX)?, p.id));
                        Msg::Icons(new.into_iter().filter_map(read).map(|(px, id)| (id, px)).collect())
                    });
                }
                self.programs.all = Some(list);
                self.programs.loading = false;
            }
            Msg::Icons(icons) => {
                for (id, px) in icons {
                    let side = programs::ICON_PX as usize;
                    let image = egui::ColorImage::from_rgba_premultiplied([side, side], &px);
                    let texture = ctx.load_texture(&id, image, egui::TextureOptions::LINEAR);
                    self.programs.icons.insert(id, texture);
                }
            }
            Msg::Uninstalled(program, result) => {
                self.load_programs(ctx);
                let name = &program.name;
                self.dialog = match result {
                    Ok(Some(left)) if left.is_empty() => {
                        self.notice = format!("{name} is uninstalled and left nothing behind");
                        None
                    }
                    Ok(Some(left)) => {
                        let items = left.into_iter().map(|l| (l.sure, l)).map(|(on, l)| (l, on)).collect();
                        Some(Dialog::Leftovers { program, items })
                    }
                    Ok(None) => Some(Dialog::Info {
                        title: format!("{name} is still installed"),
                        lines: vec!["Its uninstaller was cancelled or is still running. Sift changed nothing.".into()],
                    }),
                    Err(e) => Some(Dialog::Info { title: format!("Could not uninstall {name}"), lines: vec![e] }),
                };
            }
            Msg::Cleaned { done, failed } => {
                self.load_programs(ctx);
                self.finished(done, failed);
            }
        }
    }

    fn finished(&mut self, done: usize, failed: Vec<String>) {
        self.notice = format!("{done} {} removed", if done == 1 { "item" } else { "items" });
        if !failed.is_empty() {
            self.dialog = Some(Dialog::Info { title: format!("{} could not be removed", failed.len()), lines: failed });
        }
    }

    fn act(&mut self, ctx: &egui::Context, act: Act) {
        let Some(shared) = self.ix.clone() else { return };
        let ix = shared.read().unwrap();
        let ids = if self.tab == Tab::Disk { &self.disk.picked.ids } else { &self.search.picked.ids };
        let ids: Vec<u32> = ids.iter().copied().filter(|&i| !ix.is_gone(i)).collect();
        let mut paths: Vec<PathBuf> = ids.iter().map(|&i| ix.path(i)).collect();
        match act {
            Act::Open => paths.iter().for_each(|p| sift_core::open(p)),
            Act::Reveal => paths.iter().take(1).for_each(|p| sift_core::reveal(p)),
            Act::CopyPath => {
                paths.sort();
                let text: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                ctx.copy_text(text.join("\n"));
                self.notice = if text.len() == 1 { "Path copied".into() } else { format!("{} paths copied", text.len()) };
            }
            Act::CopyName => {
                let mut names: Vec<&str> = ids.iter().map(|&i| ix.info(i).name).collect();
                names.sort();
                ctx.copy_text(names.join("\n"));
                self.notice = if names.len() == 1 { "Name copied".into() } else { format!("{} names copied", names.len()) };
            }
            #[cfg(windows)]
            Act::Properties => {
                if let Some(Err(e)) = paths.first().map(|p| sift_core::properties(p)) {
                    self.notice = e;
                }
            }
            Act::Delete if !ids.is_empty() => {
                // A folder takes its contents along, so entries inside a selected folder are dropped.
                let mut both: Vec<(PathBuf, u32)> = paths.into_iter().zip(ids).collect();
                both.sort();
                let mut keep: Vec<(PathBuf, u32)> = Vec::new();
                for e in both {
                    if !keep.iter().any(|k| e.0.starts_with(&k.0)) {
                        keep.push(e);
                    }
                }
                let size = keep.iter().map(|e| ix.info(e.1).total).sum();
                let (paths, ids) = keep.into_iter().unzip();
                self.dialog = Some(Dialog::Delete { ix: shared.clone(), ids, paths, size });
            }
            Act::Delete => {}
        }
    }

    fn delete(&mut self, ctx: &egui::Context, ix: Arc<RwLock<Index>>, ids: Vec<u32>, paths: Vec<PathBuf>) {
        self.notice = (if cfg!(windows) { "Moving to the Recycle Bin…" } else { "Moving to the Trash…" }).into();
        self.spawn(ctx, move || {
            let (mut done, mut failed) = (0, Vec::new());
            for (id, path) in ids.into_iter().zip(paths) {
                match sift_core::trash::delete(&path) {
                    Ok(()) => {
                        ix.write().unwrap().remove(id);
                        done += 1;
                    }
                    Err(e) => failed.push(format!("{}: {e}", path.display())),
                }
            }
            Msg::Deleted { done, failed }
        });
    }

    fn uninstall(&mut self, ctx: &egui::Context, program: Program, quiet: bool) {
        let stop = Arc::new(AtomicBool::new(false));
        self.dialog = Some(Dialog::Waiting { name: program.name.clone(), stop: stop.clone() });
        self.spawn(ctx, move || {
            use sift_core::programs::{leftovers, uninstall};
            let gone = if program.broken { Ok(true) } else { uninstall(&program, quiet, |_| !stop.load(Ordering::Relaxed)) };
            let result = match gone {
                Ok(true) => leftovers(&program).map(Some),
                Ok(false) => Ok(None),
                Err(e) => Err(e),
            };
            Msg::Uninstalled(program, result)
        });
    }

    fn clean(&mut self, ctx: &egui::Context, items: Vec<Leftover>) {
        self.notice = "Removing leftovers…".into();
        self.spawn(ctx, move || {
            let (mut done, mut failed) = (0, Vec::new());
            for l in &items {
                match sift_core::programs::remove(l) {
                    Ok(()) => done += 1,
                    Err(e) => failed.push(format!("{}: {e}", l.path)),
                }
            }
            Msg::Cleaned { done, failed }
        });
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        ui.add_space(4.0);
        ui.label(RichText::new("Sift").font(semibold(22.0)));
        ui.add_space(10.0);
        for (tab, label, key) in
            [(Tab::Search, "Search", Key::Num1), (Tab::Disk, "Disk usage", Key::Num2), (Tab::Programs, "Programs", Key::Num3)]
        {
            let (rect, resp) = theme::row(ui, 34.0, self.tab == tab, label);
            let face = if self.tab == tab { semibold(14.0) } else { theme::font(14.0) };
            theme::cell(ui, rect, (6.0, rect.width()), label, face, p.text, false);
            let pressed = self.dialog.is_none() && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, key));
            let tip = format!("Ctrl+{}", key.name());
            if resp.on_hover_text(tip).clicked() || pressed {
                self.tab = tab;
                self.search.focus = tab == Tab::Search;
                self.programs.focus = tab == Tab::Programs;
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(4.0);
            let wide = egui::vec2(ui.available_width(), 30.0);
            if let Some(t) = self.scanning {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(14.0));
                    ui.weak(format!("Scanning, {} s", t.elapsed().as_secs()));
                });
            } else if ui.add(egui::Button::new("Scan again").min_size(wide)).on_hover_text("F5").clicked() {
                self.scan(ui.ctx());
            }
            #[cfg(windows)]
            if !sift_core::is_admin() {
                let tip = "Reads the file table of the drive directly, which makes the scan much faster.";
                if ui.add(egui::Button::new("Restart as admin").min_size(wide)).on_hover_text(tip).clicked() {
                    match sift_core::relaunch_as_admin() {
                        Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                        Err(e) => self.notice = format!("Not restarted: {e}"),
                    }
                }
            }
            if let (Some(ix), None) = (&self.ix, self.scanning) {
                ui.weak(format!("{} items in {:.1} s", ix.read().unwrap().len(), self.scan_time.as_secs_f32()));
            }
        });
    }

    /// Bottom line: what is selected with its actions, else the last result.
    fn footer(&mut self, ui: &mut Ui) {
        let mut act = None;
        ui.horizontal(|ui| {
            let right = |ui: &mut Ui, add: &mut dyn FnMut(&mut Ui)| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| add(ui));
            };
            if self.tab == Tab::Programs {
                let Some(p) = self.programs.selected().cloned() else {
                    let n = self.programs.all.as_ref().and_then(|a| a.as_ref().ok()).map_or(0, |a| a.len());
                    ui.weak(if self.notice.is_empty() { format!("{n} programs") } else { self.notice.clone() });
                    return;
                };
                right(ui, &mut |ui| {
                    let label = if p.broken { "Find leftovers…" } else { "Uninstall…" };
                    if ui.add(primary(ui, label)).clicked() {
                        self.dialog = Some(Dialog::Uninstall { program: p.clone(), quiet: false });
                    }
                    if let Some(dir) = p.location.as_ref().filter(|d| d.is_dir())
                        && ui.button("Open folder").clicked()
                    {
                        sift_core::open(dir);
                    }
                    let text = if p.version.is_empty() { p.name.clone() } else { format!("{}  ({})", p.name, p.version) };
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(text).truncate());
                    });
                });
                return;
            }
            let ids = if self.tab == Tab::Disk { &self.disk.picked.ids } else { &self.search.picked.ids };
            let (n, size) = match &self.ix {
                Some(ix) => (ids.len(), ids.iter().map(|&i| ix.read().unwrap().info(i).total).sum()),
                None => (0, 0),
            };
            let info = if self.notice.is_empty() && self.tab == Tab::Search { self.search.status() } else { self.notice.clone() };
            if n == 0 {
                ui.weak(info);
                return;
            }
            ui.label(if size > 0 { format!("{n} selected, {}", human_size(size)) } else { format!("{n} selected") });
            ui.weak(info);
            right(ui, &mut |ui| {
                if ui.button(RichText::new(TRASH).color(pal(ui).danger)).clicked() {
                    act = Some(Act::Delete);
                }
                if ui.button(if n == 1 { "Copy path" } else { "Copy paths" }).clicked() {
                    act = Some(Act::CopyPath);
                }
                if n == 1 {
                    if ui.button(REVEAL).clicked() {
                        act = Some(Act::Reveal);
                    }
                    if ui.button("Open").clicked() {
                        act = Some(Act::Open);
                    }
                }
            });
        });
        if let Some(a) = act {
            self.act(ui.ctx(), a);
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else { return };
        let (mut close, mut go) = (false, false);
        let frame = egui::Frame::window(&ctx.global_style()).inner_margin(20);
        let modal = egui::Modal::new(egui::Id::unique("dialog")).frame(frame).show(ctx, |ui| {
            ui.set_width(520.0);
            let title = |ui: &mut Ui, text: String| {
                ui.add(egui::Label::new(RichText::new(text).font(semibold(18.0))).wrap());
                ui.add_space(6.0);
            };
            // Cancel on the left, the action on the right.
            let mut buttons = |ui: &mut Ui, cancel: &str, action: Option<(String, bool)>| {
                ui.add_space(12.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if let Some((text, enabled)) = action {
                        go = ui.add_enabled(enabled, primary(ui, text)).clicked();
                    }
                    close = ui.button(cancel).clicked();
                });
            };
            match &mut dialog {
                Dialog::Delete { paths, size, .. } => {
                    let bin = if cfg!(windows) { "Recycle Bin" } else { "Trash" };
                    title(ui, match &paths[..] {
                        [one] => format!("Move \"{}\" to the {bin}?", one.file_name().unwrap_or_default().to_string_lossy()),
                        many => format!("Move {} items to the {bin}?", many.len()),
                    });
                    path_list(ui, paths.iter().map(|p| p.display().to_string()));
                    let size = if *size > 0 { format!("{}. ", human_size(*size)) } else { String::new() };
                    ui.weak(format!("{size}You can restore it from the {bin}."));
                    buttons(ui, "Cancel", Some((format!("Move to {bin}"), true)));
                }
                Dialog::Uninstall { program, quiet } if program.broken => {
                    *quiet = false;
                    title(ui, format!("Find leftovers of {}?", program.name));
                    ui.label("Its uninstaller no longer exists, so Sift can only look for what is left. You choose what to remove.");
                    buttons(ui, "Cancel", Some(("Find leftovers".into(), true)));
                }
                Dialog::Uninstall { program, quiet } => {
                    title(ui, format!("Uninstall {}?", program.name));
                    ui.label("Sift starts the program's own uninstaller. When it is done, Sift shows what it left behind.");
                    if program.quiet.is_some() {
                        ui.checkbox(quiet, "Without the uninstaller's windows");
                    }
                    buttons(ui, "Cancel", Some(("Uninstall".into(), true)));
                }
                Dialog::Waiting { name, stop } => {
                    title(ui, format!("Uninstalling {name}"));
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Follow the steps in the uninstaller's window.");
                    });
                    buttons(ui, "Stop waiting", None);
                    if close {
                        stop.store(true, Ordering::Relaxed);
                    }
                }
                Dialog::Leftovers { program, items } => {
                    title(ui, format!("{} left {} behind", program.name, if items.len() == 1 { "1 item".into() } else { format!("{} items", items.len()) }));
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for (kind, heading) in [(false, "Files and folders"), (true, "Registry keys")] {
                            if !items.iter().any(|(l, _)| (l.kind == Kind::Registry) == kind) {
                                continue;
                            }
                            ui.label(RichText::new(heading).font(semibold(13.0)));
                            for (l, on) in items.iter_mut().filter(|(l, _)| (l.kind == Kind::Registry) == kind) {
                                ui.horizontal(|ui| {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if l.kind != Kind::Registry {
                                            ui.weak(human_size(l.size));
                                        }
                                        if !l.sure {
                                            ui.weak("check first");
                                        }
                                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                            ui.checkbox(on, l.path.as_str()).on_hover_text(&l.path);
                                        });
                                    });
                                });
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.label("These folders can hold your own data, like saved games, bookmarks or passwords.");
                    ui.weak("Files go to the Recycle Bin. Registry keys are saved first, in %LOCALAPPDATA%\\Sift\\registry-backups.");
                    let n = items.iter().filter(|i| i.1).count();
                    buttons(ui, "Keep all", Some((format!("Remove {n} selected"), n > 0)));
                }
                Dialog::Info { title: text, lines } => {
                    title(ui, text.clone());
                    path_list(ui, lines.iter().cloned());
                    buttons(ui, "Close", None);
                }
            }
        });
        let waiting = matches!(dialog, Dialog::Waiting { .. });
        close |= !waiting && modal.should_close();
        match dialog {
            Dialog::Delete { ix, ids, paths, .. } if go => self.delete(ctx, ix, ids, paths),
            Dialog::Uninstall { program, quiet } if go => self.uninstall(ctx, program, quiet),
            Dialog::Leftovers { items, .. } if go => {
                self.clean(ctx, items.into_iter().filter(|i| i.1).map(|i| i.0).collect());
            }
            // The waiting dialog goes away when its thread reports back.
            d if waiting || !close => self.dialog = Some(d),
            _ => {}
        }
    }
}

/// Up to a few lines of paths, the rest scrolls.
fn path_list(ui: &mut Ui, lines: impl Iterator<Item = String>) {
    egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        for line in lines {
            ui.add(egui::Label::new(line).wrap());
        }
    });
    ui.add_space(4.0);
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        while let Ok(msg) = self.rx.try_recv() {
            self.receive(&ctx, msg);
        }
        let p = pal(ui);
        // Keys belong to an open dialog or menu first.
        let keys = self.dialog.is_none() && !egui::Popup::is_any_open(&ctx);
        if keys && ui.input(|i| i.key_pressed(Key::F5)) {
            self.scan(&ctx);
        }
        // A new click or key makes the last message old news.
        if keys && ui.input(|i| i.pointer.any_pressed() || i.events.iter().any(|e| matches!(e, egui::Event::Text(_)))) {
            self.notice.clear();
        }

        let side = egui::Frame::new().fill(p.side).inner_margin(12);
        egui::Panel::left("sidebar").exact_size(190.0).resizable(false).show_separator_line(false).frame(side).show(ui, |ui| self.sidebar(ui));
        let foot = egui::Frame::new().fill(p.content).inner_margin(egui::Margin::symmetric(16, 8));
        egui::Panel::bottom("footer").exact_size(48.0).frame(foot).show(ui, |ui| self.footer(ui));
        let main = egui::Frame::new().fill(p.content).inner_margin(egui::Margin { left: 16, right: 8, top: 14, bottom: 0 });
        let mut act = None;
        egui::CentralPanel::default().frame(main).show(ui, |ui| {
            let ix = self.ix.clone();
            let ix = ix.as_ref().map(|ix| ix.read().unwrap());
            match self.tab {
                Tab::Search => act = self.search.show(ui, ix.as_deref(), keys),
                Tab::Disk => match ix.as_deref() {
                    Some(ix) => match self.disk.show(ui, ix, keys) {
                        Some(disk::Out::Act(a)) => act = Some(a),
                        Some(disk::Out::Type(ext)) => {
                            self.search.by_type(&ext);
                            self.tab = Tab::Search;
                        }
                        None => {}
                    },
                    None => theme::empty(ui, "Reading your drives", "Sizes appear as soon as the first scan is done."),
                },
                Tab::Programs => {
                    if self.programs.all.is_none() {
                        self.load_programs(&ctx);
                    }
                    if self.programs.show(ui)
                        && let Some(program) = self.programs.selected().cloned()
                    {
                        self.dialog = Some(Dialog::Uninstall { program, quiet: false });
                    }
                }
            }
        });
        if let Some(a) = act {
            self.act(&ctx, a);
        }
        self.dialogs(&ctx);
        if self.scanning.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
}
