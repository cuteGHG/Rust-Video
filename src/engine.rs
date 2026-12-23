//! Echtzeit-Schleife: verarbeitet Befehle, treibt Clips, Audio und Übergänge an und rendert.

use crate::audio::{Analyser, Mic};
use crate::gpu::{Gpu, Picture, Request, Shot};
use crate::link::Link;
use crate::media::{Frame, Msg, Source};
use crate::server::{Hub, LanInfo};
use crate::state::*;
use crate::UiEvent;
use serde::Serialize;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::event_loop::EventLoopProxy;

const FADERS: [&str; 4] = ["crossfade", "transitionProgress", "strobeRate", "strobeIntensity"];
/// Bildrate der Vorschaubilder für Oberfläche und Browser-Ausgabe.
const STREAM_INTERVAL: f64 = 1.0 / 31.0;

#[derive(Clone, Default, Serialize)]
pub struct Devices {
    pub mics: Vec<String>,
    pub midi: Vec<String>,
    pub cameras: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Monitor {
    pub id: String,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub hz: u32,
    pub primary: bool,
}

/// Laufzeitinfos zu einem Clip (werden nicht gespeichert).
#[derive(Default, Serialize)]
struct Info {
    error: Option<String>,
    w: u32,
    h: u32,
    duration: f64,
    /// Version des Vorschaubilds, 0 = noch keins.
    thumb: u32,
    #[serde(skip)]
    shots: u8,
}

struct Player {
    src: Source,
    next: Option<Msg>,
    pos: f64,
    pass_start: f64,
    shown_until: f64,
    ready: bool,
    /// „Einmal & halten“: steht auf dem letzten Bild.
    ended: bool,
}

enum Event {
    Duration(f64),
    End,
    Error(String),
}

impl Player {
    fn new(src: Source) -> Self {
        Self { src, next: None, pos: 0.0, pass_start: 0.0, shown_until: 0.0, ready: false, ended: false }
    }

    fn restart(&mut self) {
        self.src.restart();
        (self.next, self.ready, self.ended) = (None, false, false);
        (self.pos, self.pass_start, self.shown_until) = (0.0, 0.0, 0.0);
    }

    /// Spielzeit weiterdrehen; liefert das neueste fällige Bild.
    fn advance(&mut self, dt: f64, events: &mut Vec<Event>) -> Option<Frame> {
        if self.ready && !self.ended {
            self.pos += dt;
        }
        let mut newest = None;
        while !self.ended {
            if self.next.is_none() {
                self.next = self.src.poll();
            }
            let due = match &self.next {
                None => break,
                Some(Msg::Frame(f)) => !self.ready || f.pts <= self.pos + 0.004,
                Some(Msg::End) => self.pos >= self.shown_until - 0.004,
                Some(_) => true,
            };
            if !due {
                break;
            }
            match self.next.take() {
                Some(Msg::Frame(f)) => {
                    self.shown_until = f.pts + f.duration;
                    self.ready = true;
                    newest = Some(f);
                }
                Some(Msg::End) => {
                    self.pass_start = self.shown_until;
                    events.push(Event::End);
                    break; // Folgebilder erst nach der Entscheidung über Wiederholung
                }
                Some(Msg::Info { duration }) => events.push(Event::Duration(duration)),
                Some(Msg::Error(e)) => {
                    events.push(Event::Error(e));
                    self.ended = true;
                }
                None => unreachable!(),
            }
        }
        // Decoder kommt nicht hinterher: Zeit anhalten statt Bilder zu überspringen.
        if self.next.is_none() {
            self.pos = self.pos.min(self.shown_until);
        }
        newest
    }
}

pub struct Engine {
    show: Show,
    gpu: Gpu,
    hub: Arc<Hub>,
    tx: Sender<Cmd>,
    ui: EventLoopProxy<UiEvent>,
    dir: PathBuf,
    players: HashMap<String, Player>,
    info: HashMap<String, Info>,
    paused: HashSet<String>,
    /// Autopilot: alter Clip → vorgeladener Nachfolger.
    pending: HashMap<String, String>,
    mic: Option<Mic>,
    mic_on: bool,
    analyser: Analyser,
    midi: Vec<midir::MidiInputConnection<()>>,
    midi_on: bool,
    midi_high: HashSet<(String, u8, u8)>,
    learn: Option<String>,
    link: Link,
    taps: Vec<f64>,
    tap_bpm: f64,
    bpm: f64,
    beat: f64,
    pulse_until: f64,
    devices: Devices,
    monitors: Vec<Monitor>,
    lan: LanInfo,
    start: Instant,
    now: f64,
    fps: f64,
    program_ids: Vec<String>,
    dirty: bool,
    save_at: Option<f64>,
    take_wait: f64,
    last_stream: f64,
    last_tick: f64,
}

impl Engine {
    pub fn new(hub: Arc<Hub>, tx: Sender<Cmd>, ui: EventLoopProxy<UiEvent>, dir: PathBuf) -> Result<Self, String> {
        let (pic_tx, pic_rx) = std::sync::mpsc::channel::<Picture>();
        let (h, t) = (hub.clone(), tx.clone());
        std::thread::Builder::new().name("jpeg".into()).spawn(move || encode_pictures(pic_rx, h, t)).unwrap();
        let gpu = pollster::block_on(Gpu::new(pic_tx))?;
        let project = match std::fs::read(dir.join("project.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                // Unlesbares Projekt nie überschreiben, sondern beiseitelegen.
                let _ = std::fs::rename(dir.join("project.json"), dir.join("project.defekt.json"));
                hub.toast(&format!("Projekt war beschädigt und wurde als project.defekt.json gesichert: {e}"), true);
                Project::default()
            }),
            Err(_) => Project::default(),
        };
        let mut engine = Self {
            show: Show::new(project),
            gpu,
            hub,
            tx,
            ui,
            dir,
            players: HashMap::new(),
            info: HashMap::new(),
            paused: HashSet::new(),
            pending: HashMap::new(),
            mic: None,
            mic_on: false,
            analyser: Analyser::new(),
            midi: vec![],
            midi_on: false,
            midi_high: HashSet::new(),
            learn: None,
            link: Link::new(),
            taps: vec![],
            tap_bpm: 0.0,
            bpm: 0.0,
            beat: 0.0,
            pulse_until: 0.0,
            devices: Devices::default(),
            monitors: vec![],
            lan: LanInfo::default(),
            start: Instant::now(),
            now: 0.0,
            fps: 0.0,
            program_ids: vec![],
            dirty: true,
            save_at: Some(0.0),
            take_wait: 0.0,
            last_stream: 0.0,
            last_tick: 0.0,
        };
        if engine.hub.lan_wanted() {
            engine.lan = engine.hub.set_lan(true);
        }
        engine.refresh_devices();
        Ok(engine)
    }

    pub fn run(mut self, rx: Receiver<Cmd>) {
        loop {
            let begin = Instant::now();
            while let Ok(cmd) = rx.try_recv() {
                if matches!(cmd, Cmd::Quit) {
                    self.save();
                    return;
                }
                if let Err(e) = self.handle(cmd) {
                    self.hub.toast(&e, true);
                }
                self.dirty = true;
            }
            let now = self.start.elapsed().as_secs_f64();
            // Nach einem Hänger nicht springen.
            let dt = (now - self.now).min(0.1);
            self.now = now;
            self.fps = self.fps * 0.95 + 0.05 / dt.max(1e-4);

            self.update_audio(dt);
            self.update_players(dt);
            self.update_transition(dt);
            self.render();
            self.publish();

            // Mit offener Ausgabe gibt der Bildschirm (VSync) den Takt vor.
            let slack = if self.gpu.outputs().next().is_some() { 0.9 } else { 1.0 };
            let interval = Duration::from_secs_f64(slack / self.show.p.settings.fps as f64);
            std::thread::sleep(interval.saturating_sub(begin.elapsed()));
        }
    }

    // ---------- Befehle ----------

    fn handle(&mut self, cmd: Cmd) -> Result<(), String> {
        let before = matches!(cmd, Cmd::Launch { .. } | Cmd::LaunchColumn { .. } | Cmd::Place { .. })
            .then(|| self.active_ids(&self.show.p.scene));
        if self.show.apply(&cmd)? {
            self.save_at.get_or_insert(self.now + 1.0);
            if let Some(before) = before {
                self.after_launch(&before);
            }
            match &cmd {
                Cmd::Set { on, id, k, .. } => match (on.as_str(), k.as_str()) {
                    ("clip", "palette") => self.forget(id),
                    ("settings", "micDevice") if self.mic_on => self.open_mic(),
                    ("settings", "midiPort") if self.midi_on => self.open_midi(),
                    ("settings", "hwDecode") => self.players.clear(),
                    _ => {}
                },
                Cmd::RemoveClip { id } => {
                    self.forget(id);
                    self.paused.remove(id);
                }
                Cmd::SaveScene { slot } => self.hub.toast(&format!("Szene {slot} gespeichert."), false),
                _ => {}
            }
            return Ok(());
        }
        match cmd {
            Cmd::PlayPause { id } => {
                let id = id.or_else(|| self.show.p.selected.clone()).ok_or("Kein Clip ausgewählt.")?;
                if let Some(p) = self.players.get_mut(&id).filter(|p| p.ended) {
                    p.restart();
                } else if !self.paused.remove(&id) {
                    self.paused.insert(id);
                }
            }
            Cmd::PlayAll { on: true } => {
                self.paused.clear();
                self.players.values_mut().filter(|p| p.ended).for_each(Player::restart);
            }
            Cmd::PlayAll { on: false } => {
                self.paused = self.show.p.scene.clips.iter().map(|c| c.id.clone()).collect();
            }
            Cmd::Action { id } => self.action(&id)?,
            Cmd::Tap => self.tap(),
            Cmd::Mic { on } => {
                (self.mic_on, self.mic, self.analyser) = (on, None, Analyser::new());
                if on {
                    self.open_mic();
                }
            }
            Cmd::MicReady(result) if self.mic_on => {
                self.mic_on = result.is_ok();
                self.mic = Some(result?);
            }
            Cmd::Midi { on } => {
                self.midi_on = on;
                self.midi.clear();
                if on {
                    self.open_midi();
                }
            }
            Cmd::MidiReady(result) if self.midi_on => {
                self.midi_on = result.is_ok();
                self.midi = result?;
                self.hub.toast(&format!("MIDI verbunden · {} Eingang/Eingänge", self.midi.len()), false);
            }
            Cmd::MidiLearn { id } => {
                self.learn = id;
                if self.learn.is_some() && !self.midi_on {
                    return self.handle(Cmd::Midi { on: true });
                }
            }
            Cmd::MidiClear { id } => {
                self.show.p.settings.midi.remove(&id);
                self.save_at.get_or_insert(self.now + 1.0);
            }
            Cmd::MidiData { port, data } => self.midi_message(port, data)?,
            Cmd::Link { on } => self.link.enable(on, self.bpm),
            Cmd::Lan { on } => {
                self.lan = self.hub.set_lan(on);
                if let Some(e) = &self.lan.error {
                    return Err(e.clone());
                }
            }
            Cmd::OpenOutput { monitor } => {
                let _ = self.ui.send_event(UiEvent::Open(monitor));
            }
            Cmd::CloseOutput { monitor } => {
                let _ = self.ui.send_event(UiEvent::Close(monitor));
            }
            Cmd::OutputWindow { monitor, window } => {
                if let Err(e) = self.gpu.open_output(monitor.clone(), window) {
                    let _ = self.ui.send_event(UiEvent::Close(monitor));
                    return Err(format!("Ausgabe konnte nicht geöffnet werden: {e}"));
                }
                keep_awake(true);
            }
            Cmd::OutputClosed { monitor } => {
                self.gpu.close_output(&monitor);
                keep_awake(self.gpu.outputs().next().is_some());
            }
            Cmd::Monitors(m) => self.monitors = m,
            Cmd::Devices(d) => self.devices = d,
            Cmd::RefreshDevices => self.refresh_devices(),
            Cmd::Dialog => self.dialog()?,
            Cmd::AddFiles(files) => self.add_files(files, false),
            Cmd::AddUpload { file, more } => self.add_files(vec![file], more),
            Cmd::ImportProject(p) => {
                self.show = Show::new(*p);
                self.players.clear();
                self.info.clear();
                self.pending.clear();
                self.paused.clear();
                self.save_at = Some(self.now);
                self.hub.toast("Projekt geladen.", false);
            }
            Cmd::ThumbReady(id) => {
                if let Some(i) = self.info.get_mut(&id) {
                    i.thumb += 1;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn after_launch(&mut self, before: &[String]) {
        for id in self.active_ids(&self.show.p.scene) {
            self.paused.remove(&id);
            // Fehlerhafte Clips beim Starten erneut versuchen.
            if let Some(i) = self.info.get_mut(&id) {
                i.error = None;
            }
            if let Some(p) = self.players.get_mut(&id) {
                // Nur Clips neu beginnen, die nicht schon irgendwo laufen.
                if p.ended || (!before.contains(&id) && !self.program_ids.contains(&id)) {
                    p.restart();
                }
            }
        }
    }

    fn active_ids(&self, scene: &Scene) -> Vec<String> {
        scene.active().map(|(_, c)| c.id.clone()).collect()
    }

    fn forget(&mut self, id: &str) {
        self.players.remove(id);
        self.info.remove(id);
        self.pending.retain(|a, b| a != id && b != id);
    }

    fn action(&mut self, id: &str) -> Result<(), String> {
        let cmd = match id {
            "transition" => Cmd::Take,
            "strobe" => {
                self.show.p.live.strobe ^= true;
                return Ok(());
            }
            "playPause" => Cmd::PlayPause { id: None },
            "nextScene" | "previousScene" => {
                let step = if id == "nextScene" { 1 } else { -1 };
                Cmd::RecallScene { slot: self.show.neighbour_scene(step).ok_or("Noch keine Szene gespeichert.")? }
            }
            _ => {
                let slot = id.strip_prefix("scene").and_then(|n| n.parse().ok()).ok_or("Unbekannte Aktion")?;
                Cmd::RecallScene { slot }
            }
        };
        self.handle(cmd)
    }

    fn tap(&mut self) {
        if self.taps.last().is_some_and(|t| self.now - t > 2.0) {
            self.taps.clear();
        }
        self.taps.push(self.now);
        if self.taps.len() > 8 {
            self.taps.remove(0);
        }
        if let (Some(first), n @ 2..) = (self.taps.first(), self.taps.len()) {
            self.tap_bpm = (60.0 * (n - 1) as f64 / (self.now - first).max(0.01)).clamp(30.0, 240.0);
            self.beat = self.beat.round();
            if self.link.enabled() {
                self.link.set_tempo(self.tap_bpm);
            }
        }
    }

    fn midi_message(&mut self, port: String, [status, number, value]: [u8; 3]) -> Result<(), String> {
        let (command, channel) = (status & 0xf0, (status & 0x0f) + 1);
        let cc = match command {
            0x80 | 0x90 => false,
            0xb0 => true,
            _ => return Ok(()),
        };
        let on = if cc { value >= 64 } else { command == 0x90 && value > 0 };
        let only = &self.show.p.settings.midi_port;
        let port_filter = (!only.is_empty()).then(|| only.clone());
        if let Some(id) = &self.learn {
            let fader = FADERS.contains(&id.as_str());
            if (fader && cc) || (!fader && (cc || on)) {
                let binding = MidiBinding { cc, channel, number, port: port_filter };
                self.show.p.settings.midi.insert(id.clone(), binding);
                self.learn = None;
                self.save_at.get_or_insert(self.now + 1.0);
                // Der Lern-Tastendruck selbst löst nichts aus.
                self.midi_high.insert((port, status & 0x0f | (cc as u8) << 7, number));
            }
            return Ok(());
        }
        let key = (port.clone(), status & 0x0f | (cc as u8) << 7, number);
        let rising = if on { self.midi_high.insert(key) } else { self.midi_high.remove(&key) && false };
        let hits: Vec<String> = (self.show.p.settings.midi.iter())
            .filter(|(_, b)| b.cc == cc && b.channel == channel && b.number == number)
            .filter(|(_, b)| b.port.as_ref().is_none_or(|p| *p == port))
            .map(|(id, _)| id.clone())
            .collect();
        let v = value as f32 / 127.0;
        for id in hits {
            let live = &mut self.show.p.live;
            match id.as_str() {
                "crossfade" => live.crossfade = v,
                "strobeRate" => live.strobe_rate = 1.0 + v * 7.0,
                "strobeIntensity" => live.strobe_intensity = v * 0.96,
                "transitionProgress" => self.show.scrub(v),
                _ if rising => self.action(&id)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn open_mic(&mut self) {
        let (tx, name) = (self.tx.clone(), self.show.p.settings.mic_device.clone());
        std::thread::spawn(move || tx.send(Cmd::MicReady(Mic::open(&name))));
    }

    fn open_midi(&mut self) {
        self.midi.clear();
        let (tx, name) = (self.tx.clone(), self.show.p.settings.midi_port.clone());
        std::thread::spawn(move || tx.send(Cmd::MidiReady(crate::midi::open(&name, &tx))));
    }

    fn refresh_devices(&self) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            #[cfg(windows)]
            let cameras = crate::mf::cameras();
            #[cfg(not(windows))]
            let cameras = vec![];
            let _ = tx.send(Cmd::Devices(Devices {
                mics: crate::audio::devices(),
                midi: crate::midi::list_inputs(),
                cameras,
            }));
        });
    }

    #[cfg(windows)]
    fn dialog(&self) -> Result<(), String> {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let files = rfd::FileDialog::new()
                .set_title("Videos & Bilder importieren")
                .add_filter("Videos & Bilder", &[
                    "mp4", "m4v", "mov", "webm", "mkv", "avi", "wmv", "ogv", "ogg", "png", "jpg", "jpeg", "webp", "gif", "bmp",
                ])
                .pick_files();
            if let Some(files) = files {
                let _ = tx.send(Cmd::AddFiles(files));
            }
        });
        Ok(())
    }
    #[cfg(not(windows))]
    fn dialog(&self) -> Result<(), String> {
        Err("Dateidialog gibt es nur in der Windows-App – bitte hochladen.".into())
    }

    fn add_files(&mut self, files: Vec<PathBuf>, more: bool) {
        let (mut clips, mut skipped, mut relinked) = (vec![], 0, 0);
        for path in files {
            let Some(kind) = media_kind(&path) else {
                skipped += 1;
                continue;
            };
            let file = path.file_name().map(|n| n.to_os_string());
            // Fehlt eine Datei im Projekt, ersetzt ein gleichnamiger Import sie.
            let missing = self.show.p.scene.clips.iter().find(|c| {
                c.kind == kind && Path::new(&c.path).file_name() == file.as_deref() && !Path::new(&c.path).is_file()
            });
            if let Some(id) = missing.map(|c| c.id.clone()) {
                self.show.relink(&id, &path.to_string_lossy());
                self.forget(&id);
                relinked += 1;
                continue;
            }
            clips.push(Clip {
                name: path.file_stem().unwrap_or_default().to_string_lossy().into(),
                kind,
                path: path.to_string_lossy().into(),
                ..Default::default()
            });
        }
        let added = clips.len();
        if added > 0 {
            if more {
                clips.retain(|c| self.show.append(0, c.clone()).is_none());
            }
            if !clips.is_empty() {
                self.show.add_clips(clips);
            }
        }
        self.save_at.get_or_insert(self.now + 1.0);
        let mut text = vec![];
        for (n, what) in [(added, "importiert"), (relinked, "wieder verknüpft"), (skipped, "nicht unterstützt")] {
            if n > 0 {
                text.push(format!("{n} {} {what}", if n == 1 { "Datei" } else { "Dateien" }));
            }
        }
        self.hub.toast(&text.join(" · "), skipped > 0);
    }

    // ---------- Pro Bild ----------

    fn update_audio(&mut self, dt: f64) {
        let s = &self.show.p.settings;
        let mut pulse = false;
        if let Some(mic) = &self.mic {
            let rate = mic.read(&mut self.analyser.input);
            pulse = self.analyser.process(self.now * 1000.0, rate, s.gain, s.sensitivity, s.smoothing);
            if let Some(e) = mic.error() {
                self.hub.toast(&format!("Audioeingang getrennt: {e}"), true);
                (self.mic, self.mic_on, self.dirty) = (None, false, true);
                self.analyser = Analyser::new();
            }
        } else {
            self.analyser.levels.level *= 0.9;
            // Ohne Audio bewegt sich der Visualizer sanft weiter.
            let t = self.now as f32;
            for (i, b) in self.analyser.levels.bands.iter_mut().enumerate() {
                *b = ((t * 3.0 + i as f32 * 0.24).sin() + 1.0) * 0.12;
            }
            for (i, w) in self.analyser.levels.wave.iter_mut().enumerate() {
                *w = (t * 4.0 + i as f32 * 0.1).sin() * 0.12;
            }
        }
        let heard = self.analyser.beat.bpm();
        if self.link.enabled() {
            let (bpm, beat) = self.link.now();
            pulse |= beat.floor() != self.beat.floor();
            (self.bpm, self.beat) = (bpm, beat);
        } else {
            self.bpm = if self.mic.is_some() && heard > 0.0 { heard } else { self.tap_bpm };
            self.beat += dt * if self.bpm > 0.0 { self.bpm / 60.0 } else { 1.0 };
            if pulse {
                self.beat = self.beat.round();
            }
        }
        if pulse {
            self.pulse_until = self.now + 0.038;
        }
    }

    fn flash(&self) -> f32 {
        let live = &self.show.p.live;
        let strength = if self.mic.is_some() || self.link.enabled() {
            if self.now >= self.pulse_until {
                return 0.0;
            }
            0.82 + self.analyser.levels.peak * 0.18
        } else if self.now % (1.0 / live.strobe_rate as f64) < 0.055 {
            0.7
        } else {
            return 0.0;
        };
        if live.strobe { (live.strobe_intensity * strength).min(0.96) } else { 0.0 }
    }

    fn update_players(&mut self, dt: f64) {
        // Welche Clips brauchen gerade einen Decoder?
        let mut wanted: HashMap<String, Clip> = HashMap::new();
        for s in self.show.visible_scenes() {
            wanted.extend(s.active().map(|(_, c)| (c.id.clone(), c.clone())));
        }
        let active: HashSet<String> = wanted.keys().cloned().collect();
        self.pending.retain(|old, _| active.contains(old));
        let mut probes = 0;
        for c in &self.show.p.scene.clips {
            let info = self.info.entry(c.id.clone()).or_default();
            let preload = self.pending.values().any(|id| *id == c.id);
            let probe = info.shots < 2 && info.error.is_none() && c.kind != Kind::Camera && !active.contains(&c.id) && probes < 2;
            probes += probe as u32;
            if preload || probe {
                wanted.insert(c.id.clone(), c.clone());
            }
        }
        wanted.retain(|id, c| c.kind != Kind::Generator && self.info.get(id).is_none_or(|i| i.error.is_none()));
        self.players.retain(|id, _| wanted.contains_key(id));
        self.gpu.retain(|id| wanted.contains_key(id));

        let mut events = Vec::new();
        for (id, clip) in &wanted {
            let hw = self.show.p.settings.hw_decode;
            let player = self.players.entry(id.clone()).or_insert_with(|| Player::new(Source::open(clip.kind, &clip.path, hw)));
            let info = self.info.entry(id.clone()).or_default();
            let mut rate = 1.0;
            if clip.sync_beats > 0.0 && self.bpm > 0.0 && info.duration > 0.0 && clip.kind == Kind::Video {
                rate = (info.duration * self.bpm / (60.0 * clip.sync_beats as f64)).clamp(0.25, 4.0);
            }
            let paused = self.paused.contains(id) && active.contains(id);
            let mut found = vec![];
            if let Some(f) = player.advance(if paused { 0.0 } else { dt * rate }, &mut found) {
                let size = if f.rotation % 2 == 1 { (f.h, f.w) } else { (f.w, f.h) };
                self.dirty |= (info.w, info.h) != size;
                (info.w, info.h) = size;
                self.gpu.upload(id, &f);
            }
            events.extend(found.into_iter().map(|e| (id.clone(), e)));
        }
        for (id, event) in events {
            self.dirty = true;
            let info = self.info.get_mut(&id).unwrap();
            match event {
                Event::Duration(d) => info.duration = d,
                Event::Error(e) => {
                    let name = &wanted[&id].name;
                    self.hub.toast(&format!("{name}: {e}"), true);
                    info.error = Some(e);
                }
                Event::End if active.contains(&id) => self.clip_ended(&wanted[&id]),
                Event::End => {}
            }
        }
        // Autopilot erst umschalten, wenn der Nachfolger ein Bild hat.
        for (old, new) in self.pending.clone() {
            let scene = &self.show.p.scene;
            let target = scene.clip(&new).map(|c| (c.kind, c.column));
            let failed = target.is_none() || self.info.get(&new).is_some_and(|i| i.error.is_some());
            let ready = target.is_some_and(|t| t.0 == Kind::Generator) || self.gpu.has(&new);
            if failed || ready {
                self.pending.remove(&old);
            }
            if let (true, false, Some((_, column))) = (ready, failed, target) {
                self.show.advance(&old, Some(column));
                self.dirty = true;
            }
        }
    }

    fn clip_ended(&mut self, clip: &Clip) {
        let mut seed = [0u8; 4];
        let _ = getrandom::fill(&mut seed);
        // Einstellungen aus der Vorschau gelten auch für den laufenden Clip.
        let scene = &self.show.p.scene;
        let clip = scene.clip(&clip.id).unwrap_or(clip).clone();
        let next = scene.neighbour(&clip, u32::from_le_bytes(seed)).map(|c| c.id.clone());
        let hold = clip.play_mode == PlayMode::OnceHold || (next.is_some() && clip.play_mode == PlayMode::OnceClear);
        if hold {
            if let Some(p) = self.players.get_mut(&clip.id) {
                p.ended = true;
            }
        }
        match next {
            Some(id) => drop(self.pending.insert(clip.id, id)),
            None if clip.play_mode == PlayMode::OnceClear => self.show.advance(&clip.id, None),
            None => {}
        }
    }

    fn update_transition(&mut self, dt: f64) {
        // Automatische Übergänge warten kurz, bis alle Zielclips ein Bild haben.
        if self.show.animating && self.show.progress() == 0.0 {
            let ready = |c: &Clip| {
                c.kind == Kind::Generator
                    || self.gpu.has(&c.id)
                    || self.info.get(&c.id).is_some_and(|i| i.error.is_some())
            };
            let all = self.show.visible_scenes().iter().all(|s| s.active().all(|(_, c)| ready(c)));
            self.take_wait += dt;
            if !all && self.take_wait < 1.0 {
                return;
            }
        }
        self.take_wait = 0.0;
        let before = self.show.animating;
        self.show.tick(dt as f32);
        if before && !self.show.animating {
            self.dirty = true;
            self.save_at.get_or_insert(self.now + 1.0);
        }
        let (a, b) = self.show.output();
        let mut ids = self.active_ids(a);
        ids.extend(b.map(|b| self.active_ids(b.0)).unwrap_or_default());
        if ids != self.program_ids {
            (self.program_ids, self.dirty) = (ids, true);
        }
    }

    fn render(&mut self) {
        let mut shots = vec![];
        if self.now - self.last_stream >= STREAM_INTERVAL {
            self.last_stream = self.now;
            shots.extend([Shot::Preview, Shot::Program, Shot::Remote].into_iter().filter(|s| self.hub.watched(s)));
        }
        // Vorschaubilder: erstes Bild sofort, nach einer Sekunde ein aussagekräftigeres.
        for c in &self.show.p.scene.clips {
            let Some(info) = self.info.get_mut(&c.id) else { continue };
            let pos = self.players.get(&c.id).filter(|p| p.ready).map(|p| p.pos);
            let due = match (c.kind, info.shots) {
                (Kind::Generator, 0) => Some(2),
                (Kind::Image, 0) if pos.is_some() => Some(2),
                (_, 0) if pos.is_some() => Some(1),
                (_, 1) if pos.is_some_and(|p| p >= 1.0 || (info.duration > 0.0 && p >= info.duration * 0.5)) => Some(2),
                _ => None,
            };
            if let Some(n) = due.filter(|_| c.kind == Kind::Generator || self.gpu.has(&c.id)) {
                info.shots = n;
                shots.push(Shot::Thumb(c.id.clone()));
                break; // eins pro Bild genügt
            }
        }
        let failed = self.gpu.render(Request {
            show: &self.show,
            levels: &self.analyser.levels,
            time: (self.now % 36_000.0) as f32,
            beat: (self.beat.rem_euclid(4096.0)) as f32,
            flash: self.flash(),
            quality: self.show.p.settings.quality,
            shots,
        });
        for (monitor, e) in failed {
            let _ = self.ui.send_event(UiEvent::Close(monitor));
            self.hub.toast(&format!("Ausgabe beendet: {e}"), true);
        }
    }

    fn publish(&mut self) {
        if std::mem::take(&mut self.dirty) {
            let p = &self.show.p;
            let state = json!({
                "t": "state",
                "version": env!("CARGO_PKG_VERSION"),
                "gpu": self.gpu.name,
                "columns": p.columns,
                "scene": p.scene,
                "live": p.live,
                "transition": p.transition,
                "settings": p.settings,
                "selected": p.selected,
                "scenes": p.scenes.keys().collect::<Vec<_>>(),
                "changed": p.scene != p.program,
                "program": self.program_ids,
                "paused": self.paused,
                "info": self.info,
                "devices": self.devices,
                "monitors": self.monitors,
                "outputs": self.gpu.outputs().collect::<Vec<_>>(),
                "lan": self.lan,
                "mic": self.mic_on,
                "midi": self.midi_on,
                "learn": self.learn,
                "link": self.link.enabled(),
            });
            self.hub.publish_state(state.to_string());
        }
        if self.now - self.last_tick > 0.05 {
            self.last_tick = self.now;
            let positions: HashMap<&String, f64> = self
                .players
                .iter()
                .filter_map(|(id, p)| {
                    let d = self.info.get(id)?.duration;
                    (d > 0.0).then(|| (id, ((p.pos - p.pass_start) / d).clamp(0.0, 1.0)))
                })
                .collect();
            let tick = json!({
                "t": "tick",
                "level": self.analyser.levels.level,
                "bpm": self.bpm,
                "beat": self.beat,
                "locked": self.link.enabled() || self.analyser.beat.confidence >= 0.55,
                "peers": self.link.peers(),
                "tbar": self.show.tbar(),
                "progress": self.show.progress(),
                "animating": self.show.animating,
                "fps": self.fps,
                "pos": positions,
            });
            self.hub.publish_tick(tick.to_string());
        }
        if self.save_at.is_some_and(|t| self.now >= t) {
            self.save_at = None;
            let (project, dir, hub) = (self.show.p.clone(), self.dir.clone(), self.hub.clone());
            std::thread::spawn(move || {
                if let Err(e) = write_project(&dir, &project) {
                    hub.toast(&format!("Projekt konnte nicht gespeichert werden: {e}"), true);
                }
            });
            *self.hub.project.lock().unwrap() = serde_json::to_string_pretty(&self.show.p).unwrap_or_default();
        }
    }

    fn save(&self) {
        if let Err(e) = write_project(&self.dir, &self.show.p) {
            eprintln!("Speichern fehlgeschlagen: {e}");
        }
    }
}

/// Erst vollständig schreiben, dann ersetzen – ein Absturz lässt das alte Projekt heil.
fn write_project(dir: &Path, p: &Project) -> std::io::Result<()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = dir.join("project.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(p)?)?;
    std::fs::rename(tmp, dir.join("project.json"))
}

fn encode_pictures(rx: Receiver<Picture>, hub: Arc<Hub>, tx: Sender<Cmd>) {
    for p in rx {
        let quality = if p.shot == Shot::Remote { 88 } else { 80 };
        let mut jpeg = Vec::with_capacity(128 * 1024);
        let mut enc = jpeg_encoder::Encoder::new(&mut jpeg, quality);
        enc.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
        if enc.encode(&p.rgba, p.w as u16, p.h as u16, jpeg_encoder::ColorType::Rgba).is_err() {
            continue;
        }
        if let Shot::Thumb(id) = p.shot {
            hub.thumbs.lock().unwrap().insert(id.clone(), jpeg);
            let _ = tx.send(Cmd::ThumbReady(id));
        } else {
            hub.publish_frame(&p.shot, jpeg);
        }
    }
}

/// Bildschirmschoner und Energiesparen unterdrücken, solange eine Ausgabe läuft.
fn keep_awake(on: bool) {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Power::*;
        let flags = if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
        SetThreadExecutionState(flags);
    }
    #[cfg(not(windows))]
    let _ = on;
}
