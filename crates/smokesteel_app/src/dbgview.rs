//! Debug layer: draws what the simulation systems describe in their `probe::SystemDebug` tables — scalar fields as
//! tinted cells / particles, vector fields as arrows, shapes as wireframes — and the F4 panel (views, event log,
//! inspector, per-system counters and freeze, live table tuning). Knows nothing about any one system: everything comes
//! from `probe::systems()` and `live::tables()`, so a new system shows up here by adding its table in the core.
//!
//! Keys: F4 panel, F5 overlays on/off, F6 pause, F7 one step (while paused), F8 crosshair inspector.

use egui::{Color32, RichText};
use glam::{Mat4, Quat as GQuat, Vec3};
use smokesteel_core::live;
use smokesteel_core::math::V3;
use smokesteel_core::probe::{self, ramp_color, Arrow, Mark, Ramp, Shape, Target, View};
use smokesteel_core::Game;

/// One debug instance for the renderer.
#[derive(Clone, Copy)]
pub struct DbgInst {
    pub m: [[f32; 4]; 4],
    pub col: [f32; 4],
    /// Drawn over everything (no depth test).
    pub xray: bool,
    /// Sphere instead of cube.
    pub ball: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Views,
    Events,
    Inspect,
    Systems,
    Tables,
    Weather,
}

pub struct DbgView {
    pub open: bool,
    pub on: bool,
    /// Overlays follow where the player is (the heat view switches itself on in the demo wing) until F5 is pressed.
    pub auto: bool,
    pub field: Option<&'static str>,
    /// Range override for the field (None = the field's default).
    pub range: Option<(f32, f32)>,
    pub vector: Option<&'static str>,
    pub shapes: Vec<&'static str>,
    pub slice: Option<(u8, f32)>,
    pub xray: bool,
    pub radius: f32,
    pub alpha: f32,
    pub paused: bool,
    pub step_req: u32,
    pub inspect: bool,
    /// Keep recording events with the panel and overlays closed.
    pub record: bool,
    pub tab: Tab,
    pub ev_filter: String,
    pub ev_hidden: Vec<&'static str>,
    pub highlight: Option<(V3, f32)>,
    pub table: usize,
    pub row: usize,
    pub tune_path: std::path::PathBuf,
    /// The project folder whose table files load at start and reload when saved.
    pub project: crate::project::Project,
    pub tune_msg: String,
    pub insts: Vec<DbgInst>,
    pub marks: usize,
    marks_buf: Vec<Mark>,
    arrows_buf: Vec<Arrow>,
    shapes_buf: Vec<Shape>,
}

impl DbgView {
    pub fn new() -> Self {
        let tune_path = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("tuning.txt"))).unwrap_or_else(|| "tuning.txt".into());
        let mut d = DbgView {
            open: false,
            on: false,
            auto: true,
            field: Some("temp"),
            range: None,
            vector: None,
            shapes: Vec::new(),
            slice: None,
            xray: false,
            radius: 8.0,
            alpha: 0.55,
            paused: false,
            step_req: 0,
            inspect: false,
            record: false,
            tab: Tab::Views,
            ev_filter: String::new(),
            ev_hidden: Vec::new(),
            highlight: None,
            table: 0,
            row: 0,
            tune_path,
            project: crate::project::Project::open(),
            tune_msg: String::new(),
            insts: Vec::new(),
            marks: 0,
            marks_buf: Vec::new(),
            arrows_buf: Vec::new(),
            shapes_buf: Vec::new(),
        };
        d.load_tuning();
        d
    }

    /// Where the player is: in the demo area the heat view shows by itself (until the player decides with F5).
    pub fn zone(&mut self, in_demo: bool) {
        if !self.auto {
            return;
        }
        self.on = in_demo;
        if in_demo {
            self.field = Some("temp");
        }
    }

    /// Load the project's table files, then an old tuning file next to the exe (if any) on top.
    pub fn load_tuning(&mut self) {
        self.project.load_all();
        self.tune_msg = self.project.msg.clone();
        if let Ok(t) = std::fs::read_to_string(&self.tune_path) {
            let (n, bad) = live::apply(&t);
            self.tune_msg += &format!(" · tuning.txt: {n} values applied{}", if bad.is_empty() { String::new() } else { format!(", {} lines not understood", bad.len()) });
        }
    }
    /// Save every table into the project's files (or, with no project folder, changed values into tuning.txt).
    pub fn save_tuning(&mut self) {
        if self.project.root.is_some() {
            self.project.save_all();
            self.tune_msg = self.project.msg.clone();
            return;
        }
        let s = live::dump_changes();
        let n = s.lines().count();
        self.tune_msg = match std::fs::write(&self.tune_path, format!("# Smokesteel tuning: table | row | column | value (only values changed from the defaults)\n{s}")) {
            Ok(()) => format!("saved {n} changed values to tuning.txt"),
            Err(e) => format!("save failed: {e}"),
        };
    }

    fn view(&self, g: &Game) -> View {
        View { c: g.cam_pos, r: self.radius, slice: self.slice, budget: 60_000 }
    }

    /// Rebuild the overlay instances from the simulation tables.
    pub fn build(&mut self, g: &Game) {
        self.insts.clear();
        self.marks = 0;
        let cam = Vec3::new(g.cam_pos.x, g.cam_pos.y, g.cam_pos.z);
        let gv = |v: V3| Vec3::new(v.x, v.y, v.z);
        // lines are thin boxes about 1.5 px wide at any distance
        let line = |a: Vec3, b: Vec3, w: f32| -> Option<Mat4> {
            let d = b - a;
            let l = d.length();
            if l < 1e-4 {
                return None;
            }
            let mid = a + d * 0.5;
            let w = (mid - cam).length().max(0.1) * 0.0016 * w;
            Some(Mat4::from_scale_rotation_translation(Vec3::new(w, l, w), GQuat::from_rotation_arc(Vec3::Y, d / l), mid))
        };
        if let Some((p, t)) = self.highlight {
            if g.now < t {
                let p = gv(p);
                for r in [0.15f32, 0.3] {
                    for k in 0..24 {
                        let (a0, a1) = (k as f32 / 24.0 * std::f32::consts::TAU, (k + 1) as f32 / 24.0 * std::f32::consts::TAU);
                        if let Some(m) = line(p + Vec3::new(a0.cos(), 0.0, a0.sin()) * r, p + Vec3::new(a1.cos(), 0.0, a1.sin()) * r, 2.0) {
                            self.insts.push(DbgInst { m: m.to_cols_array_2d(), col: [1.0, 1.0, 0.2, 1.0], xray: true, ball: false });
                        }
                    }
                }
            }
        }
        if !self.on {
            return;
        }
        let view = self.view(g);
        if let Some(f) = self.field.and_then(probe::find_field) {
            self.marks_buf.clear();
            (f.sample)(g, &view, &mut self.marks_buf);
            self.marks = self.marks_buf.len();
            let (lo, hi) = self.range.unwrap_or((f.lo, f.hi));
            for m in &self.marks_buf {
                let t = if f.ramp == Ramp::Kind { m.v } else { (m.v - lo) / (hi - lo).max(1e-6) };
                let c = ramp_color(f.ramp, t);
                let ball = m.s < 0.045;
                let sc = if ball { m.s } else { m.s * 1.04 };
                let q = if ball { smokesteel_core::Quat::IDENTITY } else { m.q };
                self.insts.push(DbgInst { m: q.compose(m.p, smokesteel_core::v3(sc, sc, sc)), col: [c[0], c[1], c[2], self.alpha], xray: self.xray, ball });
            }
        }
        if let Some(f) = self.vector.and_then(probe::find_vector) {
            self.arrows_buf.clear();
            (f.sample)(g, &view, &mut self.arrows_buf);
            for a in &self.arrows_buf {
                let t = (a.v - f.lo) / (f.hi - f.lo).max(1e-6);
                let c = ramp_color(Ramp::Seq, t);
                let (p, d) = (gv(a.p), gv(a.d));
                if let Some(m) = line(p, p + d, 1.5) {
                    self.insts.push(DbgInst { m: m.to_cols_array_2d(), col: [c[0], c[1], c[2], 1.0], xray: self.xray, ball: false });
                }
                let tip = Mat4::from_scale_rotation_translation(Vec3::splat(0.012), GQuat::IDENTITY, p + d);
                self.insts.push(DbgInst { m: tip.to_cols_array_2d(), col: [c[0], c[1], c[2], 1.0], xray: self.xray, ball: true });
            }
        }
        for id in self.shapes.clone() {
            let Some(s) = probe::find_shape(id) else { continue };
            self.shapes_buf.clear();
            (s.collect)(g, &view, &mut self.shapes_buf);
            for sh in &self.shapes_buf {
                match sh {
                    Shape::Line { a, b, col } => {
                        if let Some(m) = line(gv(*a), gv(*b), 1.2) {
                            self.insts.push(DbgInst { m: m.to_cols_array_2d(), col: [col[0], col[1], col[2], 1.0], xray: true, ball: false });
                        }
                    }
                    Shape::Box { c, h, q, col } => {
                        let corner = |i: usize| {
                            let l = smokesteel_core::v3(if i & 1 != 0 { h.x } else { -h.x }, if i & 2 != 0 { h.y } else { -h.y }, if i & 4 != 0 { h.z } else { -h.z });
                            *c + q.rot(l)
                        };
                        let mut tmp = Vec::new();
                        probe::box_edges([0, 1, 2, 3, 4, 5, 6, 7].map(corner), *col, &mut tmp);
                        for e in tmp {
                            if let Shape::Line { a, b, col } = e {
                                if let Some(m) = line(gv(a), gv(b), 1.2) {
                                    self.insts.push(DbgInst { m: m.to_cols_array_2d(), col: [col[0], col[1], col[2], 1.0], xray: true, ball: false });
                                }
                            }
                        }
                    }
                    Shape::Ring { c, r, col } => {
                        let c = gv(*c);
                        for ax in 0..3 {
                            for k in 0..20 {
                                let (a0, a1) = (k as f32 / 20.0 * std::f32::consts::TAU, (k + 1) as f32 / 20.0 * std::f32::consts::TAU);
                                let pt = |a: f32| match ax {
                                    0 => Vec3::new(a.cos(), a.sin(), 0.0),
                                    1 => Vec3::new(a.cos(), 0.0, a.sin()),
                                    _ => Vec3::new(0.0, a.cos(), a.sin()),
                                } * *r + c;
                                if let Some(m) = line(pt(a0), pt(a1), 1.0) {
                                    self.insts.push(DbgInst { m: m.to_cols_array_2d(), col: [col[0], col[1], col[2], 1.0], xray: true, ball: false });
                                }
                            }
                        }
                    }
                    Shape::Dot { c, r, col } => {
                        let m = Mat4::from_scale_rotation_translation(Vec3::splat(*r * 2.0), GQuat::IDENTITY, gv(*c));
                        self.insts.push(DbgInst { m: m.to_cols_array_2d(), col: [col[0], col[1], col[2], 0.9], xray: true, ball: true });
                    }
                }
            }
        }
    }

    /// Whether the panel wants the mouse (game input pauses, cursor free).
    pub fn wants_mouse(&self) -> bool {
        self.open
    }

    /// Panels, legend and inspector.
    pub fn ui(&mut self, ctx: &egui::Context, g: &mut Game) {
        g.events.on = self.open || self.on || self.record;
        if self.on && !self.open {
            self.legend(ctx, egui::Pos2::new(12.0, 70.0));
        }
        if self.inspect {
            self.inspector(ctx, g);
        }
        if !self.open {
            return;
        }
        egui::Window::new("Debug").default_pos([12.0, 70.0]).default_width(430.0).resizable(true).show(ctx, |ui| {
            ui.horizontal(|ui| {
                for (t, n) in [(Tab::Views, "Views"), (Tab::Events, "Events"), (Tab::Inspect, "Inspect"), (Tab::Systems, "Systems"), (Tab::Tables, "Tables"), (Tab::Weather, "Weather")] {
                    ui.selectable_value(&mut self.tab, t, n);
                }
            });
            ui.horizontal(|ui| {
                if ui.checkbox(&mut self.on, "Overlays (F5)").changed() {
                    self.auto = false;
                }
                if ui.button(if self.paused { "▶ Resume (F6)" } else { "⏸ Pause (F6)" }).clicked() {
                    self.paused = !self.paused;
                }
                if ui.add_enabled(self.paused, egui::Button::new("Step (F7)")).clicked() {
                    self.step_req += 1;
                }
                ui.checkbox(&mut self.inspect, "Inspector (F8)");
            });
            ui.separator();
            match self.tab {
                Tab::Views => self.views_ui(ui, g),
                Tab::Events => self.events_ui(ui, g),
                Tab::Inspect => {
                    if let Some((t, _)) = g.debug_target() {
                        inspect_lines(ui, g, t);
                    } else {
                        ui.label("Point at something.");
                    }
                }
                Tab::Systems => self.systems_ui(ui, g),
                Tab::Tables => self.tables_ui(ui),
                Tab::Weather => weather_ui(ui, g),
            }
        });
    }

    fn legend(&self, ctx: &egui::Context, pos: egui::Pos2) {
        let Some(f) = self.field.and_then(probe::find_field) else { return };
        egui::Area::new(egui::Id::new("dbg_legend")).fixed_pos(pos).interactable(false).show(ctx, |ui| {
            egui::Frame::none().fill(Color32::from_black_alpha(170)).inner_margin(6.0).rounding(4.0).show(ui, |ui| {
                legend_bar(ui, f, self.range, self.marks);
                ui.label(RichText::new(if self.auto { "Demo area heat view · F5 turns it off · F4 debug panel" } else { "F5 hides · F4 debug panel · F8 inspector" }).size(10.5).color(Color32::from_gray(170)));
            });
        });
    }

    fn inspector(&self, ctx: &egui::Context, g: &Game) {
        let Some((t, _)) = g.debug_target() else { return };
        let sz = ctx.screen_rect();
        egui::Area::new(egui::Id::new("dbg_inspect")).fixed_pos([sz.center().x + 24.0, sz.center().y + 16.0]).interactable(false).show(ctx, |ui| {
            egui::Frame::none().fill(Color32::from_black_alpha(185)).inner_margin(6.0).rounding(4.0).show(ui, |ui| {
                ui.set_max_width(380.0);
                inspect_lines(ui, g, t);
            });
        });
    }

    fn views_ui(&mut self, ui: &mut egui::Ui, g: &Game) {
        ui.label(RichText::new("Field").strong());
        egui::ComboBox::from_id_salt("dbg_field").width(300.0).selected_text(self.field.and_then(probe::find_field).map_or("none", |f| f.name)).show_ui(ui, |ui| {
            if ui.selectable_label(self.field.is_none(), "none").clicked() {
                self.field = None;
            }
            for s in probe::systems() {
                for f in s.fields {
                    if ui.selectable_label(self.field == Some(f.id), format!("{} · {}", s.name, f.name)).clicked() {
                        self.field = Some(f.id);
                        self.range = None;
                    }
                }
            }
        });
        if let Some(f) = self.field.and_then(probe::find_field) {
            legend_bar(ui, f, self.range, self.marks);
            let (mut lo, mut hi) = self.range.unwrap_or((f.lo, f.hi));
            ui.horizontal(|ui| {
                ui.label("range");
                let a = ui.add(egui::DragValue::new(&mut lo).speed(((f.hi - f.lo) * 0.005).max(0.001)));
                let b = ui.add(egui::DragValue::new(&mut hi).speed(((f.hi - f.lo) * 0.005).max(0.001)));
                if a.changed() || b.changed() {
                    self.range = Some((lo, hi));
                }
                if ui.button("reset").clicked() {
                    self.range = None;
                }
            });
        }
        ui.label(RichText::new("Vectors").strong());
        egui::ComboBox::from_id_salt("dbg_vec").width(300.0).selected_text(self.vector.and_then(probe::find_vector).map_or("none", |f| f.name)).show_ui(ui, |ui| {
            if ui.selectable_label(self.vector.is_none(), "none").clicked() {
                self.vector = None;
            }
            for s in probe::systems() {
                for f in s.vectors {
                    if ui.selectable_label(self.vector == Some(f.id), format!("{} · {} ({})", s.name, f.name, f.unit)).clicked() {
                        self.vector = Some(f.id);
                    }
                }
            }
        });
        ui.label(RichText::new("Shapes").strong());
        for s in probe::systems() {
            for sh in s.shapes {
                let mut on = self.shapes.contains(&sh.id);
                if ui.checkbox(&mut on, format!("{} · {}", s.name, sh.name)).changed() {
                    if on {
                        self.shapes.push(sh.id);
                    } else {
                        self.shapes.retain(|&x| x != sh.id);
                    }
                }
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("radius");
            ui.add(egui::Slider::new(&mut self.radius, 1.0..=30.0).suffix(" m"));
        });
        ui.horizontal(|ui| {
            ui.label("opacity");
            ui.add(egui::Slider::new(&mut self.alpha, 0.1..=1.0));
            ui.checkbox(&mut self.xray, "x-ray");
        });
        ui.horizontal(|ui| {
            let mut on = self.slice.is_some();
            ui.checkbox(&mut on, "slice");
            if on && self.slice.is_none() {
                self.slice = Some((1, g.cam_pos.y - 0.6));
            } else if !on {
                self.slice = None;
            }
            if let Some((a, v)) = &mut self.slice {
                for (i, n) in ["x", "y", "z"].iter().enumerate() {
                    ui.selectable_value(a, i as u8, *n);
                }
                ui.add(egui::DragValue::new(v).speed(0.05).suffix(" m"));
                if ui.button("at me").clicked() {
                    *v = [g.cam_pos.x, g.cam_pos.y - 0.6, g.cam_pos.z][*a as usize];
                }
            }
        });
    }

    fn events_ui(&mut self, ui: &mut egui::Ui, g: &mut Game) {
        let mut systems: Vec<&'static str> = g.events.buf.iter().map(|e| e.sys).collect();
        systems.sort_unstable();
        systems.dedup();
        ui.horizontal_wrapped(|ui| {
            for s in &systems {
                let mut on = !self.ev_hidden.contains(s);
                if ui.checkbox(&mut on, *s).changed() {
                    if on {
                        self.ev_hidden.retain(|x| x != s);
                    } else {
                        self.ev_hidden.push(s);
                    }
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("filter");
            ui.text_edit_singleline(&mut self.ev_filter);
            if ui.button("clear").clicked() {
                g.events.buf.clear();
            }
        });
        ui.label(format!("{} events logged ({} kept)", g.events.total, g.events.buf.len()));
        let f = self.ev_filter.to_lowercase();
        let mut hl = None;
        egui::ScrollArea::vertical().max_height(360.0).stick_to_bottom(true).show(ui, |ui| {
            for e in g.events.buf.iter() {
                if self.ev_hidden.contains(&e.sys) || (!f.is_empty() && !e.msg.to_lowercase().contains(&f) && !e.kind.contains(f.as_str())) {
                    continue;
                }
                let c = ramp_color(Ramp::Kind, (e.sys.bytes().map(|b| b as u32).sum::<u32>() % 10) as f32);
                let col = Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8);
                let r = ui.add(
                    egui::Label::new(RichText::new(format!("{:7.2}  {:<9} {:<8} {}{}", e.t, e.sys, e.kind, e.msg, if e.n > 1 { format!("  ×{}", e.n) } else { String::new() })).monospace().size(11.5).color(col)).sense(egui::Sense::click()),
                );
                if r.clicked() {
                    hl = Some(e.p);
                }
                r.on_hover_text("click: mark it in the world");
            }
        });
        if let Some(p) = hl {
            self.highlight = Some((p, g.now + 4.0));
        }
    }

    fn systems_ui(&mut self, ui: &mut egui::Ui, g: &mut Game) {
        egui::ScrollArea::vertical().max_height(460.0).show(ui, |ui| {
            ui.label(RichText::new("Detail sims (what project.txt lists; here for this game only)").strong());
            let now = self.project.asked.unwrap_or(g.detail());
            let mut set = now;
            for (i, d) in smokesteel_core::detail::DETAILS.iter().enumerate() {
                let mut on = set >> i & 1 != 0;
                if ui.checkbox(&mut on, d.name).on_hover_text(format!("{}\nOff: {}", d.desc, d.off)).changed() {
                    set ^= 1 << i;
                }
            }
            if set != now {
                // (between steps: this draws a blend of two ticks)
                self.project.asked = Some(set);
            }
            ui.separator();
            for s in probe::systems() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(s.name).strong());
                    if s.bit != 0 {
                        let mut fz = g.frozen & s.bit != 0;
                        if ui.checkbox(&mut fz, "freeze").changed() {
                            if fz {
                                g.frozen |= s.bit;
                            } else {
                                g.frozen &= !s.bit;
                            }
                        }
                    }
                });
                for c in s.counters {
                    ui.label(RichText::new(format!("    {:<26} {:>10.1} {}", c.name, (c.get)(g), c.unit)).monospace().size(11.5));
                }
            }
        });
    }

    fn tables_ui(&mut self, ui: &mut egui::Ui) {
        let ts = live::tables();
        ui.horizontal(|ui| {
            for (i, t) in ts.iter().enumerate() {
                if ui.selectable_label(self.table == i, t.name).clicked() {
                    self.table = i;
                    self.row = 0;
                }
            }
        });
        let t = &ts[self.table.min(ts.len() - 1)];
        let rows = (t.rows)();
        self.row = self.row.min(rows.saturating_sub(1));
        egui::ComboBox::from_id_salt("dbg_row").width(300.0).selected_text((t.row_name)(self.row)).show_ui(ui, |ui| {
            for i in 0..rows {
                ui.selectable_value(&mut self.row, i, (t.row_name)(i));
            }
        });
        egui::Grid::new("dbg_knobs").num_columns(3).striped(true).show(ui, |ui| {
            for (k, name) in (t.knobs)().iter().enumerate() {
                let mut v = (t.get)(self.row, k);
                let d = (t.get_default)(self.row, k);
                ui.label(if v.to_bits() != d.to_bits() { RichText::new(*name).color(Color32::from_rgb(255, 200, 80)) } else { RichText::new(*name) });
                let speed = (v.abs() * 0.01).max(0.01) as f64;
                if v.is_finite() {
                    if ui.add(egui::DragValue::new(&mut v).speed(speed)).changed() {
                        (t.set)(self.row, k, v);
                    }
                } else {
                    ui.label("never");
                }
                ui.label(RichText::new(format!("default {d}")).weak().size(11.0));
                ui.end_row();
            }
        });
        ui.horizontal(|ui| {
            if ui.button("Reset row").clicked() {
                for k in 0..(t.knobs)().len() {
                    (t.set)(self.row, k, (t.get_default)(self.row, k));
                }
            }
            if ui.button("Save project tables").clicked() {
                self.save_tuning();
            }
            if ui.button("Reload").clicked() {
                self.load_tuning();
            }
        });
        if !self.tune_msg.is_empty() {
            ui.label(RichText::new(&self.tune_msg).weak());
        }
    }
}

fn legend_bar(ui: &mut egui::Ui, f: &probe::FieldDef, range: Option<(f32, f32)>, marks: usize) {
    let (lo, hi) = range.unwrap_or((f.lo, f.hi));
    ui.label(RichText::new(format!("{} ({})  ·  {} shown", f.name, f.unit, marks)).color(Color32::WHITE).size(12.5));
    let (rect, _) = ui.allocate_exact_size(egui::vec2(260.0, 12.0), egui::Sense::hover());
    let n = if f.ramp == Ramp::Kind { 10 } else { 48 };
    for i in 0..n {
        let t = i as f32 / n as f32;
        let c = ramp_color(f.ramp, if f.ramp == Ramp::Kind { i as f32 } else { t });
        let x0 = rect.left() + rect.width() * t;
        let r = egui::Rect::from_min_max(egui::pos2(x0, rect.top()), egui::pos2(x0 + rect.width() / n as f32 + 0.5, rect.bottom()));
        ui.painter().rect_filled(r, 0.0, Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8));
    }
    if f.ramp != Ramp::Kind {
        ui.horizontal(|ui| {
            let num = |v: f32| if v.abs() >= 100.0 { format!("{v:.0}") } else if v.abs() >= 1.0 { format!("{v:.1}") } else { format!("{v:.3}") };
            ui.label(RichText::new(num(lo)).size(11.0).color(Color32::LIGHT_GRAY));
            ui.add_space(170.0);
            ui.label(RichText::new(num(hi)).size(11.0).color(Color32::LIGHT_GRAY));
        });
    } else {
        ui.label(RichText::new("colour = row index").size(11.0).color(Color32::LIGHT_GRAY));
    }
}

fn inspect_lines(ui: &mut egui::Ui, g: &Game, t: Target) {
    let head = match t {
        Target::World(k) => {
            let (x, y, z) = smokesteel_core::world::xyz(k);
            format!("{} · voxel ({x}, {y}, {z})", smokesteel_core::material(g.world.mat[k]).name)
        }
        Target::Body(bi, k) => format!("{} · loose body #{}", smokesteel_core::material(g.bodies[bi].cell_at(k).0).name, g.bodies[bi].id),
        Target::Particle(i) => format!("{} · particle", smokesteel_core::fluids::FLUIDS[g.water.kind[i] as usize].name),
    };
    ui.label(RichText::new(head).strong().color(Color32::WHITE));
    for (sys, lines) in g.inspect(t) {
        ui.label(RichText::new(sys).color(Color32::from_rgb(255, 200, 90)).size(12.0));
        for (a, b) in lines {
            ui.label(RichText::new(format!("  {a}: {b}")).size(11.5).color(Color32::from_gray(225)));
        }
    }
}

/// Weather tab: presets, one slider per weather knob (they set the target; the weather rolls toward it), and what
/// it is doing now.
fn weather_ui(ui: &mut egui::Ui, g: &mut Game) {
    use smokesteel_core::weather::{Weather, KNOBS, PRESETS};
    ui.horizontal_wrapped(|ui| {
        for p in PRESETS.iter() {
            if ui.button(p.name).clicked() {
                g.weather.set_preset(p, false);
            }
        }
    });
    ui.horizontal(|ui| {
        // the day–night cycle: day length (real minutes), stop / run, and the hour now
        let run = g.weather.day_min > 0.0;
        if ui.button(if run { "⏸ Stop clock" } else { "▶ Run clock" }).clicked() {
            g.weather.day_min = if run { 0.0 } else { smokesteel_core::weather::DAY_MIN };
        }
        let mut m = if run { g.weather.day_min } else { smokesteel_core::weather::DAY_MIN };
        ui.label("day (min)");
        if ui.add_enabled(run, egui::Slider::new(&mut m, 1.0..=120.0).logarithmic(true).fixed_decimals(0)).changed() {
            g.weather.day_min = m;
        }
        let mut h = g.weather.now.hour;
        ui.label("now");
        if ui.add(egui::Slider::new(&mut h, 0.0..=24.0).fixed_decimals(1).suffix(" h")).changed() {
            g.weather.now.hour = h;
            g.weather.target.hour = h;
        }
    });
    let mut snap = false;
    ui.horizontal(|ui| {
        snap = ui.button("Jump to target now").clicked();
        ui.label(RichText::new("sliders set the target: changes roll in over a few seconds").size(10.5).color(Color32::from_gray(160)));
    });
    egui::Grid::new("wx_grid").num_columns(2).show(ui, |ui| {
        for k in KNOBS.iter() {
            let mut v = (k.get)(&g.weather.target);
            ui.label(k.name);
            if ui.add(egui::Slider::new(&mut v, k.lo..=k.hi).fixed_decimals(2)).changed() {
                (k.set)(&mut g.weather.target, v);
            }
            ui.end_row();
        }
    });
    if snap {
        g.weather.now = g.weather.target;
    }
    ui.separator();
    let w: &Weather = &g.weather;
    ui.label(RichText::new(w.status()).size(11.0));
    ui.label(RichText::new(format!("wind now {:.1} m/s ({:.1}, {:.1})", g.wind.len(), g.wind.x, g.wind.z)).size(11.0));
}
