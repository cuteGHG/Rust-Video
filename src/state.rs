//! Datenmodell und reine Mixer-Logik (ohne GPU, Audio oder Netzwerk).

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const MAX_COLUMNS: usize = 16;
pub const SCENE_SLOTS: u8 = 8;

/// Kleine Auswahl-Enums; die Reihenfolge ist zugleich die ID im Shader.
macro_rules! choice {
    ($name:ident { $first:ident $(, $rest:ident)* }) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub enum $name { #[default] $first $(, $rest)* }
    };
}
choice!(Kind { Video, Image, Camera, Generator });
choice!(Generator { Plasma, Tunnel, Bars, Rings, Noise, Kaleido, Gradient, Strobe, Checker });
choice!(Palette { Rainbow, Fire, Ocean, Neon, Forest });
choice!(Blend { Normal, Add, Screen, Multiply, Overlay, Difference, Lighten, Darken, Subtract });
choice!(Filter { None, Cinema, Vivid, Mono, Noir, Dream, Warm, Cool, Invert });
choice!(VizStyle { Off, Bars, Mirror, Wave, Scope, Circle, Radial, Spectrum, Pulse });
choice!(TransitionStyle { Mix, Dip, Wipe, Push, Zoom });
choice!(PlayMode { Loop, OnceClear, OnceHold });
choice!(Autopilot { Off, Next, Previous, Random });
choice!(Deck { A, B });

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const FULL: Rect = Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };

    fn sanitize(&mut self) {
        self.w = self.w.clamp(0.05, 4.0);
        self.h = self.h.clamp(0.05, 4.0);
        self.x = self.x.clamp(0.05 - self.w, 0.95);
        self.y = self.y.clamp(0.05 - self.h, 0.95);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Clip {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// Dateipfad oder (bei Kameras) die Gerätekennung.
    pub path: String,
    pub generator: Generator,
    pub palette: Palette,
    pub layer: String,
    pub column: usize,
    pub rect: Rect,
    pub locked: bool,
    /// `None` = globaler Look.
    pub filter: Option<Filter>,
    pub sync_beats: f32,
    pub play_mode: PlayMode,
    pub autopilot: Autopilot,
}

impl Default for Clip {
    fn default() -> Self {
        Self {
            id: new_id(),
            name: String::new(),
            kind: Kind::Video,
            path: String::new(),
            generator: Generator::Plasma,
            palette: Palette::Rainbow,
            layer: String::new(),
            column: 0,
            rect: Rect::FULL,
            locked: false,
            filter: None,
            sync_beats: 0.0,
            play_mode: PlayMode::Loop,
            autopilot: Autopilot::Off,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Layer {
    pub id: String,
    /// Aktive Spalte; `None` = nichts gestartet.
    pub column: Option<usize>,
    pub visible: bool,
    pub solo: bool,
    pub audio_reactive: bool,
    pub opacity: f32,
    pub blend: Blend,
    pub deck: Deck,
}

impl Default for Layer {
    fn default() -> Self {
        Self {
            id: new_id(),
            column: None,
            visible: true,
            solo: false,
            audio_reactive: false,
            opacity: 1.0,
            blend: Blend::Normal,
            deck: Deck::A,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Viz {
    pub style: VizStyle,
    pub color_a: String,
    pub color_b: String,
    pub rect: Rect,
}

impl Default for Viz {
    fn default() -> Self {
        Self {
            style: VizStyle::Off,
            color_a: "#55e8d7".into(),
            color_b: "#bd70ff".into(),
            rect: Rect { x: 0.1, y: 0.68, w: 0.8, h: 0.25 },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Chroma {
    pub on: bool,
    pub color: String,
    pub tolerance: f32,
}

impl Default for Chroma {
    fn default() -> Self {
        Self { on: false, color: "#00ff00".into(), tolerance: 35.0 }
    }
}

/// Alles, was erst in der Vorschau landet und per Übergang live geht.
/// `layers[0]` liegt oben.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Scene {
    pub layers: Vec<Layer>,
    pub clips: Vec<Clip>,
    pub viz: Viz,
    pub chroma: Chroma,
    pub filter: Filter,
}

/// Performance-Regler, die sofort live wirken.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Live {
    pub crossfade: f32,
    pub strobe: bool,
    pub strobe_intensity: f32,
    pub strobe_rate: f32,
}

impl Default for Live {
    fn default() -> Self {
        Self { crossfade: 0.5, strobe: false, strobe_intensity: 0.42, strobe_rate: 4.0 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Transition {
    pub style: TransitionStyle,
    pub duration: f32,
}

impl Default for Transition {
    fn default() -> Self {
        Self { style: TransitionStyle::Mix, duration: 1.0 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MidiBinding {
    pub cc: bool,
    pub channel: u8,
    pub number: u8,
    pub port: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub quality: u32,
    pub fps: u32,
    pub hw_decode: bool,
    pub smoothing: f32,
    pub gain: f32,
    pub sensitivity: f32,
    /// Leer = Standardgerät.
    pub mic_device: String,
    /// Leer = alle Eingänge.
    pub midi_port: String,
    pub keybinds: BTreeMap<String, String>,
    pub midi: BTreeMap<String, MidiBinding>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quality: 1080,
            fps: 60,
            hw_decode: true,
            smoothing: 0.08,
            gain: 12.0,
            sensitivity: 2.0,
            mic_device: String::new(),
            midi_port: String::new(),
            keybinds: BTreeMap::new(),
            midi: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StoredScene {
    pub scene: Scene,
    pub live: Live,
    pub transition: Transition,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub version: u32,
    #[serde(default)]
    pub columns: usize,
    /// Vorschau (wird bearbeitet).
    pub scene: Scene,
    /// Was gerade auf der Ausgabe läuft.
    #[serde(default)]
    pub program: Scene,
    #[serde(default)]
    pub live: Live,
    #[serde(default)]
    pub transition: Transition,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub scenes: BTreeMap<u8, StoredScene>,
    #[serde(default)]
    pub selected: Option<String>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            version: 2,
            columns: 4,
            scene: Scene::default(),
            program: Scene::default(),
            live: Live::default(),
            transition: Transition::default(),
            settings: Settings::default(),
            scenes: BTreeMap::new(),
            selected: None,
        }
    }
}

/// Befehle der Oberfläche. Varianten mit `skip` sind nur intern erreichbar.
#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum Cmd {
    Set { on: String, #[serde(default)] id: String, k: String, v: Value },
    Select { id: String },
    Launch { layer: String, column: usize },
    LaunchColumn { column: usize },
    Place { clip: String, layer: Option<String>, column: usize },
    AddLayer,
    RemoveLayer { id: String },
    MoveLayer { id: String, delta: i32 },
    AddColumn,
    RemoveClip { id: String },
    AddGenerator { generator: Generator, palette: Palette },
    AddCamera { id: String, name: String },
    Take,
    Scrub { v: f32 },
    ResetTransition,
    PlayPause { id: Option<String> },
    PlayAll { on: bool },
    SaveScene { slot: u8 },
    RecallScene { slot: u8 },
    Action { id: String },
    Tap,
    Mic { on: bool },
    Midi { on: bool },
    MidiLearn { id: Option<String> },
    MidiClear { id: String },
    Link { on: bool },
    Lan { on: bool },
    OpenOutput { monitor: String },
    CloseOutput { monitor: String },
    Dialog,
    RefreshDevices,
    #[serde(skip)]
    #[cfg_attr(not(windows), allow(dead_code))] // Dateidialog und Ablegen im App-Fenster
    AddFiles(Vec<PathBuf>),
    /// Weitere Datei desselben Uploads: kommt neben die vorige statt auf eine neue Ebene.
    AddUpload { file: PathBuf, more: bool },
    #[serde(skip)]
    ImportProject(Box<Project>),
    #[serde(skip)]
    MidiData { port: String, data: [u8; 3] },
    #[serde(skip)]
    Devices(crate::engine::Devices),
    #[serde(skip)]
    MicReady(Result<crate::audio::Mic, String>),
    #[serde(skip)]
    MidiReady(Result<Vec<midir::MidiInputConnection<()>>, String>),
    #[serde(skip)]
    ThumbReady(String),
    #[serde(skip)]
    Monitors(Vec<crate::engine::Monitor>),
    #[serde(skip)]
    OutputWindow { monitor: String, window: std::sync::Arc<winit::window::Window> },
    #[serde(skip)]
    OutputClosed { monitor: String },
    #[serde(skip)]
    Quit,
}

pub fn new_id() -> String {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("Zufallsquelle nicht verfügbar");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn media_kind(path: &Path) -> Option<Kind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" | "webm" | "mov" | "ogv" | "ogg" | "mkv" | "avi" | "wmv" => Some(Kind::Video),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" => Some(Kind::Image),
        _ => None,
    }
}

impl Scene {
    pub fn clip(&self, id: &str) -> Option<&Clip> {
        self.clips.iter().find(|c| c.id == id)
    }

    fn at(&self, layer: &str, column: usize) -> Option<&Clip> {
        self.clips.iter().find(|c| c.layer == layer && c.column == column)
    }

    fn layer_mut(&mut self, id: &str) -> Option<&mut Layer> {
        self.layers.iter_mut().find(|l| l.id == id)
    }

    /// Laufende Clips von unten nach oben.
    pub fn active(&self) -> impl Iterator<Item = (&Layer, &Clip)> {
        let solo = self.layers.iter().any(|l| l.solo);
        self.layers
            .iter()
            .rev()
            .filter(move |l| l.visible && (!solo || l.solo))
            .filter_map(|l| Some((l, self.at(&l.id, l.column?)?)))
    }

    fn free_column(&self, layer: &str) -> usize {
        (0..).find(|c| self.at(layer, *c).is_none()).unwrap()
    }

    fn remove_clip(&mut self, id: &str) {
        self.clips.retain(|c| c.id != id);
    }

    /// Verschiebt einen Clip; ein belegter Slot wird getauscht.
    fn place(&mut self, id: &str, layer: &str, column: usize) {
        let Some(old) = self.clip(id).map(|c| (c.layer.clone(), c.column)) else { return };
        for c in &mut self.clips {
            if c.id == id {
                (c.layer, c.column) = (layer.to_string(), column);
            } else if c.layer == layer && c.column == column {
                (c.layer, c.column) = old.clone();
            }
        }
    }

    /// Nächster Clip derselben Ebene für den Autopiloten.
    pub fn neighbour(&self, clip: &Clip, random: u32) -> Option<&Clip> {
        let mut row: Vec<&Clip> = self.clips.iter().filter(|c| c.layer == clip.layer).collect();
        row.sort_by_key(|c| c.column);
        let (n, i) = (row.len(), row.iter().position(|c| c.id == clip.id)?);
        if n < 2 {
            return None;
        }
        let step = match clip.autopilot {
            Autopilot::Off => return None,
            Autopilot::Next => 1,
            Autopilot::Previous => n - 1,
            Autopilot::Random => 1 + random as usize % (n - 1),
        };
        Some(row[(i + step) % n])
    }

    fn sanitize(&mut self) {
        for l in &mut self.layers {
            l.opacity = l.opacity.clamp(0.0, 1.0);
        }
        for c in &mut self.clips {
            c.rect.sanitize();
            c.sync_beats = c.sync_beats.clamp(0.0, 64.0);
            c.column = c.column.min(MAX_COLUMNS - 1);
        }
        self.viz.rect.sanitize();
        self.chroma.tolerance = self.chroma.tolerance.clamp(1.0, 200.0);
    }
}

/// Setzt ein einzelnes Feld über seinen JSON-Namen; serde prüft den Typ.
fn patch<T: Serialize + DeserializeOwned>(obj: &mut T, k: &str, v: Value) -> Result<(), String> {
    let mut json = serde_json::to_value(&*obj).map_err(|e| e.to_string())?;
    *json.get_mut(k).ok_or_else(|| format!("Unbekanntes Feld „{k}“"))? = v;
    *obj = serde_json::from_value(json).map_err(|e| format!("Ungültiger Wert für „{k}“: {e}"))?;
    Ok(())
}

/// Projekt plus laufender Übergang.
///
/// Der Übergangsregler verhält sich wie ein T-Bar: `v` ist die Reglerstellung,
/// `rest` das Ende, an dem der aktuelle Übergang begonnen hat.
#[derive(Default)]
pub struct Show {
    pub p: Project,
    from: Scene,
    /// Eingefrorenes Ziel während eines automatischen Übergangs, sonst die Vorschau.
    target: Option<Scene>,
    v: f32,
    rest: f32,
    pub animating: bool,
}

impl Show {
    pub fn new(mut p: Project) -> Self {
        p.version = 2;
        p.columns = p.columns.clamp(1, MAX_COLUMNS);
        let mut s = Self { from: p.program.clone(), p, ..Default::default() };
        s.sanitize();
        s
    }

    fn sanitize(&mut self) {
        self.p.scene.sanitize();
        self.p.program.sanitize();
        let l = &mut self.p.live;
        l.crossfade = l.crossfade.clamp(0.0, 1.0);
        l.strobe_intensity = l.strobe_intensity.clamp(0.0, 0.96);
        // Obergrenze 8 Hz wie im Web-Mixer (Schutz vor extremem Flackern).
        l.strobe_rate = l.strobe_rate.clamp(1.0, 8.0);
        self.p.transition.duration = self.p.transition.duration.clamp(0.05, 20.0);
        let s = &mut self.p.settings;
        s.quality = s.quality.clamp(360, 2160);
        s.fps = s.fps.clamp(10, 240);
        s.smoothing = s.smoothing.clamp(0.0, 0.95);
        s.gain = s.gain.clamp(1.0, 30.0);
        s.sensitivity = s.sensitivity.clamp(0.8, 4.0);
    }

    pub fn progress(&self) -> f32 {
        (self.v - self.rest).abs()
    }

    pub fn tbar(&self) -> f32 {
        self.v
    }

    /// Szenen für die Ausgabe: entweder eine oder zwei plus Mischposition.
    pub fn output(&self) -> (&Scene, Option<(&Scene, f32)>) {
        let p = self.progress();
        if p <= 0.0 || p >= 1.0 {
            (&self.p.program, None)
        } else {
            (&self.from, Some((self.target.as_ref().unwrap_or(&self.p.scene), p)))
        }
    }

    /// Clips, die gerade irgendwo sichtbar sind oder gleich gebraucht werden.
    pub fn visible_scenes(&self) -> Vec<&Scene> {
        let (a, b) = self.output();
        let mut v = vec![&self.p.scene, a];
        v.extend(b.map(|b| b.0));
        v.extend(self.target.as_ref());
        v
    }

    fn all_scenes(&mut self) -> impl Iterator<Item = &mut Scene> {
        [&mut self.p.scene, &mut self.p.program, &mut self.from].into_iter().chain(self.target.as_mut())
    }

    /// Beginnt einen neuen Übergang, falls der letzte abgeschlossen ist.
    fn rearm(&mut self) {
        if self.progress() >= 1.0 {
            self.rest = self.v;
            self.from = self.p.program.clone();
        }
    }

    pub fn take(&mut self) {
        if !self.animating {
            self.rearm();
            self.target = Some(self.p.scene.clone());
            self.animating = true;
        }
    }

    pub fn scrub(&mut self, v: f32) {
        self.animating = false;
        self.target = None;
        // Ohne neue Änderungen fährt der Regler zum vorherigen Bild zurück.
        if self.p.scene != self.p.program {
            self.rearm();
        }
        self.v = v.clamp(0.0, 1.0);
        self.settle();
    }

    pub fn reset_transition(&mut self) {
        if self.progress() < 1.0 {
            self.p.program = self.from.clone();
        }
        (self.animating, self.target) = (false, None);
        (self.v, self.rest) = (0.0, 0.0);
        self.from = self.p.program.clone();
    }

    fn settle(&mut self) {
        if self.progress() >= 1.0 {
            self.p.program = self.target.take().unwrap_or_else(|| self.p.scene.clone());
            self.animating = false;
        } else if self.progress() <= 0.0 {
            self.p.program = self.from.clone();
        }
    }

    pub fn tick(&mut self, dt: f32) {
        if self.animating {
            let goal = 1.0 - self.rest;
            let step = dt / self.p.transition.duration;
            self.v = if goal > self.v { (self.v + step).min(goal) } else { (self.v - step).max(goal) };
            self.settle();
        }
    }

    /// Wendet reine Zustandsbefehle an. `Ok(false)` = Befehl gehört der Engine.
    pub fn apply(&mut self, cmd: &Cmd) -> Result<bool, String> {
        let unlocked = |s: &Scene, id: &str| match s.clip(id) {
            None => Err("Clip nicht gefunden".to_string()),
            Some(c) if c.locked => Err(format!("{} ist fixiert und kann nicht verschoben werden.", c.name)),
            Some(_) => Ok(()),
        };
        let scene = &mut self.p.scene;
        match cmd {
            Cmd::Set { on, id, k, v } => {
                let (k, v) = (k.as_str(), v.clone());
                match on.as_str() {
                    "clip" => {
                        const KEYS: [&str; 8] =
                            ["name", "rect", "locked", "filter", "syncBeats", "playMode", "autopilot", "palette"];
                        if !KEYS.contains(&k) {
                            return Err(format!("Feld „{k}“ ist nicht änderbar"));
                        }
                        let c = scene.clips.iter_mut().find(|c| c.id == *id).ok_or("Clip nicht gefunden")?;
                        if c.locked && k == "rect" {
                            return Err(format!("{} ist fixiert.", c.name));
                        }
                        patch(c, k, v)?;
                    }
                    "layer" => {
                        if matches!(k, "id" | "column") {
                            return Err(format!("Feld „{k}“ ist nicht änderbar"));
                        }
                        patch(scene.layer_mut(id).ok_or("Ebene nicht gefunden")?, k, v)?;
                    }
                    "scene" if k == "filter" => patch(scene, k, v)?,
                    "viz" => patch(&mut scene.viz, k, v)?,
                    "chroma" => patch(&mut scene.chroma, k, v)?,
                    "live" => patch(&mut self.p.live, k, v)?,
                    "transition" => patch(&mut self.p.transition, k, v)?,
                    "settings" => patch(&mut self.p.settings, k, v)?,
                    _ => return Err(format!("Unbekanntes Ziel „{on}“")),
                }
                self.sanitize();
            }
            Cmd::Select { id } => {
                if scene.clip(id).is_some() {
                    self.p.selected = Some(id.clone());
                }
            }
            Cmd::Launch { layer, column } => {
                let clip = scene.at(layer, *column).map(|c| c.id.clone());
                let l = scene.layer_mut(layer).ok_or("Ebene nicht gefunden")?;
                l.column = clip.as_ref().map(|_| *column);
                if clip.is_some() {
                    l.visible = true;
                    self.p.selected = clip;
                }
            }
            Cmd::LaunchColumn { column } => {
                for i in 0..scene.layers.len() {
                    let filled = scene.at(&scene.layers[i].id, *column).is_some();
                    scene.layers[i].column = filled.then_some(*column);
                }
            }
            Cmd::Place { clip, layer, column } => {
                unlocked(scene, clip)?;
                let column = (*column).min(MAX_COLUMNS - 1);
                let layer = match layer {
                    Some(id) => scene.layer_mut(id).ok_or("Ebene nicht gefunden")?.id.clone(),
                    None => {
                        scene.layers.insert(0, Layer::default());
                        scene.layers[0].id.clone()
                    }
                };
                if let Some(other) = scene.at(&layer, column).filter(|c| c.id != *clip).map(|c| c.id.clone()) {
                    unlocked(scene, &other)?;
                }
                scene.place(clip, &layer, column);
                scene.layer_mut(&layer).unwrap().column = Some(column);
                self.p.selected = Some(clip.clone());
            }
            Cmd::AddLayer => scene.layers.insert(0, Layer::default()),
            Cmd::RemoveLayer { id } => {
                if scene.clips.iter().any(|c| c.layer == *id) {
                    return Err("Nur leere Ebenen können entfernt werden.".into());
                }
                scene.layers.retain(|l| l.id != *id);
            }
            Cmd::MoveLayer { id, delta } => {
                let i = scene.layers.iter().position(|l| l.id == *id).ok_or("Ebene nicht gefunden")?;
                let to = i as i64 + *delta as i64;
                if (0..scene.layers.len() as i64).contains(&to) {
                    let l = scene.layers.remove(i);
                    scene.layers.insert(to as usize, l);
                }
            }
            Cmd::AddColumn => self.p.columns = (self.p.columns + 1).min(MAX_COLUMNS),
            Cmd::RemoveClip { id } => {
                for s in self.all_scenes() {
                    s.remove_clip(id);
                }
                if self.p.selected.as_ref() == Some(id) {
                    self.p.selected = None;
                }
            }
            Cmd::AddGenerator { generator, palette } => {
                let name = match generator {
                    Generator::Plasma => "Plasma",
                    Generator::Tunnel => "Tunnel",
                    Generator::Bars => "Beat Bars",
                    Generator::Rings => "Rings",
                    Generator::Noise => "Noise",
                    Generator::Kaleido => "Kaleidoscope",
                    Generator::Gradient => "Gradient",
                    Generator::Strobe => "Strobe",
                    Generator::Checker => "Checker",
                };
                let clip = Clip {
                    name: name.into(),
                    kind: Kind::Generator,
                    generator: *generator,
                    palette: *palette,
                    ..Default::default()
                };
                // Generatoren sammeln sich nebeneinander in einer Ebene, statt sich zu stapeln.
                let scene = &self.p.scene;
                let own = scene.layers.iter().position(|l| {
                    let mut row = scene.clips.iter().filter(|c| c.layer == l.id).peekable();
                    row.peek().is_some() && row.all(|c| c.kind == Kind::Generator)
                });
                match own.and_then(|i| self.append(i, clip.clone())) {
                    Some(column) => self.p.scene.layers[own.unwrap()].column = Some(column),
                    None => self.add_clips(vec![clip]),
                }
            }
            Cmd::AddCamera { id, name } => self.add_clips(vec![Clip {
                name: name.clone(),
                kind: Kind::Camera,
                path: id.clone(),
                ..Default::default()
            }]),
            Cmd::Take => self.take(),
            Cmd::Scrub { v } => self.scrub(*v),
            Cmd::ResetTransition => self.reset_transition(),
            Cmd::SaveScene { slot } if (1..=SCENE_SLOTS).contains(slot) => {
                let stored = StoredScene {
                    scene: self.p.scene.clone(),
                    live: self.p.live.clone(),
                    transition: self.p.transition.clone(),
                };
                self.p.scenes.insert(*slot, stored);
            }
            Cmd::RecallScene { slot } => self.recall(*slot)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Neue Clips kommen gemeinsam in eine neue oberste Ebene, je Clip eine Spalte.
    /// Legt einen Clip auf den nächsten freien Platz am Ende der Ebene, falls dort noch einer ist.
    pub fn append(&mut self, layer: usize, mut clip: Clip) -> Option<usize> {
        let id = &self.p.scene.layers.get(layer)?.id;
        let column = self.p.scene.clips.iter().filter(|c| c.layer == *id).map(|c| c.column + 1).max().unwrap_or(0);
        if column >= MAX_COLUMNS {
            return None;
        }
        (clip.layer, clip.column) = (id.clone(), column);
        self.p.columns = self.p.columns.max(column + 1);
        self.p.selected = Some(clip.id.clone());
        self.p.scene.clips.push(clip);
        Some(column)
    }

    pub fn add_clips(&mut self, clips: Vec<Clip>) {
        let mut clips = clips.into_iter().peekable();
        while clips.peek().is_some() {
            let layer = Layer { column: Some(0), ..Default::default() };
            for (i, mut c) in clips.by_ref().take(MAX_COLUMNS).enumerate() {
                (c.layer, c.column) = (layer.id.clone(), i);
                self.p.columns = self.p.columns.max(i + 1);
                self.p.selected = Some(c.id.clone());
                self.p.scene.clips.push(c);
            }
            self.p.scene.layers.insert(0, layer);
        }
        if let Some(first) = self.p.scene.layers.first() {
            self.p.selected = self.p.scene.at(&first.id, 0).map(|c| c.id.clone());
        }
    }

    pub fn relink(&mut self, id: &str, path: &str) {
        for s in self.all_scenes() {
            for c in s.clips.iter_mut().filter(|c| c.id == id) {
                c.path = path.into();
            }
        }
    }

    /// Startet in einer Ebene einen anderen Clip – überall dort, wo `old` läuft.
    pub fn advance(&mut self, old: &str, new: Option<usize>) {
        for s in self.all_scenes() {
            let Some((layer, col)) = s.clip(old).map(|c| (c.layer.clone(), c.column)) else { continue };
            if let Some(l) = s.layer_mut(&layer).filter(|l| l.column == Some(col)) {
                l.column = new;
            }
        }
    }

    fn recall(&mut self, slot: u8) -> Result<(), String> {
        let stored = self.p.scenes.get(&slot).cloned().ok_or(format!("Szene {slot} ist noch leer."))?;
        let current = std::mem::replace(&mut self.p.scene, stored.scene);
        // Inzwischen gelöschte Clips weglassen, seither importierte behalten.
        self.p.scene.clips.retain(|c| current.clip(&c.id).is_some());
        for mut c in current.clips {
            if let Some(mine) = self.p.scene.clips.iter_mut().find(|x| x.id == c.id) {
                (mine.path, mine.name) = (c.path, c.name);
                continue;
            }
            if self.p.scene.layers.iter().all(|l| l.id != c.layer) {
                let old = current.layers.iter().find(|l| l.id == c.layer).cloned().unwrap_or_default();
                self.p.scene.layers.push(Layer { column: None, ..old });
            } else if self.p.scene.at(&c.layer, c.column).is_some() {
                c.column = self.p.scene.free_column(&c.layer);
                self.p.columns = self.p.columns.max(c.column + 1).min(MAX_COLUMNS);
            }
            self.p.scene.clips.push(c);
        }
        self.p.live = stored.live;
        self.p.transition = stored.transition;
        self.sanitize();
        (self.animating, self.target) = (false, None);
        self.take();
        Ok(())
    }

    /// Nächste/vorherige belegte Szene relativ zur aktuellen Vorschau.
    pub fn neighbour_scene(&self, step: i32) -> Option<u8> {
        let slots: Vec<u8> = self.p.scenes.keys().copied().collect();
        let columns = |s: &Scene| s.layers.iter().map(|l| (l.id.clone(), l.column)).collect::<Vec<_>>();
        let here = columns(&self.p.scene);
        let i = slots.iter().position(|s| columns(&self.p.scenes[s].scene) == here);
        let n = slots.len() as i32;
        let next = match i {
            Some(i) => i as i32 + step,
            None if step > 0 => 0,
            None => n - 1,
        };
        (n > 0).then(|| slots[next.rem_euclid(n) as usize])
    }
}

/// Deckkraft einer Ebene durch den Crossfader: in der Mitte sind beide Decks voll da.
pub fn deck_gain(deck: Deck, crossfade: f32) -> f32 {
    let x = match deck {
        Deck::A => 1.0 - crossfade,
        Deck::B => crossfade,
    };
    let x = (x * 2.0).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn show(n: usize) -> Show {
        let mut s = Show::new(Project::default());
        s.add_clips((0..n).map(|i| Clip { name: format!("c{i}"), ..Default::default() }).collect());
        s
    }
    fn names(s: &Scene) -> Vec<String> {
        s.active().map(|(_, c)| c.name.clone()).collect()
    }
    fn launch(s: &mut Show, column: usize) {
        let layer = s.p.scene.layers[0].id.clone();
        s.apply(&Cmd::Launch { layer, column }).unwrap();
    }

    #[test]
    fn preview_goes_live_only_through_a_take() {
        let mut s = show(2);
        assert_eq!(names(&s.p.scene), ["c0"]);
        assert!(names(s.output().0).is_empty());
        s.take();
        s.tick(0.5);
        assert!(s.output().1.is_some());
        launch(&mut s, 1); // Änderungen während des Übergangs bleiben in der Vorschau
        s.tick(0.6);
        assert!(s.output().1.is_none());
        assert_eq!(names(s.output().0), ["c0"]);
        assert_eq!(names(&s.p.scene), ["c1"]);
    }

    #[test]
    fn tbar_is_reversible_and_rearms_after_edits() {
        let mut s = show(2);
        s.scrub(1.0);
        assert_eq!(names(s.output().0), ["c0"]);
        s.scrub(0.0); // nichts geändert: zurück zum alten Bild
        assert!(names(s.output().0).is_empty());
        s.scrub(1.0);
        launch(&mut s, 1);
        s.scrub(0.9); // geändert: neuer Übergang ohne Sprung
        assert!((s.progress() - 0.1).abs() < 1e-5);
        assert_eq!(names(s.output().0), ["c0"]);
        s.scrub(0.0);
        assert_eq!(names(s.output().0), ["c1"]);
        s.take(); // Take aus der unteren Stellung
        s.tick(5.0);
        assert_eq!(s.tbar(), 1.0);
    }

    #[test]
    fn place_swaps_and_respects_locks() {
        let mut s = show(2);
        let (a, b) = (s.p.scene.clips[0].id.clone(), s.p.scene.clips[1].id.clone());
        let layer = s.p.scene.layers[0].id.clone();
        s.apply(&Cmd::Place { clip: a.clone(), layer: Some(layer.clone()), column: 1 }).unwrap();
        assert_eq!((s.p.scene.clip(&a).unwrap().column, s.p.scene.clip(&b).unwrap().column), (1, 0));
        s.apply(&Cmd::Set { on: "clip".into(), id: b, k: "locked".into(), v: json!(true) }).unwrap();
        assert!(s.apply(&Cmd::Place { clip: a, layer: Some(layer), column: 0 }).is_err());
    }

    #[test]
    fn set_validates_type_range_and_protected_fields() {
        let mut s = show(1);
        let id = s.p.scene.clips[0].id.clone();
        let mut set = |on: &str, k: &str, v| {
            s.apply(&Cmd::Set { on: on.into(), id: id.clone(), k: k.into(), v })
        };
        assert!(set("clip", "path", json!("C:/geheim")).is_err());
        assert!(set("clip", "nope", json!(1)).is_err());
        assert!(set("live", "strobeRate", json!("schnell")).is_err());
        set("live", "strobeRate", json!(500)).unwrap();
        set("clip", "rect", json!({"x": 9, "y": 0, "w": 99, "h": 0})).unwrap();
        assert_eq!(s.p.live.strobe_rate, 8.0);
        assert_eq!(s.p.scene.clips[0].rect, Rect { x: 0.95, y: 0.0, w: 4.0, h: 0.05 });
    }

    #[test]
    fn recall_keeps_new_clips_and_drops_deleted_ones() {
        let mut s = show(2);
        s.apply(&Cmd::SaveScene { slot: 1 }).unwrap();
        let gone = s.p.scene.clips[1].id.clone();
        s.apply(&Cmd::RemoveClip { id: gone.clone() }).unwrap();
        s.add_clips(vec![Clip { name: "neu".into(), ..Default::default() }]);
        s.apply(&Cmd::RecallScene { slot: 1 }).unwrap();
        assert!(s.p.scene.clip(&gone).is_none());
        assert_eq!(names(&s.p.scene), ["c0"]);
        assert!(s.p.scene.clips.iter().any(|c| c.name == "neu"));
        assert!(s.p.scene.clips.iter().all(|c| s.p.scene.layers.iter().any(|l| l.id == c.layer)));
        assert!(s.apply(&Cmd::RecallScene { slot: 2 }).is_err());
    }

    #[test]
    fn autopilot_advances_everywhere_the_clip_runs() {
        let mut s = show(3);
        s.p.scene.clips[0].autopilot = Autopilot::Previous;
        s.take();
        s.tick(9.0);
        let c = s.p.scene.clips[0].clone();
        let next = s.p.scene.neighbour(&c, 0).unwrap().column;
        s.advance(&c.id, Some(next));
        assert_eq!((names(&s.p.scene), names(s.output().0)), (vec!["c2".into()], vec!["c2".into()]));
    }

    #[test]
    fn import_batches_wrap_into_layers_and_solo_filters() {
        let mut s = show(MAX_COLUMNS + 1);
        assert_eq!((s.p.scene.layers.len(), s.p.columns), (2, MAX_COLUMNS));
        assert_eq!(names(&s.p.scene), ["c0", "c16"]); // oben zuletzt gezeichnet
        s.p.scene.layers[1].solo = true;
        assert_eq!(names(&s.p.scene), ["c0"]);
    }

    #[test]
    fn generators_share_a_layer_until_it_is_full() {
        let mut s = show(1);
        for _ in 0..=MAX_COLUMNS {
            s.apply(&Cmd::AddGenerator { generator: Generator::Plasma, palette: Palette::Fire }).unwrap();
        }
        let l = &s.p.scene.layers;
        assert_eq!(l.iter().map(|l| l.column).collect::<Vec<_>>(), [Some(0), Some(MAX_COLUMNS - 1), Some(0)]);
    }

    #[test]
    fn crossfader_is_transparent_in_the_middle() {
        assert_eq!((deck_gain(Deck::A, 0.5), deck_gain(Deck::B, 0.5)), (1.0, 1.0));
        assert_eq!((deck_gain(Deck::A, 1.0), deck_gain(Deck::B, 0.0)), (0.0, 0.0));
    }
}
