//! Audioeingang, Spektrum und Beat-Erkennung (Portierung des Web-Mixers).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use realfft::{RealFftPlanner, RealToComplex};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const N: usize = 4096;
pub const BANDS: usize = 64;
pub const WAVE: usize = 128;

pub fn devices() -> Vec<String> {
    let Ok(list) = cpal::default_host().input_devices() else { return vec![] };
    list.filter_map(|d| Some(d.description().ok()?.name().to_string())).collect()
}

pub struct Mic {
    _stream: cpal::Stream,
    samples: Arc<Mutex<VecDeque<f32>>>,
    failed: Arc<Mutex<Option<String>>>,
    rate: f32,
}

impl Mic {
    pub fn open(name: &str) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = if name.is_empty() {
            host.default_input_device().ok_or("Kein Audioeingang gefunden.")?
        } else {
            host.input_devices()
                .map_err(|e| e.to_string())?
                .find(|d| d.description().is_ok_and(|d| d.name() == name))
                .ok_or_else(|| format!("Audioeingang „{name}“ nicht gefunden."))?
        };
        let config = device.default_input_config().map_err(|e| format!("Audioeingang: {e}"))?;
        let (channels, rate, format) =
            (config.channels() as usize, config.sample_rate() as f32, config.sample_format());
        let samples = Arc::new(Mutex::new(VecDeque::from(vec![0.0; N])));
        let failed = Arc::new(Mutex::new(None));
        let (buf, fail) = (samples.clone(), failed.clone());
        let stream = device
            .build_input_stream_raw(
                config.into(),
                format,
                move |data, _| {
                    let mut buf = buf.lock().unwrap();
                    let mut push = |frame: f32| {
                        buf.pop_front();
                        buf.push_back(frame / channels as f32);
                    };
                    if let Some(d) = data.as_slice::<f32>() {
                        d.chunks(channels).for_each(|f| push(f.iter().sum()));
                    } else if let Some(d) = data.as_slice::<i16>() {
                        d.chunks(channels).for_each(|f| push(f.iter().map(|s| *s as f32 / 32768.0).sum()));
                    } else if let Some(d) = data.as_slice::<i32>() {
                        d.chunks(channels).for_each(|f| push(f.iter().map(|s| *s as f32 / 2147483648.0).sum()));
                    }
                },
                move |e| {
                    use cpal::ErrorKind::*;
                    if !matches!(e.kind(), DeviceChanged | Xrun | RealtimeDenied) {
                        *fail.lock().unwrap() = Some(e.to_string());
                    }
                },
                None,
            )
            .map_err(|e| format!("Audioeingang: {e}. Unter Windows: Einstellungen → Datenschutz → Mikrofon prüfen."))?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Self { _stream: stream, samples, failed, rate })
    }

    pub fn error(&self) -> Option<String> {
        self.failed.lock().unwrap().take()
    }

    pub fn read(&self, out: &mut [f32]) -> f32 {
        out.iter_mut().zip(self.samples.lock().unwrap().iter()).for_each(|(o, s)| *o = *s);
        self.rate
    }
}

/// Ergebnis pro Bild für Visualizer, Strobe und Anzeige.
#[derive(Clone)]
pub struct Levels {
    pub level: f32,
    pub peak: f32,
    pub bands: [f32; BANDS],
    pub wave: [f32; WAVE],
}

impl Default for Levels {
    fn default() -> Self {
        Self { level: 0.0, peak: 0.0, bands: [0.0; BANDS], wave: [0.0; WAVE] }
    }
}

pub struct Analyser {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    pub input: Vec<f32>,
    smoothed: Vec<f32>,
    db: Vec<f32>,
    prev: Vec<f32>,
    primed: bool,
    flux_mean: f32,
    flux_dev: f32,
    noise_db: f32,
    last_onset: f64,
    pub beat: BeatClock,
    pub levels: Levels,
}

impl Analyser {
    pub fn new() -> Self {
        let blackman = |i: usize| {
            let x = std::f32::consts::TAU * i as f32 / N as f32;
            0.42 - 0.5 * x.cos() + 0.08 * (2.0 * x).cos()
        };
        Self {
            fft: RealFftPlanner::new().plan_fft_forward(N),
            window: (0..N).map(blackman).collect(),
            input: vec![0.0; N],
            smoothed: vec![0.0; N / 2 + 1],
            db: vec![-100.0; N / 2 + 1],
            prev: vec![-100.0; N / 2 + 1],
            primed: false,
            flux_mean: 0.25,
            flux_dev: 0.8,
            noise_db: -94.0,
            last_onset: 0.0,
            beat: BeatClock::default(),
            levels: Levels::default(),
        }
    }

    /// Verarbeitet `self.input`; `now` in Millisekunden. Liefert `true` bei einem Beat.
    pub fn process(&mut self, now: f64, rate: f32, gain: f32, sensitivity: f32, smoothing: f32) -> bool {
        let mut windowed: Vec<f32> = self.input.iter().zip(&self.window).map(|(s, w)| s * w).collect();
        let mut bins = self.fft.make_output_vec();
        self.fft.process(&mut windowed, &mut bins).expect("FFT-Puffergrößen passen");
        for ((s, db), b) in self.smoothed.iter_mut().zip(&mut self.db).zip(&bins) {
            *s = *s * smoothing + b.norm() / N as f32 * (1.0 - smoothing);
            *db = (20.0 * s.max(1e-9).log10()).max(-100.0);
        }

        let l = &mut self.levels;
        for (i, band) in l.bands.iter_mut().enumerate() {
            let bin = (i as f32 / (BANDS - 1) as f32).powf(1.7) * (N / 2 - 1) as f32;
            *band = ((self.db[bin as usize] + 90.0) / 80.0).clamp(0.0, 1.0);
        }
        for (i, w) in l.wave.iter_mut().enumerate() {
            *w = self.input[i * (N - 1) / (WAVE - 1)].clamp(-1.0, 1.0);
        }
        let rms = (self.input.iter().map(|s| s * s).sum::<f32>() / N as f32).sqrt();
        let raw = (rms * gain * 5.0).min(1.0);
        l.level = if raw > l.level { l.level * 0.2 + raw * 0.8 } else { l.level * 0.78 + raw * 0.22 };
        l.peak *= 0.88;

        // Spektraler Fluss im Kick-/Bassbereich
        let hz = rate / N as f32;
        let first = ((38.0 / hz) as usize).max(2);
        let last = ((160.0 / hz).ceil() as usize).min(N / 2 - 1);
        let (mut flux, mut bass) = (0.0, 0.0);
        for i in first..=last {
            if self.primed {
                let weight = if i as f32 * hz < 110.0 { 1.2 } else { 0.85 };
                flux += (self.db[i] - self.prev[i]).clamp(0.0, 24.0) * weight;
            }
            bass += self.db[i];
            self.prev[i] = self.db[i];
        }
        self.primed = true;
        let count = (last - first + 1) as f32;
        (flux, bass) = (flux / count, bass / count);
        if bass < self.noise_db + 10.0 {
            self.noise_db = self.noise_db * 0.995 + bass * 0.005;
        }
        let threshold = (self.flux_mean + self.flux_dev * (3.4 - (sensitivity - 0.8) * 0.56)).max(2.4);
        let gate = (self.noise_db + 5.0).max(-86.0);
        let onset = bass > gate && flux > threshold && now - self.last_onset > 245.0;
        let pulse = if onset {
            self.last_onset = now;
            l.peak = (flux / 12.0).clamp(0.15, 1.0);
            self.beat.onset(now)
        } else {
            self.beat.predict(now)
        };
        let (clipped, mean) = (flux.min(self.flux_mean + self.flux_dev * 2.4), self.flux_mean);
        self.flux_mean += (clipped - mean) * 0.025;
        self.flux_dev += ((clipped - mean).abs() - self.flux_dev) * 0.025;
        pulse
    }
}

/// Hält ein Tempo-Raster über erkannte Beats hinweg. Zeiten in Millisekunden.
#[derive(Default)]
pub struct BeatClock {
    period: f64,
    pub confidence: f64,
    last: Option<f64>,
    next: f64,
    last_pulse: f64,
}

impl BeatClock {
    pub fn bpm(&self) -> f64 {
        if self.period > 0.0 { 60_000.0 / self.period } else { 0.0 }
    }

    fn pulse(&mut self, now: f64) -> bool {
        let ok = now - self.last_pulse > 70.0;
        if ok {
            self.last_pulse = now;
        }
        ok
    }

    fn onset(&mut self, now: f64) -> bool {
        if let Some(last) = self.last {
            let elapsed = now - last;
            if elapsed > 2400.0 {
                (self.period, self.confidence) = (0.0, 0.0);
            } else if elapsed >= 260.0 {
                let steps = if self.period > 0.0 { (elapsed / self.period).round().clamp(1.0, 4.0) } else { 1.0 };
                let seen = elapsed / steps;
                if (280.0..=1400.0).contains(&seen) {
                    let ratio = seen / self.period;
                    if self.period == 0.0 {
                        self.period = seen;
                    } else if (0.72..=1.38).contains(&ratio) {
                        self.period = self.period * 0.82 + seen * 0.18;
                    } else if (0.55..=1.8).contains(&ratio) {
                        self.period = self.period * 0.9 + seen * 0.1;
                        self.confidence *= 0.55;
                    } else {
                        self.confidence *= 0.45;
                    }
                    self.confidence = (self.confidence + 0.22).min(1.0);
                }
            }
        }
        self.last = Some(now);
        self.next = now + self.period;
        self.pulse(now)
    }

    fn predict(&mut self, now: f64) -> bool {
        let Some(last) = self.last.filter(|_| self.period > 0.0) else { return false };
        let mut hit = false;
        if now >= self.next && now - last < self.period * 1.65 {
            let late = now - self.next;
            hit = late < self.period * 0.48 && self.pulse(now);
            self.next += ((late / self.period).floor() + 1.0) * self.period;
        }
        if now - last > (self.period * 2.8).max(1900.0) {
            (self.period, self.confidence, self.last) = (0.0, 0.0, None);
        }
        hit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthetische Kickdrum: kurzer 60-Hz-Burst pro Beat, dazu leises Rauschen.
    #[test]
    fn locks_onto_a_steady_kick_and_releases_in_silence() {
        let (rate, bpm) = (48_000.0_f32, 126.0_f32);
        let mut a = Analyser::new();
        let (mut pulses, mut noise) = (0, 1u32);
        for frame in 0..60 * 14 {
            let end = frame * 800; // 48 kHz bei 60 Bildern/s
            for i in 0..N {
                let t = (end + i) as f32 / rate;
                let since = t % (60.0 / bpm);
                noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                let hiss = (noise >> 16) as f32 / 65536.0 - 0.5;
                let kick = (std::f32::consts::TAU * 60.0 * since).sin() * (-since * 18.0).exp();
                a.input[i] = if frame < 600 { kick * 0.5 + hiss * 0.002 } else { 0.0 };
            }
            pulses += a.process(frame as f64 * 1000.0 / 60.0, rate, 12.0, 2.0, 0.08) as u32;
            if frame == 599 {
                assert!((a.beat.bpm() - bpm as f64).abs() < 2.0, "BPM {}", a.beat.bpm());
                assert!(a.beat.confidence > 0.55 && a.levels.level > 0.1);
                assert!((18..=26).contains(&pulses), "{pulses} Pulse in 10 s");
            }
        }
        assert_eq!(a.beat.bpm(), 0.0);
        assert!(a.levels.level < 0.01);
    }
}
