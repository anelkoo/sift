//! Colors, fonts and the row painting all lists share.

use eframe::egui::{self, Align2, Color32, FontFamily, FontId, Rect, Response, Sense, Stroke, Ui, pos2, vec2};
use std::sync::Arc;

pub const ROW_H: f32 = 28.0;

/// One meaning per color: accent = selection and main action, bar = size, danger = removal.
pub struct Pal {
    pub text: Color32,
    pub weak: Color32,
    pub line: Color32,
    pub content: Color32,
    pub side: Color32,
    pub hover: Color32,
    pub select: Color32,
    pub accent: Color32,
    pub bar: Color32,
    pub danger: Color32,
}

const fn c(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub static LIGHT: Pal = Pal {
    text: c(0x1B1F23),
    weak: c(0x59626B),
    line: c(0xDCE0E3),
    content: c(0xFFFFFF),
    side: c(0xF1F3F4),
    hover: c(0xEDF0F1),
    select: c(0xD5EAE8),
    accent: c(0x0B6E69),
    bar: c(0xE3AC3F),
    danger: c(0xB3261E),
};

pub static DARK: Pal = Pal {
    text: c(0xE6E9EB),
    weak: c(0x9DA7AF),
    line: c(0x30363B),
    content: c(0x16191C),
    side: c(0x1E2226),
    hover: c(0x24292D),
    select: c(0x1D4341),
    accent: c(0x1F7A74),
    bar: c(0xB98429),
    danger: c(0xFF8A80),
};

pub fn pal(ui: &Ui) -> &'static Pal {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

pub fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn setup(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    let dir = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default()).join("Fonts");
    let mut load = |file: &str, family: FontFamily| {
        let mut list = fallback.clone();
        // The Windows UI font; elsewhere the built-in font stays.
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            fonts.font_data.insert(file.into(), Arc::new(egui::FontData::from_owned(bytes)));
            list.insert(0, file.into());
        }
        fonts.families.insert(family, list);
    };
    load("segoeui.ttf", FontFamily::Proportional);
    load("seguisb.ttf", FontFamily::Name("semibold".into()));
    ctx.set_fonts(fonts);

    for (theme, p) in [(egui::Theme::Light, &LIGHT), (egui::Theme::Dark, &DARK)] {
        ctx.style_mut_of(theme, |s| {
            use egui::TextStyle::*;
            for (style, size) in [(Body, 14.0), (Button, 14.0), (Small, 12.0), (Heading, 20.0)] {
                s.text_styles.insert(style, font(size));
            }
            s.spacing.item_spacing = vec2(8.0, 6.0);
            s.spacing.button_padding = vec2(12.0, 6.0);
            s.spacing.interact_size.y = 30.0;
            s.spacing.window_margin = egui::Margin::same(20);
            s.interaction.selectable_labels = false;
            let v = &mut s.visuals;
            v.panel_fill = p.content;
            v.window_fill = p.content;
            v.extreme_bg_color = p.side;
            v.faint_bg_color = p.side;
            v.window_stroke = Stroke::new(1.0, p.line);
            v.window_corner_radius = 10.into();
            v.menu_corner_radius = 8.into();
            v.weak_text_color = Some(p.weak);
            v.selection.bg_fill = p.select;
            v.selection.stroke = Stroke::new(1.0, p.text);
            v.error_fg_color = p.danger;
            v.hyperlink_color = p.accent;
            let w = &mut v.widgets;
            for (state, fill, line) in [
                (&mut w.noninteractive, p.content, p.line),
                (&mut w.inactive, p.side, p.line),
                (&mut w.hovered, p.hover, p.weak),
                (&mut w.active, p.select, p.accent),
                (&mut w.open, p.hover, p.line),
            ] {
                state.bg_fill = fill;
                state.weak_bg_fill = fill;
                state.bg_stroke = Stroke::new(1.0, line);
                state.fg_stroke = Stroke::new(1.0, p.text);
                state.corner_radius = 6.into();
                state.expansion = 0.0;
            }
        });
    }
}

/// The one filled button of a screen or dialog.
pub fn primary(ui: &Ui, text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text).color(Color32::WHITE)).fill(pal(ui).accent)
}

/// After a click the arrow and Delete keys belong to the list, not to the last button or field.
fn drop_focus(ui: &Ui) {
    ui.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
}

/// One of several choices next to each other; true when it was clicked.
pub fn choice(ui: &mut Ui, on: bool, label: &str) -> bool {
    let clicked = ui.add(egui::Button::selectable(on, label)).clicked();
    if clicked && ui.input(|i| i.pointer.any_released()) {
        drop_focus(ui);
    }
    clicked
}

/// A full-width clickable row with its background. `label` is what a screen reader says.
pub fn row(ui: &mut Ui, height: f32, selected: bool, label: &str) -> (Rect, Response) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    if resp.clicked() {
        drop_focus(ui);
    }
    let p = pal(ui);
    if selected {
        ui.painter().rect_filled(rect, 6.0, p.select);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, p.hover);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, 6.0, Stroke::new(2.0, p.accent), egui::StrokeKind::Inside);
    }
    (rect, resp)
}

/// One line of text between `x0` and `x1` of a row, cut with "…" when too long.
pub fn cell(ui: &Ui, row: Rect, (x0, x1): (f32, f32), text: &str, font: FontId, color: Color32, right: bool) {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width((x1 - x0 - 12.0).max(0.0));
    let galley = ui.painter().layout_job(job);
    let y = row.center().y - galley.size().y / 2.0;
    let x = if right { row.left() + x1 - 6.0 - galley.size().x } else { row.left() + x0 + 6.0 };
    ui.painter().galley(pos2(x, y), galley, color);
}

/// Size bar on a faint track.
pub fn bar(ui: &Ui, rect: Rect, fraction: f32) {
    let p = pal(ui);
    ui.painter().rect_filled(rect, 3.0, p.line);
    let w = rect.width() * fraction.clamp(0.0, 1.0);
    if w >= 1.0 {
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(w, rect.height())), 3.0, p.bar);
    }
}

/// Folder or file symbol, 16 px wide, vertically centered in the row.
pub fn icon(ui: &Ui, row: Rect, x: f32, folder: bool) {
    let (p, at) = (pal(ui), pos2(row.left() + x, row.center().y));
    let paint = ui.painter();
    if folder {
        paint.rect_filled(Rect::from_min_size(at + vec2(1.0, -6.0), vec2(6.0, 4.0)), 1.0, p.bar);
        paint.rect_filled(Rect::from_min_size(at + vec2(1.0, -4.0), vec2(14.0, 10.0)), 2.0, p.bar);
    } else {
        let page = Rect::from_min_size(at + vec2(3.0, -7.0), vec2(10.0, 14.0));
        paint.rect_stroke(page, 2.0, Stroke::new(1.2, p.weak), egui::StrokeKind::Inside);
        for y in [-2.0, 1.0] {
            paint.hline(at.x + 5.5..=at.x + 10.5, at.y + y, Stroke::new(1.0, p.weak));
        }
    }
}

/// Triangle that points right (closed) or down (open).
pub fn chevron(ui: &Ui, at: egui::Pos2, open: bool) {
    let pts = if open {
        vec![at + vec2(-4.0, -2.0), at + vec2(4.0, -2.0), at + vec2(0.0, 3.0)]
    } else {
        vec![at + vec2(-2.0, -4.0), at + vec2(3.0, 0.0), at + vec2(-2.0, 4.0)]
    };
    ui.painter().add(egui::Shape::convex_polygon(pts, pal(ui).weak, Stroke::NONE));
}

pub struct Column {
    pub label: &'static str,
    pub x: (f32, f32),
    pub right: bool,
    /// `Some(descending)` when the list is sorted by it.
    pub sorted: Option<bool>,
}

/// Column titles; returns the one that was clicked.
pub fn header(ui: &mut Ui, cols: &[Column]) -> Option<usize> {
    let width = ui.available_width() - ui.spacing().scroll.allocated_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
    let p = pal(ui);
    let mut clicked = None;
    for (i, col) in cols.iter().enumerate() {
        let area = Rect::from_min_max(pos2(rect.left() + col.x.0, rect.top()), pos2(rect.left() + col.x.1, rect.bottom()));
        let resp = ui.interact(area, ui.scope_id().with(col.label), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Sort by {}", col.label)));
        let arrow = match col.sorted {
            Some(true) => " ↓",
            Some(false) => " ↑",
            None => "",
        };
        let color = if resp.hovered() || resp.has_focus() || col.sorted.is_some() { p.text } else { p.weak };
        cell(ui, rect, col.x, &format!("{}{arrow}", col.label), semibold(12.5), color, col.right);
        if resp.clicked() {
            clicked = Some(i);
        }
    }
    ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, p.line));
    clicked
}

/// Centered message with a smaller second line.
pub fn empty(ui: &Ui, title: &str, hint: &str) {
    let (p, at) = (pal(ui), ui.available_rect_before_wrap().center());
    ui.painter().text(at, Align2::CENTER_BOTTOM, title, semibold(16.0), p.text);
    ui.painter().text(at + vec2(0.0, 6.0), Align2::CENTER_TOP, hint, font(13.0), p.weak);
}
