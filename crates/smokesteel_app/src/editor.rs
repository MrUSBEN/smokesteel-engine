//! Edit mode, in-world face (ENGINE-SPEC `[editmode]`): F2 toggles it. You fly (the sim keeps running; F6 pauses); the crosshair aims; left click applies
//! the current tool, right click (or Delete) does its opposite; hold Q to use the panel with the mouse. Everything it
//! does to the world goes through `Cmd::Edit` / `Undo` / `Redo` (core `edit.rs`), so it records and replays.
//!
//! Tools: Brush (box, sphere, cylinder; fill, carve, paint, smooth; sized in cells, placed against the face you aim
//! at), Box (two clicks span any box: walls, floors, rooms), Ground (raise, lower, flatten, smooth), Extrude (push the
//! aimed face out), Select (two clicks pick a region: copy, cut, save as prefab; paste at the aim, R turns it).
use crate::dbgview::DbgInst;
use glam::{Mat4, Vec3};
use smokesteel_core::edit::{GroundKind, Mode, Op, Prefab, Shape};
use smokesteel_core::input::Cmd;
use smokesteel_core::world::VS;
use smokesteel_core::Game;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Brush,
    Box,
    Ground,
    Extrude,
    Select,
    Paste,
    /// Place, pick and change procedural buildings (`buildings.rs`).
    Building,
}

pub const TOOLS: [(Tool, &str); 7] = [(Tool::Brush, "Brush"), (Tool::Box, "Box"), (Tool::Ground, "Ground"), (Tool::Extrude, "Extrude"), (Tool::Select, "Select"), (Tool::Paste, "Paste"), (Tool::Building, "Building")];

pub struct Editor {
    pub on: bool,
    /// Q held: the panel takes the mouse.
    pub panel_mouse: bool,
    pub tool: Tool,
    pub shape: Shape,
    pub mode: Mode,
    pub mat: u8,
    /// Brush size in cells (x, y, z).
    pub size: [i32; 3],
    pub ground: GroundKind,
    pub radius: i32,
    pub step: i32,
    pub depth: i32,
    /// First corner of a two-click box or selection.
    pub anchor: Option<[i32; 3]>,
    pub sel: Option<([i32; 3], [i32; 3])>,
    pub rot: u8,
    pub flip: bool,
    pub paste_air: bool,
    pub mirror_on: bool,
    pub prefab_name: String,
    pub prefabs: Vec<String>,
    pub msg: String,
    /// What the crosshair hits: cell and face normal.
    pub aim: Option<([i32; 3], [i32; 3])>,
    /// Building tool: the plan to place, and the building picked to change.
    pub plan: smokesteel_core::buildings::Plan,
    pub picked: Option<usize>,
    /// Pause state when entering (the sim keeps running while editing: F6 pauses it).
    pub was_paused: bool,
    pub was_flying: bool,
    /// Build mode (B, 2026-12-18): the cursor is free and aims; right mouse held looks around (`look`); left held
    /// paints strokes (`stroke`: the tool again wherever the aim moves) or drags a box.
    pub look: bool,
    pub stroke: Option<Stroke>,
    /// Cursor position in the window (pixels), the window size, and whether egui has the pointer.
    pub cursor: (f32, f32),
    pub view: (f32, f32),
    pub over_panel: bool,
    /// Buildings the gallery placed (removed together).
    pub gallery: Vec<usize>,
}

/// A held left button: the opposite action (Ctrl), the last cell the tool was applied at, and when.
#[derive(Clone, Copy, Debug)]
pub struct Stroke {
    pub primary: bool,
    pub last: Option<[i32; 3]>,
    pub at: std::time::Instant,
}

/// Seconds between the steps of a stroke (each an undoable edit).
const STROKE_S: f32 = 0.06;

impl Default for Editor {
    fn default() -> Self {
        Editor {
            on: false,
            panel_mouse: false,
            tool: Tool::Brush,
            shape: Shape::Box,
            mode: Mode::Fill,
            mat: smokesteel_core::material::id::BRICK,
            size: [10, 10, 10],
            ground: GroundKind::Raise,
            radius: 20,
            step: 6,
            depth: 4,
            anchor: None,
            sel: None,
            rot: 0,
            flip: false,
            paste_air: false,
            mirror_on: false,
            prefab_name: "piece".into(),
            prefabs: Vec::new(),
            msg: String::new(),
            aim: None,
            plan: smokesteel_core::buildings::Plan::new(smokesteel_core::buildings::SHOP, 1, 0, 0),
            picked: None,
            was_paused: false,
            was_flying: false,
            look: false,
            stroke: None,
            cursor: (0.0, 0.0),
            view: (1.0, 1.0),
            over_panel: false,
            gallery: Vec::new(),
        }
    }
}

fn lohi(a: [i32; 3], b: [i32; 3]) -> ([i32; 3], [i32; 3]) {
    ([a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])], [a[0].max(b[0]) + 1, a[1].max(b[1]) + 1, a[2].max(b[2]) + 1])
}

impl Editor {
    /// Enter or leave edit mode: flying on, sim paused while inside (both put back on leaving).
    pub fn toggle(&mut self, g: &mut Game, paused: &mut bool) {
        self.on = !self.on;
        if self.on {
            self.was_paused = *paused;
            self.was_flying = g.pl.fly;
            g.pl.fly = true;
            self.msg = "build mode: the cursor aims · left click / hold paints · Ctrl+left the opposite · hold right mouse to look · WASD fly · Ctrl+Z / Ctrl+Y".into();
        } else {
            g.pl.fly = self.was_flying;
            let _ = paused;
            self.anchor = None;
            self.panel_mouse = false;
            self.look = false;
            self.stroke = None;
        }
    }

    /// The aim ray's direction: through the free cursor in build mode, else the crosshair.
    pub fn aim_dir(&self, g: &Game) -> smokesteel_core::V3 {
        if self.look || self.view.0 < 2.0 {
            return g.cam_dir;
        }
        let t = (g.fov.to_radians() * 0.5).tan();
        let (nx, ny) = (self.cursor.0 / self.view.0 * 2.0 - 1.0, 1.0 - self.cursor.1 / self.view.1 * 2.0);
        let a = self.view.0 / self.view.1;
        g.cam_q.rot(smokesteel_core::v3(nx * t * a, ny * t, -1.0)).norm()
    }

    /// Left button down (`primary`: not Ctrl): a stroke starts (brush, ground, extrude), a box or selection starts
    /// dragging, other tools act once.
    pub fn press(&mut self, g: &mut Game, primary: bool) {
        if self.over_panel {
            return;
        }
        match self.tool {
            Tool::Box | Tool::Select => {
                self.anchor = self.target(self.tool == Tool::Box && primary && self.mode == Mode::Fill);
                self.stroke = Some(Stroke { primary, last: None, at: std::time::Instant::now() });
            }
            Tool::Brush | Tool::Ground | Tool::Extrude => {
                self.click(g, primary);
                self.stroke = Some(Stroke { primary, last: self.aim.map(|a| a.0), at: std::time::Instant::now() });
            }
            _ => self.click(g, primary),
        }
    }

    /// Left button up: a dragged box or selection is made from the press to here.
    pub fn release(&mut self, g: &mut Game) {
        let Some(st) = self.stroke.take() else { return };
        if matches!(self.tool, Tool::Box | Tool::Select) && self.anchor.is_some() {
            // (the second corner of the old two-click box)
            self.click(g, st.primary);
        }
    }

    /// Every frame while the left button is held: the stroke goes on where the aim moved.
    pub fn stroke_step(&mut self, g: &mut Game) {
        let Some(mut st) = self.stroke else { return };
        if !matches!(self.tool, Tool::Brush | Tool::Ground | Tool::Extrude) {
            return;
        }
        let Some((c, _)) = self.aim else { return };
        if st.last == Some(c) || st.at.elapsed().as_secs_f32() < STROKE_S {
            return;
        }
        self.click(g, st.primary);
        st.last = Some(c);
        st.at = std::time::Instant::now();
        self.stroke = Some(st);
    }

    /// The procgen gallery: every building kind with `seeds` seeds in rows at the aim (one row a kind, spaced by the
    /// kind's widest), to fly round and compare; `clear_gallery` takes them away.
    pub fn place_gallery(&mut self, g: &mut Game, seeds: u32) {
        self.clear_gallery(g);
        let Some((c, _)) = self.aim else {
            self.msg = "aim at the ground for the gallery".into();
            return;
        };
        let mut z = c[2];
        for kind in 0..smokesteel_core::buildings::NB {
            let ty = &smokesteel_core::buildings::BUILDINGS[kind];
            let gap = ((ty.width_max.max(ty.depth_max) + 12.0) / VS) as i32;
            for k in 0..seeds {
                let mut p = smokesteel_core::buildings::Plan::new(kind, 1 + k * 7919, c[0] + k as i32 * gap, z);
                // (the tallest kinds cut to 40 floors: a gallery of 160-floor towers is a downtown)
                p.floors = p.resolved().floors.min(40);
                if let Some(id) = g.place_building(p) {
                    self.gallery.push(id);
                }
            }
            z += gap;
        }
        self.msg = format!("gallery: {} buildings ({} kinds × {seeds} seeds), rows along +x, kinds along +z", self.gallery.len(), smokesteel_core::buildings::NB);
    }

    pub fn clear_gallery(&mut self, g: &mut Game) {
        for id in std::mem::take(&mut self.gallery) {
            if g.buildings.get(id).copied().flatten().is_some() {
                g.apply(0, Cmd::Edit(Op::Building { id: id as u16, plan: None }));
            }
        }
    }

    /// Update what the crosshair aims at (call every frame while on).
    pub fn update_aim(&mut self, g: &Game) {
        let dir = self.aim_dir(g);
        self.aim = g.raycast(g.cam_pos, dir, 400.0, None).filter(|h| h.body.is_none()).map(|h| ([h.x, h.y, h.z], h.ln));
    }

    /// The cell a placing tool works from: beside the aimed face (fill) or the aimed cell itself (carve, paint).
    fn target(&self, outside: bool) -> Option<[i32; 3]> {
        let (c, n) = self.aim?;
        Some(if outside { [c[0] + n[0], c[1] + n[1], c[2] + n[2]] } else { c })
    }

    /// The brush box at the aim: sitting on the aimed face when filling, centred on the cell otherwise.
    pub fn brush_box(&self, mode: Mode) -> Option<([i32; 3], [i32; 3])> {
        let fill = mode == Mode::Fill;
        let t = self.target(fill)?;
        let n = self.aim?.1;
        let mut lo = [0; 3];
        for a in 0..3 {
            let s = self.size[a].max(1);
            lo[a] = t[a] - s / 2;
            // against the face: the box starts at the target cell along the normal
            if fill && n[a] > 0 {
                lo[a] = t[a];
            } else if fill && n[a] < 0 {
                lo[a] = t[a] - s + 1;
            }
        }
        Some((lo, [lo[0] + self.size[0].max(1), lo[1] + self.size[1].max(1), lo[2] + self.size[2].max(1)]))
    }

    fn send(&mut self, g: &mut Game, op: Op) {
        g.apply(0, Cmd::Edit(op));
        self.msg = format!("{} cells changed", g.edits.last_cells);
    }

    /// Left (primary) or right (secondary) click.
    pub fn click(&mut self, g: &mut Game, primary: bool) {
        let mode = if primary { self.mode } else { Mode::Carve };
        match self.tool {
            Tool::Brush => {
                if let Some((lo, hi)) = self.brush_box(mode) {
                    self.send(g, Op::Brush { shape: self.shape, mode, mat: self.mat, lo, hi });
                }
            }
            Tool::Box | Tool::Select => {
                let Some(t) = self.target(self.tool == Tool::Box && primary && self.mode == Mode::Fill) else { return };
                match self.anchor.take() {
                    None => {
                        self.anchor = Some(t);
                        self.msg = "first corner set: click the opposite corner".into();
                    }
                    Some(a) => {
                        let (lo, hi) = lohi(a, t);
                        if self.tool == Tool::Box {
                            self.send(g, Op::Brush { shape: self.shape, mode, mat: self.mat, lo, hi });
                        } else {
                            self.sel = Some((lo, hi));
                            self.msg = format!("selected {}×{}×{} cells: Copy, Cut or Save prefab", hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]);
                        }
                    }
                }
            }
            Tool::Ground => {
                let Some((c, _)) = self.aim else { return };
                let kind = match (self.ground, primary) {
                    (GroundKind::Raise, false) => GroundKind::Lower,
                    (GroundKind::Lower, false) => GroundKind::Raise,
                    (k, _) => k,
                };
                self.send(g, Op::Ground { kind, mat: if self.mode == Mode::Paint { self.mat } else { 0 }, c, r: self.radius, step: self.step });
            }
            Tool::Extrude => {
                let Some((c, n)) = self.aim else { return };
                if primary {
                    self.send(g, Op::Extrude { c, n, r: self.radius.min(64), d: self.depth });
                } else {
                    // pull in: carve a slab of the same disc
                    let axis = (0..3).find(|&a| n[a] != 0).unwrap_or(1);
                    let (mut lo, mut hi) = ([c[0] - self.radius, c[1] - self.radius, c[2] - self.radius], [c[0] + self.radius + 1, c[1] + self.radius + 1, c[2] + self.radius + 1]);
                    if n[axis] > 0 {
                        lo[axis] = c[axis] - self.depth + 1;
                        hi[axis] = c[axis] + 1;
                    } else {
                        lo[axis] = c[axis];
                        hi[axis] = c[axis] + self.depth;
                    }
                    self.send(g, Op::Brush { shape: Shape::Cylinder, mode: Mode::Carve, mat: 0, lo, hi });
                }
            }
            Tool::Paste => {
                if primary {
                    self.paste(g);
                } else {
                    self.rot = (self.rot + 1) % 4;
                }
            }
            Tool::Building => {
                let Some((c, _)) = self.aim else { return };
                if primary {
                    let mut p = self.plan;
                    p.x = c[0];
                    p.z = c[2];
                    match g.place_building(p) {
                        Some(id) => {
                            self.picked = Some(id);
                            self.msg = format!("placed building {id}: change it in the panel");
                        }
                        None => self.msg = "buildings need the big world".into(),
                    }
                } else {
                    self.picked = g.building_at(c);
                    if let Some(p) = self.picked.and_then(|i| g.buildings[i]) {
                        self.plan = p;
                        self.msg = format!("picked building {}", self.picked.unwrap());
                    } else {
                        self.msg = "no placed building there".into();
                    }
                }
            }
        }
    }

    /// Send the panel's settings to the picked building (or remove it).
    pub fn change_building(&mut self, g: &mut Game, remove: bool) {
        let Some(id) = self.picked else {
            self.msg = "pick a building first (right click on it)".into();
            return;
        };
        let Some(old) = g.buildings.get(id).copied().flatten() else { return };
        let plan = if remove {
            None
        } else {
            let mut p = self.plan;
            p.x = old.x;
            p.z = old.z;
            Some(p)
        };
        g.apply(0, Cmd::Edit(Op::Building { id: id as u16, plan }));
        self.msg = if remove { format!("removed building {id}") } else { format!("rebuilt building {id} (hand edits kept)") };
        if remove {
            self.picked = None;
        }
    }

    pub fn paste(&mut self, g: &mut Game) {
        let Some(cb) = g.edits.clipboard.as_ref() else {
            self.msg = "clipboard empty: select a region and Copy, or load a prefab".into();
            return;
        };
        let Some(t) = self.target(true) else { return };
        let n = cb.turned(self.rot);
        let at = [t[0] - n[0] / 2, t[1], t[2] - n[2] / 2];
        self.send(g, Op::Paste { at, rot: self.rot, mirror: self.flip, air: self.paste_air });
    }

    pub fn copy(&mut self, g: &mut Game, cut: bool) {
        let Some((lo, hi)) = self.sel else {
            self.msg = "nothing selected".into();
            return;
        };
        g.apply(0, Cmd::Edit(Op::Copy { lo, hi }));
        if cut {
            self.send(g, Op::Brush { shape: Shape::Box, mode: Mode::Carve, mat: 0, lo, hi });
        }
        self.tool = Tool::Paste;
        self.msg = format!("{} {}×{}×{}: left click pastes, right click turns", if cut { "cut" } else { "copied" }, hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]);
    }

    pub fn set_mirror(&mut self, g: &mut Game) {
        self.mirror_on = !self.mirror_on;
        let p = if self.mirror_on { self.aim.map(|(c, _)| c[0]) } else { None };
        self.mirror_on = p.is_some();
        g.apply(0, Cmd::Edit(Op::Mirror(p)));
        self.msg = match p {
            Some(x) => format!("mirror plane at x = {x}"),
            None => "mirror off".into(),
        };
    }

    // ---------- prefabs (project `prefabs/` folder) ----------
    pub fn refresh_prefabs(&mut self, dir: Option<std::path::PathBuf>) {
        self.prefabs.clear();
        let Some(d) = dir else { return };
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().map_or(false, |x| x == "prefab") {
                    if let Some(s) = p.file_stem().and_then(|s| s.to_str()) {
                        self.prefabs.push(s.to_string());
                    }
                }
            }
        }
        self.prefabs.sort();
    }
    pub fn save_prefab(&mut self, g: &mut Game, dir: Option<std::path::PathBuf>) {
        let Some(d) = dir else {
            self.msg = "no project folder".into();
            return;
        };
        if let Some((lo, hi)) = self.sel {
            g.apply(0, Cmd::Edit(Op::Copy { lo, hi }));
        }
        let Some(cb) = g.edits.clipboard.as_ref() else {
            self.msg = "select a region first".into();
            return;
        };
        let name: String = self.prefab_name.chars().filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_').collect();
        let name = if name.is_empty() { "piece".to_string() } else { name };
        let p = d.join(format!("{name}.prefab"));
        self.msg = match std::fs::write(&p, cb.to_bytes()) {
            Ok(()) => format!("saved prefab {name} ({}×{}×{})", cb.n[0], cb.n[1], cb.n[2]),
            Err(e) => format!("save failed: {e}"),
        };
        self.refresh_prefabs(Some(d));
    }
    pub fn load_prefab(&mut self, g: &mut Game, dir: Option<std::path::PathBuf>, name: &str) {
        let Some(d) = dir else { return };
        match std::fs::read(d.join(format!("{name}.prefab"))).ok().and_then(|b| Prefab::from_bytes(&b)) {
            Some(p) => {
                self.msg = format!("prefab {name} ({}×{}×{}) ready to paste", p.n[0], p.n[1], p.n[2]);
                g.edits.clipboard = Some(p);
                self.tool = Tool::Paste;
            }
            None => self.msg = format!("could not read prefab {name}"),
        }
    }

    /// Ghost of what a click would do: box outlines over everything.
    pub fn preview(&self, g: &Game, out: &mut Vec<DbgInst>) {
        if !self.on {
            return;
        }
        let edge = |out: &mut Vec<DbgInst>, lo: [i32; 3], hi: [i32; 3], col: [f32; 4]| {
            let (a, b) = (Vec3::new(lo[0] as f32, lo[1] as f32, lo[2] as f32) * VS, Vec3::new(hi[0] as f32, hi[1] as f32, hi[2] as f32) * VS);
            let w = 0.012 + (b - a).length() * 0.002;
            for i in 0..12 {
                let (ax, k) = (i / 4, i % 4);
                let (u, v) = ((ax + 1) % 3, (ax + 2) % 3);
                let mut p0 = a;
                p0[u] = if k & 1 == 0 { a[u] } else { b[u] };
                p0[v] = if k & 2 == 0 { a[v] } else { b[v] };
                let mut c = p0;
                c[ax] = (a[ax] + b[ax]) * 0.5;
                let mut s = Vec3::splat(w);
                s[ax] = (b[ax] - a[ax]).abs() + w;
                out.push(DbgInst { m: Mat4::from_scale_rotation_translation(s, glam::Quat::IDENTITY, c).to_cols_array_2d(), col, xray: true, ball: false });
            }
        };
        let col = match self.mode {
            Mode::Fill => [0.3, 1.0, 0.4, 1.0],
            Mode::Carve => [1.0, 0.35, 0.3, 1.0],
            Mode::Paint => [0.4, 0.7, 1.0, 1.0],
            Mode::Smooth => [1.0, 0.9, 0.3, 1.0],
        };
        match self.tool {
            Tool::Brush => {
                if let Some((lo, hi)) = self.brush_box(self.mode) {
                    edge(out, lo, hi, col);
                }
            }
            Tool::Box | Tool::Select => {
                if let (Some(a), Some(t)) = (self.anchor, self.target(self.tool == Tool::Box && self.mode == Mode::Fill)) {
                    let (lo, hi) = lohi(a, t);
                    edge(out, lo, hi, if self.tool == Tool::Select { [1.0, 1.0, 1.0, 1.0] } else { col });
                } else if let Some(t) = self.target(self.tool == Tool::Box && self.mode == Mode::Fill) {
                    edge(out, t, [t[0] + 1, t[1] + 1, t[2] + 1], col);
                }
                if let Some((lo, hi)) = self.sel {
                    edge(out, lo, hi, [1.0, 1.0, 1.0, 0.8]);
                }
            }
            Tool::Ground | Tool::Extrude => {
                if let Some((c, _)) = self.aim {
                    let r = self.radius;
                    edge(out, [c[0] - r, c[1], c[2] - r], [c[0] + r + 1, c[1] + 1, c[2] + r + 1], col);
                }
            }
            Tool::Building => {
                if let Some(s) = self.picked.and_then(|i| g.outskirts.as_ref()?.store.terrain.structures.placed(i)) {
                    edge(out, s.lo, s.hi, [1.0, 0.8, 0.2, 1.0]);
                } else if let Some((c, _)) = self.aim {
                    let p = self.plan.resolved();
                    let (w, d) = if p.rot % 2 == 1 { (p.d, p.w) } else { (p.w, p.d) };
                    edge(out, [c[0] - w / 2, c[1], c[2] - d / 2], [c[0] + w - w / 2, c[1] + 60 * p.floors.min(30), c[2] + d - d / 2], [1.0, 0.8, 0.2, 1.0]);
                }
            }
            Tool::Paste => {
                if let (Some(cb), Some(t)) = (g.edits.clipboard.as_ref(), self.target(true)) {
                    let n = cb.turned(self.rot);
                    let at = [t[0] - n[0] / 2, t[1], t[2] - n[2] / 2];
                    edge(out, at, [at[0] + n[0], at[1] + n[1], at[2] + n[2]], [0.9, 0.6, 1.0, 1.0]);
                }
            }
        }
        if let Some(p) = g.edits.mirror {
            let y = g.cam_pos.y / VS;
            let z = g.cam_pos.z / VS;
            edge(out, [p, y as i32 - 40, z as i32 - 40], [p, y as i32 + 40, z as i32 + 40], [1.0, 0.4, 1.0, 0.6]);
        }
    }

    /// The panel (hold Q to use it with the mouse).
    pub fn ui(&mut self, ctx: &egui::Context, g: &mut Game, prefab_dir: Option<std::path::PathBuf>) {
        if !self.on {
            return;
        }
        use egui::RichText;
        egui::Window::new("Build mode (B)").anchor(egui::Align2::LEFT_TOP, [10.0, 40.0]).resizable(false).show(ctx, |ui| {
            ui.label(RichText::new("left: apply / hold to paint / drag a box · Ctrl+left: opposite · hold right: look · WASD fly").weak());
            ui.horizontal_wrapped(|ui| {
                for (t, name) in TOOLS {
                    if ui.selectable_label(self.tool == t, name).clicked() {
                        self.tool = t;
                        self.anchor = None;
                    }
                }
            });
            ui.separator();
            if matches!(self.tool, Tool::Brush | Tool::Box | Tool::Ground) {
                ui.horizontal(|ui| {
                    for (m, n) in [(Mode::Fill, "Fill"), (Mode::Carve, "Carve"), (Mode::Paint, "Paint"), (Mode::Smooth, "Smooth")] {
                        if self.tool == Tool::Ground && matches!(m, Mode::Carve | Mode::Smooth) {
                            continue;
                        }
                        ui.selectable_value(&mut self.mode, m, n);
                    }
                });
            }
            if matches!(self.tool, Tool::Brush | Tool::Box) {
                ui.horizontal(|ui| {
                    for (s, n) in [(Shape::Box, "Box"), (Shape::Sphere, "Sphere"), (Shape::Cylinder, "Cylinder")] {
                        ui.selectable_value(&mut self.shape, s, n);
                    }
                });
            }
            if self.tool == Tool::Brush {
                ui.horizontal(|ui| {
                    ui.label("size (cells)");
                    for a in 0..3 {
                        ui.add(egui::DragValue::new(&mut self.size[a]).range(1..=128));
                    }
                });
                ui.label(RichText::new(format!("= {:.2} × {:.2} × {:.2} m", self.size[0] as f32 * VS, self.size[1] as f32 * VS, self.size[2] as f32 * VS)).weak());
            }
            if self.tool == Tool::Ground {
                ui.horizontal(|ui| {
                    for (k, n) in [(GroundKind::Raise, "Raise"), (GroundKind::Lower, "Lower"), (GroundKind::Flatten, "Flatten"), (GroundKind::Smooth, "Smooth")] {
                        ui.selectable_value(&mut self.ground, k, n);
                    }
                });
                ui.add(egui::Slider::new(&mut self.step, 1..=40).text("step (cells)"));
            }
            if matches!(self.tool, Tool::Ground | Tool::Extrude) {
                ui.add(egui::Slider::new(&mut self.radius, 1..=120).text("radius (cells)"));
            }
            if self.tool == Tool::Extrude {
                ui.add(egui::Slider::new(&mut self.depth, 1..=64).text("depth (cells)"));
            }
            if matches!(self.tool, Tool::Brush | Tool::Box) || (self.tool == Tool::Ground && self.mode == Mode::Paint) {
                let mats = &*smokesteel_core::material::MATERIALS;
                egui::ComboBox::from_label("material").selected_text(mats[self.mat as usize].name).show_ui(ui, |ui| {
                    for (i, m) in mats.iter().enumerate().skip(1) {
                        ui.selectable_value(&mut self.mat, i as u8, m.name);
                    }
                });
            }
            if matches!(self.tool, Tool::Select | Tool::Paste) {
                ui.horizontal(|ui| {
                    if ui.button("Copy").clicked() {
                        self.copy(g, false);
                    }
                    if ui.button("Cut").clicked() {
                        self.copy(g, true);
                    }
                    if ui.button("Delete").clicked() {
                        if let Some((lo, hi)) = self.sel {
                            self.send(g, Op::Brush { shape: Shape::Box, mode: Mode::Carve, mat: 0, lo, hi });
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(format!("turn {}°", self.rot as u32 * 90));
                    if ui.button("Turn (R)").clicked() {
                        self.rot = (self.rot + 1) % 4;
                    }
                    ui.checkbox(&mut self.flip, "mirror");
                    ui.checkbox(&mut self.paste_air, "paste air");
                });
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.prefab_name);
                    if ui.button("Save prefab").clicked() {
                        self.save_prefab(g, prefab_dir.clone());
                    }
                });
                if !self.prefabs.is_empty() {
                    ui.label("prefabs:");
                    ui.horizontal_wrapped(|ui| {
                        for n in self.prefabs.clone() {
                            if ui.button(&n).clicked() {
                                self.load_prefab(g, prefab_dir.clone(), &n);
                            }
                        }
                    });
                }
            }
            if self.tool == Tool::Building {
                use smokesteel_core::buildings::{BUILDINGS, NB};
                let kinds = &*BUILDINGS;
                egui::ComboBox::from_label("kind").selected_text(kinds[self.plan.kind as usize % NB].name).show_ui(ui, |ui| {
                    for (i, k) in kinds.iter().enumerate() {
                        ui.selectable_value(&mut self.plan.kind, i as u8, k.name);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("seed");
                    ui.add(egui::DragValue::new(&mut self.plan.seed));
                    if ui.button("new").clicked() {
                        self.plan.seed = self.plan.seed.wrapping_mul(747796405).wrapping_add(2891336453) % 100000;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("floors (0 = by seed)");
                    ui.add(egui::DragValue::new(&mut self.plan.floors).range(0..=60));
                });
                ui.horizontal(|ui| {
                    ui.label("size cells (0 = by seed)");
                    ui.add(egui::DragValue::new(&mut self.plan.w).range(0..=800));
                    ui.add(egui::DragValue::new(&mut self.plan.d).range(0..=800));
                });
                ui.horizontal(|ui| {
                    ui.label("facing");
                    for (r, n) in [(0u8, "−z"), (1, "+x"), (2, "+z"), (3, "−x")] {
                        ui.selectable_value(&mut self.plan.rot, r, n);
                    }
                });
                ui.label(RichText::new("left click places · Ctrl+left picks a placed one").weak());
                ui.horizontal(|ui| {
                    if ui.button("Gallery: every kind × 4 seeds").clicked() {
                        self.place_gallery(g, 4);
                    }
                    if ui.add_enabled(!self.gallery.is_empty(), egui::Button::new("Clear gallery")).clicked() {
                        self.clear_gallery(g);
                    }
                });
                ui.horizontal(|ui| {
                    let picked = self.picked.is_some();
                    if ui.add_enabled(picked, egui::Button::new("Rebuild picked")).clicked() {
                        self.change_building(g, false);
                    }
                    if ui.add_enabled(picked, egui::Button::new("Remove picked")).clicked() {
                        self.change_building(g, true);
                    }
                });
                if let Some(i) = self.picked {
                    ui.label(RichText::new(format!("picked: building {i}")).weak());
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.add_enabled(g.edits.can_undo(), egui::Button::new("Undo")).clicked() {
                    g.apply(0, Cmd::Undo);
                }
                if ui.add_enabled(g.edits.can_redo(), egui::Button::new("Redo")).clicked() {
                    g.apply(0, Cmd::Redo);
                }
                if ui.selectable_label(self.mirror_on, "Mirror (M)").clicked() {
                    self.set_mirror(g);
                }
                ui.checkbox(&mut g.edits.no_support, "no falling");
            });
            let (u, r, cells) = g.edits.history();
            ui.label(RichText::new(format!("history: {u} undo, {r} redo, {:.1} M cells kept", cells as f32 / 1e6)).weak());
            if let Some((c, _)) = self.aim {
                ui.label(RichText::new(format!("aim cell {} {} {} ({:.2}, {:.2}, {:.2} m)", c[0], c[1], c[2], c[0] as f32 * VS, c[1] as f32 * VS, c[2] as f32 * VS)).weak());
            }
            if !self.msg.is_empty() {
                ui.label(&self.msg);
            }
        });
    }
}
