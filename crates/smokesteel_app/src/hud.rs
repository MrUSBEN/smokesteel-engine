//! The prototype's HTML HUD and menus redrawn with egui: money, mode pill, crosshair, look text, hint, tool bar,
//! key help, "+$" pop-ups, exhibit labels in the world, the start/pause card and the tool shop.
//! Fonts come from Windows (Bahnschrift for display text, Segoe UI for body), falling back to egui's own.

use egui::{pos2, vec2, Align, Align2, Color32, FontFamily, FontId, Layout, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2};
use glam::{Mat4, Vec4};
use smokesteel_core::game::{fmt_money, Cross, HintKind};
use smokesteel_core::math::v3;
use smokesteel_core::tools::{Kind, AP_PRICE, AP_SHOP, TOOLS};
use smokesteel_core::world::VS;
use smokesteel_core::Game;

const PANEL: Color32 = Color32::from_rgba_premultiplied(13, 18, 23, 209); // rgba(16,22,28,.82)
const LINE: Color32 = Color32::from_rgba_premultiplied(31, 31, 31, 31); // rgba(255,255,255,.12)
const INK: Color32 = Color32::from_rgb(0xee, 0xf2, 0xf5);
const DIM: Color32 = Color32::from_rgb(0x9f, 0xb0, 0xbd);
const GOLD: Color32 = Color32::from_rgb(0xf2, 0xc1, 0x4b);
const BAD: Color32 = Color32::from_rgb(0xff, 0x6b, 0x5b);
const KBD_BG: Color32 = Color32::from_rgb(0x2a, 0x37, 0x42);
const KBD_LINE: Color32 = Color32::from_rgb(0x3c, 0x4c, 0x58);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Start { sandbox: bool },
    CloseShop,
}

fn disp(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("disp".into()))
}
fn semi(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semi".into()))
}
fn body(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
fn alpha(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a.clamp(0.0, 1.0))
}

/// Load Windows fonts when present.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()) + "\\Fonts\\";
    let mut load = |key: &str, file: &str| -> bool {
        match std::fs::read(format!("{dir}{file}")) {
            Ok(b) => {
                fonts.font_data.insert(key.into(), egui::FontData::from_owned(b));
                true
            }
            Err(_) => false,
        }
    };
    let has_body = load("segoe", "segoeui.ttf");
    let has_semi = load("segoe_sb", "seguisb.ttf");
    let has_bold = load("segoe_b", "segoeuib.ttf");
    let has_disp = load("bahn", "bahnschrift.ttf");
    let base: Vec<String> = fonts.families[&FontFamily::Proportional].clone();
    let mut fam = |name: Option<&str>, first: Vec<&str>| {
        let mut list: Vec<String> = first.into_iter().map(String::from).collect();
        list.extend(base.iter().cloned());
        match name {
            Some(n) => fonts.families.insert(FontFamily::Name(n.into()), list),
            None => fonts.families.insert(FontFamily::Proportional, list),
        };
    };
    let mut b = vec![];
    if has_body {
        b.push("segoe");
    }
    fam(None, b.clone());
    let mut s = vec![];
    if has_semi {
        s.push("segoe_sb");
    }
    s.extend(b.iter());
    fam(Some("semi"), s.clone());
    let mut d = vec![];
    if has_disp {
        d.push("bahn");
    }
    if has_bold {
        d.push("segoe_b");
    }
    d.extend(s.iter());
    fam(Some("disp"), d);
    ctx.set_fonts(fonts);
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.override_text_color = Some(INK);
    style.spacing.item_spacing = vec2(10.0, 4.0);
    ctx.set_style(style);
}

/// Text drawn twice, a hair apart, so the display face reads as bold (the Windows Bahnschrift file is regular).
fn bold_text(p: &egui::Painter, pos: Pos2, anchor: Align2, text: &str, font: FontId, color: Color32) -> Rect {
    let r = p.text(pos, anchor, text, font.clone(), color);
    p.text(pos + vec2(0.55, 0.0), anchor, text, font, color);
    r
}
/// Snap a font size to a geometric ladder (steps of 7%) so egui's galley and glyph caches get hits.
fn qsize(s: f32) -> f32 {
    const L: f32 = 0.067_658_648; // ln(1.07)
    (s.max(1.0).ln() / L).round().mul_add(L, 0.0).exp()
}
fn text_size(ctx: &egui::Context, text: &str, font: FontId) -> Vec2 {
    ctx.fonts(|f| f.layout_no_wrap(text.to_owned(), font, Color32::WHITE).size())
}
fn panel(p: &egui::Painter, r: Rect, radius: f32, fill: Color32, a: f32) {
    p.rect(r, Rounding::same(radius), alpha(fill, a), Stroke::new(1.0f32, alpha(LINE, a)));
}

pub struct Hud {
    pub ctx: egui::Context,
}

impl Hud {
    pub fn new() -> Self {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        Hud { ctx }
    }

    /// Lay out one frame of HUD/menus. `vp` is the camera view-projection (for world labels), `px` the window size
    /// in physical pixels. Returns the menu actions clicked this frame.
    pub fn run(&mut self, raw: egui::RawInput, game: &mut Game, vp: Mat4, px: (u32, u32), show_hud: bool, extra: &mut dyn FnMut(&egui::Context)) -> (egui::FullOutput, Vec<Action>) {
        let mut actions = Vec::new();
        let out = self.ctx.clone().run(raw, |ctx| {
            if show_hud {
                labels(ctx, game, vp, px);
                hud(ctx, game);
            }
            if game.shop_open {
                shop(ctx, game, &mut actions);
            } else if !game.playing {
                start_card(ctx, game, &mut actions);
            }
            extra(ctx);
        });
        (out, actions)
    }
}

// ---------------- world labels (prototype canvas sprites, 1.75 × 0.465 m) ----------------
fn labels(ctx: &egui::Context, game: &Game, vp: Mat4, px: (u32, u32)) {
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::new("hud")));
    let scr = ctx.screen_rect();
    let ppp = ctx.pixels_per_point();
    let fov = game.fov.to_radians();
    let focal = px.1 as f32 / (2.0 * (fov * 0.5).tan()) / ppp;
    let sky = Color32::from_rgb(0xa9, 0xc3, 0xd6);
    let mut list: Vec<(f32, usize)> = Vec::new();
    for (i, e) in game.exhibits.iter().enumerate() {
        let w = v3(e.x * VS, if e.y > 0.0 { e.y } else { 2.7 }, e.z * VS - 0.12);
        let d = (w - game.cam_pos).len();
        list.push((d, i));
    }
    // far first so near labels draw on top
    list.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    for (dist, i) in list {
        let e = &game.exhibits[i];
        let w = v3(e.x * VS, if e.y > 0.0 { e.y } else { 2.7 }, e.z * VS - 0.12);
        let c = vp * Vec4::new(w.x, w.y, w.z, 1.0);
        if c.w < 0.05 {
            continue;
        }
        let depth = c.w;
        let h = 0.465 * focal / depth;
        if h < 6.0 {
            continue;
        }
        let ndc = (c.x / c.w, c.y / c.w);
        let center = pos2(scr.width() * (ndc.0 * 0.5 + 0.5), scr.height() * (0.5 - ndc.1 * 0.5));
        let r = Rect::from_center_size(center, vec2(h * 640.0 / 170.0, h));
        if !r.intersects(scr) {
            continue;
        }
        // occluded by the world (the prototype depth-tests the sprite)
        let dir = (w - game.cam_pos).norm();
        if let Some(hit) = game.raycast(game.cam_pos, dir, dist, None) {
            if hit.t < dist - 0.06 {
                continue;
            }
        }
        // quantised too: the text colour is part of egui's layout cache key
        let fog = ((((dist - 18.0) / (42.0 - 18.0)).clamp(0.0, 1.0)) * 16.0).round() / 16.0;
        let mixc = |c: Color32| -> Color32 {
            let f = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * fog) as u8;
            Color32::from_rgba_unmultiplied(f(c.r(), sky.r()), f(c.g(), sky.g()), f(c.b(), sky.b()), c.a())
        };
        let k = h / 170.0;
        let card = r.shrink(4.0 * k);
        p.rect(
            card,
            Rounding::same(18.0 * k),
            mixc(Color32::from_rgba_unmultiplied(14, 20, 26, 224)),
            Stroke::new(4.0 * k, mixc(GOLD)),
        );
        // Font sizes are quantised to ~7% steps: egui caches laid-out text and rasterised glyphs per exact size, so a
        // continuously scaling label was a fresh layout + glyph-atlas upload every frame while moving (2-3 ms).
        let tsz = qsize((58.0 * k).min(160.0));
        p.text(pos2(r.center().x, r.top() + 72.0 * k), Align2::CENTER_BOTTOM, &e.title, disp(tsz), mixc(GOLD));
        // text width scales linearly with size: measure once at a fixed size (cached) instead of a shrink loop
        let w30 = text_size(ctx, &e.subtitle, semi(30.0)).x;
        let ssz = qsize((30.0 * k * (600.0 / w30.max(1.0)).min(1.0)).max(16.0 * k).min(96.0));
        p.text(pos2(r.center().x, r.top() + 128.0 * k), Align2::CENTER_BOTTOM, &e.subtitle, semi(ssz), mixc(Color32::from_rgb(0xe8, 0xee, 0xf2)));
    }
}

// ---------------- HUD ----------------
fn hud(ctx: &egui::Context, game: &Game) {
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::new("hud")));
    let scr = ctx.screen_rect();
    let narrow = scr.width() < 760.0;

    // money (bumps when it goes up)
    let k = 1.0 - game.money_bump / 0.3;
    let bump = if game.money_bump > 0.0 { 1.0 + 0.18 * if k < 0.4 { k / 0.4 } else { (1.0 - k) / 0.6 } } else { 1.0 };
    let txt = format!("${}", fmt_money(game.shown_money.round() as i64));
    let fs = 26.0 * bump;
    let ts = text_size(ctx, &txt, disp(fs));
    let r = Rect::from_min_size(pos2(16.0, 14.0 + 21.0 * (1.0 - bump)), vec2(ts.x + 28.0, 26.0 * bump + 16.0));
    panel(&p, r, 10.0, PANEL, 1.0);
    bold_text(&p, pos2(r.left() + 14.0, r.center().y), Align2::LEFT_CENTER, &txt, disp(fs), GOLD);

    // mode pill
    let mode = if game.sandbox { "Sandbox: all tools" } else { "Heist mode" };
    let ts = text_size(ctx, mode, body(13.0));
    let r = Rect::from_min_size(pos2(scr.right() - 16.0 - ts.x - 24.0, 18.0), vec2(ts.x + 24.0, 13.0 * 1.5 + 12.0));
    panel(&p, r, r.height() / 2.0, PANEL, 1.0);
    p.text(r.center(), Align2::CENTER_CENTER, mode, body(13.0), DIM);

    // crosshair
    let c = scr.center();
    match game.cross {
        Cross::Grab => {
            p.circle_stroke(c, 9.0 * 1.3, Stroke::new(2.0f32, GOLD));
        }
        _ => {
            let (rot, sc, col) = match game.cross {
                Cross::Hit => (std::f32::consts::FRAC_PI_4, 1.4, Color32::WHITE),
                Cross::Bad => (0.0, 1.0, BAD),
                _ => (0.0, 1.0, Color32::WHITE),
            };
            let (s, co) = rot.sin_cos();
            let rp = |x: f32, y: f32| c + vec2((x * co - y * s) * sc, (x * s + y * co) * sc);
            for (w, col) in [(3.5, Color32::from_black_alpha(110)), (2.0, col)] {
                p.line_segment([rp(0.0, -7.0), rp(0.0, 7.0)], Stroke::new(w * sc.min(1.2), col));
                p.line_segment([rp(-7.0, 0.0), rp(7.0, 0.0)], Stroke::new(w * sc.min(1.2), col));
            }
        }
    }

    // look text
    if !game.look_text.is_empty() && game.playing {
        let ts = text_size(ctx, &game.look_text, body(14.0));
        let r = Rect::from_center_size(pos2(c.x, c.y + 22.0 + (14.0 * 1.5 + 8.0) / 2.0), vec2(ts.x + 20.0, 14.0 * 1.5 + 8.0));
        p.rect_filled(r, Rounding::same(8.0), Color32::from_rgba_unmultiplied(10, 14, 18, 153));
        p.text(r.center(), Align2::CENTER_CENTER, &game.look_text, body(14.0), INK);
    }

    // hint (fades in/out over .25 s)
    let a = if game.hint_t > 0.0 { ((2.2 - game.hint_t) / 0.25).min(1.0) } else { (1.0 + game.hint_t / 0.25).max(0.0) };
    if a > 0.0 && !game.hint.is_empty() {
        let col = match game.hint_kind {
            HintKind::Bad => BAD,
            HintKind::Good => GOLD,
            HintKind::Plain => INK,
        };
        let ts = text_size(ctx, &game.hint, semi(15.0));
        let h = 15.0 * 1.5 + 16.0;
        let r = Rect::from_min_size(pos2(c.x - (ts.x + 28.0) / 2.0, scr.bottom() - 118.0 - h), vec2(ts.x + 28.0, h));
        panel(&p, r, 10.0, PANEL, a);
        p.text(r.center(), Align2::CENTER_CENTER, &game.hint, semi(15.0), alpha(col, a));
    }

    // tool bar (names wrap at spaces like the HTML slots; all slots share the tallest height)
    let n = TOOLS.len();
    let sw = if narrow { ((scr.width() - 32.0 - 6.0 * (n - 1) as f32) / n as f32).min(104.0) } else { 104.0 };
    let pad = if narrow { 6.0 } else { 9.0 };
    let wrap = |name: &str| -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        for w in name.split(' ') {
            let width = if lines.len() <= 1 { sw - 2.0 * pad - 12.0 } else { sw - 2.0 * pad };
            match lines.last_mut() {
                Some(l) if text_size(ctx, &format!("{l} {w}"), disp(13.0)).x <= width => {
                    l.push(' ');
                    l.push_str(w);
                }
                _ => lines.push(w.to_string()),
            }
        }
        lines
    };
    let names: Vec<Vec<String>> = TOOLS.iter().map(|t| wrap(t.name)).collect();
    let nl = names.iter().map(|l| l.len()).max().unwrap_or(1) as f32;
    let sh = 16.0 + 2.0 + nl * 13.0 * 1.2 + if narrow { 0.0 } else { 12.0 * 1.5 };
    let total = sw * n as f32 + 6.0 * (n - 1) as f32;
    let x0 = c.x - total / 2.0;
    let y0 = scr.bottom() - 16.0 - sh;
    for (i, t) in TOOLS.iter().enumerate() {
        let r = Rect::from_min_size(pos2(x0 + i as f32 * (sw + 6.0), y0), vec2(sw, sh));
        let owned = game.owned[i];
        let a = if owned { 1.0 } else { 0.45 };
        let sel = i == game.cur;
        p.rect(r, Rounding::same(10.0), alpha(PANEL, a), Stroke::new(if sel { 2.0f32 } else { 1.0 }, if sel { alpha(GOLD, a) } else { alpha(LINE, a) }));
        p.text(pos2(r.right() - pad, r.top() + 9.0), Align2::RIGHT_TOP, format!("{}", i + 1), body(12.0), alpha(DIM, a));
        for (k, line) in names[i].iter().enumerate() {
            let mut nsz = 13.0;
            let lw = if k == 0 { sw - 2.0 * pad - 12.0 } else { sw - 2.0 * pad };
            while text_size(ctx, line, disp(nsz)).x > lw && nsz > 9.0 {
                nsz -= 0.5;
            }
            bold_text(&p, pos2(r.left() + pad, r.top() + 9.0 + k as f32 * 13.0 * 1.2), Align2::LEFT_TOP, line, disp(nsz), alpha(INK, a));
        }
        if !narrow {
            let sub = if owned {
                match t.kind {
                    Kind::Beam | Kind::Spray => "hold".to_string(),
                    Kind::Throw => "throw".to_string(),
                    Kind::Place => "plant".to_string(),
                    Kind::Gun => format!("{} rounds", if game.ammo_ap { "AP" } else { "FMJ" }),
                    Kind::Melee => "swing".to_string(),
                }
            } else {
                format!("${}", fmt_money(t.price))
            };
            p.text(pos2(r.left() + pad, r.top() + 9.0 + names[i].len() as f32 * 13.0 * 1.2 + 1.0), Align2::LEFT_TOP, sub, body(12.0), alpha(DIM, a));
        }
    }

    // key help
    if !narrow {
        let lines = ["Right mouse grab · left click throw", "E grab loot · B tool shop", "1–8 or wheel switch tool · R ammo · C crouch · hold V pour water · Esc pause"];
        // sit beside the tool bar when there is room, else above it
        let tw = lines.iter().map(|l| text_size(ctx, l, body(12.0)).x).fold(0.0, f32::max);
        let yb = if x0 + total + 16.0 < scr.right() - 16.0 - tw { scr.bottom() - 18.0 } else { y0 - 10.0 };
        for (k, l) in lines.iter().rev().enumerate() {
            p.text(pos2(scr.right() - 16.0, yb - k as f32 * 19.2), Align2::RIGHT_BOTTOM, *l, body(12.0), DIM);
        }
    }

    // "+$" pop-ups: rise 70 px and fade over 1.2 s (ease-out)
    let fg = p.clone();
    for pop in &game.pops {
        let k = (pop.t / 1.2).min(1.0);
        let e = 1.0 - (1.0 - k) * (1.0 - k);
        let pos = pos2(c.x, scr.height() * 0.42 - 70.0 * e);
        let a = 1.0 - e;
        fg.text(pos + vec2(0.0, 2.0), Align2::CENTER_TOP, &pop.text, disp(30.0), alpha(Color32::from_black_alpha(160), a));
        bold_text(&fg, pos, Align2::CENTER_TOP, &pop.text, disp(30.0), alpha(GOLD, a));
    }
}

// ---------------- menus ----------------
fn dim_screen(ctx: &egui::Context) {
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::new("dim")));
    p.rect_filled(ctx.screen_rect(), Rounding::ZERO, Color32::from_rgba_unmultiplied(8, 12, 16, 150));
}

fn card<R>(ctx: &egui::Context, id: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let scr = ctx.screen_rect();
    let w = (scr.width() - 32.0).min(560.0);
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(Color32::from_rgb(0x17, 0x20, 0x28))
                .stroke(Stroke::new(1.0f32, Color32::from_rgba_unmultiplied(255, 255, 255, 31)))
                .rounding(Rounding::same(16.0))
                .inner_margin(egui::Margin::same(28.0))
                .shadow(egui::Shadow { offset: vec2(0.0, 20.0), blur: 60.0, spread: 0.0, color: Color32::from_black_alpha(128) })
                .show(ui, |ui| {
                    ui.set_width(w - 56.0);
                    ui.set_max_height(scr.height() - 32.0 - 56.0);
                    add(ui)
                })
                .inner
        })
        .inner
}

fn big_button(ui: &mut egui::Ui, text: &str, primary: bool, enabled: bool) -> bool {
    let font = disp(16.0);
    let ts = text_size(ui.ctx(), text, font.clone());
    let size = vec2(ts.x + 36.0, 44.0);
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let a = if enabled { 1.0 } else { 0.4 };
    let hover = enabled && resp.hovered();
    let (fill, fg, stroke) = if primary {
        (if hover { Color32::from_rgb(0xff, 0xd0, 0x60) } else { GOLD }, Color32::from_rgb(0x1a, 0x14, 0x05), Stroke::NONE)
    } else {
        (if hover { Color32::from_rgb(0x34, 0x44, 0x51) } else { KBD_BG }, INK, Stroke::new(1.0f32, KBD_LINE))
    };
    let p = ui.painter();
    p.rect(rect, Rounding::same(10.0), alpha(fill, a), alpha_stroke(stroke, a));
    bold_text(p, rect.center(), Align2::CENTER_CENTER, text, font, alpha(fg, a));
    if hover {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    enabled && resp.clicked()
}
fn alpha_stroke(s: Stroke, a: f32) -> Stroke {
    Stroke::new(s.width, alpha(s.color, a))
}

/// A line of body text with inline key caps: segments alternate text / `[key]`.
fn key_line(ui: &mut egui::Ui, segs: &[(bool, &str)]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (kbd, s) in segs {
            if *kbd {
                kbd_chip(ui, s);
            } else {
                ui.label(RichText::new(*s).font(body(14.0)).color(INK));
            }
        }
    });
}
fn kbd_chip(ui: &mut egui::Ui, s: &str) {
    let font = semi(12.0);
    let ts = text_size(ui.ctx(), s, font.clone());
    let (r, _) = ui.allocate_exact_size(vec2(ts.x + 14.0, 20.0), Sense::hover());
    ui.painter().rect(r, Rounding::same(5.0), KBD_BG, Stroke::new(1.0f32, KBD_LINE));
    ui.painter().text(r.center(), Align2::CENTER_CENTER, s, font, Color32::WHITE);
}

fn start_card(ctx: &egui::Context, game: &Game, actions: &mut Vec<Action>) {
    dim_screen(ctx);
    let paused = game.started;
    card(ctx, "start", |ui| {
        let title = game.paused_title.clone().unwrap_or_else(|| "Vault Toy".into());
        ui.label(RichText::new(title).font(disp(40.0)).color(INK).strong());
        ui.add_space(8.0);
        let text = if paused {
            "Your heist is waiting."
        } else {
            "A test room for a voxel heist game. Each building uses a stronger material than the last. Break in, grab the loot, buy a tougher tool, then crack the bank vault in the middle."
        };
        ui.label(RichText::new(text).font(body(15.0)).color(Color32::from_rgb(0xcd, 0xd8, 0xe0)));
        ui.add_space(14.0);
        let rows: [(&str, &[(bool, &str)]); 6] = [
            ("WASD", &[(false, "Move ·"), (true, "Shift"), (false, "sprint ·"), (true, "Space"), (false, "jump · hold"), (true, "C"), (false, "to crouch")]),
            ("Mouse", &[(false, "Aim · click (or hold) to use the tool")]),
            ("Right mouse", &[(false, "Hold to grab a loose piece. Swing the mouse and let go to flick it, or left click to throw")]),
            ("E", &[(false, "Grab the loot you are looking at")]),
            ("B", &[(false, "Tool shop")]),
            ("1–8", &[(false, "Switch tool (mouse wheel works too) ·"), (true, "R"), (false, "switch rifle ammo")]),
        ];
        for (k, segs) in rows {
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(92.0, 20.0), Sense::hover());
                let font = semi(12.0);
                let ts = text_size(ui.ctx(), k, font.clone());
                let chip = Rect::from_min_size(r.min, vec2(ts.x + 14.0, 20.0));
                ui.painter().rect(chip, Rounding::same(5.0), KBD_BG, Stroke::new(1.0f32, KBD_LINE));
                ui.painter().text(chip.center(), Align2::CENTER_CENTER, k, font, Color32::WHITE);
                ui.vertical(|ui| key_line(ui, segs));
            });
            ui.add_space(2.0);
        }
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            if big_button(ui, if paused { "Resume" } else { "Start heist" }, true, true) {
                actions.push(Action::Start { sandbox: false });
            }
            if !paused && big_button(ui, "Sandbox: all tools", false, true) {
                actions.push(Action::Start { sandbox: true });
            }
        });
        if !paused {
            ui.add_space(14.0);
            ui.label(RichText::new("Desktop build · Esc pauses and frees the mouse.").font(body(13.0)).color(DIM));
        }
    });
}

fn shop(ctx: &egui::Context, game: &mut Game, actions: &mut Vec<Action>) {
    dim_screen(ctx);
    card(ctx, "shop", |ui| {
        ui.label(RichText::new("Tool shop").font(disp(30.0)).color(INK));
        ui.add_space(4.0);
        ui.label(RichText::new(format!("${}", fmt_money(game.money))).font(disp(22.0)).color(GOLD));
        ui.add_space(6.0);
        let mut buy: Option<usize> = None;
        let avail = ui.available_height() - 80.0;
        egui::ScrollArea::vertical().max_height(avail.max(120.0)).auto_shrink([false, true]).show(ui, |ui| {
            let mut row = |ui: &mut egui::Ui, name: &str, desc: &str, owned: bool, price: i64, idx: usize| {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0f32, Color32::from_rgba_unmultiplied(255, 255, 255, 31)));
                ui.add_space(10.0);
                let bw = 140.0;
                ui.horizontal(|ui| {
                    let w = ui.available_width() - bw - 14.0;
                    ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(w);
                        ui.label(RichText::new(name).font(disp(17.0)).color(INK));
                        ui.label(RichText::new(desc).font(body(13.0)).color(DIM));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if owned {
                            ui.label(RichText::new("Owned").font(semi(15.0)).color(GOLD));
                        } else if big_button(ui, &format!("Buy ${}", fmt_money(price)), true, game.money >= price) {
                            buy = Some(idx);
                        }
                    });
                });
                ui.add_space(10.0);
            };
            for (i, t) in TOOLS.iter().enumerate() {
                row(ui, t.name, t.desc, game.owned[i], t.price, i);
            }
            row(ui, "AP rounds", "Armor-piercing ammo for the rifle. Holes steel plate and armor plate. Press R to switch.", game.ap_owned, AP_PRICE, AP_SHOP);
        });
        if let Some(i) = buy {
            game.buy(i);
        }
        ui.add_space(16.0);
        if big_button(ui, "Back to the job", true, true) {
            actions.push(Action::CloseShop);
        }
    });
}

/// Draws egui output onto a target view (after the 3D scene).
pub struct EguiPainter {
    renderer: egui_wgpu::Renderer,
}

impl EguiPainter {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        EguiPainter { renderer: egui_wgpu::Renderer::new(device, format, None, 1, false) }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        ctx: &egui::Context,
        out: egui::FullOutput,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        let ppp = out.pixels_per_point;
        let jobs = ctx.tessellate(out.shapes, ppp);
        for (id, delta) in &out.textures_delta.set {
            self.renderer.update_texture(device, queue, *id, delta);
        }
        let desc = egui_wgpu::ScreenDescriptor { size_in_pixels: [size.0, size.1], pixels_per_point: ppp };
        let extra = self.renderer.update_buffers(device, queue, enc, &jobs, &desc);
        if !extra.is_empty() {
            queue.submit(extra);
        }
        {
            let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            let mut pass = pass.forget_lifetime();
            self.renderer.render(&mut pass, &jobs, &desc);
        }
        for id in &out.textures_delta.free {
            self.renderer.free_texture(id);
        }
    }
}
