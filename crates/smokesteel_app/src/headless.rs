//! Headless mode: run the game with scripted input at a fixed 60 Hz and save PNG screenshots, with no window,
//! no focus change and no audio device. Used to check visuals without touching the user's desktop.
//!
//! `smokesteel --shot out.png [--size 1280x720] [--script "start; eye 4.85 1.8 1.4; look 3.14 -0.1; wait 0.5"]`
//! or `--script-file path`. Commands (separated by `;` or new lines):
//!   start | sandbox            start heist mode / sandbox (all tools)
//!   pos X Z                    stand on the floor at (X, Z) metres
//!   eye X Y Z                  put the camera (eye) at a point
//!   look YAW PITCH             set view angles (radians; yaw π looks down +z)
//!   aim X Y Z                  look at a point
//!   tool N                     select tool 1–8
//!   fire S | alt S             hold left / right mouse for S seconds
//!   down B | up B              press / release mouse button B (0 left, 2 right) and keep it
//!   key K S | tap K            hold a key (W A S D Space C Shift V E F R B) for S seconds / press it once
//!   wheel N                    mouse wheel steps (+ down)
//!   wait S                     simulate S seconds
//!   money N | ap               set money / load AP rounds
//!   burn X Y Z S               a fire with a smoke column at a point for S seconds
//!   drop X Y Z                 add one water particle
//!   boom X Y Z                 pipe-bomb explosion at a point
//!   shop | close | pause       open the shop / close it / pause
//!   ui on|off                  draw the HUD or not
//!   shadows on|off             toggle sun shadows
//!   detail all|none|NAMES      run with these detail sims, the rest on the coarse core (names: core detail.rs)
//!   shot FILE                  save a screenshot now
//!   expect NAME OP V           QA check: a metric (see `metric`) compared with < <= > >= == != ; logs PASS/FAIL
//!   soak S SEED                QA: S seconds of seeded random input, checks every second for broken state
//! Any FAIL line or error makes the process exit with code 1 (the `--qa` runner in qa.rs relies on it).

use std::path::{Path, PathBuf};

use smokesteel_core::math::v3;
use smokesteel_core::{Game, Key};

use crate::hud::{EguiPainter, Hud};
use crate::render::Renderer;

const DT: f32 = 1.0 / 60.0;

pub fn parse_key(s: &str) -> Option<Key> {
    Some(match s.to_ascii_lowercase().as_str() {
        "w" => Key::W,
        "a" => Key::A,
        "s" => Key::S,
        "d" => Key::D,
        "space" => Key::Space,
        "c" => Key::C,
        "shift" => Key::Shift,
        "v" => Key::V,
        "h" => Key::H,
        "n" => Key::N,
        "e" => Key::E,
        "f" => Key::F,
        "r" => Key::R,
        "b" => Key::B,
        "t" => Key::T,
        "esc" => Key::Esc,
        "tab" => Key::Tab,
        "l" => Key::F,
        "q" => Key::Q,
        d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() => Key::Digit(d.as_bytes()[0] - b'0'),
        _ => return None,
    })
}

/// Blasts still to set off while a bench runs (`spam`).
struct Spam {
    left: usize,
    per: usize,
    at: [f32; 3],
    r: f32,
    tool: usize,
    seed: u64,
}

struct Ctx {
    spam: Option<Spam>,
    game: Game,
    r: Renderer,
    hud: Hud,
    egui: EguiPainter,
    ui: bool,
    t: f64,
    log: Vec<String>,
    shots: usize,
    debug: crate::debug::Debug,
    dbg: crate::dbgview::DbgView,
    ed: crate::editor::Editor,
    fails: usize,
}

impl Ctx {
    /// This frame's share of the edit spam.
    fn spam_step(&mut self) {
        let Some(s) = self.spam.as_mut() else { return };
        let om = self.game.outskirts.as_ref().map_or(v3(0.0, 0.0, 0.0), |o| o.origin_m());
        for _ in 0..s.per.min(s.left) {
            let mut rnd = || {
                s.seed ^= s.seed << 13;
                s.seed ^= s.seed >> 7;
                s.seed ^= s.seed << 17;
                (s.seed >> 11) as f32 / (1u64 << 53) as f32 * 2.0 - 1.0
            };
            let p = v3(s.at[0] + rnd() * s.r, s.at[1] + rnd() * s.r, s.at[2] + rnd() * s.r) - om;
            self.game.explode(p, s.tool, None);
        }
        s.left -= s.per.min(s.left);
        if s.left == 0 {
            self.spam = None;
        }
    }

    /// A named number about the running game, for `expect` and the QA runner. Also any debug counter as
    /// `system:counter` (lower case, spaces as `_`), e.g. `bodies:awake`.
    fn metric(&self, name: &str) -> Option<f64> {
        let g = &self.game;
        let os = g.outskirts.as_ref();
        let v = match name {
            "bodies" => g.bodies.len() as f64,
            "people" => g.chars.len() as f64,
            "ragdolls" => g.chars.iter().filter(|c| c.ragdoll).count() as f64,
            "water" => g.water.n as f64,
            "charges" => g.charges.len() as f64,
            "vehicles" => g.vehicles.len() as f64,
            "plants" => g.veg.count as f64,
            "residents" => g.people.residents.iter().filter(|r| !r.dead).count() as f64,
            "crowd" => g.people.crowd.len() as f64,
            // nearest walker to the player (global metres)
            "walker_x" | "walker_z" | "walker_d" => {
                let me = g.pl.p;
                let w = g.people.crowd.iter().min_by(|a, b| a.pos.dist(me).total_cmp(&b.pos.dist(me)));
                w.map_or(-1.0, |w| match name { "walker_x" => w.pos.x, "walker_z" => w.pos.z, _ => w.pos.dist(me) } as f64)
            }
            "fleeing" => g.people.residents.iter().filter(|r| r.flee.is_some()).count() as f64,
            "plant_tiles" => g.veg.tiles.len() as f64,
            "driving" => g.driving.is_some() as i32 as f64,
            "vehicle_speed" => g.driving.map_or(g.vehicles.last(), |i| g.vehicles.get(i)).map_or(0.0, |v| v.speed()) as f64,
            // (vehicle_*: the one driven, else the last placed) how upright it is (1 wheels down, −1 on its roof) and how many wheels touch
            "vehicle_up" => g.driving.map_or(g.vehicles.last(), |i| g.vehicles.get(i)).map_or(0.0, |v| v.q.rot(smokesteel_core::math::V3::Y).y) as f64,
            "vehicle_wheels" => g.driving.map_or(g.vehicles.last(), |i| g.vehicles.get(i)).map_or(0, |v| v.comp.iter().filter(|&&c| c > 0.0).count()) as f64,
            "vehicle_x" => g.driving.map_or(g.vehicles.last(), |i| g.vehicles.get(i)).map_or(0.0, |v| v.pos.x) as f64,
            "vehicle_z" => g.driving.map_or(g.vehicles.last(), |i| g.vehicles.get(i)).map_or(0.0, |v| v.pos.z) as f64,
            "napalm_age" => (0..g.water.n).filter(|&i| g.water.kind[i] == smokesteel_core::fluids::fluid::NAPALM).map(|i| g.water.age[i]).fold(0.0f32, f32::max) as f64,
            "napalm" => (0..g.water.n).filter(|&i| g.water.kind[i] == smokesteel_core::fluids::fluid::NAPALM).count() as f64,
            "water_y" => (0..g.water.n).map(|i| g.water.p[i].y as f64).sum::<f64>() / g.water.n.max(1) as f64 + g.world_origin().y as f64,
            "smoke" => g.smoke.live() as f64,
            "clouds" => g.clouds().len() as f64,
            "fires" => (g.fires.len() + g.blocks.cells()) as f64,
            "blocks" => g.blocks.on.len() as f64,
            "edit_cells" => g.edits.last_cells as f64,
            "buildings" => g.buildings.iter().flatten().count() as f64,
            // resting pieces with nothing under them (must be 0: nothing hangs)
            "coarse" => g.coarse_made as f64,
            "load" => g.loads.last_use as f64,
            "collapses" => g.loads.collapses as f64,
            "voids" => g.outskirts.as_ref().map_or(0, |o| o.store.terrain.void_count()) as f64,
            // (at rest for longer than the audit takes to come round, `AUDIT_TICKS`: it wakes what lost its support, so
            // only a piece it fails to bring down counts)
            "hovering" => (0..g.bodies.len()).filter(|&i| g.bodies[i].sleep && g.bodies[i].still > 0.5 && !g.has_support(i)).count() as f64,
            "building_floors" => g.buildings.iter().flatten().last().map_or(0.0, |p| p.floors as f64),
            "edit_undo" => g.edits.history().0 as f64,
            "edit_redo" => g.edits.history().1 as f64,
            "blocks_lit" => g.blocks.lit as f64,
            "rooms" => g.rooms.rooms.len() as f64,
            "body_fires" => g.bodies.iter().map(|b| b.fire.len()).sum::<usize>() as f64,
            "zones_lit" => g.bodies.iter().filter_map(|b| b.zones.as_ref()).map(|z| z.lit()).sum::<usize>() as f64,
            "zoned" => g.bodies.iter().filter(|b| b.zones.is_some()).count() as f64,
            "body_mass" => g.bodies.iter().map(|b| b.m).sum::<f32>() as f64,
            "hot" => g.heat.len() as f64,
            // detail sims that are off and still hold something (must be 0 after a tick)
            "detail_left" => g.detail_left().len() as f64,
            "money" => g.money as f64,
            "tick" => g.tick as f64,
            "wet" => g.weather.wet as f64,
            "swim" => g.pl.swim as u8 as f64,
            "player_hp" => g.pl_hp as f64,
            "npc_shots" => g.npc_shots as f64,
            "npc_hits" => g.npc_hits as f64,
            "nav_plans" => g.nav_plans as f64,
            "nav_blocked" => g.nav_blocked as f64,
            "floating" => g.buoy.floating as f64,
            "water_level" => g.water_level(g.pl.p + smokesteel_core::math::v3(0.0, 0.3, 0.0)).map_or(-1e9, |l| l as f64),
            "snow_cover" => g.weather.snow_cover as f64,
            "wind" => g.wind.len() as f64,
            "hour" => g.weather.now.hour as f64,
            "doused" => g.weather.doused as f64,
            "player_y" => g.pl.p.y as f64,
            "player_gy" => os.map(|o| o.to_global(g.pl.p).y).unwrap_or(g.pl.p.y) as f64,
            "on_ground" => g.pl.ground as u8 as f64,
            "nonfinite" => self.nonfinite() as f64,
            "hash" => (g.state_hash() & 0xffff_ffff) as f64,
            "tris" => self.r.triangle_count() as f64,
            "moves" => self.r.stats.view_moves as f64,
            "store_chunks" => os.map(|o| o.store.edited.len()).unwrap_or(0) as f64,
            "world_pages" => g.world.mat.page_count() as f64,
            "calls" => g.calls.len() as f64,
            "rockets" => g.rockets.len() as f64,
            "pieces_settled" => g.gov.pieces_baked as f64,
            "pieces_cold" => g.bodies.iter().filter(|b| b.is_cold()).count() as f64,
            "cold_kb" => g.bodies.iter().filter_map(|b| b.cold.as_ref()).map(|c| c.bytes()).sum::<usize>() as f64 / 1024.0,
            "body_kb" => g.bodies.iter().map(|b| b.gm.len() * 4).sum::<usize>() as f64 / 1024.0,
            "pieces_made" => g.gov.pieces_made as f64,
            "resolved_fires" => g.resolved.fires as f64,
            "resolved_pieces" => g.resolved.pieces as f64,
            "resolved_heat" => g.resolved.heat as f64,
            "plumes" => g.plumes.len() as f64,
            "hidden_fires" => g.resolved.hidden_fires as f64,
            // awake loose bodies more than 2 m over what is under them and still rising (a chunk lifting itself off
            // is the bug; one lodged in a tree crown rests on the next column's leaves, so height alone says nothing)
            "bodies_rising" => g.bodies.iter().filter(|b| !b.sleep && b.v.y > 0.2 && body_gap(g, b) > 2.0).count() as f64,
            "shows" => g.shows.len() as f64,
            "cols_volume" => g.cols.volume(None) as f64,
            // water standing in craters (their own level, wherever the player is)
            "pool_volume" => g.outskirts.as_ref().map_or(0.0, |o| o.store.terrain.pools().iter().map(|p| p.volume() as f64).sum()),
            "cols_lava" => g.cols.volume(Some(smokesteel_core::fluids::fluid::LAVA)) as f64,
            "falls" => g.cols.falls.len() as f64,
            "ripples" => g.cols.ripples.len() as f64,
            "puffs" => g.puffs.len() as f64,
            "cols_pages" => g.cols.pages.len() as f64,
            "cols_quenched" => g.cols.stats.quenched as f64,
            "cols_splashed" => g.cols.stats.splashed as f64,
            "cols_awake" => g.cols.stats.awake as f64,
            "cols_ms" => g.cols.stats.ms as f64,
            "cols_geom_ms" => g.cols.stats.geom_ms as f64,
            "cols_set" => g.cols.stats.set as f64,
            "rooms_asleep" => self.r.near_rooms().1 as f64,
            "rooms_made" => self.r.near_rooms().2 as f64,
            "heaps" => g.outskirts.as_ref().map_or(0, |o| o.store.terrain.heap_count()) as f64,
            "lumps" => g.rubble.lumps.len() as f64,
            "awake" => g.bodies.iter().filter(|b| !b.sleep).count() as f64,
            "unfinished" => {
                let v = g.unfinished();
                for l in &v {
                    println!("unfinished: {l}");
                }
                v.len() as f64
            }
            "rubble" => g.rubble.made as f64,
            "scars" => g.outskirts.as_ref().map_or(0, |o| o.store.terrain.scars().len()) as f64,
            "ground_y" => {
                let p = g.pl.p;
                g.outskirts.as_ref().map_or(0.0, |o| o.store.terrain.height(p.x, p.z)) as f64
            }
            "gas_total" => g.gas.total.iter().sum::<f32>() as f64,
            // far building slices still to build, and what the far meshes hold (MB)
            "far_todo" => self.r.far_load().0 as f64,
            "far_mb" => self.r.far_load().1 as f64,
            "near_pending" => self.r.near_pending() as f64,
            "mem_mb" => crate::devlog::process_mb() as f64,
            "gov_spend" => g.gov.spend() as f64,
            k if k.starts_with("gov_") => {
                let id = &k[4..];
                let i = smokesteel_core::governor::KNOBS.iter().position(|r| r.id == id)?;
                g.gov.level[i] as f64
            }
            _ => {
                let (sys, cn) = name.split_once(':')?;
                let norm = |s: &str| s.to_lowercase().replace(' ', "_");
                let s = smokesteel_core::probe::systems().iter().find(|s| norm(s.name) == sys)?;
                let c = s.counters.iter().find(|c| norm(c.name) == cn)?;
                (c.get)(g) as f64
            }
        };
        Some(v)
    }

    /// Positions that went NaN/inf: player, bodies, people, water.
    fn nonfinite(&self) -> usize {
        let g = &self.game;
        let bad = |p: smokesteel_core::math::V3| !(p.x.is_finite() && p.y.is_finite() && p.z.is_finite());
        bad(g.pl.p) as usize
            + bad(g.cam_pos) as usize
            + g.bodies.iter().filter(|b| bad(b.pos)).count()
            + g.chars.iter().filter(|c| bad(c.pos)).count()
            + g.water.p[..g.water.n.min(g.water.p.len())].iter().filter(|p| bad(**p)).count()
    }

    /// Simulate and draw one frame without the HUD or a readback (soak runs exercise the renderer too).
    fn frame(&mut self) {
        self.game.step(DT);
        self.t += DT as f64;
        self.game.fx.sounds.clear();
        self.r.sync(&mut self.game);
        self.r.render(&self.game, &mut |_, _, _, _| {});
        self.r.device.poll(wgpu::Maintain::Wait);
    }

    /// Seeded random input for `secs` seconds; every second checks the state is still sane.
    fn soak(&mut self, secs: f32, seed: u64) {
        use smokesteel_core::input::Cmd;
        let mut st = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut rnd = move || {
            st ^= st << 13;
            st ^= st >> 7;
            st ^= st << 17;
            st
        };
        const KEYS: [Key; 8] = [Key::W, Key::A, Key::S, Key::D, Key::Space, Key::Shift, Key::C, Key::E];
        let frames = (secs / DT) as u32;
        let mut held: Vec<Key> = Vec::new();
        for f in 0..frames {
            if f % 15 == 0 {
                let cmd = match rnd() % 9 {
                    0 | 1 => {
                        let k = KEYS[(rnd() % KEYS.len() as u64) as usize];
                        if let Some(i) = held.iter().position(|h| *h == k) {
                            held.remove(i);
                            Cmd::KeyUp(k)
                        } else {
                            held.push(k);
                            Cmd::KeyDown(k)
                        }
                    }
                    2 | 3 => Cmd::Look((rnd() % 400) as f32 - 200.0, (rnd() % 160) as f32 - 80.0),
                    4 => Cmd::Select((rnd() % smokesteel_core::tools::NTOOLS as u64) as usize),
                    5 => Cmd::MouseDown(if rnd() % 3 == 0 { 2 } else { 0 }),
                    6 => Cmd::MouseUp(if rnd() % 2 == 0 { 2 } else { 0 }),
                    7 => Cmd::Wheel((rnd() % 3) as i32 - 1),
                    _ => Cmd::KeyUp(Key::E),
                };
                self.game.apply(0, cmd);
            }
            if f % 20 == 0 {
                self.frame();
            } else {
                self.game.step(DT);
                self.t += DT as f64;
                self.game.fx.sounds.clear();
            }
            if f % 60 == 59 {
                let bad = self.nonfinite();
                if bad > 0 {
                    self.fails += 1;
                    self.log.push(format!("FAIL soak seed {seed}: {bad} non-finite positions at {:.0} s", f as f32 * DT));
                    return;
                }
            }
        }
        for k in held {
            self.game.key_up(k);
        }
        self.game.mouse_up(0);
        self.game.mouse_up(2);
        self.log.push(format!("PASS soak seed {seed}: {secs:.0} s, {} bodies, {} fires, tick {}", self.game.bodies.len(), self.game.fires.len(), self.game.tick));
    }

    fn counts(&self) -> crate::debug::Counts {
        crate::debug::Counts {
            water: self.game.water.n,
            people: (self.game.chars.iter().filter(|c| !c.ragdoll).count(), self.game.chars.iter().filter(|c| c.ragdoll).count()),
            drops: self.game.blood.live(),
            decals: self.game.blood.decals.len(),
            smoke: self.game.smoke.live(),
            plumes: self.game.smoke.plumes.iter().filter(|p| p.alive).count(),
            bodies: self.game.bodies.len(),
            tris: self.r.triangle_count(),
            size: (self.r.width, self.r.height),
            vsync: false,
            fps_cap: None,
            timescale: 1.0,
            gpu: self.r.adapter_name.clone(),
            window: crate::debug::window_line(&self.game, &self.r.stats),
            gov: self.game.gov.clone(),
            att: self.game.resolved,
        }
    }

    /// One whole frame: step, sync, render, wait for the GPU (what `bench` times, untimed).
    fn frame_once(&mut self) {
        let (w, h) = (self.r.width, self.r.height);
        self.game.step(DT);
        self.game.fx.sounds.clear();
        self.t += DT as f64;
        self.r.sync(&mut self.game);
        let vp = self.r.view_proj(&self.game);
        let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32))), time: Some(self.t), ..Default::default() };
        let (out, _) = self.hud.run(raw, &mut self.game, vp, (w, h), self.ui, &mut |_, _| {});
        let ctx = self.hud.ctx.clone();
        let egui = &mut self.egui;
        self.r.render(&self.game, &mut |device, queue, enc, view| egui.paint(&ctx, out.clone(), device, queue, enc, view, (w, h)));
        self.r.device.poll(wgpu::Maintain::Wait);
    }

    fn step(&mut self, secs: f32) {
        let n = (secs / DT).round().max(1.0) as i32;
        for _ in 0..n {
            self.game.step(DT);
            self.t += DT as f64;
        }
        self.game.fx.sounds.clear();
    }

    fn shot(&mut self, path: &Path) {
        let (w, h) = (self.r.width, self.r.height);
        self.game.events.on = self.dbg.open || self.dbg.on || self.game.events.on;
        let demo_z = (smokesteel_core::level::WING_Z[0] - smokesteel_core::level::WZ) as f32 * smokesteel_core::world::VS;
        self.dbg.zone(self.game.playing && self.game.outskirts.is_none() && self.game.cam_pos.z > demo_z);
        self.dbg.build(&self.game);
        self.r.debug = self.dbg.insts.clone();
        if self.ed.on {
            self.ed.update_aim(&self.game);
            self.ed.preview(&self.game, &mut self.r.debug);
        }
        self.r.sync(&mut self.game);
        self.r.settle_exposure(&self.game);
        // one throwaway frame for the view meter, then adapt to it fully
        let ed_on = self.ed.on;
        self.r.hide_tool = ed_on;
        self.r.render(&self.game, &mut |_, _, _, _| {});
        self.r.postfx.settle(&self.r.device, &self.r.queue);
        let vp = self.r.view_proj(&self.game);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32))),
            time: Some(self.t),
            ..Default::default()
        };
        // run egui twice so first-frame layout (areas measure themselves) settles
        let counts = self.counts();
        let dbg = &mut self.debug;
        let dv = &mut self.dbg;
        let ed = &mut self.ed;
        let pd = dv.project.dir("prefabs");
        let (mut first, _) = self.hud.run(raw.clone(), &mut self.game, vp, (w, h), self.ui && !ed_on, &mut |c, gm| { dv.ui(c, gm); ed.ui(c, gm, pd.clone()); drop(dbg.ui(c, &counts)) });
        let (o2, _) = self.hud.run(raw.clone(), &mut self.game, vp, (w, h), self.ui && !ed_on, &mut |c, gm| { dv.ui(c, gm); ed.ui(c, gm, pd.clone()); drop(dbg.ui(c, &counts)) });
        first.textures_delta.append(o2.textures_delta);
        let (mut out, _) = self.hud.run(raw, &mut self.game, vp, (w, h), self.ui && !ed_on, &mut |c, gm| { dv.ui(c, gm); ed.ui(c, gm, pd.clone()); drop(dbg.ui(c, &counts)) });
        // keep texture uploads (the font atlas) from the settling pass
        first.textures_delta.append(std::mem::take(&mut out.textures_delta));
        out.textures_delta = first.textures_delta;
        let ctx = self.hud.ctx.clone();
        let egui = &mut self.egui;
        let game = &self.game;
        self.r.render(game, &mut |device, queue, enc, view| egui.paint(&ctx, out.clone(), device, queue, enc, view, (w, h)));
        let px = self.r.read_pixels();
        match write_png(path, w, h, &px) {
            Ok(()) => self.log.push(format!("shot {} ({w}x{h}) eye {:.2} view {:.2} metered {:.3} hot {:.2}", path.display(), self.r.gi.exposure, self.r.postfx.view_k, self.r.postfx.metered, self.r.postfx.hot)),
            Err(e) => self.log.push(format!("shot {} failed: {e}", path.display())),
        }
        self.shots += 1;
    }

    fn run(&mut self, cmd: &str, default_shot: &Path) -> Result<(), String> {
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        if parts.is_empty() || parts[0].starts_with('#') {
            return Ok(());
        }
        let f = |i: usize| -> Result<f32, String> { parts.get(i).and_then(|s| s.parse().ok()).ok_or_else(|| format!("bad number in `{cmd}`")) };
        let g = &mut self.game;
        match parts[0] {
            "start" => g.start(false),
            "sandbox" => g.start(true),
            "outskirts" => {
                // the big-world sandbox (all tools)
                self.game = Game::new_outskirts(1);
                self.dbg.project.apply(&mut self.game);
                self.r.load_world(&mut self.game);
                self.game.start(true);
                self.step(DT);
            }
            "winfo" => {
                // big world: where the window is and what moving it cost
                if let Some(os) = g.outskirts.as_ref() {
                    let gp = os.to_global(g.pl.p);
                    let line = format!("bodies {} player {:?} cam {:?} dir {:?} · view {:?} moves {} · store {} chunks {} KB · world {} pages", g.bodies.len(), gp, g.cam_pos, g.cam_dir, self.r.stats.view, self.r.stats.view_moves, os.store.edited.len(), os.store.edited_bytes() / 1024, g.world.mat.page_count()) + &format!(" · renderer shift {:.1} / stream {:.1} / far {:.1} ms · pending {:?}", self.r.stats.load_ms[0], self.r.stats.load_ms[1], self.r.stats.load_ms[2], self.r.stats.stream) + &format!(" · ground tiles {:?} tris {} · lod {:?} fading {:?}", self.r.ground_counts(), self.r.triangle_count(), self.r.lod_counts(), self.r.lod_fading()) + &format!(" · lod batch {:?} · near pending {} chunks {} batch {:?}", *crate::lod::LAST.lock().unwrap(), self.r.near_pending(), self.r.near_count(), *crate::near::LAST.lock().unwrap()) + &format!(" · near rooms {:?}", self.r.near_rooms()) + &format!(" · fires {} · gas clouds {} pages {}", g.fires.len(), g.gas.boxes.len(), g.gas.c.page_count());
                    self.log.push(line);
                }
            }
            "ignite" => {
                // big world: set everything flammable within R m of global point X Y Z alight
                // (sandbox / test room: window metres)
                let c = v3(f(1)?, f(2)?, f(3)?) - g.outskirts.as_ref().map_or(v3(0.0, 0.0, 0.0), |os| os.origin_m());
                let r = f(4)?;
                let vs = smokesteel_core::world::VS;
                let n = (r / vs).ceil() as i32;
                let (cx, cy, cz) = ((c.x / vs) as i32, (c.y / vs) as i32, (c.z / vs) as i32);
                let mut lit = 0;
                let mut seen = std::collections::BTreeMap::new();
                for y in cy - n..=cy + n {
                    for z in cz - n..=cz + n {
                        for x in cx - n..=cx + n {
                            if !smokesteel_core::world::in_bounds(x, y, z) || ((x - cx).pow(2) + (y - cy).pow(2) + (z - cz).pow(2)) > n * n {
                                continue;
                            }
                            let k = smokesteel_core::world::idx(x, y, z);
                            let mt = smokesteel_core::material::material(g.world.mat[k]);
                            *seen.entry(mt.name).or_insert(0) += 1;
                            if mt.ignite > 0.0 && mt.fuel > 0.0 {
                                g.fires.insert(k, mt.fuel);
                                g.heat.insert(k, mt.ignite);
                                lit += 1;
                            }
                        }
                    }
                }
                self.log.push(format!("ignite: {lit} voxels alight · around: {seen:?}"));
            }
            "winmove" => {
                // big world: move the player by DX DY DZ cells (the view follows)
                g.outskirts.as_ref().ok_or("winmove needs the outskirts")?;
                let vs = smokesteel_core::world::VS;
                g.pl.p = g.pl.p + v3(f(1)? * vs, f(2)? * vs, f(3)? * vs);
                self.step(DT);
            }
            "winhold" => {
                // big world: stop (or with `off`, resume) moving the window with the player
                if let Some(os) = g.outskirts.as_mut() {
                    os.hold = parts.get(1) != Some(&"off");
                }
            }
            "gpos" => {
                // global metres in the big world: move the window there and stand on the ground
                let (x, z) = (f(1)?, f(2)?);
                let os = g.outskirts.as_ref().ok_or("gpos needs the outskirts")?;
                let n = smokesteel_core::outskirts::window_origin(v3(x, os.store.terrain.height(x, z), z));
                g.move_window(n);
                let om = g.outskirts.as_ref().unwrap().origin_m();
                g.pl.p = g.top_of_column(v3(x, 0.0, z) - om);
                g.pl.v = v3(0.0, 0.0, 0.0);
                g.pl.eye = g.pl.p.y;
                g.pl.ground = true;
                self.step(DT);
            }
            "pos" if g.outskirts.is_some() => {
                g.pl.p = g.top_of_column(v3(f(1)?, 0.0, f(2)?));
                g.pl.v = v3(0.0, 0.0, 0.0);
                g.pl.eye = g.pl.p.y;
                g.pl.ground = true;
                self.step(DT);
            }
            "pos" => {
                g.pl.p = v3(f(1)?, 0.2, f(2)?);
                g.pl.v = v3(0.0, 0.0, 0.0);
                g.pl.eye = 0.2;
                g.pl.ground = true;
                self.step(DT);
            }
            "gslice" => {
                // gslice Y X0 Z0 X1 Z1 [STEP]: log a map of solid cells at global height Y (big world): # solid, . air
                let om = g.outskirts.as_ref().ok_or("needs the outskirts")?.origin_m();
                let vs = smokesteel_core::world::VS;
                let st = f(6).unwrap_or(vs).max(vs);
                let y = ((f(1)? - om.y) / vs).floor() as i32;
                let mut z = f(3)?;
                while z < f(5)? {
                    let mut row = String::new();
                    let mut x = f(2)?;
                    while x < f(4)? {
                        let (cx, cz) = (((x - om.x) / vs).floor() as i32, ((z - om.z) / vs).floor() as i32);
                        row.push(if g.world.solid(cx, y, cz) { '#' } else { '.' });
                        x += st;
                    }
                    self.log.push(format!("slice z {z:.2} {row}"));
                    z += st;
                }
            }
            "geye" => {
                // geye x y z: put the eye at global metres in the big world, flying (no fall)
                let p = v3(f(1)?, f(2)?, f(3)?) - g.world_origin();
                g.pl.fly = true;
                let y = p.y - (g.pl.h - 0.1);
                g.pl.p = v3(p.x, y, p.z);
                g.pl.v = v3(0.0, 0.0, 0.0);
                g.pl.eye = y;
                self.step(DT);
            }
            "eye" => {
                let y = f(2)? - (g.pl.h - 0.1);
                g.pl.p = v3(f(1)?, y, f(3)?);
                g.pl.v = v3(0.0, 0.0, 0.0);
                g.pl.eye = y;
                self.step(DT);
            }
            "look" => {
                g.pl.yaw = f(1)?;
                g.pl.pitch = f(2)?;
                self.step(DT);
            }
            "aim" => {
                let t = v3(f(1)?, f(2)?, f(3)?);
                for _ in 0..3 {
                    let e = self.game.cam_pos;
                    let d = (t - e).norm();
                    self.game.pl.yaw = (-d.x).atan2(-d.z);
                    self.game.pl.pitch = d.y.asin();
                    self.step(DT);
                }
            }
            "structs" => {
                // big world: the nearest N structures (kind, centre and size in global metres)
                let os = g.outskirts.as_ref().ok_or("structs needs the outskirts")?;
                let me = os.to_global(g.pl.p);
                let vs = smokesteel_core::world::VS;
                let mut l: Vec<(f32, String)> = os.store.terrain.structures.all().iter().map(|s| {
                    let c = v3((s.lo[0] + s.hi[0]) as f32 * 0.5 * vs, (s.lo[1] + s.hi[1]) as f32 * 0.5 * vs, (s.lo[2] + s.hi[2]) as f32 * 0.5 * vs);
                    (c.dist(me), format!("{} at ({:.1}, {:.1}, {:.1}) size ({:.1}, {:.1}, {:.1}) dist {:.0}", s.kind, c.x, c.y, c.z, (s.hi[0] - s.lo[0]) as f32 * vs, (s.hi[1] - s.lo[1]) as f32 * vs, (s.hi[2] - s.lo[2]) as f32 * vs, c.dist(me)))
                }).collect();
                l.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
                for (_, t) in l.into_iter().take(f(1).unwrap_or(8.0) as usize) {
                    self.log.push(t);
                }
            }
            "heatstat" => {
                // hot cells by material and temperature band, world and loose pieces (what the heat step walks)
                use std::collections::BTreeMap;
                let amb = g.ambient;
                let mut by: BTreeMap<(String, &str), usize> = BTreeMap::new();
                let band = |t: f32| if t > 400.0 { ">400" } else if t > 100.0 { "100-400" } else if t > amb + 5.0 { "warm" } else { "~amb" };
                for (&k, &e) in g.heat.iter() {
                    let m = g.world.mat[k];
                    let mt = smokesteel_core::material::material(m);
                    let t = smokesteel_core::thermal::temp(e, mt.melt, mt.therm.lk());
                    *by.entry((format!("world {}", mt.name), band(t))).or_default() += 1;
                }
                for b in &g.bodies {
                    for (&k, &e) in b.heat.iter() {
                        let m = if k < b.grid_len() { b.cell_at(k).0 } else { 0 };
                        let mt = smokesteel_core::material::material(m);
                        let t = smokesteel_core::thermal::temp(e, mt.melt, mt.therm.lk());
                        *by.entry((format!("piece {}", mt.name), band(t))).or_default() += 1;
                    }
                }
                self.log.push(format!("heatstat world {} fires {} · {:?}", g.heat.len(), g.fires.len(), by));
            }
            "pieces" => {
                // the 20 heaviest pieces: id, scale, mass (cells), awake, position (global m), speed
                let om = g.world_origin();
                let mut v: Vec<&smokesteel_core::bodies::Body> = g.bodies.iter().collect();
                v.sort_by(|a, b| b.m.total_cmp(&a.m));
                for b in v.into_iter().take(20) {
                    let p = b.pos + om;
                    self.log.push(format!("piece #{} scale {} mass {:.0} {} at {:.1} {:.1} {:.1} v {:.1}", b.id, b.scale, b.m, if b.sleep { "asleep" } else { "awake" }, p.x, p.y, p.z, b.v.len()));
                }
            }
            "hovers" => {
                // every sleeping piece without support: id, scale, cells, position (global m), age, still
                let om = g.world_origin();
                for i in 0..g.bodies.len() {
                    if g.bodies[i].sleep && !g.has_support(i) {
                        let b = &g.bodies[i];
                        let p = b.pos + om;
                        self.log.push(format!("hover #{} scale {} mass {:.0} rad {:.2} at {:.1} {:.1} {:.1} age {:.1} still {:.1} debris {}", b.id, b.scale, b.m, b.rad, p.x, p.y, p.z, b.age, b.still, b.debris));
                    }
                }
            }
            "rockets" => {
                let line = format!("rockets {} {:?} · last boom {:?} origin {:?} · puffs {} · store chunks {}", g.rockets.len(), g.rockets.iter().map(|r| (r.p, r.age)).collect::<Vec<_>>(), g.last_boom, g.world_origin(), g.puffs.len(), g.outskirts.as_ref().map_or(0, |o| o.store.edited.len())) + &format!(" · newest puffs {:?}", g.puffs.iter().rev().take(4).map(|p| (p.kind, p.p, p.age, p.r, p.alpha())).collect::<Vec<_>>());
                self.log.push(line);
            }
            "gaim" => {
                // big world: aim at a point in global metres
                let om = g.outskirts.as_ref().ok_or("gaim needs the outskirts")?.origin_m();
                let t = v3(f(1)?, f(2)?, f(3)?) - om;
                for _ in 0..3 {
                    let e = self.game.cam_pos;
                    let d = (t - e).norm();
                    self.game.pl.yaw = (-d.x).atan2(-d.z);
                    self.game.pl.pitch = d.y.asin();
                    self.step(DT);
                }
            }
            "soft" => {
                // soft NAME x y z: hang or drop a soft thing (row name substring)
                let name = parts.get(1).copied().unwrap_or("").to_lowercase();
                let p = smokesteel_core::v3(f(2)?, f(3)?, f(4)?);
                if let Some(i) = smokesteel_core::soft::SOFTS.iter().position(|d| d.name.to_lowercase().contains(&name)) {
                    g.spawn_soft_at(i, p);
                }
            }
            "wield" => {
                // wield tool N (1-based) even from the backpack: swap it into the selected quick-bar slot
                let t = smokesteel_core::interact::tool_item((f(1)? as usize).saturating_sub(1));
                if let Some(k) = g.inv.find(t) {
                    let sel = g.inv.sel;
                    g.inv.swap(k, sel);
                    g.select_slot(sel);
                }
            }
            "tool" => {
                let n = f(1)? as usize;
                // (a tool in the backpack is swapped onto the last quick-bar slot first)
                let it = smokesteel_core::interact::tool_item(n.saturating_sub(1));
                if let Some(k) = g.inv.find(it).filter(|&k| k >= smokesteel_core::interact::BAR) {
                    g.inv.swap(k, smokesteel_core::interact::BAR - 1);
                }
                g.select(n.saturating_sub(1));
            }
            "firing" => {
                // keep the trigger held through the shot
                let s = f(1)?;
                g.mouse_down(0);
                self.step(s);
            }
            // clock H: set the time of day now (hours: sun, sky and the residents' routines)
            "clock" => {
                let h = f(1)?.rem_euclid(24.0);
                g.weather.now.hour = h;
                g.weather.target.hour = h;
            }
            // feedback [E]: every action of the effects table on every material family, in a grid ahead (QA sheet)
            "feedback" => {
                use smokesteel_core::{feedback::ACTS, material::id, math::v3};
                let e = f(1).unwrap_or(1.0);
                let (o, q) = (g.cam_pos, g.cam_q);
                for (j, act) in ACTS.iter().enumerate() {
                    for (i, m) in [id::CONCRETE, id::GLASS, id::STEEL_PLATE, id::WOOD, id::SOIL, id::RUBBER].into_iter().enumerate() {
                        let p = o + q.rot(v3((i as f32 - 2.5) * 0.95, 1.55 - (j % 8) as f32 * 0.45 + 0.0, -4.0 - (j / 8) as f32 * 2.0));
                        g.fx.feedback(*act, m, p, v3(0.0, 1.0, 0.0), e);
                    }
                }
            }
            // veg [off]: the vegetation layer (off by default)
            "veg" => g.veg.on = parts.get(1) != Some(&"off"),
            // jeep X Z [YAW]: park a jeep on the ground at global metres (x, z)
            "jeep" => {
                let (x, z) = (f(1)?, f(2)?);
                let y = g.outskirts.as_ref().map_or(1.0, |os| os.store.terrain.height(x, z));
                g.spawn_vehicle(0, smokesteel_core::math::v3(x, y, z), f(3).unwrap_or(0.0));
            }
            // buildings: each placed building's box in metres (to aim at its walls)
            "buildings" => {
                let vs = smokesteel_core::world::VS;
                if let Some(os) = g.outskirts.as_ref() {
                    for i in 0..g.buildings.len() {
                        if let Some(s) = os.store.terrain.structures.placed(i) {
                            self.log.push(format!("building {i}: x {:.1}..{:.1} y {:.1}..{:.1} z {:.1}..{:.1}", s.lo[0] as f32 * vs, s.hi[0] as f32 * vs, s.lo[1] as f32 * vs, s.hi[1] as f32 * vs, s.lo[2] as f32 * vs, s.hi[2] as f32 * vs));
                        }
                    }
                }
            }
            "fire" | "alt" => {
                let b = if parts[0] == "fire" { 0 } else { 2 };
                let s = f(1)?;
                g.mouse_down(b);
                self.step(s);
                self.game.mouse_up(b);
            }
            "blood" => {
                // blood CI F: set person CI's blood to fraction F
                let ci = f(1)? as usize;
                if let Some(c) = g.chars.get_mut(ci) {
                    c.blood = c.blood0 * f(2)?;
                }
            }
            "alarm" => {
                let ci = f(1)? as usize;
                let pl = g.pl.p;
                if let Some(c) = g.chars.get_mut(ci) {
                    c.threat = 30.0;
                    c.threat_at = pl;
                }
            }
            "opt" => {
                let c = g.cur;
                g.opt[c] = f(1)? as usize;
            }
            "radial" => {
                g.radial_open();
                g.radial_move(f(1).unwrap_or(0.0), f(2).unwrap_or(0.0));
            }
            "freeze" => {
                let on = parts.get(1) != Some(&"off");
                for c in &mut g.chars {
                    c.frozen = on;
                }
            }
            "down" => g.mouse_down(f(1)? as u8),
            "up" => g.mouse_up(f(1)? as u8),
            // `flyspeed X`: fly on at X m/s (round 6: holes while flying fast over edited ground)
            "flyspeed" => {
                g.pl.fly = true;
                g.pl.fly_speed = f(1)?;
            }
            "key" => {
                let k = parts.get(1).and_then(|s| parse_key(s)).ok_or("bad key")?;
                let s = f(2)?;
                g.key_down(k);
                self.step(s);
                self.game.key_up(k);
            }
            "tap" => {
                let k = parts.get(1).and_then(|s| parse_key(s)).ok_or("bad key")?;
                g.key_down(k);
                g.key_up(k);
                self.step(DT);
            }
            "wheel" => {
                let n = f(1)? as i32;
                for _ in 0..n.abs() {
                    g.wheel(n.signum());
                }
            }
            "wait" => self.step(f(1)?),
            "ready" => {
                // ready [S]: run whole frames until the world around the camera has loaded (window chunks, ground tiles,
                // far LOD, near meshes, whole buildings all caught up), at most S seconds of frames (default 20): a bench after it
                // times the scene, not the load (the stress rows measured the load's tail: lava flood 23 vs 15 ms)
                let max = (parts.get(1).and_then(|v| v.parse::<f32>().ok()).unwrap_or(20.0) / DT) as usize;
                let mut n = 0;
                let mut calm = 0;
                // last frame each queue was busy, and its largest length: window chunks, ground tiles, far LOD, near
                let mut last = [0usize; 5];
                let mut most = [0usize; 5];
                while n < max {
                    self.frame_once();
                    n += 1;
                    let q = [self.r.stats.stream.0, self.r.ground_counts().1, self.r.lod_counts().1, self.r.near_pending(), self.r.far_load().0];
                    for i in 0..5 {
                        if q[i] > 0 {
                            last[i] = n;
                            most[i] = most[i].max(q[i]);
                        }
                    }
                    calm = if q.iter().any(|&v| v > 0) { 0 } else { calm + 1 };
                    if calm >= 10 {
                        break;
                    }
                }
                self.log.push(format!(
                    "ready after {n} frames{} (busy until frame / most queued: window {}/{}, ground {}/{}, lod {}/{}, near {}/{}, buildings {}/{})",
                    if calm >= 10 { "" } else { " (still loading)" },
                    last[0], most[0], last[1], most[1], last[2], most[2], last[3], most[3], last[4], most[4]
                ));
            }
            "money" => g.money = f(1)? as i64,
            "burn" => g.debug_fires.push((v3(f(1)?, f(2)?, f(3)?), f(4)?)),
            "drop" => g.water.add(v3(f(1)?, f(2)?, f(3)?), v3(0.0, 0.0, 0.0)),
            "pour" => {
                // pour NAME x y z N: N particles of the fluid whose name starts with NAME (lava, molten, glass...)
                let name = parts.get(1).copied().unwrap_or("water").to_lowercase();
                let kind = smokesteel_core::fluids::FLUIDS.iter().position(|d| d.name.to_lowercase().contains(&name)).ok_or("no such fluid")?;
                let n = f(5)? as usize;
                for i in 0..n {
                    let o = v3((i % 7) as f32 * 0.045 - 0.135, (i / 49) as f32 * 0.045, ((i / 7) % 7) as f32 * 0.045 - 0.135);
                    g.water.add_kind(v3(f(2)?, f(3)?, f(4)?) + o, v3(0.0, 0.0, 0.0), kind as u8, v3(0.0, 0.0, 0.0));
                }
            }
            "fillbox" | "gfillbox" => {
                // fillbox NAME x0 y0 z0 x1 y1 z1: fill a box (window metres; gfillbox: global metres, big world) with
                // the material whose name contains NAME
                let name = parts.get(1).copied().unwrap_or("").to_lowercase();
                let m = smokesteel_core::material::MATERIALS.iter().position(|d| d.name.to_lowercase().contains(&name)).ok_or("no such material")? as u8;
                let vs = smokesteel_core::world::VS;
                let off = if parts[0] == "gfillbox" { g.outskirts.as_ref().ok_or("needs the outskirts")?.origin_m() } else { v3(0.0, 0.0, 0.0) };
                let (a, b) = (v3(f(2)?, f(3)?, f(4)?) - off, v3(f(5)?, f(6)?, f(7)?) - off);
                for y in (a.y / vs) as i32..(b.y / vs) as i32 {
                    for z in (a.z / vs) as i32..(b.z / vs) as i32 {
                        for x in (a.x / vs) as i32..(b.x / vs) as i32 {
                            if smokesteel_core::world::in_bounds(x, y, z) {
                                g.world.set(x, y, z, m);
                                g.world.mark_dirty(x, y, z);
                                g.world.mark_stab(x, y, z);
                            }
                        }
                    }
                }
            }
            // stress events in global metres (big world). `blasts N X Z R SEED [TOOL]`: N blasts (default the RPG
            // warhead) at once on the top surface of random columns within R m of (X, Z).
            "blasts" => {
                let om = g.outskirts.as_ref().ok_or("needs the outskirts")?.origin_m();
                let (n, x, z, r) = (f(1)? as usize, f(2)?, f(3)?, f(4)?);
                let mut seed = f(5).unwrap_or(1.0) as u64 | 1;
                let tool = parts.get(6).and_then(|v| v.parse().ok()).unwrap_or(smokesteel_core::tools::RPG);
                let mut rnd = || {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    (seed >> 11) as f32 / (1u64 << 53) as f32 * 2.0 - 1.0
                };
                for _ in 0..n {
                    let (gx, gz) = (x + rnd() * r, z + rnd() * r);
                    let top = g.top_of_column(v3(gx, 0.0, gz) - om);
                    g.explode(top - v3(0.0, 0.1, 0.0), tool, None);
                }
            }
            // `gpour NAME X Y Z N`: N fluid particles at a global point (a 7×7 column like `pour`)
            "gpour" => {
                let om = g.outskirts.as_ref().ok_or("needs the outskirts")?.origin_m();
                let name = parts.get(1).copied().unwrap_or("water").to_lowercase();
                let kind = smokesteel_core::fluids::FLUIDS.iter().position(|d| d.name.to_lowercase().contains(&name)).ok_or("no such fluid")?;
                let c = v3(f(2)?, f(3)?, f(4)?) - om;
                for i in 0..f(5)? as usize {
                    let o = v3((i % 7) as f32 * 0.045 - 0.135, (i / 49) as f32 * 0.045, ((i / 7) % 7) as f32 * 0.045 - 0.135);
                    g.water.add_kind(c + o, v3(0.0, 0.0, 0.0), kind as u8, v3(0.0, 0.0, 0.0));
                }
            }
            // `gobjs ROW N X Z [SPACING]`: N objects of the object gun's row ROW on a grid centred on (X, Z), dropped
            // from 2 m above the ground (a junkyard of resting things)
            "gobjs" => {
                let om = g.outskirts.as_ref().ok_or("needs the outskirts")?.origin_m();
                let k = (f(1)? as usize).min(smokesteel_core::sandbox::OBJECTS.len() - 1);
                let (n, x, z) = (f(2)? as usize, f(3)?, f(4)?);
                let sp = f(5).unwrap_or(1.2);
                // optional: dropped from this height (m) over the ground or the liquid on it, whichever is higher
                let drop = f(6).ok();
                let side = (n as f32).sqrt().ceil() as usize;
                for i in 0..n {
                    let (ix, iz) = ((i % side) as f32 - side as f32 * 0.5, (i / side) as f32 - side as f32 * 0.5);
                    let mut top = self.game.top_of_column(v3(x + ix * sp, 0.0, z + iz * sp) - om);
                    if let Some(h) = drop {
                        let l = self.game.cols.surface(top.x, top.z).map_or(top.y, |s| s.0.max(top.y));
                        top.y = l + h - 2.0;
                    }
                    self.game.spawn_object(&smokesteel_core::sandbox::OBJECTS[k], top + v3(0.0, 2.0, 0.0), 0.0, None);
                }
            }
            "grocket" => {
                // grocket K x y z: warhead `rocket::ROCKETS[K]` goes off at a global point (big world)
                let off = g.outskirts.as_ref().ok_or("needs the outskirts")?.origin_m();
                let _ = off;
                let t0 = std::time::Instant::now();
                g.rocket_blast(v3(f(2)?, f(3)?, f(4)?), v3(0.0, 1.0, 0.0), f(1)? as usize);
                self.log.push(format!("grocket {} took {:.1} ms", smokesteel_core::rocket::ROCKETS[f(1)? as usize].name, t0.elapsed().as_secs_f32() * 1e3));
            }
            "tower" => {
                // tower FLOORS X Z [SEED]: an apartment tower of FLOORS floors at global metres X Z (1500 floors: ~4.5 km)
                let vs = smokesteel_core::world::VS;
                let mut p = smokesteel_core::buildings::Plan::new(smokesteel_core::buildings::TOWER, f(4).unwrap_or(7.0) as u32, (f(2)? / vs) as i32, (f(3)? / vs) as i32);
                p.floors = f(1)? as i32;
                let id = g.buildings.len() as u16;
                g.apply(0, smokesteel_core::input::Cmd::Edit(smokesteel_core::edit::Op::Building { id, plan: Some(p) }));
                if let Some(s) = g.outskirts.as_ref().and_then(|o| o.store.terrain.structures.placed(id as usize)) {
                    self.log.push(format!("tower {} floors: {:.0}..{:.0} m high, x {:.0}..{:.0} z {:.0}..{:.0}", p.floors, s.lo[1] as f32 * vs, s.hi[1] as f32 * vs, s.lo[0] as f32 * vs, s.hi[0] as f32 * vs, s.lo[2] as f32 * vs, s.hi[2] as f32 * vs));
                }
            }
            "gboom" => {
                let off = g.outskirts.as_ref().ok_or("needs the outskirts")?.origin_m();
                // gboom x y z [R]: a pipe bomb, or a building charge of radius R m
                let p = v3(f(1)?, f(2)?, f(3)?) - off;
                match parts.get(4).and_then(|v| v.parse::<f32>().ok()) {
                    Some(r) => g.explode_r(p, smokesteel_core::tools::REMOTE, r, None),
                    None => g.explode(p, smokesteel_core::tools::BOMB, None),
                }
            }
            "gacid" => {
                // gacid x y z N: N acid particles at a global point (big world)
                let off = g.outskirts.as_ref().ok_or("needs the outskirts")?.origin_m();
                let p = v3(f(1)?, f(2)?, f(3)?) - off;
                for i in 0..f(4)? as usize {
                    let o = v3((i % 7) as f32 * 0.045 - 0.135, (i / 49) as f32 * 0.045, ((i / 7) % 7) as f32 * 0.045 - 0.135);
                    g.water.add_kind(p + o, v3(0.0, 0.0, 0.0), smokesteel_core::fluids::fluid::ACID, v3(0.0, 0.0, 0.0));
                }
            }
            "boom" => g.explode(v3(f(1)?, f(2)?, f(3)?), smokesteel_core::tools::BOMB, None),
            "ap" => {
                g.ap_owned = true;
                g.ammo_ap = true;
            }
            "shop" => g.open_shop(),
            "close" => g.close_shop(),
            "pause" => g.pause(),
            "obj" => {
                // obj ROW x y z: an object from the object gun's table
                let k = parts.get(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0).min(smokesteel_core::sandbox::OBJECTS.len() - 1);
                let p = smokesteel_core::math::v3(f(2)?, f(3)?, f(4)?);
                self.game.spawn_object(&smokesteel_core::sandbox::OBJECTS[k], p, 0.0, None);
            }
            "lamp" => {
                // lamp KIND x y z dx dy dz: place a light (row of LIGHT_KINDS), white
                let k = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(1);
                let p = smokesteel_core::math::v3(f(2)?, f(3)?, f(4)?);
                let d = smokesteel_core::math::v3(f(5)?, f(6)?, f(7)?);
                self.game.place_lamp(k, p, d, [1.0, 0.97, 0.92]);
            }
            "blade" => {
                // blade KIND x y z dx dy dz [hold]: launch blade KIND (row of SLICERS) from a point along a direction;
                // with `hold` it hangs there (speed near 0, direction kept) for a shot of its look
                let k = (f(1)? as usize).min(smokesteel_core::slicer::SLICERS.len() - 1);
                let p = smokesteel_core::math::v3(f(2)?, f(3)?, f(4)?);
                let d = smokesteel_core::math::v3(f(5)?, f(6)?, f(7)?);
                self.game.launch_slicer(k, p, d);
                if parts.get(8) == Some(&"hold") {
                    if let Some(s) = self.game.slicers.last_mut() {
                        s.v = d.norm() * 1e-3;
                        s.stuck = Some(1e6);
                    }
                }
            }
            "unlamp" => self.game.lamps.clear(),
            "person" => {
                // person ROLE x z yaw: someone standing there (0 guard, 1 visitor), no route
                let role = (f(1)? as usize).min(smokesteel_core::character::ROLES.len() - 1);
                let p = v3(f(2)?, 1.0, f(3)?);
                self.game.spawn_person(role, p, parts.get(4).and_then(|v| v.parse().ok()).unwrap_or(0.0), Vec::new());
            }
            "alert" => {
                // alert R: everyone within R m of the player turns on them
                let p = self.game.pl.p;
                self.game.alert(p, parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(20.0));
            }
            "god" => self.game.god = parts.get(1) != Some(&"off"),
            "weather" | "hour" => {
                let mut a: Vec<&str> = parts[1..].to_vec();
                if parts[0] == "hour" {
                    a.insert(0, "hour");
                    a.push("now");
                }
                match self.game.weather.command(&a) {
                    Ok(m) => println!("{m}"),
                    Err(e) => return Err(e),
                }
            }
            "ambient" => self.game.ambient = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(20.0),
            "settings" => self.hud.settings_open = parts.get(1) != Some(&"off"),
            "preset" => {
                let p = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(2);
                self.hud.settings.set_preset(p);
                let st = self.hud.settings;
                st.apply(&mut self.r, None, &mut self.game);
            }
            "ui" => self.ui = parts.get(1) != Some(&"off"),
            "shadows" => self.r.shadows = parts.get(1) != Some(&"off"),
            "exposure" => self.r.gi.auto_exposure = parts.get(1) != Some(&"off"),
            "reflections" => self.r.reflections = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(2),
            // P0 look test: 0 cubes, 1 smooth surface, 2 flat facets (re-meshes everything)
            "mstyle" => {
                crate::pmesh::set_style(parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0));
                self.r.load_world(&mut self.game);
            }
            // single-threaded meshing cost of the window's non-empty chunks in the current style
            "mtime" => {
                // the test room's chunks (a big world meshes the store: `near.rs`)
                let n = (smokesteel_core::world::CX * smokesteel_core::world::CY * smokesteel_core::world::CZ) as usize;
                let (mut ms, mut cnt, mut tris) = (0.0f64, 0usize, 0usize);
                for ci in 0..n {
                    let t = std::time::Instant::now();
                    let m = crate::mesh::mesh_chunk(&self.game.world, ci);
                    let e = t.elapsed().as_secs_f64() * 1e3;
                    if !m.opaque.idx.is_empty() {
                        ms += e;
                        cnt += 1;
                        tris += m.opaque.idx.len() / 3;
                    }
                }
                self.log.push(format!("mtime style {}: {cnt} chunks, {:.3} ms per chunk, {} tris per chunk", crate::pmesh::style(), ms / cnt.max(1) as f64, tris / cnt.max(1)));
            }
            "lshadow" => self.r.lshadow.on = parts.get(1) != Some(&"off"),
            "fumes" => self.r.fumes = parts.get(1) != Some(&"off"),
            "meter" => self.r.postfx.settings.view_metering = parts.get(1) != Some(&"off"),
            "bloom" => self.r.postfx.settings.bloom = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0.05),
            "gi" => match parts.get(1).and_then(|v| v.parse::<f32>().ok()) {
                Some(k) => self.r.gi.strength = k,
                None => self.r.gi.on = parts.get(1) != Some(&"off"),
            },
            "smokeres" => self.r.smoke_half = parts.get(1) != Some(&"full"),
            "perf" => self.debug.perf = parts.get(1) != Some(&"off"),
            "console" => self.debug.console = parts.get(1) != Some(&"off"),
            "dump" => {
                let c = self.counts();
                let lines = self.debug.report(&c);
                self.log.extend(lines);
            }
            // draws: log the last frame's draws by kind (main/shadow/far shadow); turns counting on
            "draws" => {
                self.r.count_kinds = true;
                self.log.push(format!("draws {} (+far shadow) in {} calls (multi-draw {}) by kind: {}", self.r.stats.draws, self.r.stats.calls, self.r.multi_draw, self.r.draw_kinds));
            }
            // edit mode (editor.rs): edit on|off | tool NAME | mode NAME | shape NAME | mat NAME | size X Y Z | radius R |
            // step S | depth D | click [2] (2 = right) | undo | redo | copy | cut | paste | turn | mirror | save NAME |
            // load NAME | nofall on|off
            "edit" => {
                use crate::editor::Tool;
                use smokesteel_core::edit::{GroundKind, Mode, Shape};
                let a = parts.get(1).copied().unwrap_or("");
                let b = parts.get(2).copied().unwrap_or("");
                let ed = &mut self.ed;
                let g = &mut self.game;
                match a {
                    "on" | "off" => {
                        if (a == "on") != ed.on {
                            let mut p = false;
                            ed.toggle(g, &mut p);
                        }
                    }
                    "tool" => ed.tool = match b { "box" => Tool::Box, "ground" => Tool::Ground, "extrude" => Tool::Extrude, "select" => Tool::Select, "paste" => Tool::Paste, "building" => Tool::Building, _ => Tool::Brush },
                    "mode" => {
                        ed.mode = match b { "carve" => Mode::Carve, "paint" => Mode::Paint, "smooth" => Mode::Smooth, _ => Mode::Fill };
                        ed.ground = match b { "lower" => GroundKind::Lower, "flatten" => GroundKind::Flatten, "smoothground" => GroundKind::Smooth, _ => GroundKind::Raise };
                    }
                    "shape" => ed.shape = match b { "sphere" => Shape::Sphere, "cylinder" => Shape::Cylinder, _ => Shape::Box },
                    "mat" => match smokesteel_core::material::MATERIALS.iter().position(|m| m.name.eq_ignore_ascii_case(b)) {
                        Some(i) => ed.mat = i as u8,
                        None => self.log.push(format!("edit: no material {b}")),
                    },
                    "size" => ed.size = [f(2)? as i32, f(3)? as i32, f(4)? as i32],
                    "radius" => ed.radius = f(2)? as i32,
                    "step" => ed.step = f(2)? as i32,
                    "depth" => ed.depth = f(2)? as i32,
                    "click" => {
                        ed.update_aim(g);
                        ed.click(g, b != "2");
                    }
                    "undo" => g.apply(0, smokesteel_core::input::Cmd::Undo),
                    "redo" => g.apply(0, smokesteel_core::input::Cmd::Redo),
                    "copy" => ed.copy(g, false),
                    "cut" => ed.copy(g, true),
                    "paste" => {
                        ed.update_aim(g);
                        ed.paste(g);
                    }
                    "turn" => ed.rot = (ed.rot + 1) % 4,
                    "mirror" => {
                        ed.update_aim(g);
                        ed.set_mirror(g);
                    }
                    "save" => {
                        ed.prefab_name = b.to_string();
                        let d = self.dbg.project.dir("prefabs");
                        ed.save_prefab(g, d);
                    }
                    "load" => {
                        let d = self.dbg.project.dir("prefabs");
                        ed.load_prefab(g, d, b);
                    }
                    "nofall" => g.edits.no_support = b != "off",
                    // building tool: kind N | seed N | floors N | rot N | place (at the aim) | pick | rebuild | remove
                    "kind" => ed.plan.kind = f(2)? as u8,
                    "seed" => ed.plan.seed = f(2)? as u32,
                    "floors" => ed.plan.floors = f(2)? as i32,
                    "rot" => ed.plan.rot = f(2)? as u8,
                    "place" => {
                        ed.tool = Tool::Building;
                        ed.update_aim(g);
                        ed.click(g, true);
                    }
                    "pick" => {
                        ed.tool = Tool::Building;
                        ed.update_aim(g);
                        ed.click(g, false);
                    }
                    // a brush box in global metres: box fill|carve|paint MAT? x0 y0 z0 x1 y1 z1
                    "box" => {
                        let off = if b == "carve" { 3 } else { 4 };
                        let mat = if b == "carve" { 0 } else { smokesteel_core::material::MATERIALS.iter().position(|m| m.name.eq_ignore_ascii_case(parts.get(3).copied().unwrap_or(""))).unwrap_or(5) as u8 };
                        let vs = smokesteel_core::world::VS;
                        let q = |k: usize| -> Result<i32, String> { Ok((f(off + k)? / vs).floor() as i32) };
                        let (lo, hi) = ([q(0)?, q(1)?, q(2)?], [q(3)?, q(4)?, q(5)?]);
                        let mode = match b { "carve" => Mode::Carve, "paint" => Mode::Paint, _ => Mode::Fill };
                        g.apply(0, smokesteel_core::input::Cmd::Edit(smokesteel_core::edit::Op::Brush { shape: Shape::Box, mode, mat, lo, hi }));
                        ed.msg = format!("{} cells changed", g.edits.last_cells);
                    }
                    // build mode: gallery N (every kind × N seeds at the aim) | ungallery | press [ctrl] | hold | release
                    // (a held left button: press, then aim elsewhere with gaim and hold, then release)
                    "gallery" => {
                        ed.update_aim(g);
                        ed.place_gallery(g, f(2).unwrap_or(4.0) as u32);
                    }
                    "ungallery" => ed.clear_gallery(g),
                    "press" => {
                        ed.update_aim(g);
                        ed.press(g, b != "ctrl");
                    }
                    "hold" => {
                        ed.update_aim(g);
                        if let Some(st) = ed.stroke.as_mut() {
                            st.at -= std::time::Duration::from_secs(1);
                        }
                        ed.stroke_step(g);
                    }
                    "release" => {
                        ed.update_aim(g);
                        ed.release(g);
                    }
                    "rebuild" => ed.change_building(g, false),
                    "remove" => ed.change_building(g, true),
                    _ => self.log.push(format!("edit: unknown '{a}'")),
                }
                self.log.push(format!("edit {a}: {} (aim {:?})", self.ed.msg, self.ed.aim.map(|x| x.0)));
            }
            // project: status | reload (re-read changed table files now) | save (write every table file)
            "project" => {
                match parts.get(1).copied() {
                    Some("reload") => {
                        let ch = self.dbg.project.poll(true);
                        self.dbg.project.apply(&mut self.game);
                        self.log.push(format!("project reload: {:?}", ch));
                    }
                    Some("save") => {
                        self.dbg.project.save_all();
                    }
                    _ => {}
                }
                self.log.push(format!("project {:?}: {}", self.dbg.project.root, self.dbg.project.msg));
            }
            // detail all|none|NAME[, NAME ...]: run with these detail sims (smokesteel_core::detail); the others hand over
            "detail" => {
                let (set, bad) = smokesteel_core::detail::parse(&parts[1..].join(" "));
                if !bad.is_empty() || parts.len() < 2 {
                    return Err(format!("detail: all, none or names of {} (not {bad:?})", smokesteel_core::detail::DETAILS.iter().map(|d| d.name).collect::<Vec<_>>().join(", ")));
                }
                self.game.set_detail(set);
                self.log.push(format!("detail sims: {}", smokesteel_core::detail::names(set)));
            }
            "say" => self.debug.print(parts[1..].join(" ")),
            // debug layer (see dbgview): overlay FIELD|off, vectors ID|off, shapes ID..|off, slice x|y|z V|off,
            // xray on|off, range LO HI, radius R, dalpha A, dbgpanel views|events|inspect|systems|tables|off,
            // dinspect on|off, hold SYS..|none (freeze systems by name), inspect, events [N], tune LINE, record
            "overlay" => {
                let id = parts.get(1).copied().unwrap_or("off");
                self.dbg.on = id != "off";
                self.dbg.auto = false;
                self.dbg.field = smokesteel_core::probe::find_field(id).map(|f| f.id);
                self.dbg.range = None;
            }
            "vectors" => {
                let id = parts.get(1).copied().unwrap_or("off");
                self.dbg.vector = smokesteel_core::probe::find_vector(id).map(|f| f.id);
                if self.dbg.vector.is_some() {
                    self.dbg.on = true;
                }
            }
            "shapes" => {
                self.dbg.shapes = parts[1..].iter().filter_map(|id| smokesteel_core::probe::find_shape(id).map(|s| s.id)).collect();
                if !self.dbg.shapes.is_empty() {
                    self.dbg.on = true;
                }
            }
            "slice" => {
                self.dbg.slice = match parts.get(1).copied() {
                    Some("x") => Some((0, f(2)?)),
                    Some("y") => Some((1, f(2)?)),
                    Some("z") => Some((2, f(2)?)),
                    _ => None,
                }
            }
            "xray" => self.dbg.xray = parts.get(1) != Some(&"off"),
            "range" => self.dbg.range = Some((f(1)?, f(2)?)),
            "radius" => self.dbg.radius = f(1)?,
            "dalpha" => self.dbg.alpha = f(1)?,
            "dinspect" => self.dbg.inspect = parts.get(1) != Some(&"off"),
            "record" => {
                self.dbg.record = true;
                self.game.events.on = true;
            }
            "dbgpanel" => {
                use crate::dbgview::Tab;
                let t = parts.get(1).copied().unwrap_or("views");
                self.dbg.open = t != "off";
                self.dbg.tab = match t {
                    "events" => Tab::Events,
                    "inspect" => Tab::Inspect,
                    "systems" => Tab::Systems,
                    "tables" => Tab::Tables,
                    _ => Tab::Views,
                };
            }
            "hold" => {
                self.game.frozen = 0;
                for n in &parts[1..] {
                    for s in smokesteel_core::probe::systems() {
                        if s.name.eq_ignore_ascii_case(n) {
                            self.game.frozen |= s.bit;
                        }
                    }
                }
            }
            "inspect" => match self.game.debug_target() {
                Some((t, p)) => {
                    self.log.push(format!("inspect {t:?} at ({:.2}, {:.2}, {:.2})", p.x, p.y, p.z));
                    for (sys, lines) in self.game.inspect(t) {
                        for (a, b) in lines {
                            self.log.push(format!("  [{sys}] {a}: {b}"));
                        }
                    }
                }
                None => self.log.push("inspect: nothing under the crosshair".into()),
            },
            "events" if parts.get(1) == Some(&"on") => self.game.events.on = true,
            "events" => {
                let n = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(30usize);
                let k = self.game.events.buf.len().saturating_sub(n);
                let lines: Vec<String> = self.game.events.buf.iter().skip(k).map(|e| format!("  ev {:7.2} {:<9} {:<8} {} ×{}", e.t, e.sys, e.kind, e.msg, e.n)).collect();
                self.log.push(format!("events: {} total", self.game.events.total));
                self.log.extend(lines);
            }
            "bodystats" => {
                // loose bodies: how many, awake, sizes (cells), contact samples, hot and burning cells
                let (mut awake, mut samp, mut cells, mut heat, mut fire) = (0, 0, 0, 0, 0);
                let mut sizes = [0usize; 6];
                for b in &g.bodies {
                    let n = b.m as usize;
                    cells += n;
                    heat += b.heat.len();
                    fire += b.fire.len();
                    if !b.sleep {
                        awake += 1;
                        samp += b.samp.len();
                    }
                    sizes[[8usize, 64, 512, 4096, 32768].iter().position(|&e| n < e).unwrap_or(5)] += 1;
                }
                self.log.push(format!("bodies {} awake {} (samples {}) · cells {} · hot cells {} burning {} · sizes <8 {} · <64 {} · <512 {} · <4k {} · <32k {} · more {}", g.bodies.len(), awake, samp, cells, heat, fire, sizes[0], sizes[1], sizes[2], sizes[3], sizes[4], sizes[5]));
            }
            // the fastest loose body: speed and height over the ground under it (things flung or flying off)
            "bodyfast" => {
                let mut best = (0.0f32, 0.0f32, 0usize, 0.0f32);
                for b in &g.bodies {
                    let s = b.v.len();
                    if s > best.0 {
                        best = (s, body_gap(g, b), b.m as usize, b.rho);
                    }
                }
                for b in g.bodies.iter().filter(|b| !b.sleep && body_gap(g, b) > 2.0) {
                    self.log.push(format!("  high body: gap {:.1} m, v {:.2} {:.2} {:.2}, rho {:.0}, cells {}", body_gap(g, b), b.v.x, b.v.y, b.v.z, b.rho, b.m as usize));
                }
                self.log.push(format!("fastest body {:.1} m/s, {:.1} m over what is under it, {} cells, {:.0} kg/m³", best.0, best.1, best.2, best.3));
            }
            "heaplist" => {
                for h in g.outskirts.iter().flat_map(|o| o.store.terrain.heaps()) {
                    self.log.push(format!("heap {} at {:.1} {:.1} {:.1} r {:.1} h {:.1} skirt {:.1} vol {:.0} + {:.0} hops {} of {}", h.id, h.x, h.y, h.z, h.r, h.h, h.skirt, h.vol, h.more, h.hops, smokesteel_core::material::material(h.mat).name));
                }
                self.log.push(format!("rubble made {:.0} m3, {} lumps", g.rubble.made, g.rubble.lumps.len()));
            }
            "bodylist" => {
                // every loose body: id, cells, debris/asleep, seconds still, burning cells, distance from the player
                for b in &g.bodies {
                    let n = b.m as usize;
                    self.log.push(format!("body {} cells {} debris {} sleep {} rest {} still {:.1} v {:.2} spin {:.2} hits {} fire {} dist {:.1} at {:.1} {:.1} {:.1}", b.id, n, b.debris, b.sleep, b.rest, b.still, b.v.len(), b.wv.len(), b.hits, b.fire.len(), b.pos.dist(g.pl.p), b.pos.x, b.pos.y, b.pos.z));
                }
            }
            "heathist" => {
                // how far from ambient the listed hot/cold world cells are (K bins), and how many sit in a fire
                let amb = g.ambient;
                let edges = [0.5f32, 2.0, 5.0, 20.0, 100.0, 500.0, f32::MAX];
                let mut n = [0usize; 7];
                let mut lit = 0;
                for (&k, &e) in &g.heat {
                    let m = g.world.mat[k];
                    if m == 0 {
                        continue;
                    }
                    let mt = smokesteel_core::material::material(m);
                    let d = (smokesteel_core::thermal::temp(e, mt.melt, mt.therm.lk()) - amb).abs();
                    n[edges.iter().position(|&x| d < x).unwrap_or(6)] += 1;
                    lit += g.fires.contains_key(&k) as usize;
                }
                self.log.push(format!("heat cells {} (amb {:.1}) by |T-amb|: <0.5 {} · <2 {} · <5 {} · <20 {} · <100 {} · <500 {} · more {} · in fires {} · fires {}", g.heat.len(), amb, n[0], n[1], n[2], n[3], n[4], n[5], n[6], lit, g.fires.len()));
            }
            "counters" => {
                for s in smokesteel_core::probe::systems() {
                    for c in s.counters {
                        let v = (c.get)(&self.game);
                        self.log.push(format!("  [{}] {}: {:.1} {}", s.name, c.name, v, c.unit));
                    }
                }
            }
            // detail governor: `gov` report, `gov on|off`, `gov preset N`, `gov frame MS SECS` (feed a measured frame
            // time for SECS of game time, stepping the game: tests the frame drive deterministically)
            "gov" => {
                match parts.get(1).copied() {
                    Some("on") => self.game.gov.frame_on = true,
                    Some("off") => {
                        self.game.gov.frame_on = false;
                        self.game.gov.reset_frame();
                    }
                    Some("preset") => self.game.gov.set_preset(f(2)? as usize),
                    Some("frame") => {
                        let (ms, secs) = (f(2)?, f(3).unwrap_or(1.0));
                        self.game.gov.frame_on = true;
                        for _ in 0..(secs / DT).round().max(1.0) as usize {
                            self.game.step(DT);
                            self.game.fx.sounds.clear();
                            self.t += DT as f64;
                            self.game.gov.frame(ms, DT);
                        }
                    }
                    _ => {}
                }
                let rep = self.game.gov.report();
                self.log.extend(rep);
            }
            // `call NAME [S|M|L] [X Z]`: a Field radio call at the aimed point, or on the ground at global X Z
            "aimtime" => {
                // aimtime: how long the radio's aim takes from here, this way
                let t = std::time::Instant::now();
                let a = self.game.call_aim();
                self.log.push(format!("aimtime {:.2} ms -> {:?}", t.elapsed().as_secs_f64() * 1e3, a.map(|a| a.0)));
            }
            "call" => {
                let k = smokesteel_core::calls::find(parts.get(1).copied().unwrap_or("")).ok_or("call barrage|meteor|water|lava|fire|junk")?;
                let size = parts.get(2).and_then(|s| smokesteel_core::calls::size_of(s)).unwrap_or(1);
                let at = match (f(3), f(4)) {
                    (Ok(x), Ok(z)) => {
                        let om = self.game.world_origin();
                        self.game.top_of_column(v3(x, 0.0, z) - om) + om
                    }
                    _ => self.game.call_aim().ok_or("nothing aimed at")?.0,
                };
                self.game.call_in(k, at, size);
                self.log.push(format!("call {} at {:.1} {:.1} {:.1}", smokesteel_core::calls::CALLS[k].name, at.x, at.y, at.z));
            }
            // `cols [X Z]`: liquid columns (pages, awake, volume, step ms), and the surface over global X Z
            "cols" => {
                let c = &self.game.cols;
                let st = c.stats;
                let mut line = format!("cols pages {} awake {} columns {} volume {:.1} m³ (lava {:.1}) · step {:.2} ms geom {:.2} ms · made {} dropped {} · freeze queue {}", st.pages, st.awake, st.columns, c.volume(None), c.volume(Some(smokesteel_core::fluids::fluid::LAVA)), st.ms, st.geom_ms, st.made, st.dropped, c.freeze_q.len());
                if let (Ok(x), Ok(z)) = (f(1), f(2)) {
                    line += &format!(" · surface at ({x:.1}, {z:.1}): {:?}", c.surface(x, z).map(|s| (s.0, s.1, s.2)));
                    if let Some((pg, k)) = c.column_at(x, z) {
                        line += &format!(" · page {:?} lvl {} awake {} depth {:.2} speed {:.2} lake {}", pg.key, pg.lvl, pg.awake, pg.d[k], pg.speed[k], pg.lake[k]);
                    }
                }
                let v = c.volume(None);
                self.log.push(line);
                self.log.push(format!("METRIC cols_volume {v:.1}"));
                self.log.push(format!("METRIC cols_ms {:.3}", st.ms));
            }
            // process memory and pool use
            "fluids" => {
                // fluids: particles by kind: count, resting (< 0.2 m/s), mean temperature, mean distance to the player
                let w = &self.game.water;
                let me = self.game.pl.p;
                let mut rows: Vec<(u8, usize, usize, f32, f32)> = Vec::new();
                for i in 0..w.n {
                    let k = w.kind[i];
                    let r = match rows.iter_mut().find(|r| r.0 == k) {
                        Some(r) => r,
                        None => {
                            rows.push((k, 0, 0, 0.0, 0.0));
                            rows.last_mut().unwrap()
                        }
                    };
                    r.1 += 1;
                    if w.v[i].len_sq() < 0.04 {
                        r.2 += 1;
                    }
                    r.3 += w.temp_of(i);
                    r.4 += w.p[i].dist(me);
                }
                self.log.push(format!("fluids asleep {} of {}", w.sleeping(), w.n));
                for (k, n, rest, t, d) in rows {
                    let name = smokesteel_core::fluids::FLUIDS[k as usize].name;
                    self.log.push(format!("fluids {name}: {n} particles, {rest} resting, {:.0} °C, {:.0} m away", t / n as f32, d / n as f32));
                }
            }
            "mem" => {
                let mb = crate::devlog::process_mb();
                self.log.push(format!("METRIC mem_mb {mb:.1}"));
                self.log.push(format!("mem: process {mb:.0} MB · {}", self.game.gov.report().last().cloned().unwrap_or_default().trim()));
                let b = crate::budget::process();
                let rows = self.r.mem_rows();
                let gpu: f64 = rows.iter().filter(|r| !r.0.starts_with("in pools") && !r.0.starts_with("cpu")).map(|r| r.1).sum();
                let list = |f: &dyn Fn(&str) -> bool| rows.iter().filter(|r| f(r.0) && r.1 >= 0.5).map(|r| format!("{} {:.0}", r.0, r.1)).collect::<Vec<_>>().join(" · ");
                self.log.push(format!("METRIC gpu_mb {:.1}", b.gpu));
                self.log.push(format!("mem adds up: on the GPU {:.0} + for the GPU in main memory {:.0} + heap {:.0} + program, stacks, driver {:.0} = {mb:.0} MB", b.gpu, b.gpu_shared, b.heap, mb - b.gpu - b.gpu_shared - b.heap));
                self.log.push(format!("mem gpu: {} · driver and rest {:.0} MB", list(&|n| !n.starts_with("in pools") && !n.starts_with("cpu")), b.gpu as f64 - gpu));
                self.log.push(format!("mem pools: {} MB", list(&|n| n.starts_with("in pools")).replace("in pools: ", "")));
                self.log.push(format!("mem heap: big blocks in use {:.0} · small ones and blocks kept for reuse {:.0} MB", b.big, b.heap - b.big));
                let w = &self.game.world;
                let ps = (smokesteel_core::world::CS * smokesteel_core::world::CS * smokesteel_core::world::CS) as f64 / (1024.0 * 1024.0);
                let mut line = String::from("mem parts: world layers (gen full/flat/own pages)");
                for (name, l) in [("mat", &w.mat), ("shade", &w.shade), ("crack", &w.crack), ("burn", &w.burn), ("owner", &w.owner), ("fmask", &w.fmask)] {
                    let (f, fl, own) = l.mem_pages();
                    line += &format!(" {name} {f}/{fl}/{own} ({:.0} MB)", (f + own) as f64 * ps);
                }
                if let Some(os) = self.game.outskirts.as_ref() {
                    line += &format!(" · store {} chunks {:.0} MB", os.store.edited.len(), os.store.edited_bytes() as f64 / (1024.0 * 1024.0));
                }
                line += &format!(" · pieces warm {:.0} MB cold {:.0} MB", self.game.bodies.iter().map(|b| b.gm.len() * 4).sum::<usize>() as f64 / (1024.0 * 1024.0), self.game.bodies.iter().filter_map(|b| b.cold.as_ref()).map(|c| c.bytes()).sum::<usize>() as f64 / (1024.0 * 1024.0));
                self.log.push(line);
                self.log.push(format!("mem parts: {}", self.r.mem_report()));
                for (row, v) in crate::budget::MEMORY.iter().zip(self.r.limits) {
                    self.log.push(format!("mem limit: {} {v} {}{}{}", row.name, row.unit, if row.gives.is_empty() { "" } else { " · over it: " }, row.gives));
                }
            }
            // `renderscale SHARE|auto`: draw the scene at that share of the size (1 = full), or stepped by GPU time
            "renderscale" => {
                match parts.get(1).copied() {
                    Some("auto") => self.r.set_render_share(crate::budget::AUTO),
                    _ => self.r.set_render_share(f(1)?),
                }
                self.log.push(format!("renderscale {:?}", self.r.render_share()));
            }
            "tune" => {
                let (n, bad) = smokesteel_core::live::apply(&parts[1..].join(" "));
                self.log.push(format!("tune: {n} applied {bad:?}"));
            }
            "clearsmoke" => self.game.smoke.clear(),
            // `spam N PER X Y Z R [TOOL]`: during the next benches, PER blasts of TOOL (default: the RPG's) a frame at
            // random points within R of a global point, N in all (hundreds of edits on top of each other)
            "spam" => {
                let tool = parts.get(7).and_then(|v| v.parse().ok()).unwrap_or(smokesteel_core::tools::RPG);
                self.spam = Some(Spam { left: f(1)? as usize, per: f(2)? as usize, at: [f(3)?, f(4)?, f(5)?], r: f(6)?, tool, seed: 0x9e37_79b9_7f4a_7c15 });
            }
            "bench" => {
                // simulate + render N frames (with HUD), report CPU+GPU frame time
                let n = f(1)? as usize;
                if std::env::var_os("SMOKESTEEL_TDBG").is_some() {
                    println!("TDBGBENCH {n}");
                    let _ = smokesteel_core::bodies::tdbg_sum_take();
                }
                // optional key held down the whole time (walk/fly while measuring)
                let held = parts.get(2).and_then(|s| parse_key(s));
                if let Some(k) = held {
                    self.game.key_down(k);
                }
                let (mut slow, mut parts_worst) = (0usize, (0f64, 0f64, 0f64));
                let mut parts_sum = (0f64, 0f64, 0f64);
                let (mut sync_sum, mut stream_sum, mut remeshed, mut bodies_re) = ([0f32; 5], [0f32; 3], 0usize, 0usize);
                let (w, h) = (self.r.width, self.r.height);
                let t0 = std::time::Instant::now();
                let lsh0 = self.r.lshadow.traced_total;
                let mut worst = 0f64;
                let (mut gsum, mut gbusy, mut gper, mut gworst, mut gn) = ([0f32; 6], 0f32, 0f32, 0f32, 0);
                let (mut wall_sum, mut wall_worst, mut up_sum, mut up_worst) = (0f32, 0f32, 0f32, 0f32);
                // a played frame: the CPU works on the next one while the GPU draws this one, so the longer of the two
                let (mut play_sum, mut play_worst, mut play_slow) = (0f32, 0f32, 0u32);
                let mut worst_sync = ([0f32; 5], [0f32; 3], 0u32, 0u32);
                let mut worst_rec = [0f32; 4];
                let mut worst_build = [0f32; 5];
                let mut sys_sum: Vec<(&'static str, f32)> = Vec::new();
                let mut sys_worst: Vec<(&'static str, f32)> = Vec::new();
                for _ in 0..n {
                    let ft = std::time::Instant::now();
                    self.spam_step();
                    self.game.step(DT);
                    let t_step = ft.elapsed().as_secs_f64();
                    for (i, (name, v)) in self.game.prof.rows().into_iter().enumerate() {
                        match sys_sum.get_mut(i) {
                            Some(e) => e.1 += v,
                            None => sys_sum.push((name, v)),
                        }
                    }
                    self.game.fx.sounds.clear();
                    self.t += DT as f64;
                    self.r.sync(&mut self.game);
                    let t_sync = ft.elapsed().as_secs_f64();
                    let vp = self.r.view_proj(&self.game);
                    let raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32))),
                        time: Some(self.t),
                        ..Default::default()
                    };
                    let th = smokesteel_core::bodies::Tdbg::new("f_hud");
                    let (out, _) = self.hud.run(raw, &mut self.game, vp, (w, h), self.ui, &mut |_, _| {});
                    drop(th);
                    let ctx = self.hud.ctx.clone();
                    let egui = &mut self.egui;
                    let th = smokesteel_core::bodies::Tdbg::new("f_render");
                    self.r.render(&self.game, &mut |device, queue, enc, view| egui.paint(&ctx, out.clone(), device, queue, enc, view, (w, h)));
                    drop(th);
                    let th = smokesteel_core::bodies::Tdbg::new("f_wait");
                    self.r.device.poll(wgpu::Maintain::Wait);
                    drop(th);
                    let el = ft.elapsed().as_secs_f64();
                    // submit → GPU idle: the whole GPU frame, queue writes included (the GPU was idle before it)
                    let wall = self.r.submit_t.map_or(0.0, |t| t.elapsed().as_secs_f32() * 1000.0);
                    let play = (el as f32 * 1e3 - wall).max(wall);
                    play_sum += play;
                    play_worst = play_worst.max(play);
                    play_slow += (play > 33.3) as u32;
                    if play > 25.0 && std::env::var_os("SMOKESTEEL_TDBG").is_some() {
                        let (sp, rp) = (self.r.stats.sync_parts, self.r.stats.record_parts);
                        println!("SLOWFRAME {play:.1} (gpu wall {wall:.1}): step {:.1}, sync {:.1} {sp:.1?}, record {rp:.1?}", t_step * 1e3, (t_sync - t_step) * 1e3);
                    }
                    wall_sum += wall;
                    wall_worst = wall_worst.max(wall);
                    up_sum += self.r.stats.upload_kb;
                    up_worst = up_worst.max(self.r.stats.upload_kb);
                    parts_sum.0 += t_step;
                    parts_sum.1 += t_sync - t_step;
                    parts_sum.2 += el - t_sync;
                    (0..5).for_each(|k| sync_sum[k] += self.r.stats.sync_parts[k]);
                    (0..3).for_each(|k| stream_sum[k] += self.r.stats.stream_parts[k]);
                    remeshed += self.r.stats.chunks_remeshed as usize;
                    bodies_re += self.r.stats.bodies_remeshed as usize;
                    if el > worst {
                        parts_worst = (t_step, t_sync - t_step, el - t_sync);
                        worst_sync = (self.r.stats.sync_parts, self.r.stats.stream_parts, self.r.stats.chunks_remeshed, self.r.stats.bodies_remeshed);
                        sys_worst = self.game.prof.rows();
                        worst_rec = self.r.stats.record_parts;
                        worst_build = self.r.stats.build_parts;
                    }
                    worst = worst.max(el);
                    if el > 1.0 / 60.0 {
                        slow += 1;
                    }
                    if let Some(gp) = self.r.stats.gpu {
                        (0..6).for_each(|k| gsum[k] += gp.seg[k]);
                        gbusy += gp.busy;
                        gper += gp.period;
                        gworst = gworst.max(gp.busy);
                        gn += 1;
                    }
                    self.debug.push(crate::debug::FrameStat { dt: el as f32 * 1000.0, sim: self.game.prof, r: self.r.stats, work: el as f32 * 1000.0, outside: 0.0, ticks: 1 });
                }
                let avg = t0.elapsed().as_secs_f64() / n.max(1) as f64;
                let gpu = if gn > 0 {
                    let g: Vec<String> = crate::render::GPU_SEGMENTS.iter().enumerate().map(|(k, s)| format!("{s} {:.2}", gsum[k] / gn as f32)).collect();
                    self.log.push(format!("METRIC bench_gpu_ms {:.3}", gbusy / gn as f32));
                    self.log.push(format!("METRIC bench_gpu_worst_ms {:.3}", gworst));
                    format!(" · GPU {:.2} ms, worst {:.2}, frame to frame {:.2} ({})", gbusy / gn as f32, gworst, gper / gn as f32, g.join(", "))
                } else {
                    String::new()
                };
                if let Some(k) = held {
                    self.game.key_up(k);
                }
                let kn = 1.0 / n.max(1) as f32;
                self.log.push(format!("METRIC bench_gpu_wall_ms {:.3}", wall_sum * kn));
                self.log.push(format!("METRIC bench_play_ms {:.3}", play_sum * kn));
                self.log.push(format!("METRIC bench_play_worst_ms {play_worst:.3}"));
                self.log.push(format!("bench in play (CPU and GPU overlap): avg {:.2} ms, worst {play_worst:.2}, {play_slow} over 33.3 ms", play_sum * kn));
                self.log.push(format!("METRIC bench_upload_kb {:.1}", up_sum * kn));
                self.log.push(format!(
                    "gpu wall (submit to idle, uploads included): avg {:.2} ms, worst {:.2} · queue writes avg {:.0} KB, worst {:.0} KB",
                    wall_sum * kn,
                    wall_worst,
                    up_sum * kn,
                    up_worst
                ));
                self.log.push(format!("METRIC bench_avg_ms {:.3}", avg * 1e3));
                self.log.push(format!("METRIC bench_worst_ms {:.3}", worst * 1e3));
                self.log.push(format!("METRIC bench_slow {slow}"));
                let k = 1e3 / n.max(1) as f64;
                if std::env::var_os("SMOKESTEEL_TDBG").is_some() {
                    println!("TDBGSUM over {n} frames (ms/calls): {}", smokesteel_core::bodies::tdbg_sum_take());
                }
                self.log.push(format!("bench split avg: step {:.2} / sync {:.2} / render {:.2} ms", parts_sum.0 * k, parts_sum.1 * k, parts_sum.2 * k));
                let (sp, st, wc, wb) = worst_sync;
                self.log.push(format!("worst frame sync: stream {:.1} (window {:.1}, ground {:.1}, lod {:.1}) / chunk mesh {:.1} ({wc} chunks) / gi+fog+shadow {:.1} / body boxes {:.1} / body mesh {:.1} ({wb} bodies) ms", sp[0], st[0], st[1], st[2], sp[1], sp[2], sp[3], sp[4]));
                self.log.push(format!("worst frame record: lights {:.1} / build {:.1} (near {:.1}, lod {:.1}, things {:.1}, cols {:.1}, rest {:.1}) / upload {:.1} / encode {:.1} ms", worst_rec[0], worst_rec[1], worst_build[0], worst_build[1], worst_build[2], worst_build[3], worst_build[4], worst_rec[2], worst_rec[3]));
                let ks = 1.0 / n.max(1) as f32;
                sys_sum.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
                let top: Vec<String> = sys_sum.iter().filter(|s| s.1 * ks >= 0.05).map(|s| format!("{} {:.2}", s.0, s.1 * ks)).collect();
                self.log.push(format!("step systems avg: {} ms", top.join(", ")));
                sys_worst.sort_by(|a, b| b.1.total_cmp(&a.1));
                let top: Vec<String> = sys_worst.iter().filter(|s| s.1 >= 0.5).map(|s| format!("{} {:.1}", s.0, s.1)).collect();
                self.log.push(format!("worst frame step: {} ms", top.join(", ")));
                self.log.push(format!(
                    "sync split avg: stream {:.2} (window {:.2}, ground {:.2}, lod {:.2}) / chunk mesh {:.2} ({:.1} chunks) / gi+fog+shadow {:.2} / body boxes {:.2} / body mesh {:.2} ({:.1} bodies) ms",
                    sync_sum[0] * ks, stream_sum[0] * ks, stream_sum[1] * ks, stream_sum[2] * ks, sync_sum[1] * ks, remeshed as f32 * ks, sync_sum[2] * ks, sync_sum[3] * ks, sync_sum[4] * ks, bodies_re as f32 * ks
                ));
                self.log.push(format!(
                    "bench {n} frames: avg {:.2} ms ({:.0} fps), worst {:.2} ms (step {:.1} / sync {:.1} / render {:.1}), {slow} over 16.7 ms{gpu} · lamp grids traced {}",
                    avg * 1e3,
                    1.0 / avg,
                    worst * 1e3,
                    parts_worst.0 * 1e3,
                    parts_worst.1 * 1e3,
                    parts_worst.2 * 1e3,
                    self.r.lshadow.traced_total - lsh0
                ));
            }
            "expect" => {
                let name = parts.get(1).ok_or("expect NAME OP VALUE")?;
                let op = *parts.get(2).ok_or("expect NAME OP VALUE")?;
                let want = f(3)? as f64;
                let got = self.metric(name).ok_or_else(|| format!("unknown metric `{name}`"))?;
                let ok = match op {
                    "<" => got < want,
                    "<=" => got <= want,
                    ">" => got > want,
                    ">=" => got >= want,
                    "==" => (got - want).abs() < 1e-6,
                    "!=" => (got - want).abs() >= 1e-6,
                    _ => return Err(format!("bad operator `{op}`")),
                };
                if !ok {
                    self.fails += 1;
                }
                self.log.push(format!("{} expect {name} {op} {want} (got {got})", if ok { "PASS" } else { "FAIL" }));
            }
            "soak" => {
                let secs = f(1)?;
                let seed = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(1u64);
                self.soak(secs, seed);
            }
            "shot" => {
                let p = parts.get(1).map(PathBuf::from).unwrap_or_else(|| default_shot.to_path_buf());
                self.shot(&p);
            }
            other => return Err(format!("unknown command `{other}`")),
        }
        Ok(())
    }
}

pub fn main(args: &[String]) {
    let mut shot = PathBuf::from("shot.png");
    let (mut w, mut h) = (1280u32, 720u32);
    let mut script = String::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--shot" => {
                shot = PathBuf::from(&args[i + 1]);
                i += 1;
            }
            "--size" => {
                if let Some((a, b)) = args[i + 1].split_once('x') {
                    w = a.parse().unwrap_or(w);
                    h = b.parse().unwrap_or(h);
                }
                i += 1;
            }
            "--script" => {
                script = args[i + 1].clone();
                i += 1;
            }
            "--script-file" => {
                script = std::fs::read_to_string(&args[i + 1]).unwrap_or_default();
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    let t0 = std::time::Instant::now();
    let mut game = Game::new(1);
    let mut r = Renderer::new_headless(w, h);
    r.load_world(&mut game);
    let egui = EguiPainter::new(&r.device, r.format);
    let mut c = Ctx { game, r, hud: Hud::new(), egui, ui: true, t: 0.0, log: Vec::new(), shots: 0, debug: crate::debug::Debug::new(), dbg: crate::dbgview::DbgView::new(), ed: crate::editor::Editor::default(), fails: 0, spam: None };
    c.dbg.project.apply(&mut c.game);
    // no fade-in animations in still shots
    c.hud.ctx.style_mut(|s| s.animation_time = 0.0);
    c.log.push(format!("GPU {} · load {:?}", c.r.adapter_name, t0.elapsed()));
    for cmd in script.split([';', '\n']) {
        if let Err(e) = c.run(cmd.trim(), &shot) {
            c.fails += 1;
            c.log.push(format!("error: {e}"));
        }
    }
    if c.shots == 0 {
        c.shot(&shot.clone());
    }
    c.log.push(format!("done in {:?}", t0.elapsed()));
    let text = c.log.join("\n");
    println!("{text}");
    let _ = std::fs::write(shot.with_extension("log"), text + "\n");
    if c.fails > 0 {
        std::process::exit(1);
    }
}

// ---------------- minimal PNG writer (stored deflate) ----------------
fn crc32(data: &[u8], mut c: u32) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (n, e) in t.iter_mut().enumerate() {
            let mut c = n as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    });
    c = !c;
    for &b in data {
        c = t[((c ^ b as u32) & 255) as usize] ^ (c >> 8);
    }
    !c
}

pub fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> std::io::Result<()> {
    let mut raw = Vec::with_capacity(((w * 4 + 1) * h) as usize);
    for y in 0..h as usize {
        raw.push(0u8);
        let row = &rgba[y * w as usize * 4..(y + 1) * w as usize * 4];
        // force opaque alpha
        for px in row.chunks(4) {
            raw.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (k, b) in blocks.iter().enumerate() {
        z.push(if k + 1 == blocks.len() { 1 } else { 0 });
        let n = b.len() as u16;
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut bb) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        bb = (bb + a) % 65521;
    }
    z.extend_from_slice(&((bb << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut chunk = |ty: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(ty);
        out.extend_from_slice(data);
        let c = crc32(data, crc32(ty, 0));
        out.extend_from_slice(&c.to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    std::fs::write(path, out)
}

/// The gap (m) under a loose body: from its lowest surface sample down to the first solid or water.
fn body_gap(g: &smokesteel_core::Game, b: &smokesteel_core::bodies::Body) -> f32 {
    let low = b.samp.iter().map(|s| b.q.rot(*s) + b.pos).min_by(|a, c| a.y.total_cmp(&c.y)).unwrap_or(b.pos);
    gap_under(g, low)
}

/// The gap (m) straight down from window point `p` to the first solid world cell or water under it.
fn gap_under(g: &smokesteel_core::Game, p: smokesteel_core::V3) -> f32 {
    // in water (or within 30 cm over it) is resting on something
    if g.water_level(p - smokesteel_core::v3(0.0, 0.3, 0.0)).is_some() {
        return 0.0;
    }
    let vs = smokesteel_core::world::VS;
    let (x, z) = ((p.x / vs).floor() as i32, (p.z / vs).floor() as i32);
    let y0 = (p.y / vs).floor() as i32;
    let under = (g.world.floor()..y0).rev().find(|&y| g.world.solid(x, y, z)).map_or(0.0, |y| (y + 1) as f32 * vs);
    p.y - under
}
