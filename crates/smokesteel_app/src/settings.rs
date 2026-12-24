//! Player settings: graphics (a preset that sets every option, then each option on its own), image and sound. Edited
//! in the pause menu, saved as `key = value` lines in `settings.txt` next to the executable, applied to the
//! renderer, the audio and the game whenever they change.

use crate::audio::Audio;
use crate::render::Renderer;
use smokesteel_core::Game;

/// Graphics quality presets. (The number is what `settings.txt` keeps: `Weak`, below `Low`, came last.)
pub const PRESETS: [&str; 5] = ["Low", "Medium", "High", "Ultra", "Weak"];
pub const HIGH: usize = 2;
pub const WEAK: usize = 4;
/// The same as the menu lists them, lowest first.
pub const PRESET_ORDER: [usize; 5] = [WEAK, 0, 1, HIGH, 3];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Index into `PRESETS` the options came from (they may have been changed since).
    pub preset: usize,
    /// Share of the window (each side) the 3D scene is drawn at (`budget::SHARES`), or `budget::AUTO`.
    pub render: f32,
    pub shadows: bool,
    /// Dynamic lights stopped by walls (per-light shadow grids).
    pub light_shadows: bool,
    /// Sun shadow map size (pixels per side).
    pub shadow_res: u32,
    /// 0 off (flat ambient), 1 low (fewer rays, slower refresh), 2 high.
    pub gi: u32,
    /// 0 probes only, 1 short trace, 2 full trace.
    pub reflections: u32,
    /// 0 coarse steps, 1 fine.
    pub fog: u32,
    pub smoke_half: bool,
    /// 0 off, else strength.
    pub bloom: f32,
    pub auto_exposure: bool,
    pub view_metering: bool,
    pub vignette: bool,
    pub vsync: bool,
    pub fov: f32,
    /// Overall image brightness (1 = as lit).
    pub brightness: f32,
    pub vol_master: f32,
    pub vol_effects: f32,
    pub vol_tools: f32,
    pub mouse: f32,
    /// World temperature (°C): what everything not heated or chilled sits at and cools or warms back to.
    pub world_temp: f32,
}

impl Default for Settings {
    fn default() -> Self {
        let mut s = Settings {
            preset: HIGH,
            render: 1.0,
            shadows: true,
            light_shadows: true,
            shadow_res: 3072,
            gi: 2,
            reflections: 2,
            fog: 1,
            smoke_half: true,
            bloom: 0.05,
            auto_exposure: true,
            view_metering: true,
            vignette: true,
            vsync: true,
            fov: 72.0,
            brightness: 1.0,
            vol_master: 0.8,
            vol_effects: 1.0,
            vol_tools: 1.0,
            mouse: 1.0,
            world_temp: 20.0,
        };
        s.set_preset(HIGH);
        s
    }
}

impl Settings {
    /// Set every graphics option from a preset (image and sound settings stay).
    pub fn set_preset(&mut self, p: usize) {
        self.preset = p.min(PRESETS.len() - 1);
        let (shadows, res, gi, refl, fog, half, bloom, render) = match self.preset {
            0 => (true, 1024, 1, 0, 0, true, 0.0, 1.0),
            1 => (true, 2048, 1, 1, 0, true, 0.04, 1.0),
            HIGH => (true, 3072, 2, 2, 1, true, 0.05, 1.0),
            WEAK => (true, 1024, 1, 0, 0, true, 0.0, crate::budget::AUTO),
            _ => (true, 4096, 2, 2, 1, false, 0.06, 1.0),
        };
        self.shadows = shadows;
        self.light_shadows = !matches!(self.preset, 0 | WEAK);
        self.shadow_res = res;
        self.gi = gi;
        self.reflections = refl;
        self.fog = fog;
        self.smoke_half = half;
        self.bloom = bloom;
        self.render = render;
    }

    fn path() -> std::path::PathBuf {
        std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("settings.txt"))).unwrap_or_else(|| "settings.txt".into())
    }

    /// The saved settings; on the first start a preset that suits the GPU.
    pub fn load_or_pick(r: &Renderer) -> Self {
        if let Some(s) = Self::load() {
            return s;
        }
        let mut s = Settings::default();
        let mb = crate::budget::process().gpu_budget;
        if crate::budget::weak_gpu(r.adapter_kind, mb) {
            s.set_preset(WEAK);
        }
        crate::devlog::line("WIN", format!("first start: {:?}, {mb:.0} MB on the GPU: preset {}", r.adapter_kind, PRESETS[s.preset]));
        s
    }

    fn load() -> Option<Self> {
        let mut s = Settings::default();
        let text = std::fs::read_to_string(Self::path()).ok()?;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let f = v.parse::<f32>().ok();
            let b = matches!(v, "true" | "on" | "1");
            match k {
                "preset" => s.preset = f.map_or(2, |x| (x as usize).min(PRESETS.len() - 1)),
                "render" => s.render = f.map_or(1.0, |x| if x <= 0.0 { crate::budget::AUTO } else { x.clamp(0.25, 1.0) }),
                "shadows" => s.shadows = b,
                "light_shadows" => s.light_shadows = b,
                "shadow_res" => s.shadow_res = f.map_or(3072, |x| (x as u32).clamp(512, 8192)),
                "gi" => s.gi = f.map_or(2, |x| (x as u32).min(2)),
                "reflections" => s.reflections = f.map_or(2, |x| (x as u32).min(2)),
                "fog" => s.fog = f.map_or(1, |x| (x as u32).min(1)),
                "smoke_half" => s.smoke_half = b,
                "bloom" => s.bloom = f.unwrap_or(0.05).clamp(0.0, 0.3),
                "auto_exposure" => s.auto_exposure = b,
                "view_metering" => s.view_metering = b,
                "vignette" => s.vignette = b,
                "vsync" => s.vsync = b,
                "fov" => s.fov = f.unwrap_or(72.0).clamp(55.0, 100.0),
                "brightness" => s.brightness = f.unwrap_or(1.0).clamp(0.5, 2.0),
                "vol_master" => s.vol_master = f.unwrap_or(0.8).clamp(0.0, 1.0),
                "vol_effects" => s.vol_effects = f.unwrap_or(1.0).clamp(0.0, 1.0),
                "vol_tools" => s.vol_tools = f.unwrap_or(1.0).clamp(0.0, 1.0),
                "mouse" => s.mouse = f.unwrap_or(1.0).clamp(0.2, 4.0),
                "world_temp" => s.world_temp = f.unwrap_or(20.0).clamp(-40.0, 60.0),
                _ => {}
            }
        }
        Some(s)
    }

    pub fn save(&self) {
        let s = self;
        let text = format!(
            "# Smokesteel settings (edited in the pause menu)\npreset = {}\nrender = {}\nshadows = {}\nlight_shadows = {}\nshadow_res = {}\ngi = {}\nreflections = {}\nfog = {}\nsmoke_half = {}\nbloom = {}\nauto_exposure = {}\nview_metering = {}\nvignette = {}\nvsync = {}\nfov = {}\nbrightness = {}\nvol_master = {}\nvol_effects = {}\nvol_tools = {}\nmouse = {}\nworld_temp = {}\n",
            s.preset, s.render, s.shadows, s.light_shadows, s.shadow_res, s.gi, s.reflections, s.fog, s.smoke_half, s.bloom, s.auto_exposure, s.view_metering, s.vignette, s.vsync, s.fov, s.brightness, s.vol_master, s.vol_effects, s.vol_tools, s.mouse, s.world_temp
        );
        let _ = std::fs::write(Self::path(), text);
    }

    /// Push every setting to where it acts.
    pub fn apply(&self, r: &mut Renderer, audio: Option<&Audio>, game: &mut Game) {
        // detail governor: the preset sets its frame and work budgets; the frame drive runs only in the real app
        // (headless runs pass no audio and keep effects at full, so views stay deterministic)
        game.gov.set_preset(if self.preset == WEAK { 0 } else { self.preset });
        game.gov.frame_on = audio.is_some();
        // (the same for stepping the resolution: headless it stays full unless a script says otherwise)
        r.set_render_share(if audio.is_none() && self.render == crate::budget::AUTO { 1.0 } else { self.render });
        r.set_limits(crate::budget::limits(self.preset));
        r.shadows = self.shadows;
        r.lshadow.on = self.light_shadows;
        r.set_shadow_res(self.shadow_res);
        r.gi.on = self.gi > 0;
        r.gi.set_quality(self.gi);
        r.gi.auto_exposure = self.auto_exposure;
        r.reflections = self.reflections;
        r.fog_quality = self.fog;
        r.smoke_half = self.smoke_half;
        r.postfx.settings.bloom = self.bloom;
        r.postfx.settings.view_metering = self.view_metering;
        r.postfx.settings.vignette = if self.vignette { 0.12 } else { 0.0 };
        r.postfx.settings.brightness = self.brightness;
        if r.vsync != self.vsync {
            r.set_vsync(self.vsync);
        }
        game.base_fov = self.fov;
        game.mouse_k = self.mouse;
        game.ambient = self.world_temp;
        if let Some(a) = audio {
            a.set_volumes(self.vol_master, self.vol_effects, self.vol_tools);
        }
    }
}
