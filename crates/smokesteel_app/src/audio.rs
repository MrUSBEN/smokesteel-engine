//! Procedural sound: the prototype's Web Audio graph rebuilt as a tiny synth on a cpal output stream.
//! Every effect is a filtered white-noise burst or a frequency-swept oscillator with an exponential fade
//! (Web Audio `exponentialRampToValueAtTime(.001)`), plus one looping band-passed "hiss" voice for beam tools.

use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use smokesteel_core::fx::{Filter, Sound, Wave};

const MAX_VOICES: usize = 96;

/// RBJ biquad (Direct Form I).
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn new(kind: Filter, freq: f32, q: f32, sr: f32) -> Self {
        let mut b = Biquad::default();
        b.set(kind, freq, q, sr);
        b
    }
    fn set(&mut self, kind: Filter, freq: f32, q: f32, sr: f32) {
        let w0 = std::f32::consts::TAU * (freq.clamp(10.0, sr * 0.49) / sr);
        let (s, c) = w0.sin_cos();
        let alpha = s / (2.0 * q.max(1e-3));
        let (b0, b1, b2) = match kind {
            Filter::Low => ((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0),
            Filter::High => ((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0),
            Filter::Band => (alpha, 0.0, -alpha),
        };
        let a0 = 1.0 + alpha;
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = -2.0 * c / a0;
        self.a2 = (1.0 - alpha) / a0;
    }
    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2 - self.a1 * self.y1 - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

enum Kind {
    Noise(Biquad),
    Tone { f0: f32, f1: f32, wave: Wave, phase: f32 },
}

struct Voice {
    kind: Kind,
    /// Samples to wait, then samples played so far / total.
    wait: u32,
    n: u32,
    len: u32,
    vol: f32,
}

struct Synth {
    sr: f32,
    voices: Vec<Voice>,
    rng: u32,
    hiss_f: Biquad,
    hiss_g: f32,
    hiss_target: f32,
    hiss_freq: f32,
    master: f32,
    /// Volume of one-shot effects and of the looping tool sound (pause menu).
    fx: f32,
    tools: f32,
}

impl Synth {
    fn noise(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (self.rng as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    fn add(&mut self, s: Sound) {
        let sr = self.sr;
        let v = match s {
            Sound::Noise { dur, filter, freq, vol, delay } => {
                if vol < 0.01 {
                    return;
                }
                // Web Audio Q for low/high-pass is in dB (default 1 dB); band-pass Q is linear (default 1).
                let q = if filter == Filter::Band { 1.0 } else { 10f32.powf(1.0 / 20.0) };
                Voice { kind: Kind::Noise(Biquad::new(filter, freq, q, sr)), wait: (delay * sr) as u32, n: 0, len: (dur * sr) as u32, vol }
            }
            Sound::Tone { f0, f1, dur, vol, wave, delay } => {
                if vol < 0.01 {
                    return;
                }
                Voice { kind: Kind::Tone { f0, f1, wave, phase: 0.0 }, wait: (delay * sr) as u32, n: 0, len: (dur * sr) as u32, vol }
            }
        };
        if self.voices.len() >= MAX_VOICES {
            self.voices.remove(0);
        }
        self.voices.push(v);
    }

    fn sample(&mut self) -> f32 {
        let mut out = 0.0;
        let sr = self.sr;
        let mut i = 0;
        while i < self.voices.len() {
            if self.voices[i].wait > 0 {
                self.voices[i].wait -= 1;
                i += 1;
                continue;
            }
            let wn = self.noise();
            let v = &mut self.voices[i];
            if v.n >= v.len {
                self.voices.swap_remove(i);
                continue;
            }
            let k = v.n as f32 / v.len.max(1) as f32;
            // exponential ramp from vol to 0.001
            // with a 3 ms fade-in: a voice that starts at full level clicks
            let g = v.vol * (0.001 / v.vol).powf(k) * (v.n as f32 / (0.003 * sr)).min(1.0);
            let x = match &mut v.kind {
                Kind::Noise(f) => f.run(wn),
                Kind::Tone { f0, f1, wave, phase } => {
                    let f = *f0 * (*f1 / *f0).powf(k);
                    *phase = (*phase + f / sr).fract();
                    let p = *phase;
                    match wave {
                        Wave::Sine => (p * std::f32::consts::TAU).sin(),
                        Wave::Triangle => 1.0 - 4.0 * (p - 0.5).abs(),
                        Wave::Square => {
                            if p < 0.5 {
                                1.0
                            } else {
                                -1.0
                            }
                        }
                        Wave::Saw => 2.0 * p - 1.0,
                    }
                }
            };
            out += x * g * self.fx;
            v.n += 1;
            i += 1;
        }
        // beam hiss: looping band-passed noise with a 30 ms gain smoother
        let a = 1.0 - (-1.0 / (0.03 * sr)).exp();
        self.hiss_g += (self.hiss_target - self.hiss_g) * a;
        if self.hiss_g > 1e-4 {
            let wn = self.noise();
            out += self.hiss_f.run(wn) * self.hiss_g * self.tools;
        }
        let x = out * self.master;
        // gentle limiter so stacked explosions do not hard-clip
        if x.abs() < 0.8 {
            x
        } else {
            x.signum() * (0.8 + 0.2 * ((x.abs() - 0.8) / 0.2).tanh())
        }
    }
}

pub struct Audio {
    synth: Arc<Mutex<Synth>>,
    _stream: Option<cpal::Stream>,
}

impl Audio {
    /// Open the default output device. Without one the game runs silently.
    pub fn new() -> Self {
        let synth = Arc::new(Mutex::new(Synth {
            sr: 48000.0,
            voices: Vec::new(),
            rng: 0x1234_5678,
            hiss_f: Biquad::default(),
            hiss_g: 0.0,
            hiss_target: 0.0,
            hiss_freq: 2400.0,
            master: 1.0,
            fx: 1.0,
            tools: 1.0,
        }));
        let stream = Self::open(synth.clone());
        if stream.is_none() {
            eprintln!("smokesteel: no audio output, running silent");
        }
        Audio { synth, _stream: stream }
    }

    /// Master, effects and tool-loop volumes (0..1).
    pub fn set_volumes(&self, master: f32, fx: f32, tools: f32) {
        if let Ok(mut s) = self.synth.lock() {
            s.master = master;
            s.fx = fx;
            s.tools = tools;
        }
    }

    fn open(synth: Arc<Mutex<Synth>>) -> Option<cpal::Stream> {
        let host = cpal::default_host();
        let dev = host.default_output_device()?;
        let cfg = dev.default_output_config().ok()?;
        let channels = cfg.channels() as usize;
        {
            let mut s = synth.lock().ok()?;
            s.sr = cfg.sample_rate().0 as f32;
            let sr = s.sr;
            s.hiss_f = Biquad::new(Filter::Band, 2400.0, 0.6, sr);
        }
        let err = |e| eprintln!("audio stream error: {e}");
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => {
                let s2 = synth.clone();
                dev.build_output_stream(
                    &cfg.into(),
                    move |data: &mut [f32], _| {
                        let mut s = s2.lock().unwrap();
                        for frame in data.chunks_mut(channels) {
                            let v = s.sample();
                            frame.fill(v);
                        }
                    },
                    err,
                    None,
                )
                .ok()?
            }
            cpal::SampleFormat::I16 => {
                let s2 = synth.clone();
                dev.build_output_stream(
                    &cfg.into(),
                    move |data: &mut [i16], _| {
                        let mut s = s2.lock().unwrap();
                        for frame in data.chunks_mut(channels) {
                            let v = (s.sample() * 32767.0) as i16;
                            frame.fill(v);
                        }
                    },
                    err,
                    None,
                )
                .ok()?
            }
            _ => return None,
        };
        stream.play().ok()?;
        Some(stream)
    }

    /// Queue the game's new sound events and update the beam hiss.
    pub fn feed(&self, sounds: &mut Vec<Sound>, hiss: (f32, f32)) {
        let Ok(mut s) = self.synth.lock() else {
            sounds.clear();
            return;
        };
        for snd in sounds.drain(..) {
            s.add(snd);
        }
        s.hiss_target = hiss.0;
        if (s.hiss_freq - hiss.1).abs() > 1.0 {
            s.hiss_freq = hiss.1;
            let sr = s.sr;
            s.hiss_f.set(Filter::Band, hiss.1, 0.6, sr);
        }
    }
}
