//! Eingebauter Webserver: Oberfläche, Steuerung per WebSocket und Bildstreams.
//!
//! Das App-Fenster nutzt einen Port, der nur auf diesem PC erreichbar ist. Der Zugriff aus dem
//! Netzwerk ist ein zweiter Port, den man bewusst einschaltet. Beide verlangen den Zugangscode.

use crate::gpu::Shot;
use crate::state::{media_kind, Cmd, Project};
use axum::serve::ListenerExt;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, watch};

const LAN_PORT: u16 = 7878;

type JpegFeed = watch::Sender<Option<Arc<Vec<u8>>>>;

#[derive(Clone, Default, Serialize)]
pub struct LanInfo {
    pub on: bool,
    pub urls: Vec<String>,
    pub error: Option<String>,
}

/// Lokale Einstellungen dieses PCs; bewusst nicht Teil exportierter Projekte.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Prefs {
    token: String,
    lan: bool,
}

pub struct Hub {
    dir: PathBuf,
    prefs: Mutex<Prefs>,
    tx: Sender<Cmd>,
    rt: tokio::runtime::Runtime,
    state: watch::Sender<Arc<str>>,
    tick: watch::Sender<Arc<str>>,
    toasts: broadcast::Sender<Arc<str>>,
    preview: JpegFeed,
    program: JpegFeed,
    remote: JpegFeed,
    pub thumbs: Mutex<HashMap<String, Vec<u8>>>,
    /// Zuletzt gespeicherter Projektstand für den Export.
    pub project: Mutex<String>,
    lan: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

/// Zugangscode ohne leicht verwechselbare Zeichen (40 Bit).
fn new_token() -> String {
    const CHARS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("Zufallsquelle nicht verfügbar");
    b.iter().map(|x| CHARS[(x & 31) as usize] as char).collect()
}

impl Hub {
    pub fn new(dir: PathBuf, tx: Sender<Cmd>) -> std::io::Result<Arc<Self>> {
        let mut prefs: Prefs = std::fs::read(dir.join("prefs.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if prefs.token.len() < 8 {
            prefs.token = new_token();
        }
        let hub = Arc::new(Self {
            dir,
            prefs: Mutex::new(prefs),
            tx,
            rt: tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?,
            state: watch::channel("".into()).0,
            tick: watch::channel("".into()).0,
            toasts: broadcast::channel(32).0,
            preview: watch::channel(None).0,
            program: watch::channel(None).0,
            remote: watch::channel(None).0,
            thumbs: Default::default(),
            project: Default::default(),
            lan: Default::default(),
        });
        hub.save_prefs();
        Ok(hub)
    }

    fn save_prefs(&self) {
        let json = serde_json::to_vec(&*self.prefs.lock().unwrap()).unwrap();
        if let Err(e) = std::fs::write(self.dir.join("prefs.json"), json) {
            eprintln!("prefs.json: {e}");
        }
    }

    pub fn publish_state(&self, json: String) {
        self.state.send_replace(json.into());
    }

    pub fn publish_tick(&self, json: String) {
        self.tick.send_replace(json.into());
    }

    pub fn toast(&self, text: &str, error: bool) {
        let _ = self.toasts.send(serde_json::json!({"t": "toast", "text": text, "error": error}).to_string().into());
    }

    fn feed(&self, shot: &Shot) -> &JpegFeed {
        match shot {
            Shot::Preview => &self.preview,
            Shot::Program => &self.program,
            _ => &self.remote,
        }
    }

    pub fn publish_frame(&self, shot: &Shot, jpeg: Vec<u8>) {
        self.feed(shot).send_replace(Some(Arc::new(jpeg)));
    }

    /// Schaut gerade jemand zu? Sonst sparen wir uns Rücklesen und Kodieren.
    pub fn watched(&self, shot: &Shot) -> bool {
        self.feed(shot).receiver_count() > 0
    }

    /// Startet den nur lokal erreichbaren Server und liefert die Adresse der Oberfläche.
    pub fn serve_local(self: &Arc<Self>) -> std::io::Result<String> {
        let listener = self.rt.block_on(tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))?;
        let port = listener.local_addr()?.port();
        self.serve(listener);
        Ok(format!("http://127.0.0.1:{port}/?k={}&local=1", self.prefs.lock().unwrap().token))
    }

    fn serve(self: &Arc<Self>, listener: tokio::net::TcpListener) -> tokio::task::JoinHandle<()> {
        let app = router(self.clone());
        // Ohne Nagle: sonst wartet das Ende jedes Bildes bis zu 200 ms auf eine Bestätigung.
        let listener = listener.tap_io(|tcp| drop(tcp.set_nodelay(true)));
        self.rt.spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                eprintln!("Webserver: {e}");
            }
        })
    }

    pub fn lan_wanted(&self) -> bool {
        self.prefs.lock().unwrap().lan
    }

    pub fn set_lan(self: &Arc<Self>, on: bool) -> LanInfo {
        let mut info = LanInfo { on, ..Default::default() };
        let mut task = self.lan.lock().unwrap();
        if let Some(t) = task.take() {
            // Offene Verbindungen enden mit der Aufgabe bzw. beim nächsten Senden (siehe `lan_open`).
            t.abort();
            let _ = self.rt.block_on(t);
        }
        if on {
            let bound = (LAN_PORT..LAN_PORT + 10).find_map(|port| {
                let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
                Some((port, self.rt.block_on(tokio::net::TcpListener::bind(addr)).ok()?))
            });
            match bound {
                Some((port, listener)) => {
                    *task = Some(self.serve(listener));
                    let token = &self.prefs.lock().unwrap().token;
                    info.urls = lan_addresses().iter().map(|ip| format!("http://{ip}:{port}/?k={token}")).collect();
                }
                None => {
                    info.on = false;
                    info.error = Some(format!("Kein freier Netzwerk-Port ab {LAN_PORT} gefunden."));
                }
            }
        }
        self.prefs.lock().unwrap().lan = info.on;
        self.save_prefs();
        info
    }

    fn lan_open(&self) -> bool {
        self.lan.lock().unwrap().is_some()
    }
}

fn lan_addresses() -> Vec<Ipv4Addr> {
    let mut ips: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .iter()
        .filter_map(|i| if let std::net::IpAddr::V4(ip) = i.ip() { Some(ip) } else { None })
        .filter(|ip| !ip.is_loopback() && !ip.is_link_local())
        .collect();
    // Typische Heimnetze zuerst, virtuelle Adapter (172.x) zuletzt.
    ips.sort_by_key(|ip| match ip.octets()[0] {
        192 => 0,
        10 => 1,
        _ => 2,
    });
    ips
}

// ---------- Routen ----------

type Params = Query<HashMap<String, String>>;

fn asset(mime: &'static str, body: &'static str) -> axum::routing::MethodRouter<Arc<Hub>> {
    get(move || async move { ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-cache")], body) })
}

fn router(hub: Arc<Hub>) -> Router {
    let private = Router::new()
        .route("/ws", get(control))
        .route("/stream/{feed}", get(stream))
        .route("/thumb/{id}", get(thumb))
        .route("/qr", get(qr))
        .route("/upload", post(upload).layer(DefaultBodyLimit::disable()))
        .route("/project", get(export).post(import).layer(DefaultBodyLimit::max(16 << 20)))
        .route_layer(middleware::from_fn_with_state(hub.clone(), authorize));
    Router::new()
        .route("/", asset("text/html; charset=utf-8", include_str!("../ui/index.html")))
        .route("/output", asset("text/html; charset=utf-8", include_str!("../ui/output.html")))
        .route("/app.js", asset("text/javascript; charset=utf-8", include_str!("../ui/app.js")))
        .route("/stream.js", asset("text/javascript; charset=utf-8", include_str!("../ui/stream.js")))
        .route("/style.css", asset("text/css; charset=utf-8", include_str!("../ui/style.css")))
        .route("/icon.svg", asset("image/svg+xml", include_str!("../ui/icon.svg")))
        .merge(private)
        .with_state(hub)
}

/// Der Zugangscode schützt auch lokal: fremde Webseiten könnten sonst 127.0.0.1 ansprechen.
async fn authorize(State(hub): State<Arc<Hub>>, Query(q): Params, req: Request, next: Next) -> Response {
    if q.get("k") != Some(&hub.prefs.lock().unwrap().token) {
        return (StatusCode::UNAUTHORIZED, "Zugangscode fehlt oder ist falsch.").into_response();
    }
    next.run(req).await
}

fn local(req: &axum::http::HeaderMap) -> bool {
    req.get(header::HOST).and_then(|h| h.to_str().ok()).is_some_and(|h| h.starts_with("127.0.0.1:"))
}

async fn control(State(hub): State<Arc<Hub>>, headers: axum::http::HeaderMap, ws: WebSocketUpgrade) -> Response {
    let local = local(&headers);
    ws.on_upgrade(move |socket| control_loop(hub, socket, local))
}

async fn control_loop(hub: Arc<Hub>, mut ws: WebSocket, local: bool) {
    let (mut state, mut tick, mut toasts) = (hub.state.subscribe(), hub.tick.subscribe(), hub.toasts.subscribe());
    state.mark_changed();
    loop {
        let text: Arc<str> = tokio::select! {
            Ok(()) = state.changed() => state.borrow_and_update().clone(),
            Ok(()) = tick.changed() => tick.borrow_and_update().clone(),
            Ok(t) = toasts.recv() => t,
            msg = ws.next() => match msg {
                Some(Ok(Message::Text(t))) => match serde_json::from_str::<Cmd>(&t) {
                    Ok(cmd) => {
                        let _ = hub.tx.send(cmd);
                        continue;
                    }
                    Err(e) => serde_json::json!({"t": "toast", "text": format!("Unbekannter Befehl: {e}"), "error": true}).to_string().into(),
                },
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                _ => continue,
            },
        };
        if !local && !hub.lan_open() {
            return;
        }
        if !text.is_empty() && ws.send(Message::Text((*text).into())).await.is_err() {
            return;
        }
    }
}

async fn stream(State(hub): State<Arc<Hub>>, UrlPath(feed): UrlPath<String>, headers: axum::http::HeaderMap, ws: WebSocketUpgrade) -> Response {
    let shot = match feed.as_str() {
        "preview" => Shot::Preview,
        "program" => Shot::Program,
        "output" => Shot::Remote,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let local = local(&headers);
    ws.on_upgrade(move |mut ws| async move {
        let mut rx = hub.feed(&shot).subscribe();
        rx.mark_changed();
        // Der Browser quittiert jedes Bild; langsame Verbindungen überspringen so Bilder statt nachzuhinken.
        while rx.changed().await.is_ok() {
            if !local && !hub.lan_open() {
                return;
            }
            let Some(jpeg) = rx.borrow_and_update().clone() else { continue };
            if ws.send(Message::Binary(jpeg.as_slice().to_vec().into())).await.is_err() {
                return;
            }
            match ws.next().await {
                Some(Ok(Message::Text(_))) => {}
                _ => return,
            }
        }
    })
}

async fn thumb(State(hub): State<Arc<Hub>>, UrlPath(id): UrlPath<String>) -> Response {
    match hub.thumbs.lock().unwrap().get(&id) {
        Some(jpeg) => ([(header::CONTENT_TYPE, "image/jpeg")], jpeg.clone()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn qr(Query(q): Params) -> Response {
    let Some(code) = q.get("text").and_then(|t| qrcode::QrCode::new(t).ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let svg = code.render::<qrcode::render::svg::Color>().min_dimensions(240, 240).build();
    ([(header::CONTENT_TYPE, "image/svg+xml")], svg).into_response()
}

async fn export(State(hub): State<Arc<Hub>>) -> Response {
    let body = hub.project.lock().unwrap().clone();
    let disposition = "attachment; filename=\"vj-studio-projekt.json\"";
    ([(header::CONTENT_TYPE, "application/json"), (header::CONTENT_DISPOSITION, disposition)], body).into_response()
}

async fn import(State(hub): State<Arc<Hub>>, body: Json<serde_json::Value>) -> Response {
    match serde_json::from_value::<Project>(body.0) {
        Ok(p) if p.version == 2 => {
            let _ = hub.tx.send(Cmd::ImportProject(Box::new(p)));
            StatusCode::NO_CONTENT.into_response()
        }
        _ => (StatusCode::BAD_REQUEST, "Kein gültiges Projekt dieser Version.").into_response(),
    }
}

/// Dateiname ohne Pfadanteile und Sonderzeichen; nur unterstützte Medientypen.
fn safe_name(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next()?;
    let clean: String = base.chars().map(|c| if c.is_alphanumeric() || " ._-()".contains(c) { c } else { '_' }).collect();
    // Führende Punkte und überlange Namen vermeiden; die Endung bleibt erhalten.
    let clean = clean.trim_start_matches(['.', ' ']);
    let skip = clean.chars().count().saturating_sub(100);
    let clean: String = clean.chars().skip(skip).collect();
    media_kind(clean.as_ref()).map(|_| clean)
}

async fn upload(State(hub): State<Arc<Hub>>, Query(q): Params, body: Body) -> Response {
    let Some(name) = q.get("name").and_then(|n| safe_name(n)) else {
        return (StatusCode::UNSUPPORTED_MEDIA_TYPE, "Dateityp wird nicht unterstützt.").into_response();
    };
    // Eigener Ordner je Upload: gleiche Namen (IMG_0001.MOV) überschreiben sich nie.
    let dir = hub.dir.join("media").join(crate::state::new_id());
    let part = dir.join("upload.part");
    let save = async {
        tokio::fs::create_dir_all(&dir).await?;
        let mut file = tokio::fs::File::create(&part).await?;
        let mut data = body.into_data_stream();
        while let Some(chunk) = data.next().await {
            file.write_all(&chunk.map_err(std::io::Error::other)?).await?;
        }
        file.flush().await?;
        drop(file);
        tokio::fs::rename(&part, dir.join(&name)).await
    };
    match save.await {
        Ok(()) => {
            let _ = hub.tx.send(Cmd::AddUpload { file: dir.join(name), more: q.contains_key("more") });
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => {
            let _ = tokio::fs::remove_dir_all(&dir).await;
            (StatusCode::INTERNAL_SERVER_ERROR, format!("Upload fehlgeschlagen: {e}")).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_names_cannot_escape_the_media_folder() {
        assert_eq!(safe_name("../../boot.mp4").as_deref(), Some("boot.mp4"));
        assert_eq!(safe_name("C:\\Windows\\x:y?.MOV").as_deref(), Some("x_y_.MOV"));
        assert_eq!(safe_name("Übergang (1).png").as_deref(), Some("Übergang (1).png"));
        for bad in ["virus.exe", "", "..", ".mp4", "a.mp4/", "x.json"] {
            assert_eq!(safe_name(bad), None, "{bad}");
        }
        assert!(safe_name(&format!("{}.mp4", "a".repeat(500))).unwrap().len() <= 100);
    }

    #[test]
    fn tokens_are_random_and_typeable() {
        let (a, b) = (new_token(), new_token());
        assert!(a != b && a.len() == 8 && a.chars().all(|c| c.is_ascii_alphanumeric()));
    }
}
