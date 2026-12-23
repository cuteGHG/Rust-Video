//! Medienquellen: jeder laufende Clip hat einen eigenen Decoder-Thread mit kleinem Vorlauf.

use crate::state::Kind;
use image::{AnimationDecoder, DynamicImage, ImageDecoder};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;

/// Fertig dekodierte Bilder im Vorlauf je Clip.
const QUEUE: usize = 3;
/// Größte Kantenlänge für Standbilder (darüber wird verkleinert).
const MAX_IMAGE: u32 = 4096;

pub enum Pixels {
    /// Y-Ebene, danach verschachtelte UV-Ebene (halbe Auflösung).
    Nv12(Vec<u8>),
    Rgba(Vec<u8>),
}

pub struct Frame {
    pub pts: f64,
    pub duration: f64,
    pub w: u32,
    pub h: u32,
    pub px: Pixels,
    pub bt601: bool,
    pub full_range: bool,
    /// Drehung im Uhrzeigersinn in Vierteldrehungen.
    pub rotation: u32,
}

pub trait Decoder {
    /// Nächstes Bild oder `None` am Ende.
    fn next(&mut self) -> Result<Option<Frame>, String>;
    fn rewind(&mut self) -> Result<(), String>;
    /// Länge in Sekunden, falls bekannt.
    fn duration(&self) -> f64 {
        0.0
    }
}

pub enum Msg {
    Info { duration: f64 },
    Frame(Frame),
    /// Ein Durchlauf ist zu Ende; danach folgen (mit fortlaufender Zeit) Bilder des nächsten.
    End,
    Error(String),
}

pub struct Source {
    rx: Receiver<(u32, Msg)>,
    generation: Arc<AtomicU32>,
}

impl Source {
    pub fn open(kind: Kind, path: &str, hardware: bool) -> Self {
        let (tx, rx) = sync_channel(QUEUE);
        let generation = Arc::new(AtomicU32::new(0));
        let (path, wanted) = (path.to_string(), generation.clone());
        std::thread::Builder::new()
            .name("decoder".into())
            .spawn(move || {
                if let Err(e) = decode(kind, &path, hardware, &tx, &wanted) {
                    let _ = tx.send((wanted.load(Relaxed), Msg::Error(e)));
                }
            })
            .expect("Decoder-Thread");
        Self { rx, generation }
    }

    pub fn restart(&self) {
        self.generation.fetch_add(1, Relaxed);
    }

    pub fn poll(&self) -> Option<Msg> {
        loop {
            let (generation, msg) = self.rx.try_recv().ok()?;
            if generation == self.generation.load(Relaxed) || matches!(msg, Msg::Info { .. } | Msg::Error(_)) {
                return Some(msg);
            }
        }
    }
}

fn decode(kind: Kind, path: &str, hw: bool, tx: &SyncSender<(u32, Msg)>, wanted: &AtomicU32) -> Result<(), String> {
    let (mut dec, mut frame) = open(kind, path, hw)?;
    let mut generation = wanted.load(Relaxed);
    if tx.send((generation, Msg::Info { duration: dec.duration() })).is_err() {
        return Ok(());
    }
    let (mut base, mut start, mut end, mut count) = (0.0, None, 0.0, 0u32);
    loop {
        if wanted.load(Relaxed) != generation {
            generation = wanted.load(Relaxed);
            if kind == Kind::Video {
                dec.rewind()?;
                frame = dec.next()?;
            }
            (base, start, end, count) = (0.0, None, 0.0, 0);
        }
        let msg = match frame.take() {
            Some(mut f) => {
                f.pts = base + f.pts - *start.get_or_insert(f.pts);
                end = f.pts + f.duration;
                count += 1;
                Msg::Frame(f)
            }
            None if count == 0 => return Err("Datei enthält kein lesbares Bild".into()),
            None if count == 1 && kind == Kind::Image => {
                // Standbild: nur noch warten, bis die Quelle geschlossen wird.
                while !matches!(tx.try_send((u32::MAX, Msg::End)), Err(TrySendError::Disconnected(_))) {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                return Ok(());
            }
            None => {
                (base, start, count) = (end, None, 0);
                dec.rewind()?;
                Msg::End
            }
        };
        if tx.send((generation, msg)).is_err() {
            return Ok(());
        }
        if wanted.load(Relaxed) == generation {
            frame = dec.next()?;
        }
    }
}

type Opened = (Box<dyn Decoder>, Option<Frame>);

fn open(kind: Kind, path: &str, hw: bool) -> Result<Opened, String> {
    if kind != Kind::Camera && !Path::new(path).is_file() {
        return Err("Datei nicht gefunden – bitte erneut importieren".into());
    }
    fn first(mut d: impl Decoder + 'static) -> Result<Opened, String> {
        match d.next()? {
            Some(f) => Ok((Box::new(d), Some(f))),
            None => Err("Datei enthält kein lesbares Bild".into()),
        }
    }
    match kind {
        Kind::Image => first(Still::open(path)?),
        #[cfg(windows)]
        Kind::Camera => first(crate::mf::Reader::camera(path)?),
        #[cfg(not(windows))]
        Kind::Camera => Err("Kameras werden nur unter Windows unterstützt".into()),
        _ => {
            #[cfg(windows)]
            for hardware in [true, false].into_iter().filter(|h| hw || !h) {
                match crate::mf::Reader::file(path, hardware).and_then(first) {
                    Ok(ok) => return Ok(ok),
                    Err(e) => eprintln!("Media Foundation ({hardware}): {path}: {e}"),
                }
            }
            let _ = hw;
            Ffmpeg::open(path).and_then(first).map_err(|e| {
                if cfg!(windows) && e == NO_FFMPEG {
                    "Codec nicht unterstützt. MP4 mit H.264 nutzen oder ffmpeg.exe neben VJ-Studio.exe legen.".into()
                } else {
                    e
                }
            })
        }
    }
}

// ---------- Bilder ----------

struct Still {
    path: PathBuf,
    frames: Box<dyn Iterator<Item = Result<Frame, String>>>,
}

impl Still {
    fn open(path: &str) -> Result<Self, String> {
        let mut s = Self { path: path.into(), frames: Box::new(std::iter::empty()) };
        s.rewind()?;
        Ok(s)
    }
}

fn rgba(img: image::RgbaImage, pts: f64, duration: f64) -> Frame {
    let (w, h) = img.dimensions();
    let px = Pixels::Rgba(img.into_raw());
    Frame { pts, duration, w, h, px, bt601: false, full_range: true, rotation: 0 }
}

impl Decoder for Still {
    fn next(&mut self) -> Result<Option<Frame>, String> {
        self.frames.next().transpose()
    }

    fn rewind(&mut self) -> Result<(), String> {
        let err = |e: image::ImageError| format!("Bild konnte nicht gelesen werden: {e}");
        let io = |e: std::io::Error| format!("Bild konnte nicht gelesen werden: {e}");
        let file = || File::open(&self.path).map(BufReader::new).map_err(io);
        let reader = image::ImageReader::new(file()?).with_guessed_format().map_err(io)?;
        let animated = match reader.format() {
            Some(image::ImageFormat::Gif) => {
                Some(image::codecs::gif::GifDecoder::new(file()?).map_err(err)?.into_frames())
            }
            Some(image::ImageFormat::WebP) => {
                let d = image::codecs::webp::WebPDecoder::new(file()?).map_err(err)?;
                d.has_animation().then(|| d.into_frames())
            }
            _ => None,
        };
        self.frames = if let Some(frames) = animated {
            let mut pts = 0.0;
            Box::new(frames.map(move |f| {
                let f = f.map_err(err)?;
                let (ms, div) = f.delay().numer_denom_ms();
                // Wie Browser: 0/10 ms gelten als 100 ms.
                let d = ms as f64 / div.max(1) as f64 / 1000.0;
                let d = if d < 0.011 { 0.1 } else { d };
                pts += d;
                Ok(rgba(f.into_buffer(), pts - d, d))
            }))
        } else {
            let mut d = reader.into_decoder().map_err(err)?;
            let orientation = d.orientation().map_err(err)?;
            let mut img = DynamicImage::from_decoder(d).map_err(err)?;
            img.apply_orientation(orientation);
            if img.width().max(img.height()) > MAX_IMAGE {
                img = img.resize(MAX_IMAGE, MAX_IMAGE, image::imageops::FilterType::Triangle);
            }
            Box::new(std::iter::once(Ok(rgba(img.into_rgba8(), 0.0, 1.0))))
        };
        Ok(())
    }
}

// ---------- ffmpeg (Linux und Rückfallebene unter Windows) ----------

const NO_FFMPEG: &str = "ffmpeg nicht gefunden";

struct Ffmpeg {
    path: String,
    child: Child,
    out: BufReader<ChildStdout>,
    w: usize,
    h: usize,
    frame: f64,
    index: u64,
    duration: f64,
}

fn ffmpeg() -> Command {
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let beside = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join(name))).filter(|p| p.is_file());
    #[allow(unused_mut)]
    let mut cmd = Command::new(beside.unwrap_or(name.into()));
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    cmd
}

impl Ffmpeg {
    fn open(path: &str) -> Result<Self, String> {
        let info = ffmpeg().args(["-hide_banner", "-nostdin", "-i"]).arg(path).output().map_err(|_| NO_FFMPEG)?;
        let info = String::from_utf8_lossy(&info.stderr);
        let duration = info
            .split("Duration: ")
            .nth(1)
            .and_then(|s| s.split(',').next())
            .and_then(|s| s.split(':').try_fold(0.0, |t, part| Some(t * 60.0 + part.trim().parse::<f64>().ok()?)))
            .unwrap_or(0.0);
        let (child, out, w, h, frame) = Self::spawn(path)?;
        Ok(Self { path: path.into(), child, out, w, h, frame, index: 0, duration })
    }

    fn spawn(path: &str) -> Result<(Child, BufReader<ChildStdout>, usize, usize, f64), String> {
        let mut child = ffmpeg()
            .args(["-v", "error", "-nostdin", "-i"])
            .arg(path)
            .args(["-an", "-sn", "-map", "0:v:0", "-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2:out_range=limited"])
            .args(["-pix_fmt", "yuv420p", "-f", "yuv4mpegpipe", "-"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| NO_FFMPEG)?;
        let mut out = BufReader::with_capacity(1 << 20, child.stdout.take().unwrap());
        let mut header = String::new();
        out.read_line(&mut header).map_err(|e| e.to_string())?;
        let field = |c: char| header.split_whitespace().skip(1).find_map(|f| f.strip_prefix(c));
        let size = |c| field(c).and_then(|v| v.parse::<usize>().ok());
        let (Some(w), Some(h)) = (size('W'), size('H')) else {
            let _ = child.wait();
            return Err("Video konnte nicht dekodiert werden".into());
        };
        let frame = field('F')
            .and_then(|f| f.split_once(':'))
            .and_then(|(n, d)| Some(d.parse::<f64>().ok()? / n.parse::<f64>().ok()?))
            .filter(|d| d.is_finite() && *d > 0.0)
            .unwrap_or(0.04);
        Ok((child, out, w, h, frame))
    }
}

impl Decoder for Ffmpeg {
    fn next(&mut self) -> Result<Option<Frame>, String> {
        let mut marker = Vec::new();
        if self.out.read_until(b'\n', &mut marker).map_err(|e| e.to_string())? == 0 {
            return Ok(None);
        }
        let (luma, chroma) = (self.w * self.h, self.w * self.h / 4);
        let mut px = vec![0; luma + 2 * chroma];
        let mut uv = vec![0; 2 * chroma];
        if self.out.read_exact(&mut px[..luma]).and_then(|_| self.out.read_exact(&mut uv)).is_err() {
            return Ok(None);
        }
        let (u, v) = uv.split_at(chroma);
        for ((out, u), v) in px[luma..].chunks_exact_mut(2).zip(u).zip(v) {
            out.copy_from_slice(&[*u, *v]);
        }
        self.index += 1;
        Ok(Some(Frame {
            pts: (self.index - 1) as f64 * self.frame,
            duration: self.frame,
            w: self.w as u32,
            h: self.h as u32,
            px: Pixels::Nv12(px),
            bt601: self.h < 720,
            full_range: false,
            rotation: 0, // dreht ffmpeg selbst
        }))
    }

    fn rewind(&mut self) -> Result<(), String> {
        let _ = self.child.kill();
        let _ = self.child.wait();
        (self.child, self.out, self.w, self.h, self.frame) = Self::spawn(&self.path)?;
        self.index = 0;
        Ok(())
    }

    fn duration(&self) -> f64 {
        self.duration
    }
}

impl Drop for Ffmpeg {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn fixture(name: &str) -> String {
        format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    fn collect(s: &Source, n: usize) -> Vec<Msg> {
        let (mut out, t) = (Vec::new(), Instant::now());
        while out.len() < n && t.elapsed() < Duration::from_secs(20) {
            match s.poll() {
                Some(Msg::Error(e)) => panic!("{e}"),
                Some(m) => out.push(m),
                None => std::thread::sleep(Duration::from_millis(2)),
            }
        }
        assert_eq!(out.len(), n, "Decoder liefert nicht genug Bilder");
        out
    }

    /// Mittlere Farbe eines Viertels (0..4, zeilenweise) nach Drehung.
    fn quadrant(f: &Frame, q: usize) -> [i32; 3] {
        let (w, h) = (f.w as usize, f.h as usize);
        let (mut u, mut v) = ([0.25, 0.75][q % 2], [0.25, 0.75][q / 2]);
        for _ in 0..f.rotation {
            (u, v) = (v, 1.0 - u);
        }
        let (x, y) = ((u * w as f64) as usize, (v * h as f64) as usize);
        match &f.px {
            Pixels::Rgba(p) => [0, 1, 2].map(|c| p[(y * w + x) * 4 + c] as i32),
            Pixels::Nv12(p) => {
                let uv = w * h + (y / 2) * w + (x / 2) * 2;
                let (l, cb, cr) = (p[y * w + x] as f64, p[uv] as f64 - 128.0, p[uv + 1] as f64 - 128.0);
                let l = 1.164 * (l - 16.0);
                [l + 1.596 * cr, l - 0.392 * cb - 0.813 * cr, l + 2.017 * cb].map(|c| c.clamp(0.0, 255.0) as i32)
            }
        }
    }

    /// Testbild: oben rot | grün, unten blau | weiß.
    fn assert_quadrants(f: &Frame) {
        for (q, want) in [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]].iter().enumerate() {
            let got = quadrant(f, q);
            assert!(got.iter().zip(want).all(|(a, b)| (a - b).abs() < 45), "Viertel {q}: {got:?} statt {want:?}");
        }
    }

    #[test]
    fn video_loops_gapless_and_restarts() {
        let s = Source::open(Kind::Video, &fixture("quad.mp4"), true);
        let msgs = collect(&s, 14); // Info + 10 Bilder + Ende + 2 Bilder
        assert!(matches!(msgs[0], Msg::Info { duration } if (duration - 1.0).abs() < 0.11));
        let frames: Vec<&Frame> = msgs.iter().filter_map(|m| if let Msg::Frame(f) = m { Some(f) } else { None }).collect();
        assert!(matches!(msgs[11], Msg::End));
        assert_eq!((frames.len(), frames[0].w, frames[0].h), (12, 320, 180));
        frames.iter().for_each(|f| assert_quadrants(f));
        for (i, f) in frames.iter().enumerate() {
            assert!((f.pts - i as f64 * 0.1).abs() < 0.03, "Bild {i} bei {}", f.pts);
        }
        s.restart();
        let Msg::Frame(f) = &collect(&s, 1)[0] else { panic!() };
        assert_eq!(f.pts, 0.0);
    }

    #[test]
    fn phone_rotation_is_respected() {
        let s = Source::open(Kind::Video, &fixture("rotated.mp4"), true);
        let msgs = collect(&s, 2);
        let Msg::Frame(f) = &msgs[1] else { panic!() };
        let upright = if f.rotation % 2 == 1 { (f.h, f.w) } else { (f.w, f.h) };
        assert_eq!(upright, (180, 320));
        assert_quadrants(f);
    }

    #[test]
    fn images_and_gifs() {
        let s = Source::open(Kind::Image, &fixture("quad.png"), true);
        let Msg::Frame(f) = &collect(&s, 2)[1] else { panic!() };
        assert_quadrants(f);
        std::thread::sleep(Duration::from_millis(150));
        assert!(s.poll().is_none(), "Standbild liefert genau ein Bild");

        let s = Source::open(Kind::Image, &fixture("two.gif"), true);
        let msgs = collect(&s, 5);
        assert!(matches!((&msgs[1], &msgs[2], &msgs[3], &msgs[4]), (Msg::Frame(_), Msg::Frame(_), Msg::End, Msg::Frame(f)) if f.pts > 0.0));
    }

    #[test]
    fn broken_and_missing_files_report_errors() {
        for (kind, name) in [(Kind::Video, "nix.mp4"), (Kind::Video, "broken.mp4"), (Kind::Image, "broken.mp4")] {
            let s = Source::open(kind, &fixture(name), true);
            let t = Instant::now();
            let e = loop {
                match s.poll() {
                    Some(Msg::Error(e)) => break e,
                    Some(_) => panic!("{name} sollte nicht dekodierbar sein"),
                    None => assert!(t.elapsed() < Duration::from_secs(20)),
                }
                std::thread::sleep(Duration::from_millis(2));
            };
            assert!(!e.is_empty());
        }
    }
}
