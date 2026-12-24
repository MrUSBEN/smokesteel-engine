//! Smokesteel desktop app: the Vault Toy prototype as a native game (winit + wgpu + egui + cpal).
//! `smokesteel --shot out.png [--size WxH] [--script "..."]` renders headless instead (no window; see headless.rs).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[global_allocator]
static ALLOC: budget::Counted = budget::Counted(smokesteel_core::bigalloc::BigAlloc::new());

mod arena;
mod audio;
mod budget;
mod cascade;
mod cols;
mod dbgview;
mod debug;
mod devlog;
mod editor;
mod facemesh;
mod far;
mod fog;
mod lod;
mod lshadow;
mod gi;
mod headless;
mod hud;
mod mesh;
mod nets;
mod near;
mod occ;
mod people;
mod plants;
mod pmesh;
mod ground;
mod post;
mod project;
mod qa;
mod render;
mod segments;
mod settings;
mod smoke_vol;
mod standin;
mod toolmodels;

use std::sync::Arc;
use std::time::Instant;

use smokesteel_core::{Cmd, Game, Key};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId};

fn map_key(c: KeyCode) -> Option<Key> {
    Some(match c {
        KeyCode::KeyW => Key::W,
        KeyCode::KeyA => Key::A,
        KeyCode::KeyS => Key::S,
        KeyCode::KeyD => Key::D,
        KeyCode::Space => Key::Space,
        KeyCode::KeyC => Key::C,
        KeyCode::ShiftLeft | KeyCode::ShiftRight => Key::Shift,
        KeyCode::KeyV => Key::V,
        KeyCode::KeyH => Key::H,
        KeyCode::KeyN => Key::N,
        KeyCode::KeyE => Key::E,
        KeyCode::KeyF => Key::F,
        KeyCode::KeyR => Key::R,
        KeyCode::KeyB => Key::B,
        KeyCode::KeyT => Key::T,
        KeyCode::Escape => Key::Esc,
        KeyCode::ArrowLeft => Key::Left,
        KeyCode::ArrowRight => Key::Right,
        KeyCode::ArrowUp => Key::Up,
        KeyCode::ArrowDown => Key::Down,
        KeyCode::Digit1 => Key::Digit(1),
        KeyCode::Digit2 => Key::Digit(2),
        KeyCode::Digit3 => Key::Digit(3),
        KeyCode::Digit4 => Key::Digit(4),
        KeyCode::Digit5 => Key::Digit(5),
        KeyCode::Digit6 => Key::Digit(6),
        KeyCode::Digit7 => Key::Digit(7),
        KeyCode::Digit8 => Key::Digit(8),
        KeyCode::Digit9 => Key::Digit(9),
        KeyCode::Digit0 => Key::Digit(0),
        KeyCode::Tab => Key::Tab,
        KeyCode::KeyQ => Key::Q,
        _ => return None,
    })
}

struct State {
    renderer: render::Renderer,
    window: Arc<Window>,
    game: Game,
    hud: hud::Hud,
    egui_state: egui_winit::State,
    egui: hud::EguiPainter,
    audio: audio::Audio,
    /// Game time the round started (sounds stay quiet while the world settles after loading or starting).
    start_t: Option<f32>,
    grabbed: bool,
    /// Never touch the cursor (self-test runs in a hidden window).
    no_grab: bool,
    last: Instant,
    debug: debug::Debug,
    dbg: dbgview::DbgView,
    editor: editor::Editor,
    /// Ctrl held (edit mode shortcuts).
    ctrl: bool,
    fps_cap: Option<f32>,
    timescale: f32,
    /// Fixed-tick accumulator.
    clock: smokesteel_core::present::Clock,
    /// Recent real cost of one sim tick (ms): caps catch-up ticks (`Clock::advance_costed`).
    tick_ms: f32,
    /// When the last frame's work ended: the gap to the next frame is time outside the frame.
    work_end: Instant,
    /// Gap (ms) between the last frame's end and this frame's start (OS, event loop).
    last_outside: f32,
    quit: bool,
    fps_t: f32,
    fps_n: u32,
    /// Developer run log bookkeeping (`devlog.rs`).
    devlog: devlog::Frames,
}

impl State {
    fn set_grab(&mut self, on: bool) {
        if self.no_grab {
            return;
        }
        let w = &self.window;
        if on {
            let ok = w.set_cursor_grab(CursorGrabMode::Locked).or_else(|_| w.set_cursor_grab(CursorGrabMode::Confined)).is_ok();
            w.set_cursor_visible(!ok);
            self.grabbed = ok;
        } else {
            let _ = w.set_cursor_grab(CursorGrabMode::None);
            w.set_cursor_visible(true);
            self.grabbed = false;
        }
    }

    /// Edit-mode keys; true when used (movement keys fall through to the game so you can fly).
    fn edit_key(&mut self, code: KeyCode, down: bool, repeat: bool) -> bool {
        use editor::Tool;
        match code {
            KeyCode::KeyW | KeyCode::KeyA | KeyCode::KeyS | KeyCode::KeyD | KeyCode::Space | KeyCode::ShiftLeft | KeyCode::ShiftRight | KeyCode::KeyC if !self.ctrl => return false,
            KeyCode::Escape | KeyCode::F1 | KeyCode::Backquote | KeyCode::F3 | KeyCode::F4 | KeyCode::F5 | KeyCode::F6 | KeyCode::F7 | KeyCode::F8 => return false,
            KeyCode::KeyQ => {
                self.editor.panel_mouse = down;
                self.sync_grab();
                return true;
            }
            _ => {}
        }
        if !down || repeat {
            return true;
        }
        let e = &mut self.editor;
        let g = &mut self.game;
        match code {
            KeyCode::KeyZ if self.ctrl => g.apply(0, Cmd::Undo),
            KeyCode::KeyY if self.ctrl => g.apply(0, Cmd::Redo),
            KeyCode::KeyC if self.ctrl => e.copy(g, false),
            KeyCode::KeyX if self.ctrl => e.copy(g, true),
            KeyCode::KeyV if self.ctrl => {
                e.tool = Tool::Paste;
                e.paste(g);
            }
            KeyCode::KeyR => e.rot = (e.rot + 1) % 4,
            KeyCode::KeyM => e.set_mirror(g),
            KeyCode::Delete => {
                if let Some((lo, hi)) = e.sel {
                    g.apply(0, Cmd::Edit(smokesteel_core::edit::Op::Brush { shape: smokesteel_core::edit::Shape::Box, mode: smokesteel_core::edit::Mode::Carve, mat: 0, lo, hi }));
                }
            }
            KeyCode::BracketLeft | KeyCode::BracketRight => {
                let k = if code == KeyCode::BracketRight { 1.25 } else { 0.8 };
                for a in 0..3 {
                    e.size[a] = ((e.size[a] as f32 * k).round() as i32).clamp(1, 128).max(if k > 1.0 { e.size[a] + 1 } else { 1 }).min(128);
                }
                e.radius = ((e.radius as f32 * k).round() as i32).clamp(1, 120);
            }
            KeyCode::Digit1 => e.tool = Tool::Brush,
            KeyCode::Digit2 => e.tool = Tool::Box,
            KeyCode::Digit3 => e.tool = Tool::Ground,
            KeyCode::Digit4 => e.tool = Tool::Extrude,
            KeyCode::Digit5 => e.tool = Tool::Select,
            KeyCode::Digit6 => e.tool = Tool::Paste,
            KeyCode::Digit7 => e.tool = Tool::Building,
            _ => {}
        }
        true
    }

    /// Keep mouse capture in step with the game's menus.
    fn sync_grab(&mut self) {
        // (build mode: the cursor stays free and aims; holding the right button looks around)
        let want = self.game.playing && !self.debug.console && !self.dbg.wants_mouse() && (!self.editor.on || self.editor.look);
        if want != self.grabbed {
            self.set_grab(want);
        }
    }

    fn frame(&mut self) {
        if self.window.is_minimized() == Some(true) {
            // nothing to present: don't spin the sim at full rate behind the taskbar
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        if let Some(cap) = self.fps_cap {
            let target = std::time::Duration::from_secs_f32(1.0 / cap.max(5.0));
            while self.last.elapsed() < target {
                let left = target - self.last.elapsed();
                if left > std::time::Duration::from_millis(2) {
                    std::thread::sleep(left - std::time::Duration::from_millis(1));
                } else {
                    std::hint::spin_loop();
                }
            }
        }
        let now = Instant::now();
        let real = (now - self.last).as_secs_f32();
        let raw = real.min(0.05);
        self.last = now;
        self.dbg.project.apply(&mut self.game);
        // fixed 60 Hz sim; frames between ticks draw a blend of the last two (`present.rs`)
        let mut alpha = 1.0;
        let mut ticks = 0;
        if !self.dbg.paused {
            ticks = self.clock.advance_costed(real * self.timescale, self.tick_ms);
            for _ in 0..ticks {
                let t = Instant::now();
                self.game.step(smokesteel_core::present::TICK);
                // recent cost of a tick (slow to forget a spike, quick to notice one)
                let ms = t.elapsed().as_secs_f32() * 1000.0;
                self.tick_ms = if ms > self.tick_ms { ms } else { self.tick_ms * 0.9 + ms * 0.1 };
            }
            alpha = self.clock.alpha();
        } else if self.dbg.step_req > 0 {
            self.dbg.step_req -= 1;
            self.game.step(smokesteel_core::present::TICK);
        }
        let mut shown = Some(self.game.present(alpha));
        let t_step = now.elapsed().as_secs_f32() * 1000.0;
        // the first moments after starting: things spawned into the world are still settling (crates landing,
        // soft bodies dropping onto their pins) — their bumps are a burst of clicks, so they stay silent
        if self.game.playing && self.start_t.is_none() {
            self.start_t = Some(self.game.now);
        }
        if self.start_t.map_or(true, |t| self.game.now - t < 1.5) {
            self.game.fx.sounds.clear();
        }
        self.audio.feed(&mut self.game.fx.sounds, self.game.hiss);
        self.renderer.sync(&mut self.game);
        let t_sync = now.elapsed().as_secs_f32() * 1000.0;
        let size = (self.renderer.width, self.renderer.height);
        let vp = self.renderer.view_proj(&self.game);
        let input = self.egui_state.take_egui_input(&self.window);
        let counts = debug::Counts {
            water: self.game.water.n,
            people: (self.game.chars.iter().filter(|c| !c.ragdoll).count(), self.game.chars.iter().filter(|c| c.ragdoll).count()),
            drops: self.game.blood.live(),
            decals: self.game.blood.decals.len(),
            smoke: self.game.smoke.live(),
            plumes: self.game.smoke.plumes.iter().filter(|p| p.alive).count(),
            bodies: self.game.bodies.len(),
            tris: self.renderer.triangle_count(),
            size,
            vsync: self.renderer.vsync,
            fps_cap: self.fps_cap,
            timescale: self.timescale,
            gpu: self.renderer.adapter_name.clone(),
            window: crate::debug::window_line(&self.game, &self.renderer.stats),
            gov: self.game.gov.clone(),
            att: self.game.resolved,
        };
        let dbg = &mut self.debug;
        let dv = &mut self.dbg;
        let ed = &mut self.editor;
        if ed.on {
            let sz = self.window.inner_size();
            ed.view = (sz.width as f32, sz.height as f32);
            ed.over_panel = self.hud.ctx.is_pointer_over_area();
            ed.update_aim(&self.game);
            ed.stroke_step(&mut self.game);
        }
        let prefab_dir = dv.project.dir("prefabs");
        let mut cmd = None;
        // (build mode: no game HUD, no tool in hand)
        self.renderer.hide_tool = ed.on;
        let (out, actions) = self.hud.run(input, &mut self.game, vp, size, !ed.on, &mut |ctx, game| {
            dv.ui(ctx, game);
            ed.ui(ctx, game, prefab_dir.clone());
            cmd = dbg.ui(ctx, &counts);
        });
        if !actions.is_empty() || cmd.is_some() {
            // menus may replace or restart the game: put the tick state back first
            if let Some(s) = shown.take() {
                self.game.restore(s);
            }
        }
        if let Some(line) = cmd {
            self.exec(&line, &counts);
        }
        for a in actions {
            match a {
                hud::Action::Start { sandbox } => self.game.start(sandbox),
                hud::Action::Outskirts => {
                    let seed = self.game.seed;
                    self.game = Game::new_outskirts(seed);
                    self.game.weather.day_min = smokesteel_core::weather::DAY_MIN;
                    self.renderer.load_world(&mut self.game);
                    self.hud.settings.apply(&mut self.renderer, Some(&self.audio), &mut self.game);
                    self.game.start(true);
                }
                hud::Action::CloseShop => self.game.close_shop(),
                hud::Action::Settings => {
                    self.hud.settings.apply(&mut self.renderer, Some(&self.audio), &mut self.game);
                    self.hud.settings.save();
                }
            }
        }
        self.sync_grab();
        self.egui_state.handle_platform_output(&self.window, out.platform_output.clone());
        let ctx = self.hud.ctx.clone();
        // the demo wing and the walkway in front of it show the heat view by themselves
        let demo_z = (smokesteel_core::level::WING_Z[0] - smokesteel_core::level::WZ) as f32 * smokesteel_core::world::VS;
        self.dbg.zone(self.game.playing && self.game.outskirts.is_none() && self.game.cam_pos.z > demo_z);
        self.dbg.project.poll(false);
        self.dbg.build(&self.game);
        std::mem::swap(&mut self.renderer.debug, &mut self.dbg.insts);
        self.editor.preview(&self.game, &mut self.renderer.debug);
        let egui = &mut self.egui;
        self.renderer.render(&self.game, &mut |device, queue, enc, view| egui.paint(&ctx, out.clone(), device, queue, enc, view, size));
        if let Some(s) = shown {
            self.game.restore(s);
        }
        let work = now.elapsed().as_secs_f32() * 1000.0;
        // outside the frame: from the end of the last frame's work to the start of this one
        let outside = (now - self.work_end).as_secs_f32() * 1000.0;
        self.last_outside = outside;
        self.work_end = Instant::now();
        // effect knobs follow the real frame: CPU work or the GPU frame, whichever is longer
        let gpu = self.renderer.stats.gpu.map_or(0.0, |g| g.busy);
        self.game.gov.frame(work.max(gpu), real);
        self.debug.push(debug::FrameStat { dt: real * 1000.0, sim: self.game.prof, r: self.renderer.stats, work, outside, ticks });
        {
            let dbg = &self.debug;
            let lod = self.renderer.lod_counts();
            let tris = self.renderer.triangle_count() as usize;
            self.devlog.frame(&mut self.game, &self.renderer.stats, tris, lod, real * 1000.0, (t_step, t_sync - t_step, work - t_sync, self.last_outside), &mut || dbg.report(&counts));
        }
        self.fps_t += raw;
        self.fps_n += 1;
        if self.fps_t >= 1.0 {
            self.window.set_title(&format!("Smokesteel — Vault Toy — {:.0} fps", self.fps_n as f32 / self.fps_t));
            self.fps_t = 0.0;
            self.fps_n = 0;
        }
    }
}

impl State {
    /// Run a console command.
    fn exec(&mut self, line: &str, counts: &debug::Counts) {
        let a: Vec<&str> = line.split_whitespace().collect();
        let num = |i: usize| a.get(i).and_then(|s| s.parse::<f32>().ok());
        let on = |i: usize| a.get(i).map(|s| matches!(*s, "on" | "1" | "true"));
        let g = &mut self.game;
        let aim = {
            let h = g.raycast(g.cam_pos, g.cam_dir, 40.0, None);
            h.map(|h| g.cam_pos + g.cam_dir * h.t + h.n * 0.05)
        };
        let d = &mut self.debug;
        match a[0] {
            "help" => debug::HELP.iter().for_each(|l| d.print(*l)),
            // Field radio calls at the aimed point: `call barrage|meteor|water|lava|fire|junk [S|M|L]`, `call list`,
            // `call clear`
            "call" => match a.get(1).copied() {
                None | Some("list") => {
                    for (i, c) in smokesteel_core::calls::CALLS.iter().enumerate() {
                        d.print(format!("{i} {} — {}", c.name, c.desc));
                    }
                    d.print(format!("{} running · aim and `call NAME [S|M|L]`, or use the Field radio (tool 15)", g.calls.len()));
                }
                Some("clear") => g.calls.clear(),
                Some(w) => match (smokesteel_core::calls::find(w), g.call_aim()) {
                    (Some(k), Some((at, _))) => {
                        let size = a.get(2).and_then(|s| smokesteel_core::calls::size_of(s)).unwrap_or(g.call_size);
                        g.call_in(k, at, size);
                        d.print(format!("{} called in", smokesteel_core::calls::CALLS[k].name));
                    }
                    (None, _) => d.error("call barrage|meteor|water|lava|fire|junk [S|M|L]"),
                    (_, None) => d.error("aim at something (up to 2 km)"),
                },
            },
            // detail governor: `gov` report, `gov on|off` (frame drive), `gov preset N`
            "gov" => {
                match a.get(1).copied() {
                    Some("on") => g.gov.frame_on = true,
                    Some("off") => {
                        g.gov.frame_on = false;
                        g.gov.reset_frame();
                    }
                    Some("preset") => g.gov.set_preset(a.get(2).and_then(|v| v.parse().ok()).unwrap_or(2)),
                    _ => {}
                }
                g.gov.report().into_iter().for_each(|l| d.print(l));
            }
            "clear" if a.len() == 1 => d.clear(),
            "clear" => match a[1] {
                "water" => g.water.n = 0,
                "smoke" => g.smoke.clear(),
                _ => d.error("clear water|smoke"),
            },
            "perf" => match a.get(1).copied() {
                Some("dump") => d.report(counts).into_iter().for_each(|l| d.print(l)),
                Some(_) => d.perf = on(1).unwrap_or(false),
                None => d.perf = !d.perf,
            },
            "vsync" => {
                let v = on(1).unwrap_or(!self.renderer.vsync);
                self.renderer.set_vsync(v);
                d.print(format!("vsync {}", if v { "on" } else { "off" }));
            }
            "fpscap" => {
                self.fps_cap = num(1);
                d.print(self.fps_cap.map_or("no frame cap".into(), |c| format!("capped at {c} fps")));
            }
            "timescale" => self.timescale = num(1).unwrap_or(1.0).clamp(0.05, 4.0),
            // P0 look test (docs/WORLD-REWORK.md): 0 cubes, 1 smooth surface, 2 flat facets
            "mstyle" => {
                pmesh::set_style(num(1).map_or((pmesh::style() + 1) % 3, |v| v as u8));
                self.renderer.load_world(g);
                d.print(format!("mesh style {}", ["cubes", "smooth surface", "flat facets"][pmesh::style() as usize]));
            }
            "shadows" => self.renderer.shadows = on(1).unwrap_or(!self.renderer.shadows),
            "smokeres" => {
                self.renderer.smoke_half = match a.get(1).copied() {
                    Some("half") => true,
                    Some("full") => false,
                    _ => !self.renderer.smoke_half,
                };
                d.print(format!("smoke raymarch: {} res", if self.renderer.smoke_half { "half" } else { "full" }));
            }
            "gpos" => match (num(1), num(2), g.outskirts.as_ref()) {
                // big world: go to global metres X Z, standing on the ground there
                (Some(x), Some(z), Some(os)) => {
                    let n = smokesteel_core::outskirts::window_origin(smokesteel_core::math::v3(x, os.store.terrain.height(x, z), z));
                    g.move_window(n);
                    let om = g.outskirts.as_ref().unwrap().origin_m();
                    g.pl.p = g.top_of_column(smokesteel_core::math::v3(x, 0.0, z) - om);
                    g.pl.v = smokesteel_core::math::V3::ZERO;
                }
                _ => d.error("gpos X Z (in the Outskirts)"),
            },
            "god" => {
                g.god = on(1).unwrap_or(!g.god);
                d.print(format!("god mode {}", if g.god { "on: nobody can hurt you" } else { "off" }));
            }
            "weather" | "hour" => {
                let mut w: Vec<&str> = a[1..].to_vec();
                if a[0] == "hour" {
                    w.insert(0, "hour");
                }
                match g.weather.command(&w) {
                    Ok(m) => d.print(m),
                    Err(e) => d.error(e),
                }
            }
            "veg" => {
                g.veg.on = on(1).unwrap_or(!g.veg.on);
                d.print(format!("vegetation {}", if g.veg.on { "on" } else { "off" }));
            }
            "sandbox" => g.start(true),
            "money" => g.money = num(1).unwrap_or(0.0) as i64,
            "tool" => g.select((num(1).unwrap_or(1.0) as usize).clamp(1, 8) - 1),
            "boom" => match aim {
                Some(p) => g.explode(p, smokesteel_core::tools::BOMB, None),
                None => d.error("look at something"),
            },
            "fire" => match aim {
                Some(p) => g.debug_fires.push((p, num(1).unwrap_or(15.0))),
                None => d.error("look at something"),
            },
            "water" => match aim {
                Some(p) => {
                    let n = num(1).unwrap_or(500.0) as usize;
                    for k in 0..n {
                        let q = smokesteel_core::math::v3(((k % 10) as f32 - 4.5) * 0.05, 0.3 + (k / 100) as f32 * 0.05, (((k / 10) % 10) as f32 - 4.5) * 0.05);
                        g.water.add(p + q, smokesteel_core::math::V3::ZERO);
                    }
                }
                None => d.error("look at something"),
            },
            "pos" => d.print(format!("player {:.2} {:.2} {:.2}", g.pl.p.x, g.pl.p.y, g.pl.p.z)),
            "tp" => match (num(1), num(2), num(3)) {
                (Some(x), Some(y), Some(z)) => {
                    g.pl.p = smokesteel_core::math::v3(x, y, z);
                    g.pl.v = smokesteel_core::math::V3::ZERO;
                }
                _ => d.error("tp X Y Z"),
            },
            "quit" | "exit" => self.quit = true,
            other => d.error(format!("unknown command: {other} (try help)")),
        }
    }
}

#[derive(Default)]
struct App {
    state: Option<State>,
    /// `--selftest`: run this many frames in a hidden, never-focused window, print timing and exit.
    selftest: Option<u32>,
    selftest_t0: Option<Instant>,
    selftest_fly: Option<u32>,
    selftest_nuke: bool,
}

impl App {
    fn tick(&mut self, el: &ActiveEventLoop) {
        let Some(st) = self.state.as_mut() else { return };
        st.frame();
        if st.quit {
            el.exit();
        }
        if let Some(n) = self.selftest.as_mut() {
            let t0 = *self.selftest_t0.get_or_insert_with(Instant::now);
            if let Some(f) = self.selftest_fly.as_mut() {
                // `--selftest fly`: the big world in the real window path, flying with the camera turning
                *f += 1;
                if *f == 5 {
                    let seed = st.game.seed;
                    st.game = Game::new_outskirts(seed);
                    st.game.weather.day_min = smokesteel_core::weather::DAY_MIN;
                    st.renderer.load_world(&mut st.game);
                    st.hud.settings.apply(&mut st.renderer, Some(&st.audio), &mut st.game);
                    st.game.start(true);
                } else if self.selftest_nuke && *f == 60 {
                    // `--selftest nuke`: the radio in hand, a nuke 700 m off, then look around
                    st.game.apply(0, Cmd::Select(2));
                    let om = st.game.world_origin();
                    let at = st.game.top_of_column(smokesteel_core::math::v3(976.0, 0.0, 1540.0) - om) + om;
                    if let Some(k) = smokesteel_core::calls::find("nuke") {
                        st.game.call_in(k, at, 1);
                    }
                } else if self.selftest_nuke {
                    if *f > 60 {
                        st.game.apply(0, Cmd::Look(if (*f / 200) % 2 == 0 { 6.0 } else { -6.0 }, if (*f / 50) % 2 == 0 { 1.0 } else { -1.0 }));
                    }
                } else if *f == 120 {
                    st.game.apply(0, Cmd::KeyDown(Key::N));
                    st.game.apply(0, Cmd::KeyUp(Key::N));
                    st.game.apply(0, Cmd::KeyDown(Key::Space));
                    st.game.apply(0, Cmd::KeyDown(Key::W));
                } else if *f == 300 {
                    st.game.apply(0, Cmd::KeyUp(Key::Space));
                    for _ in 0..6 {
                        st.game.apply(0, Cmd::Wheel(-1));
                    }
                } else if *f > 300 {
                    st.game.apply(0, Cmd::Look(0.8, 0.0));
                }
            } else if st.game.now > 0.5 && !st.game.started {
                st.game.start(true);
            }
            *n -= 1;
            if *n == 0 {
                let s = t0.elapsed().as_secs_f32();
                let msg = format!("selftest ok: GPU {}, surface {:?}, frames done in {:.2}s", st.renderer.adapter_name, st.renderer.format, s);
                println!("{msg}");
                let _ = std::fs::write("selftest.log", msg + "
");
                el.exit();
            }
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let window = Arc::new(
            el.create_window(
                Window::default_attributes()
                    .with_title("Smokesteel — Vault Toy")
                    .with_inner_size(if self.selftest_fly.is_some() { LogicalSize::new(2560.0, 1369.0) } else { LogicalSize::new(1280.0, 720.0) })
                    .with_visible(self.selftest.is_none())
                    .with_active(self.selftest.is_none()),
            )
                .expect("create window"),
        );
        let mut game = Game::new(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64 | 1));
        game.weather.day_min = smokesteel_core::weather::DAY_MIN;
        let mut renderer = render::Renderer::new_window(window.clone());
        renderer.load_world(&mut game);
        println!("smokesteel: GPU {} | {} triangles", renderer.adapter_name, renderer.triangle_count());
        devlog::line("GPU", &renderer.adapter_info);
        devlog::line("WIN", format!("{}x{} · scale {:.2}", renderer.width, renderer.height, window.scale_factor()));
        let mut hud = hud::Hud::new();
        let audio = audio::Audio::new();
        hud.settings = settings::Settings::load_or_pick(&renderer);
        hud.settings.apply(&mut renderer, Some(&audio), &mut game);
        let egui_state = egui_winit::State::new(hud.ctx.clone(), egui::ViewportId::ROOT, &window, Some(window.scale_factor() as f32), None, None);
        let egui = hud::EguiPainter::new(&renderer.device, renderer.format);
        self.state = Some(State {
            renderer,
            window,
            game,
            hud,
            egui_state,
            egui,
            audio,
            start_t: None,
            grabbed: false,
            no_grab: self.selftest.is_some(),
            last: Instant::now(),
            debug: debug::Debug::new(),
            dbg: dbgview::DbgView::new(),
            editor: editor::Editor::default(),
            ctrl: false,
            fps_cap: None,
            timescale: 1.0,
            clock: Default::default(),
            tick_ms: 0.0,
            work_end: Instant::now(),
            last_outside: 0.0,
            quit: false,
            fps_t: 0.0,
            fps_n: 0,
            devlog: devlog::Frames::default(),
        });
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        if let Some(st) = self.state.as_ref() {
            devlog::end(st.devlog.frames());
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(st) = self.state.as_mut() else { return };
        // menus get mouse/keyboard only while the mouse is free
        if !st.grabbed {
            let _ = st.egui_state.on_window_event(&st.window, &event);
        }
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(s) => st.renderer.resize(s.width, s.height),
            WindowEvent::Focused(false) => {
                st.game.apply(0, Cmd::FocusLost);
                st.game.pause();
                st.set_grab(false);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let b = match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 2,
                    _ => return,
                };
                if st.debug.console {
                    return;
                }
                if st.editor.on {
                    match (b, state) {
                        (2, ElementState::Pressed) => st.editor.look = true,
                        (2, ElementState::Released) => st.editor.look = false,
                        (0, ElementState::Pressed) => {
                            let primary = !st.ctrl;
                            st.editor.press(&mut st.game, primary);
                        }
                        (0, ElementState::Released) => st.editor.release(&mut st.game),
                        _ => {}
                    }
                    st.sync_grab();
                    return;
                }
                if st.game.playing && !st.grabbed && state == ElementState::Pressed {
                    st.set_grab(true);
                    return;
                }
                if st.grabbed {
                    match state {
                        ElementState::Pressed => st.game.apply(0, Cmd::MouseDown(b)),
                        ElementState::Released => st.game.apply(0, Cmd::MouseUp(b)),
                    }
                } else if state == ElementState::Released {
                    st.game.apply(0, Cmd::MouseUp(b));
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                st.editor.cursor = (position.x as f32, position.y as f32);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if st.grabbed {
                    let y = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y,
                        MouseScrollDelta::PixelDelta(p) => p.y as f32,
                    };
                    if y != 0.0 {
                        st.game.apply(0, Cmd::Wheel(if y < 0.0 { 1 } else { -1 }));
                    }
                }
            }
            WindowEvent::ModifiersChanged(m) => st.ctrl = m.state().control_key(),
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else { return };
                // build mode: B (F2 too); the tool shop moved to T
                let build_key = code == KeyCode::F2 || code == KeyCode::KeyB && !st.game.inv_open && !st.game.shop_open && !st.hud.ctx.wants_keyboard_input();
                if event.state == ElementState::Pressed && !event.repeat && build_key && st.game.playing && !st.debug.console {
                    st.editor.toggle(&mut st.game, &mut st.dbg.paused);
                    let d = st.dbg.project.dir("prefabs");
                    st.editor.refresh_prefabs(d);
                    st.game.keys.clear();
                    st.game.apply(0, Cmd::MouseUp(0));
                    st.sync_grab();
                    return;
                }
                if st.editor.on && !st.debug.console && st.edit_key(code, event.state == ElementState::Pressed, event.repeat) {
                    return;
                }
                if event.state == ElementState::Pressed && !event.repeat {
                    match code {
                        KeyCode::F3 => {
                            st.debug.perf = !st.debug.perf;
                            return;
                        }
                        KeyCode::F4 => {
                            st.dbg.open = !st.dbg.open;
                            st.game.keys.clear();
                            st.game.apply(0, Cmd::MouseUp(0));
                            st.game.apply(0, Cmd::MouseUp(2));
                            st.sync_grab();
                            return;
                        }
                        KeyCode::F5 => {
                            st.dbg.on = !st.dbg.on;
                            st.dbg.auto = false;
                            return;
                        }
                        KeyCode::F6 => {
                            st.dbg.paused = !st.dbg.paused;
                            return;
                        }
                        KeyCode::F7 => {
                            st.dbg.step_req += 1;
                            return;
                        }
                        KeyCode::F8 => {
                            st.dbg.inspect = !st.dbg.inspect;
                            return;
                        }
                        KeyCode::Escape if st.dbg.open => {
                            st.dbg.open = false;
                            st.sync_grab();
                            return;
                        }
                        KeyCode::Backquote | KeyCode::F1 => {
                            st.debug.toggle_console();
                            st.game.keys.clear();
                            st.game.apply(0, Cmd::MouseUp(0));
                            st.game.apply(0, Cmd::MouseUp(2));
                            if st.debug.console {
                                st.set_grab(false);
                            }
                            st.sync_grab();
                            return;
                        }
                        KeyCode::Escape if st.debug.console => {
                            st.debug.toggle_console();
                            st.sync_grab();
                            return;
                        }
                        _ => {}
                    }
                }
                if st.debug.console {
                    return;
                }
                let Some(k) = map_key(code) else { return };
                match event.state {
                    ElementState::Pressed => {
                        if event.repeat {
                            return;
                        }
                        if k == Key::Esc {
                            if st.game.shop_open {
                                st.game.close_shop();
                            } else if st.game.inv_open {
                                st.game.toggle_inventory();
                            } else if st.hud.settings_open {
                                st.hud.settings_open = false;
                            } else if st.game.playing {
                                st.game.pause();
                            }
                        } else {
                            st.game.apply(0, Cmd::KeyDown(k));
                        }
                        st.sync_grab();
                    }
                    ElementState::Released => st.game.apply(0, Cmd::KeyUp(k)),
                }
            }
            // frames are driven from about_to_wait: on Windows WM_PAINT (RedrawRequested) has the lowest message
            // priority and high-rate mouse input starves it, which showed up as long gaps between frames
            WindowEvent::RedrawRequested => {}
            _ => {}
        }
    }

    fn device_event(&mut self, _el: &ActiveEventLoop, _id: DeviceId, event: DeviceEvent) {
        let Some(st) = self.state.as_mut() else { return };
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event {
            if st.grabbed {
                st.game.apply(0, Cmd::Look(dx as f32, dy as f32));
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        // render once per drained batch of OS events (also covers the hidden selftest window)
        self.tick(el);
    }
}

/// Any panic leaves `crash.log` next to the exe (message, place, backtrace): release builds have no console.
fn crash_log() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture();
        let path = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("crash.log"))).unwrap_or_else(|| "crash.log".into());
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let text = format!("smokesteel crashed (unix time {secs})
{info}

{bt}
");
        let _ = std::fs::write(&path, &text);
        devlog::panic(&text);
        prev(info);
    }));
}

fn main() {
    crash_log();
    // a running game never waits on a late support check (core tests keep the fixed tick)
    smokesteel_core::game::STAB_LATE_OK.store(true, std::sync::atomic::Ordering::Relaxed);
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--qa") {
        qa::main(&args);
        return;
    }
    if args.iter().any(|a| a == "--shot") {
        headless::main(&args);
        return;
    }
    if !args.iter().any(|a| a == "--nolog") {
        devlog::start(&args, if args.iter().any(|a| a == "--selftest") { "logs-selftest" } else { "logs" });
    }
    let el = EventLoop::new().expect("event loop");
    el.set_control_flow(ControlFlow::Poll);
    let mut app = App::default();
    if args.iter().any(|a| a == "--selftest") {
        app.selftest = Some(300);
        if args.iter().any(|a| a == "nuke") {
            app.selftest = Some(1500);
            app.selftest_fly = Some(0);
            app.selftest_nuke = true;
        }
        if args.iter().any(|a| a == "fly") {
            app.selftest = Some(1500);
            app.selftest_fly = Some(0);
        }
    }
    el.run_app(&mut app).expect("run app");
}
