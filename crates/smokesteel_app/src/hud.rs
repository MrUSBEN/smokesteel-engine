//! The prototype's HTML HUD and menus redrawn with egui: money, mode pill, crosshair, look text, hint, tool bar,
//! key help, "+$" pop-ups, exhibit labels in the world, the start/pause card and the tool shop.
//! Fonts come from Windows (Bahnschrift for display text, Segoe UI for body), falling back to egui's own.

use egui::{pos2, vec2, Align, Align2, Color32, FontFamily, FontId, Layout, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2};
use glam::{Mat4, Vec4};
use smokesteel_core::game::{fmt_money, Cross, HintKind};
use smokesteel_core::math::v3;
use smokesteel_core::interact::{Stack, Use, BAG, BAR, ITEMS};
use smokesteel_core::tools::{Kind, AP_PRICE, AP_SHOP, TOOLS};
use smokesteel_core::world::VS;
use smokesteel_core::Game;

use crate::settings::{Settings, PRESETS, PRESET_ORDER};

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
    /// Start the big-world "Outskirts" sandbox.
    Outskirts,
    CloseShop,
    /// The settings were edited (apply and save them).
    Settings,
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
    pub settings: Settings,
    /// The settings card is showing (in place of the pause card).
    pub settings_open: bool,
}

impl Hud {
    pub fn new() -> Self {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        Hud { ctx, settings: Settings::default(), settings_open: false }
    }

    /// Lay out one frame of HUD/menus. `vp` is the camera view-projection (for world labels), `px` the window size
    /// in physical pixels. Returns the menu actions clicked this frame.
    pub fn run(&mut self, raw: egui::RawInput, game: &mut Game, vp: Mat4, px: (u32, u32), show_hud: bool, extra: &mut dyn FnMut(&egui::Context, &mut Game)) -> (egui::FullOutput, Vec<Action>) {
        let mut actions = Vec::new();
        let out = self.ctx.clone().run(raw, |ctx| {
            if show_hud {
                labels(ctx, game, vp, px);
                hud(ctx, game);
            }
            if game.shop_open {
                shop(ctx, game, &mut actions);
            } else if game.inv_open {
                inventory(ctx, game);
            } else if !game.playing && self.settings_open {
                if settings_card(ctx, &mut self.settings, &mut actions) {
                    self.settings_open = false;
                }
            } else if !game.playing {
                if start_card(ctx, game, &mut actions) {
                    self.settings_open = true;
                }
            }
            extra(ctx, game);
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
        // fade out up close so a label never covers what it names (quantised: colour is part of the text cache key)
        let near = (((dist - 1.8) / 1.4).clamp(0.0, 1.0) * 8.0).round() / 8.0;
        if near <= 0.0 {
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
            Color32::from_rgba_unmultiplied(f(c.r(), sky.r()), f(c.g(), sky.g()), f(c.b(), sky.b()), (c.a() as f32 * near) as u8)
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

    // health: shown once hurt (a bar under the money), a red edge flash on a hit, and a notice while down
    let full = smokesteel_core::combat::PLAYER_HP;
    if game.pl_hp < full || game.pl_down > 0.0 {
        let hr = Rect::from_min_size(pos2(16.0, r.bottom() + 8.0), vec2(150.0, 10.0));
        panel(&p, hr.expand(3.0), 5.0, PANEL, 1.0);
        let k = (game.pl_hp / full).clamp(0.0, 1.0);
        let col = if k > 0.5 { Color32::from_rgb(120, 200, 110) } else if k > 0.25 { Color32::from_rgb(230, 180, 60) } else { Color32::from_rgb(230, 70, 60) };
        p.rect_filled(Rect::from_min_size(hr.min, vec2(hr.width() * k, hr.height())), 4.0, col);
    }
    if game.pl_hurt_t < 0.35 {
        let a = ((0.35 - game.pl_hurt_t) / 0.35 * 120.0) as u8;
        let red = Color32::from_rgba_unmultiplied(200, 20, 20, a);
        let w = 70.0;
        p.rect_filled(Rect::from_min_size(scr.min, vec2(scr.width(), w * 0.6)), 0.0, red);
        p.rect_filled(Rect::from_min_size(pos2(scr.left(), scr.bottom() - w * 0.6), vec2(scr.width(), w * 0.6)), 0.0, red);
        p.rect_filled(Rect::from_min_size(scr.min, vec2(w * 0.6, scr.height())), 0.0, red);
        p.rect_filled(Rect::from_min_size(pos2(scr.right() - w * 0.6, scr.top()), vec2(w * 0.6, scr.height())), 0.0, red);
    }
    if game.pl_down > 0.0 {
        p.rect_filled(scr, 0.0, Color32::from_rgba_unmultiplied(40, 0, 0, 120));
        bold_text(&p, scr.center() - vec2(0.0, 60.0), Align2::CENTER_CENTER, "You are down", disp(30.0), Color32::from_rgb(240, 200, 190));
    }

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

    // quick bar: ten slots of the inventory (keys 1-9, 0), each with its item's icon
    let (sw, gap) = if narrow { (((scr.width() - 32.0 - 5.0 * 9.0) / 10.0).min(58.0), 5.0) } else { (58.0, 6.0) };
    let total = sw * BAR as f32 + gap * (BAR - 1) as f32;
    let x0 = c.x - total / 2.0;
    let y0 = scr.bottom() - 16.0 - sw;
    for i in 0..BAR {
        let r = Rect::from_min_size(pos2(x0 + i as f32 * (sw + gap), y0), vec2(sw, sw));
        slot(&p, r, game.inv.slots[i], i == game.inv.sel, Some((i + 1) % 10), 1.0);
    }
    // what the selected slot holds, above the bar
    if let Some(st) = game.inv.selected() {
        let def = &ITEMS[st.item as usize];
        let sub = match def.use_ {
            Use::Tool(t) => match TOOLS[t].kind {
                Kind::Beam | Kind::Spray => "hold".to_string(),
                Kind::Slicer => { let n = game.slicers.iter().filter(|s| s.stuck.is_none()).count(); if n == 0 { "click: fire".to_string() } else { format!("{n} in flight") } }
                Kind::Cut => if game.cut.at_depth { "at full depth".to_string() } else { "hold: cut".to_string() },
                Kind::Throw => "throw".to_string(),
                Kind::Place => "plant".to_string(),
                Kind::Gun => format!("{} rounds", if game.ammo_ap { "AP" } else { "FMJ" }),
                Kind::Melee => "swing".to_string(),
                Kind::Spawn | Kind::Remove | Kind::Build => String::new(),
                Kind::Call => if game.calls.is_empty() { "click: call in".to_string() } else { format!("{} running", game.calls.len()) },
                Kind::Launcher => if game.rockets.is_empty() { "click: launch".to_string() } else { format!("{} in flight", game.rockets.len()) },
            },
            Use::Key(_) => "opens a lock: E on it".to_string(),
            Use::Stuff => format!("×{}", game.inv.count(st.item)),
        };
        // sandbox tools: the radial-menu choice (Q)
        let sub = match def.use_ {
            Use::Tool(t) if !game.option_name(t).is_empty() => {
                let o = game.option_name(t);
                if sub.is_empty() { format!("{o} · Q") } else { format!("{sub} {o} · Q") }
            }
            _ => sub,
        };
        let y = y0 - 8.0;
        // a tool put away: bare hands
        let (name, sub) = if game.holstered && matches!(def.use_, Use::Tool(_)) { ("Bare hands", format!("punch · grab & throw · H takes out the {}", def.name.to_lowercase())) } else { (def.name, sub) };
        let nw = text_size(ctx, name, disp(15.0)).x;
        let sw2 = text_size(ctx, &sub, body(12.0)).x;
        let r = Rect::from_center_size(pos2(c.x, y - 13.0), vec2(nw + sw2 + 40.0, 26.0));
        panel(&p, r, 13.0, PANEL, 0.9);
        bold_text(&p, pos2(r.left() + 14.0, r.center().y), Align2::LEFT_CENTER, name, disp(15.0), INK);
        p.text(pos2(r.right() - 14.0, r.center().y), Align2::RIGHT_CENTER, sub, body(12.0), DIM);
    }

    if let Some(rm) = game.radial {
        radial(&p, ctx, game, &rm);
    }

    // key help
    if !narrow {
        let lines = ["Right mouse grab (let go: set down) · while holding, hold left click and release to throw · E use / pick up / loot · H holster (bare hands: punch)", "Tab inventory · T tool shop · B build mode · E jeep · F flashlight · hold right mouse or Q tool options", "1–0 or wheel quick bar · R ammo / light colour · C crouch · hold V pour water · N fly (wheel: speed) · Esc pause"];
        // sit beside the quick bar when there is room, else above it
        let tw = lines.iter().map(|l| text_size(ctx, l, body(12.0)).x).fold(0.0, f32::max);
        let yb = if x0 + total + 16.0 < scr.right() - 16.0 - tw { scr.bottom() - 18.0 } else { y0 - 48.0 };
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

// ---------------- items: icons, slots, inventory ----------------

/// Draw an item's model boxes into `r` as a small 3/4 view: faces turned to the viewer, far ones first.
pub fn icon(p: &egui::Painter, r: Rect, item: u16, a: f32) {
    use glam::{Quat, Vec3};
    if let smokesteel_core::interact::Use::Tool(t) = ITEMS[item as usize].use_ {
        // tools: a picture of the real model, made once
        type Pics = std::sync::Arc<Vec<egui::TextureHandle>>;
        let id = egui::Id::new("tool icons");
        let pics = p.ctx().data(|d| d.get_temp::<Pics>(id)).unwrap_or_else(|| {
            let v: Pics = std::sync::Arc::new(crate::toolmodels::build(false).iter().map(|m| p.ctx().load_texture("tool", crate::toolmodels::icon(m), egui::TextureOptions::LINEAR)).collect());
            p.ctx().data_mut(|d| d.insert_temp(id, v.clone()));
            v
        });
        let r = r.shrink(r.width() * 0.1);
        let r = Rect::from_center_size(r.center(), egui::Vec2::splat(r.width().min(r.height())));
        p.image(pics[t as usize].id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), alpha(Color32::WHITE, a));
        return;
    }
    let model = ITEMS[item as usize].model;
    // the long (x) axis runs up to the right
    let rot = Quat::from_rotation_z(0.62) * Quat::from_rotation_x(0.55) * Quat::from_rotation_y(-0.5);
    let light = Vec3::new(-0.4, 0.8, 0.45).normalize();
    let mut faces: Vec<(f32, [Vec3; 4], Color32)> = Vec::new();
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for b in model {
        let (l, h) = (Vec3::from(b.lo), Vec3::from(b.hi));
        let corner = |i: usize| rot * Vec3::new(if i & 1 != 0 { h.x } else { l.x }, if i & 2 != 0 { h.y } else { l.y }, if i & 4 != 0 { h.z } else { l.z });
        // faces as corner indices (counter-clockwise from outside) with their normals
        const F: [([usize; 4], [f32; 3]); 6] = [
            ([1, 3, 7, 5], [1.0, 0.0, 0.0]),
            ([0, 4, 6, 2], [-1.0, 0.0, 0.0]),
            ([2, 6, 7, 3], [0.0, 1.0, 0.0]),
            ([0, 1, 5, 4], [0.0, -1.0, 0.0]),
            ([4, 5, 7, 6], [0.0, 0.0, 1.0]),
            ([0, 2, 3, 1], [0.0, 0.0, -1.0]),
        ];
        let base = crate::render::hex(b.col);
        for (idx, n) in F {
            let n = rot * Vec3::from(n);
            let pts = idx.map(corner);
            for q in pts {
                lo = lo.min(q);
                hi = hi.max(q);
            }
            if n.z <= 0.0 {
                continue;
            }
            let k = (0.5 + 0.55 * n.dot(light).max(0.0)) * (1.0 + b.emit * 0.8);
            let col = Color32::from_rgb(
                ((base[0] * k).min(1.0) * 255.0) as u8,
                ((base[1] * k).min(1.0) * 255.0) as u8,
                ((base[2] * k).min(1.0) * 255.0) as u8,
            );
            let depth = pts.iter().map(|q| q.z).sum::<f32>() / 4.0;
            faces.push((depth, pts, col));
        }
    }
    if faces.is_empty() {
        return;
    }
    faces.sort_by(|x, y| x.0.total_cmp(&y.0));
    let inner = r.shrink(r.width() * 0.16);
    let ext = (hi - lo).truncate().max(glam::Vec2::splat(1e-3));
    let s = (inner.width() / ext.x).min(inner.height() / ext.y);
    let mid = (lo + hi) * 0.5;
    let to = |q: Vec3| pos2(inner.center().x + (q.x - mid.x) * s, inner.center().y - (q.y - mid.y) * s);
    for (_, pts, col) in faces {
        let edge = Stroke::new(0.6f32, alpha(Color32::from_black_alpha(90), a));
        p.add(egui::Shape::convex_polygon(pts.iter().map(|&q| to(q)).collect(), alpha(col, a), edge));
    }
}

/// One inventory slot: frame, icon, stack count and (bar slots) its key.
fn slot(p: &egui::Painter, r: Rect, st: Option<Stack>, sel: bool, key: Option<usize>, a: f32) {
    p.rect(r, Rounding::same(9.0), alpha(PANEL, a), Stroke::new(if sel { 2.0f32 } else { 1.0 }, if sel { alpha(GOLD, a) } else { alpha(LINE, a) }));
    if let Some(k) = key {
        p.text(pos2(r.left() + 6.0, r.top() + 4.0), Align2::LEFT_TOP, format!("{k}"), body(11.0), alpha(DIM, a));
    }
    if let Some(st) = st {
        icon(p, r, st.item, a);
        if st.n > 1 {
            p.text(pos2(r.right() - 6.0, r.bottom() - 4.0), Align2::RIGHT_BOTTOM, format!("{}", st.n), semi(12.0), alpha(INK, a));
        }
    }
}

/// The radial menu (hold right mouse or Q): the held tool's options in a ring, the one the mouse points at lit.
fn radial(p: &egui::Painter, ctx: &egui::Context, game: &Game, rm: &smokesteel_core::sandbox::Radial) {
    use smokesteel_core::sandbox::{radial_colors, radial_options};
    let opts = radial_options(rm.tool);
    let cols = radial_colors(rm.tool, game.light_col);
    let n = opts.len().max(1);
    let c = ctx.screen_rect().center();
    let rad = 150.0f32.max(n as f32 * 18.0);
    p.circle_filled(c, rad + 70.0, Color32::from_rgba_premultiplied(6, 9, 12, 150));
    p.circle_filled(c, 46.0, PANEL);
    bold_text(p, c, Align2::CENTER_CENTER, TOOLS[rm.tool].name, semi(14.0), INK);
    for (k, name) in opts.iter().enumerate() {
        let a = k as f32 / n as f32 * std::f32::consts::TAU;
        let q = c + vec2(a.sin(), -a.cos()) * rad;
        let sel = rm.pick == Some(k);
        let w = text_size(ctx, name, semi(14.0)).x + 44.0;
        let r = Rect::from_center_size(q, vec2(w, 32.0));
        panel(p, r, 16.0, if sel { Color32::from_rgb(0x2c, 0x4a, 0x5e) } else { PANEL }, 1.0);
        if sel {
            p.rect_stroke(r, 16.0, egui::Stroke::new(2.0_f32, GOLD));
        }
        let h = cols.get(k).copied().unwrap_or(0xffffff);
        p.circle_filled(pos2(r.left() + 16.0, q.y), 7.0, Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8));
        p.text(pos2(r.left() + 30.0, q.y), Align2::LEFT_CENTER, name, semi(14.0), if sel { GOLD } else { INK });
    }
    // where the mouse points
    p.line_segment([c, c + vec2(rm.x, rm.y) * 0.4], egui::Stroke::new(2.0_f32, GOLD));
}

/// Tab inventory: the bag above the quick bar. Drag an item onto another slot to move or swap it; click a bar
/// slot to hold it.
fn inventory(ctx: &egui::Context, game: &mut Game) {
    dim_screen(ctx);
    let scr = ctx.screen_rect();
    let (cols, s, gap) = (10usize, 62.0f32, 8.0f32);
    let w = cols as f32 * s + (cols - 1) as f32 * gap;
    let rows = BAG / cols;
    let h = 44.0 + rows as f32 * (s + gap) + 30.0 + s + 40.0;
    let card = Rect::from_center_size(scr.center(), vec2(w + 48.0, h + 24.0));
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("inv")));
    panel(&p, card, 14.0, PANEL, 1.0);
    bold_text(&p, pos2(card.left() + 24.0, card.top() + 20.0), Align2::LEFT_TOP, "Inventory", disp(22.0), INK);
    p.text(pos2(card.right() - 24.0, card.top() + 26.0), Align2::RIGHT_TOP, "drag to move · click a bar slot to hold · Tab close", body(12.0), DIM);
    let x0 = card.left() + 24.0;
    let bag_y = card.top() + 64.0;
    let bar_y = bag_y + rows as f32 * (s + gap) + 30.0;
    p.text(pos2(x0, bar_y - 20.0), Align2::LEFT_TOP, "Quick bar", semi(13.0), DIM);
    let rect_of = |k: usize| -> Rect {
        if k < BAR {
            Rect::from_min_size(pos2(x0 + k as f32 * (s + gap), bar_y), vec2(s, s))
        } else {
            let j = k - BAR;
            Rect::from_min_size(pos2(x0 + (j % cols) as f32 * (s + gap), bag_y + (j / cols) as f32 * (s + gap)), vec2(s, s))
        }
    };
    let drag_id = egui::Id::new("inv drag");
    let dragging: Option<usize> = ctx.data(|d| d.get_temp(drag_id));
    let mut hovered = None;
    let mut drop_to = None;
    let pointer = ctx.pointer_latest_pos();
    egui::Area::new(egui::Id::new("inv area")).order(egui::Order::Foreground).fixed_pos(card.min).show(ctx, |ui| {
        for k in 0..BAR + BAG {
            let r = rect_of(k);
            let resp = ui.interact(r, egui::Id::new(("inv slot", k)), Sense::click_and_drag());
            let st = game.inv.slots[k];
            let lifted = dragging == Some(k);
            slot(&p, r, if lifted { None } else { st }, k < BAR && k == game.inv.sel, (k < BAR).then_some((k + 1) % 10), 1.0);
            if resp.hovered() || pointer.is_some_and(|q| r.contains(q)) {
                hovered = Some(k);
                if dragging.is_some() {
                    p.rect_stroke(r, Rounding::same(9.0), Stroke::new(2.0f32, alpha(GOLD, 0.6)));
                }
            }
            if resp.drag_started() && st.is_some() {
                ctx.data_mut(|d| d.insert_temp(drag_id, k));
            }
            if resp.clicked() && k < BAR {
                game.select_slot(k);
            }
        }
        if dragging.is_some() && ctx.input(|i| i.pointer.any_released()) {
            drop_to = hovered;
        }
    });
    if let Some(src) = dragging {
        if let Some(dst) = drop_to {
            if dst != src {
                game.inv_move(src, dst);
            }
        }
        if ctx.input(|i| i.pointer.any_released()) || !ctx.input(|i| i.pointer.any_down()) {
            ctx.data_mut(|d| d.remove::<usize>(drag_id));
        } else if let (Some(q), Some(st)) = (pointer, game.inv.slots[src]) {
            let top = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("inv held")));
            icon(&top, Rect::from_center_size(q, vec2(s, s)), st.item, 0.9);
        }
    } else if let Some(st) = hovered.and_then(|k| game.inv.slots[k]) {
        // what the hovered item is
        let def = &ITEMS[st.item as usize];
        let r = rect_of(hovered.unwrap());
        let tw = text_size(ctx, def.desc, body(12.0)).x.max(text_size(ctx, def.name, disp(14.0)).x);
        let tip = Rect::from_min_size(pos2(r.left(), r.top() - 52.0), vec2(tw + 20.0, 46.0));
        let top = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("inv tip")));
        panel(&top, tip, 8.0, Color32::from_rgb(16, 22, 28), 1.0);
        bold_text(&top, pos2(tip.left() + 10.0, tip.top() + 6.0), Align2::LEFT_TOP, def.name, disp(14.0), INK);
        top.text(pos2(tip.left() + 10.0, tip.top() + 26.0), Align2::LEFT_TOP, def.desc, body(12.0), DIM);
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

/// Returns true when Settings was clicked.
fn start_card(ctx: &egui::Context, game: &Game, actions: &mut Vec<Action>) -> bool {
    dim_screen(ctx);
    let paused = game.started;
    let mut open_settings = false;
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
        let rows: [(&str, &[(bool, &str)]); 7] = [
            ("WASD", &[(false, "Move ·"), (true, "Shift"), (false, "sprint ·"), (true, "Space"), (false, "jump · hold"), (true, "C"), (false, "to crouch")]),
            ("Mouse", &[(false, "Aim · click (or hold) to use the tool")]),
            ("Right mouse", &[(false, "Hold to grab a loose piece; let go to set it down. While holding: hold left click and release to throw (longer, harder)")]),
            ("E", &[(false, "Grab the loot you are looking at")]),
            ("T", &[(false, "Tool shop")]),
            ("B", &[(false, "Build mode")]),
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
            if !paused && big_button(ui, "Outskirts (big world)", false, true) {
                actions.push(Action::Outskirts);
            }
            if big_button(ui, "Settings", false, true) {
                open_settings = true;
            }
        });
        if !paused {
            ui.add_space(14.0);
            ui.label(RichText::new("Desktop build · Esc pauses and frees the mouse.").font(body(13.0)).color(DIM));
        }
    });
    open_settings
}

/// A row of choices; returns true when one was picked.
fn choice<T: PartialEq + Copy>(ui: &mut egui::Ui, label: &str, v: &mut T, opts: &[(T, &str)]) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(150.0, 26.0), Sense::hover());
        ui.painter().text(r.left_center(), Align2::LEFT_CENTER, label, body(14.0), INK);
        for (o, name) in opts {
            let on = *v == *o;
            let font = semi(13.0);
            let ts = text_size(ui.ctx(), name, font.clone());
            let (rect, resp) = ui.allocate_exact_size(vec2(ts.x + 20.0, 26.0), Sense::click());
            let hover = resp.hovered();
            let fill = if on { GOLD } else if hover { Color32::from_rgb(0x34, 0x44, 0x51) } else { KBD_BG };
            let fg = if on { Color32::from_rgb(0x1a, 0x14, 0x05) } else { INK };
            ui.painter().rect(rect, Rounding::same(6.0), fill, Stroke::new(1.0f32, if on { GOLD } else { KBD_LINE }));
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, name, font, fg);
            if resp.clicked() && !on {
                *v = *o;
                changed = true;
            }
        }
    });
    changed
}

fn slider(ui: &mut egui::Ui, label: &str, v: &mut f32, range: std::ops::RangeInclusive<f32>, fmt: impl Fn(f32) -> String) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(150.0, 26.0), Sense::hover());
        ui.painter().text(r.left_center(), Align2::LEFT_CENTER, label, body(14.0), INK);
        ui.spacing_mut().slider_width = 200.0;
        let resp = ui.add(egui::Slider::new(v, range).show_value(false));
        changed = resp.changed();
        ui.label(RichText::new(fmt(*v)).font(body(13.0)).color(DIM));
    });
    changed
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(title).font(disp(18.0)).color(GOLD));
    ui.add_space(4.0);
}

/// The settings card; returns true when it should close.
fn settings_card(ctx: &egui::Context, st: &mut Settings, actions: &mut Vec<Action>) -> bool {
    dim_screen(ctx);
    let mut close = false;
    let before = *st;
    card(ctx, "settings", |ui| {
        ui.label(RichText::new("Settings").font(disp(32.0)).color(INK).strong());
        let avail = ui.available_height() - 70.0;
        egui::ScrollArea::vertical().max_height(avail.max(160.0)).auto_shrink([false, true]).show(ui, |ui| {
            section(ui, "Graphics");
            let mut p = st.preset;
            if choice(ui, "Quality preset", &mut p, &PRESET_ORDER.map(|k| (k, PRESETS[k]))) {
                st.set_preset(p);
            }
            let names = crate::budget::SHARES.map(|s| format!("{:.0}%", s * 100.0));
            let mut opts = vec![(crate::budget::AUTO, "Auto")];
            opts.extend(crate::budget::SHARES.iter().zip(&names).map(|(&s, n)| (s, n.as_str())));
            choice(ui, "3D resolution", &mut st.render, &opts);
            choice(ui, "Sun shadows", &mut st.shadows, &[(false, "Off"), (true, "On")]);
            choice(ui, "Shadow detail", &mut st.shadow_res, &[(1024, "1K"), (2048, "2K"), (3072, "3K"), (4096, "4K")]);
            choice(ui, "Lamp shadows", &mut st.light_shadows, &[(false, "Off"), (true, "On")]);
            choice(ui, "Global light", &mut st.gi, &[(0, "Off"), (1, "Low"), (2, "High")]);
            choice(ui, "Reflections", &mut st.reflections, &[(0, "Soft only"), (1, "Low"), (2, "High")]);
            choice(ui, "Fog volumes", &mut st.fog, &[(0, "Low"), (1, "High")]);
            choice(ui, "Smoke detail", &mut st.smoke_half, &[(true, "Half res"), (false, "Full res")]);
            choice(ui, "Vsync", &mut st.vsync, &[(false, "Off"), (true, "On")]);
            section(ui, "Image");
            let mut bl = if st.bloom <= 0.0 { 0 } else if st.bloom < 0.045 { 1 } else if st.bloom < 0.075 { 2 } else { 3 };
            if choice(ui, "Bloom", &mut bl, &[(0, "Off"), (1, "Subtle"), (2, "Normal"), (3, "Strong")]) {
                st.bloom = [0.0, 0.03, 0.05, 0.1][bl];
            }
            choice(ui, "Eye adaptation", &mut st.auto_exposure, &[(false, "Off"), (true, "On")]);
            choice(ui, "Bright-view metering", &mut st.view_metering, &[(false, "Off"), (true, "On")]);
            choice(ui, "Vignette", &mut st.vignette, &[(false, "Off"), (true, "On")]);
            slider(ui, "Brightness", &mut st.brightness, 0.5..=2.0, |v| format!("{:.0}%", v * 100.0));
            slider(ui, "Field of view", &mut st.fov, 55.0..=100.0, |v| format!("{v:.0}°"));
            section(ui, "Sound");
            slider(ui, "Master volume", &mut st.vol_master, 0.0..=1.0, |v| format!("{:.0}%", v * 100.0));
            slider(ui, "Effects", &mut st.vol_effects, 0.0..=1.0, |v| format!("{:.0}%", v * 100.0));
            slider(ui, "Tool loops", &mut st.vol_tools, 0.0..=1.0, |v| format!("{:.0}%", v * 100.0));
            section(ui, "World");
            slider(ui, "World temperature", &mut st.world_temp, -40.0..=60.0, |v| format!("{v:.0} °C"));
            section(ui, "Controls");
            slider(ui, "Mouse sensitivity", &mut st.mouse, 0.2..=4.0, |v| format!("{v:.2}×"));
        });
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if big_button(ui, "Back", true, true) {
                close = true;
            }
            if big_button(ui, "Defaults", false, true) {
                let keep = (st.vol_master, st.vol_effects, st.vol_tools, st.mouse, st.world_temp);
                *st = Settings::default();
                (st.vol_master, st.vol_effects, st.vol_tools, st.mouse, st.world_temp) = keep;
            }
        });
    });
    // any change of a graphics option away from the preset's values: still labelled by the preset it came from
    if *st != before {
        actions.push(Action::Settings);
    }
    close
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
            for (i, t) in TOOLS.iter().enumerate().filter(|(_, t)| t.shop) {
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
