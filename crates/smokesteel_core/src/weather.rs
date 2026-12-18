//! Weather and fog (ENGINE-SPEC `[weather]`): one state the sims and the renderer read, driven by presets (a table)
//! or set by hand (debug panel, console, headless). Settings move toward their target over `BLEND` seconds, so a
//! change of preset rolls in instead of snapping.
//!
//! - **Wind**: speed and direction plus gusts (`Game::wind` each step): far gas and smoke drift with it
//!   (`farsim.rs`), smoke particles and world-side puffs lean with it, the window's open-air gas is pushed by it.
//! - **Rain and snow**: wetness and snow cover build up while it falls and fade after (the renderer darkens wet
//!   ground and whitens snowy ground); rain puts out fires open to the sky, in the window and in the coarse layer.
//! - **Clouds**: cover dims the sun and fills the sky.
//! - **Fog levels** (renderer, big worlds): valley ground fog up to a height, exponential height fog, drifting fog
//!   banks (noise moving with the wind), and a haze multiplier on the aerial perspective.
//! - **Time of day**: hour → sun direction; sun colour warms and dims near the horizon.

use crate::game::Game;
use crate::math::{v3, V3};

/// Seconds for a setting to move most of the way to its target.
pub const BLEND: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeatherSet {
    /// 0 clear … 1 overcast.
    pub cloud: f32,
    /// Rain and snow (0..1: none … downpour / blizzard).
    pub rain: f32,
    pub snow: f32,
    /// Wind speed (m/s), the way it blows (radians, 0 = +x), gusts (share of the speed).
    pub wind: f32,
    pub wind_dir: f32,
    pub gust: f32,
    /// Ground fog: density (per km, 0 = none) and top (m above the lowest ground in view, global height).
    pub ground_fog: f32,
    pub ground_top: f32,
    /// Height fog: density (per km at the base height) and the height (global m) it is that thick at.
    pub height_fog: f32,
    pub height_base: f32,
    /// Drifting fog banks: how much the fog is broken into banks (0 = even).
    pub banks: f32,
    /// Aerial perspective strength (1 = clear air).
    pub haze: f32,
    /// Time of day (hours, 0..24).
    pub hour: f32,
}

pub struct Preset {
    pub name: &'static str,
    pub set: WeatherSet,
}

const CLEAR: WeatherSet = WeatherSet { cloud: 0.25, rain: 0.0, snow: 0.0, wind: 2.0, wind_dir: 0.3, gust: 0.2, ground_fog: 0.0, ground_top: 0.0, height_fog: 0.0, height_base: 40.0, banks: 0.0, haze: 1.0, hour: 13.64 };

/// The weather presets (a table: new weather = a new row).
pub static PRESETS: [Preset; 6] = [
    Preset { name: "clear", set: CLEAR },
    Preset { name: "overcast", set: WeatherSet { cloud: 0.85, wind: 4.0, haze: 1.6, height_fog: 0.4, ..CLEAR } },
    Preset { name: "storm", set: WeatherSet { cloud: 1.0, rain: 1.0, wind: 14.0, gust: 0.6, wind_dir: 2.2, haze: 2.5, height_fog: 1.2, banks: 0.4, hour: 16.0, ..CLEAR } },
    Preset { name: "foggy morning", set: WeatherSet { cloud: 0.4, wind: 0.8, ground_fog: 25.0, ground_top: 38.0, height_fog: 2.0, height_base: 30.0, banks: 0.7, haze: 1.8, hour: 7.0, ..CLEAR } },
    Preset { name: "blizzard", set: WeatherSet { cloud: 1.0, snow: 1.0, wind: 16.0, gust: 0.7, wind_dir: 4.0, height_fog: 6.0, height_base: 30.0, banks: 0.5, haze: 4.0, hour: 12.0, ..CLEAR } },
    Preset { name: "dusk", set: WeatherSet { cloud: 0.45, wind: 1.5, height_fog: 0.6, haze: 1.4, hour: 17.6, ..CLEAR } },
];

/// One weather setting: name, range, read and write (a table: the debug panel's sliders and the `weather KEY V`
/// command both come from it).
pub struct Knob {
    pub name: &'static str,
    pub lo: f32,
    pub hi: f32,
    pub get: fn(&WeatherSet) -> f32,
    pub set: fn(&mut WeatherSet, f32),
}

pub static KNOBS: [Knob; 13] = [
    Knob { name: "hour", lo: 0.0, hi: 24.0, get: |s| s.hour, set: |s, v| s.hour = v.rem_euclid(24.0) },
    Knob { name: "cloud", lo: 0.0, hi: 1.0, get: |s| s.cloud, set: |s, v| s.cloud = v },
    Knob { name: "rain", lo: 0.0, hi: 1.0, get: |s| s.rain, set: |s, v| s.rain = v },
    Knob { name: "snow", lo: 0.0, hi: 1.0, get: |s| s.snow, set: |s, v| s.snow = v },
    Knob { name: "wind", lo: 0.0, hi: 30.0, get: |s| s.wind, set: |s, v| s.wind = v },
    Knob { name: "wind_dir", lo: 0.0, hi: 6.283, get: |s| s.wind_dir, set: |s, v| s.wind_dir = v },
    Knob { name: "gust", lo: 0.0, hi: 1.0, get: |s| s.gust, set: |s, v| s.gust = v },
    Knob { name: "ground_fog", lo: 0.0, hi: 80.0, get: |s| s.ground_fog, set: |s, v| s.ground_fog = v },
    Knob { name: "ground_top", lo: -20.0, hi: 120.0, get: |s| s.ground_top, set: |s, v| s.ground_top = v },
    Knob { name: "height_fog", lo: 0.0, hi: 20.0, get: |s| s.height_fog, set: |s, v| s.height_fog = v },
    Knob { name: "height_base", lo: -50.0, hi: 300.0, get: |s| s.height_base, set: |s, v| s.height_base = v },
    Knob { name: "banks", lo: 0.0, hi: 1.0, get: |s| s.banks, set: |s, v| s.banks = v },
    Knob { name: "haze", lo: 0.0, hi: 6.0, get: |s| s.haze, set: |s, v| s.haze = v },
];

pub struct Weather {
    pub now: WeatherSet,
    pub target: WeatherSet,
    /// Built up on the ground (0..1).
    pub wet: f32,
    pub snow_cover: f32,
    /// Gust phase.
    t: f32,
    /// Fires the rain put out (debug counter).
    pub doused: u32,
    /// Day–night cycle: real minutes per game day (0: the clock stands still). The hour drives the sun, moon and
    /// sky and the residents' routines (`routines.rs`).
    pub day_min: f32,
}

/// The playing game's day length (minutes); tests and headless scripts start with the clock stopped.
pub const DAY_MIN: f32 = 24.0;

impl Default for Weather {
    fn default() -> Self {
        Weather { now: CLEAR, target: CLEAR, wet: 0.0, snow_cover: 0.0, t: 0.0, doused: 0, day_min: 0.0 }
    }
}

fn mix(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

fn mix_angle(a: f32, b: f32, k: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let mut d = (b - a) % tau;
    if d > std::f32::consts::PI {
        d -= tau;
    } else if d < -std::f32::consts::PI {
        d += tau;
    }
    a + d * k
}

impl WeatherSet {
    fn toward(&mut self, t: &WeatherSet, k: f32) {
        self.cloud = mix(self.cloud, t.cloud, k);
        self.rain = mix(self.rain, t.rain, k);
        self.snow = mix(self.snow, t.snow, k);
        self.wind = mix(self.wind, t.wind, k);
        self.wind_dir = mix_angle(self.wind_dir, t.wind_dir, k);
        self.gust = mix(self.gust, t.gust, k);
        self.ground_fog = mix(self.ground_fog, t.ground_fog, k);
        self.ground_top = mix(self.ground_top, t.ground_top, k);
        self.height_fog = mix(self.height_fog, t.height_fog, k);
        self.height_base = mix(self.height_base, t.height_base, k);
        self.banks = mix(self.banks, t.banks, k);
        self.haze = mix(self.haze, t.haze, k);
        // the clock runs forward to the target hour (wrapping past midnight)
        let mut dh = (t.hour - self.hour) % 24.0;
        if dh < 0.0 {
            dh += 24.0;
        }
        if dh > 12.0 {
            dh -= 24.0;
        }
        self.hour = (self.hour + dh * k).rem_euclid(24.0);
    }
}

impl Weather {
    pub fn preset(name: &str) -> Option<&'static Preset> {
        let n = name.to_lowercase();
        PRESETS.iter().find(|p| p.name.starts_with(&n) || p.name.replace(' ', "") == n.replace(' ', ""))
    }

    /// Roll toward a preset (or jump there with `now`).
    pub fn set_preset(&mut self, p: &Preset, now: bool) {
        self.target = p.set;
        if now {
            self.now = p.set;
        }
    }

    /// Console / script command (after the word `weather`): no words → status; `PRESET [now]`; `KEY VALUE [now]`.
    /// Without `now` the change rolls in over a few seconds.
    pub fn command(&mut self, a: &[&str]) -> Result<String, String> {
        let now = a.last() == Some(&"now");
        let a: Vec<&str> = a.iter().copied().filter(|w| *w != "now").collect();
        if a.is_empty() {
            return Ok(self.status());
        }
        if a[0] == "day" {
            // day length in real minutes (0 or `stop`: the clock stands still)
            let v = a.get(1).map(|v| if *v == "stop" { Some(0.0) } else { v.parse::<f32>().ok() }).flatten().ok_or("weather day MINUTES|stop")?;
            self.day_min = v.max(0.0);
            return Ok(if self.day_min > 0.0 { format!("a day lasts {:.1} min", self.day_min) } else { "clock stopped".into() });
        }
        if a[0] == "ground" {
            // what has built up on the ground (tests and shots: no waiting for it)
            let v = |i: usize| a.get(i).and_then(|v| v.parse::<f32>().ok()).map(|v| v.clamp(0.0, 1.0));
            self.wet = v(1).ok_or("weather ground WET SNOW")?;
            self.snow_cover = v(2).unwrap_or(self.snow_cover);
            return Ok(format!("ground wet {:.2} snow {:.2}", self.wet, self.snow_cover));
        }
        if let Some(k) = KNOBS.iter().find(|k| k.name == a[0]) {
            let v: f32 = a.get(1).and_then(|v| v.parse().ok()).ok_or(format!("weather {} VALUE ({}..{})", k.name, k.lo, k.hi))?;
            (k.set)(&mut self.target, v);
            if now {
                (k.set)(&mut self.now, v);
            }
            return Ok(format!("{} → {v}", k.name));
        }
        let name = a.join(" ");
        match Weather::preset(&name) {
            Some(p) => {
                self.set_preset(p, now);
                Ok(format!("weather: {}", p.name))
            }
            None => Err(format!(
                "weather [PRESET|KEY VALUE] [now] · presets: {} · keys: {}",
                PRESETS.iter().map(|p| p.name).collect::<Vec<_>>().join(", "),
                KNOBS.iter().map(|k| k.name).collect::<Vec<_>>().join(", ")
            )),
        }
    }

    pub fn status(&self) -> String {
        let s = &self.now;
        format!(
            "weather {:05.2} h{} · cloud {:.2} rain {:.2} snow {:.2} · wind {:.1} m/s @ {:.2} rad · fog ground {:.1}/km below {:.0} m, height {:.1}/km @ {:.0} m, banks {:.2}, haze {:.2} · wet {:.2} snow cover {:.2} · doused {}",
            s.hour,
            if self.day_min > 0.0 { format!(" (day {:.0} min)", self.day_min) } else { " (clock stopped)".into() },
            s.cloud,
            s.rain, s.snow, s.wind, s.wind_dir, s.ground_fog, s.ground_top, s.height_fog, s.height_base, s.banks, s.haze, self.wet, self.snow_cover, self.doused
        )
    }

    /// Direction toward the sun for the current hour (sunrise ~6 h in the east, noon high in the south-ish sky).
    pub fn sun_dir(&self) -> V3 {
        let h = self.now.hour;
        // 0 at 6 h, π at 18 h
        let a = (h - 6.0) / 12.0 * std::f32::consts::PI;
        // a mid-latitude sun: ~32° at noon (the default hour gives the engine's old fixed sun)
        let elev = a.sin() * 0.55;
        let az = 0.51 + (h - 12.0) / 12.0 * 1.9;
        let up = elev.sin().max(-0.25);
        let flat = elev.cos();
        v3(az.cos() * flat, up, -az.sin() * flat).norm()
    }

    /// Sun light colour × strength: warm and weak near the horizon, dimmed by cloud, nearly gone at night.
    pub fn sun_light(&self) -> [f32; 3] {
        let y = self.sun_dir().y;
        let day = ((y + 0.03) / 0.25).clamp(0.0, 1.0);
        let low = (1.0 - (y / 0.5).clamp(0.0, 1.0)).powf(1.5);
        let col = [1.0, 1.0 - 0.4 * low, 1.0 - 0.75 * low];
        let k = day * (1.0 - 0.8 * ((self.now.cloud - 0.3) / 0.7).clamp(0.0, 1.0));
        [col[0] * k, col[1] * k, col[2] * k]
    }

    /// Sky light multiplier: 1 by day, low at night, dimmer under heavy cloud.
    pub fn sky_light(&self) -> f32 {
        let y = self.sun_dir().y;
        let day = ((y + 0.12) / 0.3).clamp(0.06, 1.0);
        day * (1.0 - 0.35 * ((self.now.cloud - 0.3) / 0.7).clamp(0.0, 1.0))
    }

    /// Wind vector (m/s) at time `t` with gusts.
    pub fn wind_at(&self, t: f32) -> V3 {
        let s = &self.now;
        let g = 1.0 + s.gust * (0.6 * (t * 0.37).sin() + 0.4 * (t * 1.13 + 1.7).sin());
        let w = s.wind * g.max(0.0);
        v3(s.wind_dir.cos() * w, 0.0, s.wind_dir.sin() * w)
    }
}

impl Game {
    /// Weather step: blend toward the target, set the wind, build wetness and snow, rain on fires.
    pub fn weather_step(&mut self, dt: f32) {
        let k = 1.0 - (-dt / BLEND * 3.0).exp();
        if self.weather.day_min > 0.0 {
            // the clock runs: now and target move together, so a preset's hour is a jump, not a fight
            let dh = dt * 24.0 / (self.weather.day_min * 60.0);
            self.weather.now.hour = (self.weather.now.hour + dh).rem_euclid(24.0);
            self.weather.target.hour = (self.weather.target.hour + dh).rem_euclid(24.0);
        }
        let tgt = self.weather.target;
        self.weather.now.toward(&tgt, k);
        self.weather.t += dt;
        self.wind = self.weather.wind_at(self.weather.t);
        let w = &mut self.weather;
        let (rain, snow) = (w.now.rain, w.now.snow);
        // wet ground in ~20 s of downpour, dries in a few minutes; snow covers in ~2 min, melts slowly above 0 °C
        w.wet = (w.wet + rain * dt / 20.0 - (1.0 - rain) * dt / 240.0).clamp(0.0, 1.0);
        let melt = if self.ambient > 0.5 { dt * (self.ambient / 600.0) } else { 0.0 };
        w.snow_cover = (w.snow_cover + snow * dt / 120.0 - melt).clamp(0.0, 1.0);
        if rain > 0.05 {
            self.rain_on_fires(rain, dt);
        }
    }

    /// Rain puts out fires open to the sky (nothing solid above them in the window), and the coarse layer's.
    fn rain_on_fires(&mut self, rain: f32, dt: f32) {
        use crate::world::xyz;
        let p = (rain * dt * 0.5).min(1.0);
        let mut out = Vec::new();
        for (&k, _) in self.fires.iter() {
            if self.fx.rng.f() >= p {
                continue;
            }
            let (x, y, z) = xyz(k);
            // open to the sky: nothing solid in the 20 m above
            if (y + 1..y + 400).all(|yy| self.world.get(x, yy, z) == 0) {
                out.push(k);
            }
        }
        for k in out {
            self.fires.remove(&k);
            self.weather.doused += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_roll_in_and_rain_wets_and_douses() {
        let mut g = Game::new(1);
        g.start(true);
        g.weather.set_preset(Weather::preset("storm").unwrap(), false);
        for _ in 0..60 * 30 {
            g.weather_step(1.0 / 60.0);
        }
        assert!((g.weather.now.rain - 1.0).abs() < 0.02, "rain rolled in: {}", g.weather.now.rain);
        assert!(g.wind.len() > 5.0, "storm wind: {:?}", g.wind);
        assert!(g.weather.wet > 0.9, "ground wet: {}", g.weather.wet);
        // the sun is high at noon, below the horizon at midnight, warm at dusk
        let mut w = Weather::default();
        w.now.hour = 12.0;
        assert!(w.sun_dir().y > 0.45);
        w.now.hour = 0.0;
        assert!(w.sun_dir().y < 0.0 && w.sun_light()[0] < 0.05);
        w.now.hour = 17.0;
        let s = w.sun_light();
        assert!(s[2] < s[0] * 0.8, "dusk light is warm: {s:?}");
    }
}
