//! Squarified treemap layout: category -> app -> process, plus system tiles.
//! Produces a flat list of primitives (rects, labels, tooltips) that the UI paints.

use crate::model::*;
use eframe::egui::{self, Color32, Rect, pos2, vec2};
use std::collections::HashMap;

// ---------------------------------------------------------------- palette

pub struct Palette {
    pub surface: Color32,
    pub ink: Color32,
    pub kink: Color32,
    pub series: [Color32; 8],
    neutral: HashMap<u8, Color32>,
}

fn hex(h: u32) -> Color32 {
    Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8)
}

impl Palette {
    pub fn new(dark: bool) -> Self {
        // order: shared, unattr, npool, ppool, cache, code, mod, standby, free
        let (surface, ink, kink, s, n) = if dark {
            (0x1a1a19, 0xf0efec, 0x0b0b0b,
             [0x3987e5, 0xd95926, 0x199e70, 0xc98500, 0xd55181, 0x0ca30c, 0x9085e9, 0xe66767],
             [0x6a6964, 0x45443f, 0x8f8e88, 0x76756f, 0x55544f, 0xa9a8a2, 0x4f4e4a, 0x393936, 0x2a2a28])
        } else {
            (0xfcfcfb, 0x0b0b0b, 0xffffff,
             [0x2a78d6, 0xeb6834, 0x1baf7a, 0xeda100, 0xe87ba4, 0x008300, 0x6250d6, 0xe34948],
             [0xa3a29c, 0xc4c3bd, 0x6f6e69, 0x8a8984, 0xb3b2ac, 0x4f4e4a, 0xbdbcb6, 0xd6d5cf, 0xe8e7e2])
        };
        let neutral = n.iter().enumerate().map(|(i, c)| (i as u8, hex(*c))).collect();
        Palette { surface: hex(surface), ink: hex(ink), kink: hex(kink), series: s.map(hex), neutral }
    }
    pub fn neutral(&self, n: Neutral) -> Color32 {
        self.neutral[&(n as u8)]
    }
}

fn alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a * 255.0) as u8)
}

// ---------------------------------------------------------------- primitives

pub enum Fill {
    None,
    Solid(Color32),
    /// diagonal stripes over a faint wash of the same colour
    Hatch(Color32),
}

pub struct Label {
    pub pos: egui::Pos2,
    pub text: String,
    pub color: Color32,
    pub size: f32,
    pub bold: bool,
    pub clip: Rect,
}

pub enum Block {
    Para(String),
    Muted(String),
    Table(Vec<(String, String)>),
}

pub struct Tip {
    pub head: String,
    pub meta: Option<String>,
    pub blocks: Vec<Block>,
}

pub struct Prim {
    pub rect: Rect,
    pub rounding: f32,
    pub fill: Fill,
    pub stroke: Option<(Color32, f32)>,
    pub tip: Option<Box<Tip>>,
    /// hovering this brightens it (tiles, not group frames)
    pub tile: bool,
    pub labels: Vec<Label>,
}

// ---------------------------------------------------------------- squarify

#[derive(Clone, Copy)]
struct R {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}
impl R {
    fn rect(&self) -> Rect {
        Rect::from_min_size(pos2(self.x as f32, self.y as f32), vec2(self.w as f32, self.h as f32))
    }
}

fn squarify<T>(mut items: Vec<(f64, T)>, mut x: f64, mut y: f64, mut w: f64, mut h: f64) -> Vec<(R, T)> {
    let mut out = vec![];
    items.retain(|i| i.0 > 0.0);
    items.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    let tot: f64 = items.iter().map(|i| i.0).sum();
    if tot <= 0.0 || w <= 0.0 || h <= 0.0 {
        return out;
    }
    let scale = w * h / tot;
    let mut rest: Vec<(f64, T)> = items.into_iter().map(|(v, t)| (v * scale, t)).collect();
    while !rest.is_empty() {
        let short = w.min(h);
        let (mut n, mut best, mut s) = (0, f64::INFINITY, 0.0);
        for k in 0..rest.len() {
            let s2 = s + rest[k].0;
            let worst = rest[..=k]
                .iter()
                .map(|q| (short * short * q.0 / (s2 * s2)).max(s2 * s2 / (short * short * q.0)))
                .fold(0.0, f64::max);
            if worst > best {
                break;
            }
            best = worst;
            n = k + 1;
            s = s2;
        }
        let row: Vec<_> = rest.drain(..n).collect();
        if w >= h {
            let cw = s / h;
            let mut cy = y;
            for (a, t) in row {
                let rh = a / cw;
                out.push((R { x, y: cy, w: cw, h: rh }, t));
                cy += rh;
            }
            x += cw;
            w -= cw;
        } else {
            let rh = s / w;
            let mut cx = x;
            for (a, t) in row {
                let cw = a / rh;
                out.push((R { x: cx, y, w: cw, h: rh }, t));
                cx += cw;
            }
            y += rh;
            h -= rh;
        }
    }
    out
}

// ---------------------------------------------------------------- layout

struct Ctx<'a> {
    m: &'a Model,
    mode: Mode,
    pal: &'a Palette,
    prims: Vec<Prim>,
}

fn pct(b: u64, total: u64) -> String {
    format!("{:.1}%", b as f64 / total as f64 * 100.0)
}

fn labels(clip: R, x: f64, y: f64, lines: &[(String, bool)], color: Color32, size: f32) -> Vec<Label> {
    // fits as many lines as there is space for
    let mut out = vec![];
    let max = ((clip.w - 8.0) / 6.1).floor() as i64;
    if max < 4 {
        return out;
    }
    let mut yy = y + 13.0;
    for (txt, bold) in lines {
        if yy > y + clip.h - 3.0 {
            break;
        }
        let n = txt.chars().count() as i64;
        let t = if n > max { txt.chars().take(max as usize - 1).collect::<String>() + "\u{2026}" } else { txt.clone() };
        out.push(Label { pos: pos2(x as f32 + 4.0, yy as f32 + 2.0), text: t, color, size, bold: *bold, clip: clip.rect() });
        yy += 13.0;
    }
    out
}

impl Ctx<'_> {
    fn push(&mut self, r: R, rounding: f32, fill: Fill, stroke: Option<(Color32, f32)>, tip: Option<Tip>, tile: bool, labels: Vec<Label>) {
        self.prims.push(Prim { rect: r.rect(), rounding, fill, stroke, tip: tip.map(Box::new), tile, labels });
    }

    fn tile_stroke(&self) -> Option<(Color32, f32)> {
        Some((self.pal.surface, 1.5))
    }

    fn series(&self, ci: usize) -> Color32 {
        self.pal.series[self.m.cats[ci].color]
    }

    fn ink_of(&self, ci: usize) -> Color32 {
        if self.m.cats[ci].dark_ink { hex(0x0b0b0b) } else { Color32::WHITE }
    }

    fn sys_tile(&mut self, x: &Sys, r: R) {
        let mut blocks = vec![Block::Para(x.desc.clone())];
        if !x.extra.is_empty() {
            blocks.push(Block::Muted("Largest files:".into()));
            blocks.push(Block::Table(
                x.extra.iter().map(|(f, b, n)| (if *n > 0 { format!("{f} ({n} apps)") } else { f.clone() }, fmt(*b))).collect(),
            ));
        }
        let tip = Tip { head: x.key.into(), meta: Some(format!("{} \u{b7} {} of RAM", fmt(x.v), pct(x.v, self.m.total))), blocks };
        let c = self.pal.neutral(x.fill);
        let fill = if x.hatch { Fill::Hatch(c) } else { Fill::Solid(c) };
        let ink = if x.light_ink { self.pal.kink } else { self.pal.ink };
        let lb = labels(R { x: r.x + 2.0, y: r.y + 2.0, w: r.w, h: r.h }, r.x + 2.0, r.y + 2.0, &[(x.key.into(), true), (fmt(x.v), false)], ink, 11.0);
        self.push(r, 4.0, fill, self.tile_stroke(), Some(tip), true, lb);
    }

    fn proc_tile(&mut self, ci: usize, p: &crate::collect::Proc, app: &App, r: R, name_first: bool) {
        let col = self.series(ci);
        let ink = self.ink_of(ci);
        let mode = self.mode;
        let tip = self.proc_tip(ci, p, app);
        if mode == Mode::Full && p.shareable() > 0 {
            // solid = private, hatched = shareable pages; split along the long side
            let f = p.pv as f64 / p.ws as f64;
            let (a, b) = if r.h >= r.w {
                let ph = r.h * f;
                (R { h: ph, ..r }, R { y: r.y + ph, h: r.h - ph, ..r })
            } else {
                let pw = r.w * f;
                (R { w: pw, ..r }, R { x: r.x + pw, w: r.w - pw, ..r })
            };
            self.push(a, 0.0, Fill::Solid(col), None, None, false, vec![]);
            self.push(b, 0.0, Fill::Hatch(col), None, None, false, vec![]);
            self.push(r, 3.0, Fill::None, self.tile_stroke(), Some(tip), true, vec![]);
        } else {
            self.push(r, 3.0, Fill::Solid(col), self.tile_stroke(), Some(tip), true, vec![]);
        }
        if r.w > 44.0 && r.h > 16.0 {
            let role = p
                .role
                .clone()
                .or_else(|| if p.name.eq_ignore_ascii_case("svchost") { p.svc_label() } else { None })
                .or_else(|| if app.procs.len() > 1 { Some(format!("PID {}", p.id)) } else { None });
            let first = if name_first {
                p.name.clone() + &role.map(|r| format!(" \u{b7} {r}")).unwrap_or_default()
            } else {
                role.unwrap_or_else(|| p.name.clone())
            };
            let lb = labels(r, r.x, r.y, &[(first, name_first), (fmt(p.val(mode)), false)], ink, 11.0);
            self.prims.last_mut().unwrap().labels = lb;
        }
    }

    fn proc_tip(&self, ci: usize, p: &crate::collect::Proc, a: &App) -> Tip {
        let mut blocks = vec![Block::Table(vec![
            ("Private working set".into(), fmt(p.pv)),
            ("Shareable pages in WS".into(), fmt(p.shareable())),
            ("Full working set".into(), fmt(p.ws)),
            ("Commit (private bytes)".into(), fmt(p.cm)),
        ])];
        if !p.services.is_empty() {
            let n = p.services.len();
            blocks.push(Block::Muted(format!("Hosts {} service{}:", n, if n > 1 { "s" } else { "" })));
            let mut rows: Vec<(String, String)> = p.services.iter().take(12).map(|s| (format!("{} ({})", s.1, s.0), String::new())).collect();
            if n > 12 {
                rows.push(("\u{2026}".into(), String::new()));
            }
            blocks.push(Block::Table(rows));
        }
        if a.procs.len() > 1 {
            blocks.push(Block::Muted(format!("1 of {} {} processes \u{b7} app total {} private", a.procs.len(), a.name, fmt(a.pv))));
        }
        Tip {
            head: p.name.clone() + &p.role.as_ref().map(|t| format!(" \u{b7} {t}")).unwrap_or_default(),
            meta: Some(format!("PID {} \u{b7} {}", p.id, self.m.cats[ci].key)),
            blocks,
        }
    }

    fn app_tip(&self, ci: usize, a: &App) -> Tip {
        let mut roles: Vec<(String, usize, u64)> = vec![];
        for p in &a.procs {
            let r = p.role.clone().or_else(|| p.svc_label()).unwrap_or_else(|| "(main / untyped)".into());
            match roles.iter_mut().find(|x| x.0 == r) {
                Some(x) => {
                    x.1 += 1;
                    x.2 += p.pv;
                }
                None => roles.push((r, 1, p.pv)),
            }
        }
        roles.sort_by(|x, y| y.2.cmp(&x.2));
        let mut blocks = vec![Block::Table(vec![
            ("Private (\u{2248} Task Manager)".into(), fmt(a.pv)),
            (format!("+ shared within {}", a.name), fmt(a.sh_own)),
            ("Footprint".into(), fmt(a.pv + a.sh_own)),
            ("Working sets, summed".into(), fmt(a.ws)),
        ])];
        if roles.len() > 1 {
            blocks.push(Block::Table(roles.iter().take(8).map(|(r, n, pv)| (format!("{r} \u{d7}{n}"), fmt(*pv))).collect()));
        }
        if a.scanned < a.procs.len() {
            blocks.push(Block::Muted(format!(
                "{} of {} processes couldn't be inspected, so their shared pages aren't included.",
                a.procs.len() - a.scanned,
                a.procs.len()
            )));
        }
        Tip { head: format!("{} \u{b7} {} processes", a.name, a.procs.len()), meta: Some(self.m.cats[ci].key.into()), blocks }
    }

    fn own_tip(&self, a: &App) -> Tip {
        let n = a.procs.len();
        let mut blocks = vec![
            Block::Para(format!(
                "Pages mapped by more than one process but seen only in {}{} (or with system processes that couldn't be inspected).",
                a.name,
                if n > 1 { format!(": shared between its {n} processes") } else { String::new() }
            )),
            Block::Table(vec![
                ("File-backed (DLLs, code, data files)".into(), fmt(a.sh_file)),
                ("Anonymous shared memory (proportional)".into(), fmt(a.sh_anon)),
            ]),
        ];
        if !a.sh_files.is_empty() {
            blocks.push(Block::Muted("Largest files:".into()));
            blocks.push(Block::Table(a.sh_files.iter().map(|(f, b)| (f.clone(), fmt(*b))).collect()));
        }
        Tip {
            head: format!("{} \u{b7} shared", a.name),
            meta: Some(format!("{} \u{b7} {} of RAM, counted once", fmt(a.sh_own), pct(a.sh_own, self.m.total))),
            blocks,
        }
    }

    fn group_header(&self, r: R, h: f64, text: String, size: f32) -> Vec<Label> {
        let mut l = labels(R { h, ..r }, r.x, r.y, &[(text, true)], self.pal.ink, size);
        for x in &mut l {
            x.bold = true;
        }
        l
    }

    fn mc_group(&mut self, ci: usize, r: R) {
        let m = self.m;
        let gh = if r.w > 80.0 && r.h > 46.0 { 16.0 } else { 0.0 };
        let col = self.series(ci);
        let tip = Tip {
            head: format!("{MCN} \u{b7} {}", fmt(m.mc_total)),
            meta: None,
            blocks: vec![
                Block::Para("The compression store: pages Windows trimmed from processes and compressed instead of writing them to the page file. It holds more original data than its own size.".into()),
                Block::Para("Windows doesn't record which process each compressed page came from, so the tiles inside are an estimate: the store split in proportion to each app's committed memory that isn't resident (commit \u{2212} private working set). That also includes memory paged to disk or committed but never touched, so treat it as a ranking, not a measurement.".into()),
            ],
        };
        let hdr = if gh > 0.0 { self.group_header(R { x: r.x + 1.0, ..r }, 16.0, format!("{MCN} \u{b7} {} \u{b7} by estimated source", fmt(m.mc_total)), 11.0) } else { vec![] };
        self.push(R { x: r.x + 0.5, y: r.y + 0.5, w: (r.w - 1.0).max(0.0), h: (r.h - 1.0).max(0.0) }, 4.0, Fill::Solid(alpha(col, 0.16)), Some((col, 1.0)), Some(tip), false, hdr);
        let items = m.mc_kids.iter().map(|k| (k.v, k)).collect();
        for (t, k) in squarify(items, r.x + 2.0, r.y + 2.0 + gh, r.w - 4.0, r.h - 4.0 - gh) {
            let (name, c, app) = match k.app {
                Some((ci2, ai)) => {
                    let a = &m.cats[ci2].apps[ai];
                    (a.name.clone(), self.series(ci2), Some((ci2, a)))
                }
                None => (format!("{} other apps", k.other), self.pal.neutral(Neutral::Unattr), None),
            };
            let mut rows = vec![("Committed, not resident".to_string(), fmt(k.off))];
            if let Some((_, a)) = app {
                rows.push(("Private working set".into(), fmt(a.pv)));
            }
            let tip = Tip {
                head: format!("\u{2248} {} of compressed memory", fmt(k.v as u64)),
                meta: Some(format!("from {}{} (estimate)", name, app.map(|(c2, _)| format!(" \u{b7} {}", m.cats[c2].key)).unwrap_or_default())),
                blocks: vec![Block::Table(rows)],
            };
            let lb = if t.w > 44.0 && t.h > 16.0 {
                labels(t, t.x, t.y, &[(name, true), (format!("\u{2248} {}", fmt(k.v as u64)), false)], self.pal.ink, 11.0)
            } else {
                vec![]
            };
            self.push(t, 3.0, Fill::Solid(alpha(c, 0.5)), self.tile_stroke(), Some(tip), true, lb);
        }
    }
}

enum Top<'a> {
    Cat(usize),
    Sys(&'a Sys),
}

pub fn layout(m: &Model, mode: Mode, show_avail: bool, w: f64, h: f64, pal: &Palette) -> Vec<Prim> {
    let mut cx = Ctx { m, mode, pal, prims: vec![] };
    let mut top: Vec<(f64, Top)> = (0..m.cats.len()).map(|i| (m.cats[i].val(mode) as f64, Top::Cat(i))).collect();
    for x in &m.sys {
        if (!x.only_private || mode == Mode::Private) && (show_avail || !x.avail) {
            top.push((x.v as f64, Top::Sys(x)));
        }
    }
    for (t, item) in squarify(top, 0.0, 0.0, w, h) {
        let hdr = if t.h > 44.0 && t.w > 70.0 { 18.0 } else { 0.0 };
        match item {
            Top::Sys(x) if x.kids.is_empty() => cx.sys_tile(x, t),
            Top::Sys(x) => {
                // framed group (kernel): header + one tile per part
                let tip = Tip {
                    head: format!("{} \u{b7} {}", x.key, fmt(x.v)),
                    meta: None,
                    blocks: vec![Block::Table(x.kids.iter().map(|k| (k.key.to_string(), fmt(k.v))).collect())],
                };
                let c = pal.neutral(Neutral::Npool);
                let lb = if hdr > 0.0 { cx.group_header(R { x: t.x + 2.0, ..t }, 18.0, format!("{} \u{b7} {}", x.key, fmt(x.v)), 12.0) } else { vec![] };
                cx.push(R { x: t.x + 1.0, y: t.y + 1.0, w: (t.w - 2.0).max(0.0), h: (t.h - 2.0).max(0.0) }, 5.0, Fill::Solid(alpha(c, 0.12)), Some((alpha(c, 0.7), 1.0)), Some(tip), false, lb);
                let kids = x.kids.iter().map(|k| (k.v as f64, k)).collect();
                for (r, k) in squarify(kids, t.x + 3.0, t.y + 3.0 + hdr, t.w - 6.0, t.h - 6.0 - hdr) {
                    cx.sys_tile(k, r);
                }
            }
            Top::Cat(ci) => {
                let c = &m.cats[ci];
                let col = cx.series(ci);
                let lb = if hdr > 0.0 { cx.group_header(R { x: t.x + 2.0, ..t }, 18.0, format!("{} \u{b7} {}", c.key, fmt(c.val(mode))), 12.0) } else { vec![] };
                cx.push(R { x: t.x + 1.0, y: t.y + 1.0, w: (t.w - 2.0).max(0.0), h: (t.h - 2.0).max(0.0) }, 5.0, Fill::None, Some((alpha(col, 0.55), 1.0)), None, false, lb);
                let items = c.apps.iter().map(|a| (a.val(mode) as f64, a)).collect();
                for (a, app) in squarify(items, t.x + 3.0, t.y + 3.0 + hdr, t.w - 6.0, t.h - 6.0 - hdr) {
                    let own_tile = mode == Mode::Private && app.sh_own > 0;
                    if mode == Mode::Private && app.name == MCN && !m.mc_kids.is_empty() {
                        cx.mc_group(ci, a);
                        continue;
                    }
                    if app.procs.len() == 1 && !own_tile {
                        cx.proc_tile(ci, &app.procs[0], app, a, true);
                        continue;
                    }
                    // framed group: its processes plus (in private view) one hatched tile for pages shared among them
                    let gh = if a.w > 80.0 && a.h > 46.0 { 16.0 } else { 0.0 };
                    let n = app.procs.len();
                    let hl = if gh > 0.0 {
                        cx.group_header(R { x: a.x + 1.0, ..a }, 16.0, format!("{} \u{b7} {}{}", app.name, fmt(app.val(mode)), if n > 1 { format!(" \u{b7} \u{d7}{n}") } else { String::new() }), 11.0)
                    } else {
                        vec![]
                    };
                    let tip = cx.app_tip(ci, app);
                    cx.push(R { x: a.x + 0.5, y: a.y + 0.5, w: (a.w - 1.0).max(0.0), h: (a.h - 1.0).max(0.0) }, 4.0, Fill::Solid(alpha(col, 0.16)), Some((col, 1.0)), Some(tip), false, hl);
                    enum Kid<'a> {
                        P(&'a crate::collect::Proc),
                        Own,
                    }
                    let mut kids: Vec<(f64, Kid)> = app.procs.iter().map(|p| (p.val(mode) as f64, Kid::P(p))).collect();
                    if own_tile {
                        kids.push((app.sh_own as f64, Kid::Own));
                    }
                    for (r, k) in squarify(kids, a.x + 2.0, a.y + 2.0 + gh, a.w - 4.0, a.h - 4.0 - gh) {
                        match k {
                            Kid::P(p) => cx.proc_tile(ci, p, app, r, gh == 0.0),
                            Kid::Own => {
                                let tip = cx.own_tip(app);
                                let lb = if r.w > 44.0 && r.h > 16.0 {
                                    let first = if gh > 0.0 { "shared".to_string() } else { format!("{} \u{b7} shared", app.name) };
                                    labels(r, r.x, r.y, &[(first, true), (fmt(app.sh_own), false)], pal.ink, 11.0)
                                } else {
                                    vec![]
                                };
                                cx.push(r, 3.0, Fill::Hatch(col), cx.tile_stroke(), Some(tip), true, lb);
                            }
                        }
                    }
                }
            }
        }
    }
    cx.prims
}
