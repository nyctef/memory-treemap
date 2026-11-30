#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![deny(unsafe_code)]

mod collect;
mod model;
mod treemap;
mod winapi;
mod wsscan;

use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Stroke, StrokeKind, pos2};
use model::{Mode, Model};
use std::sync::mpsc::{Receiver, channel};
use treemap::{Block, Fill, Palette, Prim};

struct Cache {
    key: (Mode, bool, bool, u32, u32, u64),
    prims: Vec<Prim>,
}

struct App {
    model: Option<Model>,
    generation: u64,
    rx: Option<Receiver<Result<Model, String>>>,
    error: Option<String>,
    mode: Mode,
    show_avail: bool,
    cache: Option<Cache>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Prefer Segoe UI (has the symbols we use); fall back to egui's built-in fonts.
        if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert("segoe".into(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
            fonts.families.get_mut(&egui::FontFamily::Proportional).unwrap().insert(0, "segoe".into());
            cc.egui_ctx.set_fonts(fonts);
        }
        cc.egui_ctx.all_styles_mut(|s| {
            s.interaction.tooltip_delay = 0.0;
            s.interaction.show_tooltips_only_when_still = false;
        });
        let mut app = App { model: None, generation: 0, rx: None, error: None, mode: Mode::Private, show_avail: true, cache: None };
        app.refresh(&cc.egui_ctx);
        app
    }

    /// Snapshot in a background thread so the UI stays responsive.
    fn refresh(&mut self, ctx: &egui::Context) {
        if self.rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = collect::collect().map(|s| Model::build(&s));
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.rx = Some(rx);
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        match rx.try_recv() {
            Ok(Ok(m)) => {
                self.model = Some(m);
                self.generation += 1;
                self.error = None;
                self.rx = None;
            }
            Ok(Err(e)) => {
                self.error = Some(e);
                self.rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(_) => {
                self.error = Some("snapshot thread failed".into());
                self.rx = None;
            }
        }
    }
}

fn draw_hatch(painter: &egui::Painter, rect: Rect, rounding: f32, c: Color32) {
    let wash = Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 71);
    painter.rect_filled(rect, rounding, wash);
    if rect.width() < 2.0 || rect.height() < 2.0 {
        return;
    }
    let p = painter.with_clip_rect(painter.clip_rect().intersect(rect));
    let stroke = Stroke::new(2.0, c);
    let (w, h) = (rect.width(), rect.height());
    let mut t = -h;
    while t < w {
        p.line_segment([pos2(rect.min.x + t, rect.max.y), pos2(rect.min.x + t + h, rect.min.y)], stroke);
        t += 8.5;
    }
}

fn tip_ui(ui: &mut egui::Ui, tip: &treemap::Tip, id: usize) {
    ui.set_max_width(320.0);
    ui.label(egui::RichText::new(&tip.head).strong());
    if let Some(m) = &tip.meta {
        ui.weak(m);
    }
    for (i, b) in tip.blocks.iter().enumerate() {
        match b {
            Block::Para(s) => {
                ui.add_space(4.0);
                ui.label(s);
            }
            Block::Muted(s) => {
                ui.add_space(4.0);
                ui.weak(s);
            }
            Block::Table(rows) => {
                ui.add_space(4.0);
                egui::Grid::new((id, i)).num_columns(2).spacing([12.0, 1.0]).show(ui, |ui| {
                    for (a, v) in rows {
                        ui.label(a);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(v));
                        ui.end_row();
                    }
                });
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll();
        if ctx.input(|i| i.key_pressed(egui::Key::F5)) {
            self.refresh(&ctx);
        }
        let scanning = self.rx.is_some();

        egui::Panel::top("bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.add_enabled(!scanning, egui::Button::new("\u{27f3} Refresh")).on_hover_text("Take a new snapshot (F5)").clicked() {
                    self.refresh(&ctx);
                }
                if scanning {
                    ui.spinner();
                    ui.weak("Scanning\u{2026}");
                }
                ui.separator();
                ui.selectable_value(&mut self.mode, Mode::Private, "Private working set")
                    .on_hover_text("Tiles add up exactly to physical RAM. Hatched tiles are shared pages, counted once: inside an app if only that app uses them, grey if several apps do.");
                ui.selectable_value(&mut self.mode, Mode::Full, "Full working set")
                    .on_hover_text("Solid = private, hatched = shareable pages. Shared pages are counted in every process that maps them, so the chart totals more than physical RAM.");
                ui.checkbox(&mut self.show_avail, "Show available memory");
                if let Some(m) = &self.model {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.weak(format!("Snapshot {} \u{b7} {} processes", m.time, m.n_procs));
                    });
                }
            });
            if let Some(e) = &self.error {
                ui.colored_label(Color32::LIGHT_RED, e);
            }
        });

        egui::CentralPanel::default().show(ui, |ui| {
            let Some(model) = &self.model else {
                if !scanning {
                    ui.label("No data.");
                }
                return;
            };
            let (resp, painter) = ui.allocate_painter(ui.available_size(), Sense::hover());
            let rect = resp.rect;
            let dark = ui.visuals().dark_mode;
            let key = (self.mode, self.show_avail, dark, rect.width() as u32, rect.height() as u32, self.generation);
            if self.cache.as_ref().is_none_or(|c| c.key != key) {
                let pal = Palette::new(dark);
                let prims = treemap::layout(model, self.mode, self.show_avail, rect.width() as f64, rect.height() as f64, &pal);
                self.cache = Some(Cache { key, prims });
            }
            let prims = &self.cache.as_ref().unwrap().prims;
            let off = rect.min.to_vec2();

            let hover = resp.hover_pos().and_then(|p| prims.iter().rposition(|x| x.tip.is_some() && x.rect.translate(off).contains(p)));

            for (i, p) in prims.iter().enumerate() {
                let r = p.rect.translate(off);
                match p.fill {
                    Fill::None => {}
                    Fill::Solid(c) => {
                        painter.rect_filled(r, p.rounding, c);
                    }
                    Fill::Hatch(c) => draw_hatch(&painter, r, p.rounding, c),
                }
                if hover == Some(i) && p.tile {
                    painter.rect_filled(r, p.rounding, Color32::from_white_alpha(30));
                }
                if let Some((c, w)) = p.stroke {
                    painter.rect_stroke(r, p.rounding, Stroke::new(w, c), StrokeKind::Middle);
                }
                for l in &p.labels {
                    let lp = painter.with_clip_rect(painter.clip_rect().intersect(l.clip.translate(off)));
                    let font = FontId::proportional(l.size);
                    let pos = l.pos + off;
                    lp.text(pos, Align2::LEFT_BOTTOM, &l.text, font.clone(), l.color);
                    if l.bold {
                        lp.text(pos + egui::vec2(0.6, 0.0), Align2::LEFT_BOTTOM, &l.text, font, l.color);
                    }
                }
            }

            if let Some(i) = hover {
                resp.on_hover_ui_at_pointer(|ui| tip_ui(ui, prims[i].tip.as_ref().unwrap(), i));
            }
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1400.0, 900.0]).with_title("Memory Treemap"),
        ..Default::default()
    };
    eframe::run_native("Memory Treemap", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
