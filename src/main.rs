#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! VJ Studio: Fensterverwaltung. Die Arbeit machen `engine` (Mixer) und `server` (Oberfläche).

mod audio;
mod engine;
mod gpu;
mod link;
mod media;
#[cfg(windows)]
mod mf;
mod midi;
mod server;
mod state;

use engine::Monitor;
use state::Cmd;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Fullscreen, Icon, Window, WindowId, WindowLevel};

pub enum UiEvent {
    /// Vollbild-Ausgabe auf diesem Bildschirm öffnen bzw. schließen.
    Open(String),
    Close(String),
    /// Beenden, z. B. weil die Engine nicht starten konnte.
    Exit,
}

struct App {
    tx: Sender<Cmd>,
    #[allow(dead_code)] // unter Linux öffnet man die Adresse selbst im Browser
    url: String,
    #[allow(dead_code)]
    dir: PathBuf,
    engine: Option<std::thread::JoinHandle<()>>,
    #[cfg(windows)]
    webview: Option<wry::WebView>,
    main: Option<Window>,
    outputs: HashMap<String, Arc<Window>>,
    monitors: Vec<Monitor>,
    next_scan: Instant,
}

fn icon() -> Option<Icon> {
    let img = image::load_from_memory(include_bytes!("../ui/icon.png")).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).ok()
}

impl App {
    /// Angeschlossene Bildschirme prüfen; Ausgaben auf abgezogenen Bildschirmen schließen.
    fn scan_monitors(&mut self, el: &ActiveEventLoop) {
        let primary = el.primary_monitor();
        let found: Vec<Monitor> = el
            .available_monitors()
            .enumerate()
            .map(|(i, m)| Monitor {
                id: m.name().unwrap_or_else(|| format!("Bildschirm {}", i + 1)),
                x: m.position().x,
                y: m.position().y,
                w: m.size().width,
                h: m.size().height,
                hz: m.refresh_rate_millihertz().unwrap_or(0).div_ceil(1000),
                primary: primary.as_ref() == Some(&m),
            })
            .collect();
        if found != self.monitors {
            let gone: Vec<String> =
                self.outputs.keys().filter(|id| !found.iter().any(|m| m.id == **id)).cloned().collect();
            gone.iter().for_each(|id| self.close_output(id));
            self.monitors = found.clone();
            let _ = self.tx.send(Cmd::Monitors(found));
        }
    }

    fn open_output(&mut self, el: &ActiveEventLoop, id: String) {
        if self.outputs.contains_key(&id) {
            return;
        }
        let Some(monitor) = el.available_monitors().find(|m| m.name().as_ref() == Some(&id)) else { return };
        // Nur auf dem Bildschirm der Bedienoberfläche den Fokus nehmen, damit Esc sofort wirkt.
        let same = self.main.as_ref().and_then(|w| w.current_monitor()).as_ref() == Some(&monitor);
        let attrs = Window::default_attributes()
            .with_title("VJ Studio – Ausgabe")
            .with_window_icon(icon())
            .with_position(monitor.position())
            .with_inner_size(monitor.size())
            .with_decorations(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_active(same)
            .with_fullscreen(Some(Fullscreen::Borderless(Some(monitor))));
        #[cfg(windows)]
        let attrs = winit::platform::windows::WindowAttributesExtWindows::with_skip_taskbar(attrs, true);
        if let Ok(window) = el.create_window(attrs) {
            window.set_cursor_visible(false);
            let window = Arc::new(window);
            self.outputs.insert(id.clone(), window.clone());
            let _ = self.tx.send(Cmd::OutputWindow { monitor: id, window });
        }
    }

    fn close_output(&mut self, id: &str) {
        if self.outputs.remove(id).is_some() {
            let _ = self.tx.send(Cmd::OutputClosed { monitor: id.into() });
        }
    }

    #[cfg(windows)]
    fn open_ui(&mut self, el: &ActiveEventLoop) {
        let attrs = Window::default_attributes()
            .with_title("VJ Studio")
            .with_window_icon(icon())
            .with_inner_size(winit::dpi::LogicalSize::new(1480.0, 920.0))
            .with_min_inner_size(winit::dpi::LogicalSize::new(900.0, 600.0));
        let window = el.create_window(attrs).expect("Hauptfenster");
        // Browserdaten in den App-Ordner statt neben die EXE.
        let mut context = wry::WebContext::new(Some(self.dir.join("webview")));
        let tx = self.tx.clone();
        let result = wry::WebViewBuilder::new_with_web_context(&mut context)
            .with_url(&self.url)
            .with_background_color((9, 10, 14, 255))
            .with_devtools(cfg!(debug_assertions))
            .with_drag_drop_handler(move |event| {
                if let wry::DragDropEvent::Drop { paths, .. } = event {
                    let _ = tx.send(Cmd::AddFiles(paths));
                }
                true
            })
            .build(&window);
        match result {
            Ok(view) => self.webview = Some(view),
            Err(e) => {
                // Ohne WebView2 läuft alles weiter – die Oberfläche öffnet sich im Standardbrowser.
                eprintln!("WebView2 nicht verfügbar: {e}");
                let _ = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", &self.url]).spawn();
            }
        }
        self.main = Some(window);
    }
    #[cfg(not(windows))]
    fn open_ui(&mut self, _: &ActiveEventLoop) {}

    fn quit(&mut self, el: &ActiveEventLoop) {
        let _ = self.tx.send(Cmd::Quit);
        if let Some(engine) = self.engine.take() {
            let _ = engine.join();
        }
        el.exit();
    }
}

impl ApplicationHandler<UiEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.main.is_none() {
            self.open_ui(el);
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if Instant::now() >= self.next_scan {
            self.scan_monitors(el);
            self.next_scan = Instant::now() + Duration::from_secs(1);
        }
        el.set_control_flow(ControlFlow::WaitUntil(self.next_scan));
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: UiEvent) {
        match event {
            UiEvent::Open(id) => self.open_output(el, id),
            UiEvent::Close(id) => self.close_output(&id),
            UiEvent::Exit => el.exit(),
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let output = self.outputs.iter().find(|(_, w)| w.id() == id).map(|(k, _)| k.clone());
        match (output, event) {
            (Some(id), WindowEvent::CloseRequested) => self.close_output(&id),
            (Some(id), WindowEvent::KeyboardInput { event: KeyEvent { physical_key: PhysicalKey::Code(KeyCode::Escape), state: ElementState::Pressed, .. }, .. }) => {
                self.close_output(&id)
            }
            (None, WindowEvent::CloseRequested) => self.quit(el),
            _ => {}
        }
    }
}

fn data_dir() -> PathBuf {
    let base = |k: &str| std::env::var_os(k).map(PathBuf::from);
    base("VJ_STUDIO_DATA")
        .or_else(|| base("APPDATA").map(|p| p.join("VJ Studio")))
        .or_else(|| base("HOME").map(|p| p.join(".vj-studio")))
        .unwrap_or_else(|| "vj-studio-daten".into())
}

fn fatal(text: &str) -> ! {
    eprintln!("{text}");
    #[cfg(windows)]
    if std::env::var_os("VJ_STUDIO_QUIET").is_none() {
        rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("VJ Studio").set_description(text).show();
    }
    std::process::exit(1)
}

/// Schreibt die genauen Ursachen der Grafikbibliothek auf stderr (in ihren Fehlertexten fehlen sie).
struct GpuLog;
impl log::Log for GpuLog {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, r: &log::Record) {
        eprintln!("{}: {}", r.target(), r.args());
    }
    fn flush(&self) {}
}

fn main() {
    let _ = log::set_logger(&GpuLog).map(|_| log::set_max_level(log::LevelFilter::Error));
    let dir = data_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        fatal(&format!("Datenordner {} kann nicht angelegt werden: {e}", dir.display()));
    }
    let log = dir.join("absturz.log");
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = std::fs::write(&log, format!("VJ Studio {}\n{info}\n", env!("CARGO_PKG_VERSION")));
        default_hook(info);
    }));

    let el = EventLoop::<UiEvent>::with_user_event().build().unwrap_or_else(|e| fatal(&format!("Kein Bildschirm: {e}")));
    let (tx, rx) = channel();
    let start = server::Hub::new(dir.clone(), tx.clone()).and_then(|hub| Ok((hub.serve_local()?, hub)));
    let (url, hub) = start.unwrap_or_else(|e| fatal(&format!("Webserver konnte nicht starten: {e}")));
    println!("{url}");

    let (proxy, engine_tx, engine_dir) = (el.create_proxy(), tx.clone(), dir.clone());
    let exit = el.create_proxy();
    let engine = std::thread::Builder::new()
        .name("engine".into())
        .spawn(move || {
            let run = std::panic::AssertUnwindSafe(|| match engine::Engine::new(hub, engine_tx, proxy, engine_dir) {
                Ok(engine) => engine.run(rx),
                Err(e) => fatal(&e),
            });
            if std::panic::catch_unwind(run).is_err() {
                fatal("VJ Studio wurde wegen eines Fehlers beendet. Details stehen in absturz.log im Ordner %APPDATA%\\VJ Studio.");
            }
            let _ = exit.send_event(UiEvent::Exit);
        })
        .expect("Engine-Thread");
    let mut app = App {
        tx,
        url,
        dir,
        engine: Some(engine),
        #[cfg(windows)]
        webview: None,
        main: None,
        outputs: HashMap::new(),
        monitors: vec![],
        next_scan: Instant::now(),
    };
    if let Err(e) = el.run_app(&mut app) {
        fatal(&format!("Fenstersystem: {e}"));
    }
}
