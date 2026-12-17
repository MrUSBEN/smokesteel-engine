//! Developer run log: every windowed run writes `logs/run-YYYYMMDD-HHMMSS.log` next to the exe (the newest 3 are
//! kept). It records what is needed to find the cause of a problem after the fact:
//! - start: build, OS, CPU threads, GPU adapter/backend/driver, settings, arguments;
//! - every second: frame rate (avg / worst / slow-frame count), process memory (working set, peak, private),
//!   big-world state (player global position, window origin and moves, stream backlog, store chunks/bytes, LOD
//!   clusters, parked things), live sims (bodies, people, water, smoke) and triangles;
//! - hitches: any frame over 25 ms with its split (step / sync / render, slowest systems, streaming stages);
//! - every 30 s the full F3 report;
//! - the player's actions (keys, buttons, wheel, tool picks) and game events (blasts, fires, window moves...);
//! - errors and panics (the panic hook writes here as well as `crash.log`), and a clean-exit line.
//!
//! Off for headless shots; the self-test logs to `logs-selftest/` so it never rotates the user's runs away; `--nolog`
//! turns it off.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::Mutex;
use std::time::Instant;

static LOG: Mutex<Option<Sink>> = Mutex::new(None);

struct Sink {
    out: BufWriter<File>,
    t0: Instant,
}

/// Runs kept in the log folder.
const KEEP: usize = 3;
/// Frames slower than this are logged one by one (ms).
const HITCH_MS: f32 = 25.0;

/// Open this run's log (and drop the oldest past `KEEP`). Returns the path.
pub fn start(args: &[String], folder: &str) -> Option<std::path::PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.join(folder);
    std::fs::create_dir_all(&dir).ok()?;
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let path = dir.join(format!("run-{}.log", stamp(secs)));
    // prune: names sort by time; keep the newest KEEP - 1 plus this one
    let mut old: Vec<_> = std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("run-") && n.ends_with(".log"))).collect();
    old.sort();
    while old.len() >= KEEP {
        let _ = std::fs::remove_file(old.remove(0));
    }
    let f = File::create(&path).ok()?;
    *LOG.lock().ok()? = Some(Sink { out: BufWriter::new(f), t0: Instant::now() });
    line("RUN", format!("smokesteel {} · started {} UTC · args {:?}", env!("CARGO_PKG_VERSION"), stamp_long(secs), args));
    if let Some(exe) = std::env::current_exe().ok().and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok()) {
        let b = exe.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        line("RUN", format!("exe built {} UTC", stamp_long(b)));
    }
    line("SYS", format!("{} {} · {} CPU threads · {}", std::env::consts::OS, std::env::consts::ARCH, std::thread::available_parallelism().map_or(0, |n| n.get()), mem_line()));
    if let Ok(s) = std::fs::read_to_string(std::env::current_exe().ok()?.parent()?.join("settings.txt")) {
        line("SET", s.lines().collect::<Vec<_>>().join(" | "));
    }
    flush();
    Some(path)
}

pub fn on() -> bool {
    LOG.lock().map(|l| l.is_some()).unwrap_or(false)
}

/// One timestamped line: `[  12.345] CAT  message`.
pub fn line(cat: &str, msg: impl AsRef<str>) {
    if let Ok(mut l) = LOG.lock() {
        if let Some(s) = l.as_mut() {
            let t = s.t0.elapsed().as_secs_f64();
            let _ = writeln!(s.out, "[{t:9.3}] {cat:<5} {}", msg.as_ref());
        }
    }
}

pub fn flush() {
    if let Ok(mut l) = LOG.lock() {
        if let Some(s) = l.as_mut() {
            let _ = s.out.flush();
        }
    }
}

/// From the panic hook: write the panic and flush, without blocking if the panic happened while logging.
pub fn panic(text: &str) {
    if let Ok(mut l) = LOG.try_lock() {
        if let Some(s) = l.as_mut() {
            let t = s.t0.elapsed().as_secs_f64();
            let _ = writeln!(s.out, "[{t:9.3}] PANIC {text}");
            let _ = s.out.flush();
        }
    }
}

/// Clean exit.
pub fn end(frames: u64) {
    line("RUN", format!("exit after {frames} frames · {}", mem_line()));
    flush();
    if let Ok(mut l) = LOG.lock() {
        *l = None;
    }
}

/// Particle counts by fluid kind (" (Water 900, Lava 40)"), empty when there are none.
fn water_kinds(w: &smokesteel_core::fluids::Water) -> String {
    if w.n == 0 {
        return String::new();
    }
    let mut c = [0usize; 32];
    for &k in &w.kind[..w.n] {
        c[(k as usize).min(31)] += 1;
    }
    let parts: Vec<String> = c.iter().enumerate().filter(|(_, &n)| n > 0).map(|(k, n)| format!("{} {n}", smokesteel_core::fluids::FLUIDS[k].name)).collect();
    format!(" ({})", parts.join(", "))
}

/// Event kinds that can fire thousands of times a second: the run log sums them per second.
const NOISY: [(&str, &str); 8] = [("Fire", "ignite"), ("Fire", "smothered"), ("Structure", "detach"), ("Gas", "burn"), ("Heat", "melt"), ("Fluids", "set"), ("Bodies", "settle"), ("Bodies", "impact")];

/// Per-frame bookkeeping for the sampled lines.
#[derive(Default)]
pub struct Frames {
    n: u64,
    acc_ms: f32,
    acc_n: u32,
    worst: f32,
    slow: u32,
    last_sample: Option<Instant>,
    last_report: Option<Instant>,
    ev_seq: u64,
    /// Noisy event kinds summed per second: (sys, kind) -> (count, first position, last game time).
    ev_sum: Vec<(&'static str, &'static str, u32, smokesteel_core::math::V3, f32)>,
    ev_sum_at: Option<Instant>,
    moves: Option<u32>,
    level: Option<String>,
}

impl Frames {
    pub fn frames(&self) -> u64 {
        self.n
    }

    /// After each rendered frame. `dt` real frame time (ms), `report` the F3 report (built only when due).
    pub fn frame(&mut self, g: &mut smokesteel_core::Game, r: &crate::render::RenderStats, tris: usize, lod: (usize, usize), dt: f32, split: (f32, f32, f32, f32), report: &mut dyn FnMut() -> Vec<String>) {
        if !on() {
            return;
        }
        self.n += 1;
        let now = Instant::now();
        // the player's own commands (no mouse look) and game events since last frame
        if let Some(cmds) = g.cmd_log.as_mut() {
            for (t, c) in cmds.drain(..) {
                line("INPUT", format!("t {t:.2} {c:?}"));
            }
        } else {
            g.cmd_log = Some(Vec::new());
        }
        g.events.on = true;
        let ev = &g.events;
        let fresh = (ev.seq.saturating_sub(self.ev_seq)) as usize;
        for e in ev.buf.iter().skip(ev.buf.len().saturating_sub(fresh)) {
            // high-rate kinds (a burning village lights tens of thousands of cells) go out as one line a second
            if NOISY.contains(&(e.sys, e.kind)) {
                match self.ev_sum.iter_mut().find(|s| s.0 == e.sys && s.1 == e.kind) {
                    Some(s) => {
                        s.2 += e.n;
                        s.4 = e.t;
                    }
                    None => self.ev_sum.push((e.sys, e.kind, e.n, e.p, e.t)),
                }
                continue;
            }
            line("EVENT", format!("t {:.2} {}/{} {} @({:.1},{:.1},{:.1}){}", e.t, e.sys, e.kind, e.msg, e.p.x, e.p.y, e.p.z, if e.n > 1 { format!(" ×{}", e.n) } else { String::new() }));
        }
        self.ev_seq = ev.seq;
        if self.ev_sum_at.map_or(true, |t| now.duration_since(t).as_secs_f32() >= 1.0) {
            for (sys, kind, n, p, t) in self.ev_sum.drain(..) {
                line("EVENT", format!("t {t:.2} {sys}/{kind} ×{n} in the last second (first @({:.1},{:.1},{:.1}))", p.x, p.y, p.z));
            }
            self.ev_sum_at = Some(now);
        }
        // level changes
        let level = if g.outskirts.is_some() { "outskirts" } else if g.playing { "test room" } else { "menu" };
        if self.level.as_deref() != Some(level) {
            line("LEVEL", format!("{level} (seed {})", g.seed));
            self.level = Some(level.into());
            self.moves = None;
        }
        // window moves
        if let Some(os) = g.outskirts.as_ref() {
            let _ = os;
            if self.moves != Some(r.view_moves) {
                if self.moves.is_some() {
                    line("MOVE", format!("#{} view {:?} · shift {:.1} ms · to refresh {}", r.view_moves, r.view, r.load_ms[0], r.stream.0));
                }
                self.moves = Some(r.view_moves);
            }
        }
        // hitches (skip the first frames: loading and the GI bake)
        // one frame end to end: the gap before it (OS, event loop) plus its own work (round 8: `dt`, start to start,
        // paired the last frame's work with this frame's split and left 25+ ms unaccounted)
        let span = split.3 + split.0 + split.1 + split.2;
        if span > HITCH_MS && self.n > 30 {
            let mut sys: Vec<(&str, f32)> = g.prof.rows().into_iter().filter(|r| r.1 > 1.0).collect();
            sys.sort_by(|a, b| b.1.total_cmp(&a.1));
            let sys: Vec<String> = sys.iter().take(5).map(|(n, ms)| format!("{n} {ms:.1}")).collect();
            line(
                "HITCH",
                format!(
                    "{span:.1} ms (outside {:.1} / step {:.1} / sync {:.1} / render {:.1}) · systems [{}] · sync [stream {:.1} ground {:.1} lod {:.1} · mesh {:.1} vol {:.1} boxes {:.1} bodies {:.1}] · renderer shift {:.1} stream {:.1} far {:.1} · chunks remeshed {} · record lights {:.1} build {:.1} [near {:.1} lod {:.1} things {:.1} cols {:.1} rest {:.1}] upload {:.1} encode {:.1} · wait {:.1} hud {:.1} present {:.1}",
                    split.3,
                    split.0,
                    split.1,
                    split.2,
                    sys.join(", "),
                    r.stream_parts[0],
                    r.stream_parts[1],
                    r.stream_parts[2],
                    r.sync_parts[1],
                    r.sync_parts[2],
                    r.sync_parts[3],
                    r.sync_parts[4],
                    r.load_ms[0],
                    r.load_ms[1],
                    r.load_ms[2],
                    r.chunks_remeshed,
                    r.record_parts[0],
                    r.record_parts[1],
                    r.build_parts[0],
                    r.build_parts[1],
                    r.build_parts[2],
                    r.build_parts[3],
                    r.build_parts[4],
                    r.record_parts[2],
                    r.record_parts[3],
                    r.acquire_ms,
                    r.hud_ms,
                    r.present_ms
                ),
            );
        }
        self.acc_ms += dt;
        self.acc_n += 1;
        self.worst = self.worst.max(dt);
        if dt > 16.7 {
            self.slow += 1;
        }
        let ls = *self.last_sample.get_or_insert(now);
        if now.duration_since(ls).as_secs_f32() >= 1.0 {
            let avg = self.acc_ms / self.acc_n.max(1) as f32;
            let mut s = format!("{:.0} fps · avg {avg:.1} ms · worst {:.1} · {} over 16.7 · {} · tris {}k · gpu {:.2} ms", 1000.0 / avg.max(0.01), self.worst, self.slow, mem_line(), tris / 1000, r.gpu.map_or(0.0, |v| v.busy));
            s += &format!(" · bodies {} people {} water {}{} smoke {}", g.bodies.len(), g.chars.len(), g.water.n, water_kinds(&g.water), g.smoke.live());
            if let Some(os) = g.outskirts.as_ref() {
                let gp = os.to_global(g.pl.p);
                s += &format!(
                    " · player ({:.1},{:.1},{:.1}) {}{} · view {:?} moves {} · stream {} · store {} chunks {} KB · lod {}/{} · world {} pages",
                    gp.x,
                    gp.y,
                    gp.z,
                    if g.pl.fly { "fly " } else { "" },
                    if g.pl.fly { format!("{:.0} m/s", g.pl.fly_speed) } else { String::new() },
                    r.view,
                    r.view_moves,
                    r.stream.0,
                    os.store.edited.len(),
                    os.store.edited_bytes() / 1024,
                    lod.0,
                    lod.1,
                    g.world.mat.page_count()
                );
            } else {
                s += &format!(" · player ({:.1},{:.1},{:.1})", g.pl.p.x, g.pl.p.y, g.pl.p.z);
            }
            line("STAT", s);
            self.acc_ms = 0.0;
            self.acc_n = 0;
            self.worst = 0.0;
            self.slow = 0;
            self.last_sample = Some(now);
            flush();
        }
        let lr = *self.last_report.get_or_insert(now);
        if now.duration_since(lr).as_secs_f32() >= 30.0 {
            for l in report() {
                line("F3", l);
            }
            self.last_report = Some(now);
            flush();
        }
    }
}

/// Process memory (Windows): working set, its peak, and private bytes.
/// Process private memory (MB), 0 when unknown.
pub fn process_mb() -> f32 {
    mem().map_or(0.0, |(_, _, private)| private as f32 / 1048576.0)
}

pub fn mem_line() -> String {
    match mem() {
        Some((ws, peak, private)) => format!("mem {} MB (peak {} MB, private {} MB)", ws >> 20, peak >> 20, private >> 20),
        None => "mem ?".into(),
    }
}

#[cfg(windows)]
fn mem() -> Option<(usize, usize, usize)> {
    #[repr(C)]
    struct Counters {
        cb: u32,
        page_faults: u32,
        peak_ws: usize,
        ws: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_nonpaged: usize,
        quota_nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
        private: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(p: isize, c: *mut Counters, cb: u32) -> i32;
    }
    let mut c: Counters = unsafe { std::mem::zeroed() };
    c.cb = std::mem::size_of::<Counters>() as u32;
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (ok != 0).then_some((c.ws, c.peak_ws, c.private))
}

#[cfg(not(windows))]
fn mem() -> Option<(usize, usize, usize)> {
    None
}

/// `YYYYMMDD-HHMMSS` (UTC) from unix seconds.
fn stamp(secs: u64) -> String {
    let (y, mo, d, h, mi, s) = civil(secs);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

fn stamp_long(secs: u64) -> String {
    let (y, mo, d, h, mi, s) = civil(secs);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

/// Unix seconds → (year, month, day, hour, minute, second), UTC (days-from-civil inverse).
fn civil(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d, (rem / 3600) as u32, ((rem / 60) % 60) as u32, (rem % 60) as u32)
}

#[cfg(test)]
mod tests {
    #[test]
    fn civil_dates() {
        assert_eq!(super::stamp(0), "19700101-000000");
        assert_eq!(&super::stamp(951782400)[..8], "20000229");
    }
}
