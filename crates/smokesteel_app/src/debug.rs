//! Debug tools: the performance overlay (F3) and the console (` or F1).
//! The overlay shows fps, frame-time stats and a frame-time graph, where every frame's time went (simulation by
//! system, re-meshing, smoke volume, command recording, swapchain wait, GPU passes) and the worst recent frame
//! broken down the same way, so a stutter can be traced to its cause.

use std::collections::VecDeque;

use egui::{pos2, vec2, Align2, Color32, FontId, Rect, RichText, Rounding, Stroke};
use smokesteel_core::game::Prof;

use crate::render::{RenderStats, GPU_SEGMENTS};

/// One frame's timings.
#[derive(Clone, Copy, Default)]
pub struct FrameStat {
    /// Wall time since the previous frame (ms).
    pub dt: f32,
    pub sim: Prof,
    pub r: RenderStats,
    /// Time from frame start to the end of present (ms): the work this frame actually did.
    pub work: f32,
    /// Time between the last frame's work and this one's start (ms): event handling, OS, driver.
    pub outside: f32,
    /// Sim ticks this frame ran (the systems above are the last tick's).
    pub ticks: u32,
}

/// Things to count, gathered by the app each frame.
#[derive(Clone, Default)]
pub struct Counts {
    pub water: usize,
    /// People (standing / down), blood drops in flight, blood decals.
    pub people: (usize, usize),
    pub drops: usize,
    pub decals: usize,
    pub smoke: usize,
    pub plumes: usize,
    pub bodies: usize,
    pub tris: u64,
    pub size: (u32, u32),
    pub vsync: bool,
    pub fps_cap: Option<f32>,
    pub timescale: f32,
    pub gpu: String,
    /// Big world: one line on the streaming window (origin, moves, what the last move cost), or empty.
    pub window: String,
    /// The detail governor's state (knobs, budgets, pools).
    pub gov: smokesteel_core::governor::Governor,
    /// Attention: what the far queues finished and what is fast-forwarded.
    pub att: smokesteel_core::attention::Resolved,
}

const HIST: usize = 600;

pub struct Debug {
    pub perf: bool,
    pub console: bool,
    hist: VecDeque<FrameStat>,
    input: String,
    log: Vec<(String, Color32)>,
    cmds: Vec<String>,
    cmd_i: usize,
    focus: bool,
}

impl Default for Debug {
    fn default() -> Self {
        Self::new()
    }
}

const DIM: Color32 = Color32::from_rgb(0x9a, 0xa8, 0xb4);
const INK: Color32 = Color32::from_rgb(0xe8, 0xee, 0xf2);
const GOOD: Color32 = Color32::from_rgb(0x7c, 0xd9, 0x8a);
const WARN: Color32 = Color32::from_rgb(0xf2, 0xc1, 0x4b);
const BAD: Color32 = Color32::from_rgb(0xff, 0x6b, 0x5b);
const BG: Color32 = Color32::from_rgba_premultiplied(10, 14, 18, 215);

fn mono(s: f32) -> FontId {
    FontId::monospace(s)
}
fn ms_col(ms: f32) -> Color32 {
    if ms < 17.5 {
        GOOD
    } else if ms < 34.0 {
        WARN
    } else {
        BAD
    }
}

impl Debug {
    pub fn new() -> Self {
        Debug {
            perf: false,
            console: false,
            hist: VecDeque::with_capacity(HIST),
            input: String::new(),
            log: vec![("Smokesteel console. Type help for commands.".into(), DIM)],
            cmds: Vec::new(),
            cmd_i: 0,
            focus: false,
        }
    }
    pub fn push(&mut self, f: FrameStat) {
        if self.hist.len() == HIST {
            self.hist.pop_front();
        }
        self.hist.push_back(f);
    }
    pub fn print(&mut self, s: impl Into<String>) {
        self.log.push((s.into(), INK));
    }
    pub fn error(&mut self, s: impl Into<String>) {
        self.log.push((s.into(), BAD));
    }
    pub fn clear(&mut self) {
        self.log.clear();
    }
    pub fn toggle_console(&mut self) {
        self.console = !self.console;
        self.focus = self.console;
    }

    /// Summary of the last `secs` seconds: (fps, avg, min, max, 1% low fps, spikes).
    fn summary(&self, secs: f32) -> (f32, f32, f32, f32, f32, usize) {
        let mut t = 0.0;
        let mut v: Vec<f32> = Vec::new();
        for f in self.hist.iter().rev() {
            if t > secs * 1000.0 {
                break;
            }
            t += f.dt;
            v.push(f.dt);
        }
        if v.is_empty() {
            return (0.0, 0.0, 0.0, 0.0, 0.0, 0);
        }
        let avg = v.iter().sum::<f32>() / v.len() as f32;
        let mn = v.iter().cloned().fold(f32::MAX, f32::min);
        let mx = v.iter().cloned().fold(0.0, f32::max);
        let mut s = v.clone();
        s.sort_by(|a, b| b.total_cmp(a));
        let k = (s.len() / 100).max(1);
        let low = s[..k].iter().sum::<f32>() / k as f32;
        let mut med = v.clone();
        med.sort_by(|a, b| a.total_cmp(b));
        let median = med[med.len() / 2];
        let spikes = v.iter().filter(|&&d| d > (median * 2.0).max(median + 8.0)).count();
        (1000.0 / avg, avg, mn, mx, 1000.0 / low, spikes)
    }

    /// A text report of the current performance (console `perf dump`).
    pub fn report(&self, c: &Counts) -> Vec<String> {
        let (fps, avg, mn, mx, low, sp) = self.summary(5.0);
        let mut out = vec![format!("last 5 s: {fps:.0} fps, frame avg {avg:.2} ms, min {mn:.2}, max {mx:.2}, 1% low {low:.0} fps, {sp} spikes")];
        if let Some(w) = self.worst(5.0) {
            out.push(format!("worst frame {:.1} ms: {}", w.dt, breakdown(&w)));
        }
        if let Some(f) = self.hist.back() {
            out.push(format!("now: {}", breakdown(f)));
        }
        out.push(format!(
            "water {} · smoke {} puffs/{} plumes · bodies {} · people {}/{} down · blood {} drops/{} decals · {} k tris · {}x{} · vsync {}",
            c.water,
            c.smoke,
            c.plumes,
            c.bodies,
            c.people.0 + c.people.1,
            c.people.1,
            c.drops,
            c.decals,
            c.tris / 1000,
            c.size.0,
            c.size.1,
            if c.vsync { "on" } else { "off" }
        ));
        out
    }

    fn worst(&self, secs: f32) -> Option<FrameStat> {
        let mut t = 0.0;
        let mut best: Option<FrameStat> = None;
        // skip the newest frame's dt if it is the very first one
        for f in self.hist.iter().rev() {
            if t > secs * 1000.0 {
                break;
            }
            t += f.dt;
            if best.map_or(true, |b| f.dt > b.dt) {
                best = Some(*f);
            }
        }
        best
    }

    /// Draw the overlay and console. Returns a command the user entered, if any.
    pub fn ui(&mut self, ctx: &egui::Context, c: &Counts) -> Option<String> {
        if self.perf {
            self.overlay(ctx, c);
        }
        if self.console {
            return self.console_ui(ctx);
        }
        None
    }

    fn overlay(&self, ctx: &egui::Context, c: &Counts) {
        let Some(last) = self.hist.back().copied() else { return };
        // the governor gets its own column beside the perf one (the perf column already fills short screens)
        egui::Area::new(egui::Id::new("governor"))
            .anchor(Align2::LEFT_TOP, vec2(372.0, 64.0))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::none().fill(BG).rounding(Rounding::same(8.0)).inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
                    ui.set_width(330.0);
                    ui.set_max_width(330.0);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    governor_panel(ui, &c.gov);
                    attention_rows(ui, &c.att);
                });
            });
        let (fps, avg, mn, mx, low, spikes) = self.summary(1.0);
        let (_, _, _, mx5, low5, spikes5) = self.summary(5.0);
        egui::Area::new(egui::Id::new("perf"))
            .anchor(Align2::LEFT_TOP, vec2(16.0, 64.0))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::none().fill(BG).rounding(Rounding::same(8.0)).inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
                    ui.set_width(330.0);
                    ui.set_max_width(330.0);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(RichText::new(format!("{fps:.0} fps  {avg:.2} ms")).font(mono(20.0)).color(ms_col(avg)));
                    row(ui, "frame min / max", format!("{mn:.2} / {mx:.2} ms"), ms_col(mx));
                    row(ui, "1% low (1 s / 5 s)", format!("{low:.0} / {low5:.0} fps"), ms_col(1000.0 / low5.max(1.0)));
                    row(ui, "spikes (1 s / 5 s)", format!("{spikes} / {spikes5}   max5 {mx5:.1} ms"), if spikes5 > 0 { WARN } else { GOOD });
                    // frame-time graph: last 300 frames, guide lines at 60 and 30 fps
                    let (rect, _) = ui.allocate_exact_size(vec2(330.0, 70.0), egui::Sense::hover());
                    let p = ui.painter_at(rect);
                    p.rect_filled(rect, Rounding::same(3.0), Color32::from_black_alpha(90));
                    let scale = 50.0f32;
                    let y_of = |ms: f32| rect.bottom() - (ms / scale).min(1.0) * rect.height();
                    for (ms, col) in [(16.67, Color32::from_rgba_unmultiplied(124, 217, 138, 70)), (33.3, Color32::from_rgba_unmultiplied(255, 107, 91, 70))] {
                        p.line_segment([pos2(rect.left(), y_of(ms)), pos2(rect.right(), y_of(ms))], Stroke::new(1.0f32, col));
                    }
                    let n = 300usize.min(self.hist.len());
                    let bw = rect.width() / 300.0;
                    for (k, f) in self.hist.iter().skip(self.hist.len() - n).enumerate() {
                        let x = rect.right() - (n - k) as f32 * bw;
                        p.rect_filled(Rect::from_min_max(pos2(x, y_of(f.dt)), pos2(x + bw.max(1.0), rect.bottom())), Rounding::ZERO, ms_col(f.dt));
                    }
                    p.text(pos2(rect.left() + 3.0, rect.top() + 2.0), Align2::LEFT_TOP, "50 ms", mono(10.0), DIM);
                    ui.add_space(4.0);
                    ui.label(RichText::new("CPU this frame (ms)").font(mono(12.0)).color(INK));
                    let s = last.sim;
                    row(ui, "simulation", format!("{:.2}", s.total), INK);
                    row(ui, "  water", format!("{:.2}", s.water), DIM);
                    row(ui, "  smoke", format!("{:.2}", s.smoke), DIM);
                    row(ui, "  bodies", format!("{:.2}", s.bodies), DIM);
                    row(ui, "  people · blood", format!("{:.2} · {:.2}", s.chars, s.blood), DIM);
                    row(ui, "  stability", format!("{:.2}", s.stability), DIM);
                    row(ui, "  tools/player", format!("{:.2}", s.tools), DIM);
                    row(ui, "  explosives", format!("{:.2}", s.explosives), DIM);
                    row(ui, "  heat · fx", format!("{:.2} · {:.2}", s.heat, s.fx), DIM);
                    let r = last.r;
                    row(ui, "re-mesh", format!("{:.2}  ({} chunks, {} bodies, {} wait)", r.sync_ms, r.chunks_remeshed, r.bodies_remeshed, r.bodies_waiting), INK);
                    row(ui, "smoke volume", format!("{:.2}", r.smoke_vol_ms), INK);
                    row(ui, "lights · GI probes · exposure", format!("{} · {} · {:.2}", r.lights, r.gi_probes, r.exposure), DIM);
                    row(ui, "people/blood inst", format!("{:.2}", r.chars_ms), INK);
                    row(ui, "render record", format!("{:.2}  ({} draws in {} calls, {} inst, {} chunks culled)", r.record_ms, r.draws, r.calls, r.instances, r.chunks_culled), INK);
                    row(ui, "hud", format!("{:.2}", r.hud_ms), INK);
                    row(ui, "uploads", format!("{:.0} KB", r.upload_kb), if r.upload_kb > 4096.0 { WARN } else { DIM });
                    row(ui, "swapchain wait", format!("{:.2}", r.acquire_ms), if r.acquire_ms > 4.0 { WARN } else { INK });
                    row(ui, "submit+present", format!("{:.2}", r.present_ms), INK);
                    if let Some(g) = r.gpu {
                        ui.add_space(4.0);
                        ui.label(RichText::new(format!("GPU {:.2} ms (frame to frame {:.2}, idle {:.2})", g.busy, g.period, g.period - g.busy)).font(mono(12.0)).color(ms_col(g.busy)));
                        for (k, name) in GPU_SEGMENTS.iter().enumerate() {
                            row(ui, &format!("  {name}"), format!("{:.2}", g.seg[k]), DIM);
                        }
                    } else {
                        row(ui, "GPU", "no timestamp support".into(), DIM);
                    }
                    if let Some(w) = self.worst(5.0) {
                        ui.add_space(4.0);
                        ui.label(RichText::new(format!("worst frame (5 s): {:.1} ms", w.dt)).font(mono(12.0)).color(ms_col(w.dt)));
                        ui.add(egui::Label::new(RichText::new(breakdown(&w)).font(mono(11.0)).color(DIM)).wrap());
                    }
                    ui.add_space(4.0);
                    row(ui, "water / smoke", format!("{} / {} puffs, {} plumes", c.water, c.smoke, c.plumes), DIM);
                    row(ui, "bodies / tris", format!("{} / {} k", c.bodies, c.tris / 1000), DIM);
                    // the big-world line is long: one row per part, so the panel stays a narrow column
                    for (i, part) in c.window.split(" · ").filter(|p| !p.is_empty()).enumerate() {
                        row(ui, if i == 0 { "window" } else { "" }, part.to_string(), DIM);
                    }
                    row(ui, "people / blood", format!("{} up, {} down · {} drops, {} decals", c.people.0, c.people.1, c.drops, c.decals), DIM);
                    row(
                        ui,
                        "res / sync",
                        format!(
                            "{}x{} · vsync {}{}{}",
                            c.size.0,
                            c.size.1,
                            if c.vsync { "on" } else { "off" },
                            c.fps_cap.map_or(String::new(), |f| format!(" · cap {f:.0}")),
                            if (c.timescale - 1.0).abs() > 1e-3 { format!(" · x{:.2}", c.timescale) } else { String::new() }
                        ),
                        DIM,
                    );
                    row(ui, "gpu", c.gpu.clone(), DIM);
                });
            });
    }

    fn console_ui(&mut self, ctx: &egui::Context) -> Option<String> {
        let mut run = None;
        let scr = ctx.screen_rect();
        let h = (scr.height() * 0.42).max(200.0);
        egui::Area::new(egui::Id::new("console"))
            .fixed_pos(pos2(0.0, 0.0))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .show(ctx, |ui| {
                egui::Frame::none().fill(Color32::from_rgba_premultiplied(8, 11, 14, 235)).inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
                    ui.set_width(scr.width() - 20.0);
                    ui.set_height(h - 20.0);
                    egui::ScrollArea::vertical().max_height(h - 56.0).stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                        for (l, c) in &self.log {
                            ui.label(RichText::new(l).font(mono(13.0)).color(*c));
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(">").font(mono(14.0)).color(WARN));
                        let te = egui::TextEdit::singleline(&mut self.input).font(mono(14.0)).desired_width(f32::INFINITY).frame(false).lock_focus(true);
                        let resp = ui.add(te);
                        if self.focus || !resp.has_focus() {
                            resp.request_focus();
                            self.focus = false;
                        }
                        // the toggle key's character never belongs in the command
                        self.input.retain(|ch| ch != '`' && ch != '~');
                        let (enter, up, down) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown)));
                        if enter {
                            let line = self.input.trim().to_string();
                            self.input.clear();
                            if !line.is_empty() {
                                self.log.push((format!("> {line}"), WARN));
                                self.cmds.push(line.clone());
                                self.cmd_i = self.cmds.len();
                                run = Some(line);
                            }
                            resp.request_focus();
                        } else if up && self.cmd_i > 0 {
                            self.cmd_i -= 1;
                            self.input = self.cmds[self.cmd_i].clone();
                        } else if down && self.cmd_i < self.cmds.len() {
                            self.cmd_i += 1;
                            self.input = self.cmds.get(self.cmd_i).cloned().unwrap_or_default();
                        }
                    });
                });
            });
        if self.log.len() > 400 {
            let n = self.log.len() - 400;
            self.log.drain(..n);
        }
        run
    }
}

fn breakdown(f: &FrameStat) -> String {
    let s = f.sim;
    let r = f.r;
    let mut parts = vec![
        ("sim", s.total),
        ("water", s.water),
        ("smoke", s.smoke),
        ("gas", s.gas),
        ("therm", s.therm),
        ("fire", s.fire),
        ("bodies", s.bodies),
        ("people", s.chars),
        ("blood", s.blood),
        ("stab", s.stability),
        ("tools", s.tools),
        ("expl", s.explosives),
        ("remesh", r.sync_ms),
        ("smokevol", r.smoke_vol_ms),
        ("record", r.record_ms),
        ("rec·lights", r.record_parts[0]),
        ("rec·build", r.record_parts[1]),
        ("rec·upload", r.record_parts[2]),
        ("rec·encode", r.record_parts[3]),
        ("hud", r.hud_ms),
        ("wait", r.acquire_ms),
        ("present", r.present_ms),
    ];
    parts.retain(|p| p.1 >= 0.3);
    let mut out = parts.iter().map(|(k, v)| format!("{k} {v:.1}")).collect::<Vec<_>>().join(" · ");
    if r.chunks_remeshed > 0 {
        out += &format!(" · {} chunks", r.chunks_remeshed);
    }
    out += &format!(" · work {:.1}", f.work);
    if f.ticks > 1 {
        out += &format!(" · {} ticks (sim is the last one)", f.ticks);
    }
    if f.outside > 2.0 {
        out += &format!(" · outside frame {:.1}", f.outside);
    }
    out
}

/// One label/value line of the F3 panel.
fn row(ui: &mut egui::Ui, k: &str, v: String, col: Color32) {
    ui.horizontal(|ui| {
        ui.add_sized([150.0, 14.0], egui::Label::new(RichText::new(k).font(mono(12.0)).color(DIM)).halign(egui::Align::LEFT));
        ui.add(egui::Label::new(RichText::new(v).font(mono(12.0)).color(col)).wrap());
    });
}

/// F3: the detail governor — frame budget and spend, every knob's level, work units against budget, pool use.
fn governor_panel(ui: &mut egui::Ui, g: &smokesteel_core::governor::Governor) {
    use smokesteel_core::governor::{Drive, KNOBS, POOLS, WORK_NAMES};
    let sp = g.spend();
    let col = if !g.frame_on { DIM } else if sp > 1.0 { WARN } else { INK };
    ui.label(RichText::new(format!("governor · preset {} · frame {:.1}/{:.1} ms ({:.0} %){}", g.preset, g.frame_ms, g.budget_ms, sp * 100.0, if g.frame_on { "" } else { " · frame drive off" })).font(mono(12.0)).color(col));
    for (k, r) in KNOBS.iter().enumerate() {
        let l = g.level[k];
        let tag = match (r.drive, r.wired) {
            (_, false) => "  (not wired)",
            (Drive::Frame, _) => "  frame",
            (Drive::Work, _) => "  work",
        };
        row(ui, &format!("  {} {}", r.tier, r.id), format!("{l:.2}{tag}"), if l < 0.999 { WARN } else { DIM });
    }
    for i in 0..WORK_NAMES.len() {
        let (w, b) = (g.work[i], g.work_budget[i]);
        if w > 0.0 {
            row(ui, &format!("  {}", WORK_NAMES[i]), format!("{w:.0} / {b:.0}"), if w > b { WARN } else { DIM });
        }
    }
    for (i, p) in g.pools.iter().enumerate() {
        if p.used > 0 || p.dropped > 0 {
            let cap = if p.cap > 0 { format!(" / {}", p.cap) } else { String::new() };
            let drop = if p.dropped > 0 { format!(" · {} dropped", p.dropped) } else { String::new() };
            row(ui, &format!("  {}", POOLS[i]), format!("{}{cap}{drop}", p.used), if p.cap > 0 && p.used * 10 >= p.cap * 9 { WARN } else { DIM });
        }
    }
}

/// F3: attention (near bubble, hidden fast-forward, far resolve) — queues and what they finished.
fn attention_rows(ui: &mut egui::Ui, a: &smokesteel_core::attention::Resolved) {
    use smokesteel_core::attention::{FF, NEAR_M};
    ui.label(RichText::new(format!("attention · full sim within {NEAR_M:.0} m · hidden ×{FF:.0}")).font(mono(12.0)).color(INK));
    row(ui, "  hidden fires", format!("{}", a.hidden_fires), DIM);
    row(ui, "  far fire queue", format!("{}", a.fire_queue), if a.fire_queue > 0 { WARN } else { DIM });
    row(ui, "  far plumes", format!("{}", a.plumes), DIM);
    row(ui, "  resolved", format!("{} fires · {} pieces · {} warm", a.fires, a.pieces, a.heat), DIM);
}

pub const HELP: &[&str] = &[
    "F3 perf overlay · ` or F1 console · Esc closes the console",
    "perf [on|off|dump]       overlay / print a report",
    "gov [on|off|preset N]    detail governor: report, frame drive, budgets",
    "call NAME [S|M|L]        call in at the aim: barrage, meteor, water, lava, fire, junk",
    "vsync on|off             swapchain vsync",
    "fpscap N|off             limit the frame rate",
    "timescale X              slow motion / fast forward (1 = normal)",
    "mstyle [0|1|2]           look test: cubes / smooth surface / flat facets (no number: next)",
    "shadows on|off           sun shadows",
    "smokeres half|full       smoke raymarch resolution (half = default)",
    "weather [PRESET|KEY V] [now]  weather: presets clear/overcast/storm/foggy morning/blizzard/dusk; keys as in the panel",
    "hour H [now]             time of day",
    "gpos X Z                 Outskirts: go to global metres X Z (river: 1128 1000, village: 826 1000)",
    "veg [on|off]             trees and bushes (off by default)",
    "god [on|off]             nobody can hurt the player (guards still shoot)",
    "sandbox                  all tools",
    "money N                  set money",
    "tool N                   select tool 1-8",
    "boom                     pipe-bomb blast where you look",
    "fire [S]                 a fire with a smoke column where you look (S seconds, default 15)",
    "water N                  pour N water particles where you look",
    "clear water|smoke        remove all water / smoke",
    "pos                      print the player position",
    "tp X Y Z                 teleport",
    "clear                    clear the console",
    "quit                     exit the game",
];

/// The F3 line for a big world's streaming window: global origin, moves, last move cost (sim side, then the
/// renderer's mesh / GI + occupancy / far terrain reload).
pub fn window_line(game: &smokesteel_core::Game, r: &crate::render::RenderStats) -> String {
    match game.outskirts.as_ref() {
        Some(os) => format!(
            "view {:.0},{:.0} m · {} moves · shift {:.1} ms · stream {:.1}/{:.1} ms · {} to refresh · store {} chunks · world {} pages · gas {} pages",
            r.view.0 as f32 * smokesteel_core::world::VS,
            r.view.2 as f32 * smokesteel_core::world::VS,
            r.view_moves,
            r.load_ms[0],
            r.load_ms[1],
            r.load_ms[2],
            r.stream.0,
            os.store.edited.len(),
            game.world.mat.page_count(),
            game.gas.c.page_count()
        ) + &format!(
            " · {:.1} h, wind {:.1} m/s, rain {:.2} snow {:.2}, fog {:.0}/{:.1} per km",
            game.weather.now.hour,
            game.wind.len(),
            game.weather.now.rain,
            game.weather.now.snow,
            game.weather.now.ground_fog,
            game.weather.now.height_fog
        ),
        None => String::new(),
    }
}
