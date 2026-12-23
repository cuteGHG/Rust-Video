//! GPU-Compositor: Vorschau, Programm, Übergänge, Ausgabefenster und Streams.

use crate::audio::{Levels, BANDS, WAVE};
use crate::media::{Frame, Pixels};
use crate::state::*;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use winit::window::Window;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const STRIDE: u64 = 256;
const MAX_DRAWS: usize = 1024;
/// Vorschau und Programm-Monitor in der Oberfläche.
const MONITOR: (u32, u32) = (960, 540);
/// Ausgabe an andere Geräte im Browser.
const REMOTE: (u32, u32) = (1280, 720);
pub const THUMB: (u32, u32) = (256, 144);

const SOLID: u32 = 0;
const NV12: u32 = 1;
const RGBA: u32 = 2;
const GENERATOR: u32 = 3;
const VIZ: u32 = 4;
const MIX: u32 = 5;
const BLIT: u32 = 6;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Draw {
    rect: [f32; 4],
    a: [f32; 4],
    b: [f32; 4],
    key: [f32; 4],
    opacity: f32,
    time: f32,
    beat: f32,
    aspect: f32,
    res: [f32; 2],
    level: f32,
    param: f32,
    kind: u32,
    sub: u32,
    filter: u32,
    flags: u32,
}

/// Feste Mischmodi der GPU; alle übrigen liest der Shader aus dem Hintergrund.
#[derive(Clone, Copy, PartialEq)]
enum Pipe {
    Normal,
    Add,
    Screen,
    Multiply,
}

struct Item {
    draw: Draw,
    pipe: Pipe,
    /// Clip, dessen Textur gebraucht wird.
    clip: Option<String>,
}

struct Target {
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    size: (u32, u32),
    /// Kopie des bisherigen Bildes für Overlay, Differenz usw.
    backdrop: wgpu::Texture,
    backdrop_bind: wgpu::BindGroup,
}

struct ClipTexture {
    planes: Vec<wgpu::Texture>,
    bind: wgpu::BindGroup,
    kind: u32,
    /// Anzeigegröße nach Drehung.
    size: (u32, u32),
    flags: u32,
}

struct Output {
    /// Steht vor `_window`: Rust gibt Felder der Reihe nach frei, das Fenster muss länger leben.
    surface: wgpu::Surface<'static>,
    _window: Arc<Window>,
    config: wgpu::SurfaceConfiguration,
    /// Muss neu angelegt werden.
    broken: bool,
}

impl Output {
    /// Fängt Fehler ab: Eine nicht eingerichtete Oberfläche würde beim nächsten Bild die ganze App beenden.
    fn configure(&self, device: &wgpu::Device) -> Result<(), String> {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        self.surface.configure(device, &self.config);
        pollster::block_on(scope.pop()).map_or(Ok(()), |e| Err(e.to_string()))
    }
}

/// Ziel eines Bildes, das zurück in den Hauptspeicher soll.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Shot {
    Preview,
    Program,
    Remote,
    Thumb(String),
}

pub struct Picture {
    pub shot: Shot,
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// Alles, was für ein Bild gebraucht wird.
pub struct Request<'a> {
    pub show: &'a Show,
    pub levels: &'a Levels,
    pub time: f32,
    pub beat: f32,
    /// Strobe-Blitz in diesem Bild (0 = aus).
    pub flash: f32,
    pub quality: u32,
    /// Bilder, die zurückgelesen werden sollen.
    pub shots: Vec<Shot>,
}

pub struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub name: String,
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    tex_layout: wgpu::BindGroupLayout,
    backdrop_layout: wgpu::BindGroupLayout,
    /// Entstehen beim ersten Gebrauch oder vorab im Hintergrund.
    pipes: Arc<Vec<OnceLock<wgpu::RenderPipeline>>>,
    surface_pipes: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    draws: wgpu::Buffer,
    audio: wgpu::Buffer,
    globals: wgpu::BindGroup,
    blank: wgpu::BindGroup,
    clips: HashMap<String, ClipTexture>,
    targets: HashMap<&'static str, Target>,
    outputs: HashMap<String, Output>,
    pictures: Sender<Picture>,
    /// Noch nicht abgeholte Rücklesungen je Ziel (verhindert Rückstau).
    pending: Arc<Mutex<HashSet<Shot>>>,
    last_frame: Option<wgpu::SubmissionIndex>,
}

fn texture(device: &wgpu::Device, (width, height): (u32, u32), format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn view(t: &wgpu::Texture) -> wgpu::TextureView {
    t.create_view(&Default::default())
}

fn bind_textures(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, views: &[&wgpu::TextureView]) -> wgpu::BindGroup {
    let entries: Vec<_> = views
        .iter()
        .enumerate()
        .map(|(i, v)| wgpu::BindGroupEntry { binding: i as u32, resource: wgpu::BindingResource::TextureView(v) })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries })
}

fn pipeline(device: &wgpu::Device, layout: &wgpu::PipelineLayout, shader: &wgpu::ShaderModule, format: wgpu::TextureFormat, (kind, sub): (u32, u32), pipe: Pipe) -> wgpu::RenderPipeline {
    use wgpu::BlendFactor::*;
    let (src_factor, dst_factor) = match pipe {
        Pipe::Normal => (One, OneMinusSrcAlpha),
        Pipe::Add => (One, One),
        Pipe::Screen => (One, OneMinusSrc),
        Pipe::Multiply => (Dst, OneMinusSrcAlpha),
    };
    let color = wgpu::BlendComponent { src_factor, dst_factor, operation: wgpu::BlendOperation::Add };
    // Das Bild selbst bleibt immer deckend.
    let alpha = wgpu::BlendComponent { src_factor: Zero, dst_factor: One, operation: wgpu::BlendOperation::Add };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(layout),
        vertex: wgpu::VertexState { module: shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[("KIND", kind as f64), ("SUB", sub as f64)],
                ..Default::default()
            },
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState { color, alpha }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Ein Platz je Aufgabe; Generatoren und Visualizer haben neun Unterarten.
const TASKS: usize = 7 + 2 * 9;
fn slot(kind: u32, sub: u32, pipe: Pipe) -> usize {
    let task = match kind {
        GENERATOR => 7 + sub,
        VIZ => 16 + sub,
        _ => kind,
    };
    task as usize * 4 + pipe as usize
}
fn every_pipe() -> impl Iterator<Item = (u32, u32, Pipe)> {
    let blends = [Pipe::Normal, Pipe::Add, Pipe::Screen, Pipe::Multiply];
    let single = [(BLIT, 0, Pipe::Normal), (MIX, 0, Pipe::Normal), (SOLID, 0, Pipe::Normal)];
    let clips = blends.into_iter().flat_map(|p| {
        [(NV12, 0, p), (RGBA, 0, p)].into_iter().chain((0..9).map(move |g| (GENERATOR, g, p)))
    });
    single.into_iter().chain(clips).chain((1..9).map(|v| (VIZ, v, Pipe::Screen)))
}

pub fn hex(c: &str) -> [f32; 4] {
    let n = u32::from_str_radix(c.trim_start_matches('#'), 16).unwrap_or(0xffffff);
    [(n >> 16 & 255) as f32 / 255.0, (n >> 8 & 255) as f32 / 255.0, (n & 255) as f32 / 255.0, 1.0]
}

/// Passt ein Bild mit Seitenverhältnis `src` ohne Beschnitt in `rect` ein.
fn contain(rect: Rect, box_aspect: f32, src: f32) -> Rect {
    let (mut w, mut h) = (rect.w, rect.h);
    if src > box_aspect {
        h *= box_aspect / src;
    } else {
        w *= src / box_aspect;
    }
    Rect { x: rect.x + (rect.w - w) / 2.0, y: rect.y + (rect.h - h) / 2.0, w, h }
}

impl Gpu {
    pub async fn new(pictures: Sender<Picture>) -> Result<Self, String> {
        // DirectX 12 zuerst: unter Windows am zuverlässigsten für Vollbildausgaben.
        let mut found = None;
        for backends in [wgpu::Backends::DX12, wgpu::Backends::all()] {
            let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
            desc.backends = backends;
            let instance = wgpu::Instance::new(desc);
            let options = wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            };
            if let Ok(adapter) = instance.request_adapter(&options).await {
                found = Some((instance, adapter));
                break;
            }
        }
        let (instance, adapter) = found.ok_or("Keine nutzbare Grafikkarte gefunden (DirectX 12 oder Vulkan nötig).")?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: None,
                required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
                ..Default::default()
            })
            .await
            .map_err(|e| format!("Grafikkarte: {e}"))?;
        // Ein einzelner GPU-Fehler darf eine laufende Show nicht beenden.
        device.on_uncaptured_error(Arc::new(|e| eprintln!("GPU: {e}")));
        let info = adapter.get_info();

        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
        let uniform = |dynamic, size: u64| wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: wgpu::BufferSize::new(size),
        };
        let image = wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let frag = wgpu::ShaderStages::FRAGMENT;
        let make_layout = |entries: &[_]| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries });
        let draw_size = std::mem::size_of::<Draw>() as u64;
        let audio_size = ((BANDS + WAVE) * 4) as u64;
        let global_layout = make_layout(&[
            entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, uniform(true, draw_size)),
            entry(1, frag, uniform(false, audio_size)),
            entry(2, frag, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
        ]);
        let tex_layout = make_layout(&[entry(0, frag, image), entry(1, frag, image)]);
        let backdrop_layout = make_layout(&[entry(0, frag, image)]);
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&global_layout), Some(&tex_layout), Some(&backdrop_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let pipes: Arc<Vec<_>> = Arc::new((0..TASKS * 4).map(|_| OnceLock::new()).collect());
        let (dev, lay, sh, all) = (device.clone(), layout.clone(), shader.clone(), Arc::downgrade(&pipes));
        std::thread::spawn(move || {
            // Alles vorab übersetzen, damit beim ersten Einsatz nichts ruckelt.
            // Nicht in Tests: der Thread hielte das Gerät über den Test hinaus fest.
            for (kind, sub, pipe) in every_pipe().filter(|_| !cfg!(test)) {
                let Some(all) = all.upgrade() else { return };
                all[slot(kind, sub, pipe)].get_or_init(|| pipeline(&dev, &lay, &sh, FORMAT, (kind, sub), pipe));
            }
        });

        let buffer = |size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let (draws, audio) = (buffer(STRIDE * MAX_DRAWS as u64), buffer(audio_size));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let globals = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &global_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &draws,
                        offset: 0,
                        size: wgpu::BufferSize::new(draw_size),
                    }),
                },
                wgpu::BindGroupEntry { binding: 1, resource: audio.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        let empty = view(&texture(&device, (1, 1), FORMAT, wgpu::TextureUsages::TEXTURE_BINDING));
        let blank = bind_textures(&device, &tex_layout, &[&empty, &empty]);
        Ok(Self {
            name: format!("{} ({:?})", info.name, info.backend),
            instance,
            adapter,
            device,
            queue,
            shader,
            layout,
            tex_layout,
            backdrop_layout,
            pipes,
            surface_pipes: HashMap::new(),
            draws,
            audio,
            globals,
            blank,
            clips: HashMap::new(),
            targets: HashMap::new(),
            outputs: HashMap::new(),
            pictures,
            pending: Default::default(),
            last_frame: None,
        })
    }

    // ---------- Clips ----------

    pub fn upload(&mut self, id: &str, f: &Frame) {
        use wgpu::TextureFormat::{R8Unorm, Rg8Unorm};
        let (w, h) = (f.w, f.h);
        let (kind, planes): (u32, Vec<_>) = match &f.px {
            Pixels::Nv12(p) => {
                let (y, uv) = p.split_at((w * h) as usize);
                (NV12, vec![(y, w, h, w, R8Unorm), (uv, w / 2, h / 2, w, Rg8Unorm)])
            }
            Pixels::Rgba(p) => (RGBA, vec![(&p[..], w, h, w * 4, FORMAT)]),
        };
        let size = if f.rotation % 2 == 1 { (h, w) } else { (w, h) };
        let reusable = self.clips.get(id).is_some_and(|c| c.kind == kind && c.planes[0].width() == w && c.planes[0].height() == h);
        if !reusable {
            let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
            let tex: Vec<_> = planes.iter().map(|p| texture(&self.device, (p.1, p.2), p.4, usage)).collect();
            let views: Vec<_> = tex.iter().map(view).collect();
            let bind = bind_textures(&self.device, &self.tex_layout, &[&views[0], views.last().unwrap()]);
            self.clips.insert(id.into(), ClipTexture { planes: tex, bind, kind, size, flags: 0 });
        }
        let clip = self.clips.get_mut(id).unwrap();
        clip.size = size;
        clip.flags = f.rotation & 3 | (f.bt601 as u32) << 2 | (f.full_range as u32) << 3;
        for (tex, (data, width, height, stride, _)) in clip.planes.iter().zip(planes) {
            self.queue.write_texture(
                tex.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride), rows_per_image: None },
                wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            );
        }
    }

    pub fn has(&self, clip: &str) -> bool {
        self.clips.contains_key(clip)
    }

    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.clips.retain(|id, _| keep(id));
    }

    // ---------- Ausgabefenster ----------

    pub fn open_output(&mut self, id: String, window: Arc<Window>) -> Result<(), String> {
        #[cfg(not(windows))]
        let surface = self.instance.create_surface(window.clone()).map_err(|e| e.to_string())?;
        // Windows gibt das Fenster-Handle sonst nur im Haupt-Thread heraus.
        // SAFETY: `_window` hält das Fenster, bis die Oberfläche freigegeben ist.
        #[cfg(windows)]
        let surface = unsafe {
            let handle = winit::platform::windows::WindowBorrowExtWindows::any_thread(window.clone());
            let target = wgpu::SurfaceTargetUnsafe::from_display_and_window(&*window, &handle).map_err(|e| e.to_string())?;
            self.instance.create_surface_unsafe(target).map_err(|e| e.to_string())?
        };
        let caps = surface.get_capabilities(&self.adapter);
        // Ohne sRGB-Umrechnung: der Compositor rechnet wie der Browser direkt in sRGB.
        let plain = [wgpu::TextureFormat::Bgra8Unorm, FORMAT];
        let format = plain.iter().find(|f| caps.formats.contains(f)).or(caps.formats.first());
        let format = *format.ok_or("Bildschirm wird von der Grafikkarte nicht unterstützt")?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&self.adapter, size.width.max(1), size.height.max(1))
            .ok_or("Bildschirm wird von der Grafikkarte nicht unterstützt")?;
        config.format = format;
        config.desired_maximum_frame_latency = 2;
        config.present_mode = wgpu::PresentMode::Fifo;
        self.surface_pipes
            .entry(format)
            .or_insert_with(|| pipeline(&self.device, &self.layout, &self.shader, format, (BLIT, 0), Pipe::Normal));
        let output = Output { _window: window, surface, config, broken: false };
        output.configure(&self.device)?;
        // Erst jetzt: Für ein Vollbildfenster, das schon im Vordergrund liegt, lehnt DXGI teils die Swapchain ab.
        output._window.set_window_level(winit::window::WindowLevel::AlwaysOnTop);
        self.outputs.insert(id, output);
        self.pace_outputs();
        Ok(())
    }

    pub fn close_output(&mut self, id: &str) {
        self.outputs.remove(id);
        self.pace_outputs();
    }

    pub fn outputs(&self) -> impl Iterator<Item = &String> {
        self.outputs.keys()
    }

    /// Nur eine Ausgabe wartet auf ihren VSync, sonst würden sich mehrere gegenseitig bremsen.
    fn pace_outputs(&mut self) {
        for (i, o) in self.outputs.values_mut().enumerate() {
            let modes = o.surface.get_capabilities(&self.adapter).present_modes;
            let mailbox = i > 0 && modes.contains(&wgpu::PresentMode::Mailbox);
            let mode = if mailbox { wgpu::PresentMode::Mailbox } else { wgpu::PresentMode::Fifo };
            if o.config.present_mode != mode {
                o.config.present_mode = mode;
                o.broken |= o.configure(&self.device).is_err();
            }
        }
    }

    // ---------- Rendern ----------

    fn target(&mut self, name: &'static str, size: (u32, u32)) {
        if self.targets.get(name).is_some_and(|t| t.size == size) {
            return;
        }
        use wgpu::TextureUsages as U;
        let tex = texture(&self.device, size, FORMAT, U::RENDER_ATTACHMENT | U::TEXTURE_BINDING | U::COPY_SRC);
        let backdrop = texture(&self.device, size, FORMAT, U::TEXTURE_BINDING | U::COPY_DST);
        let backdrop_bind = bind_textures(&self.device, &self.backdrop_layout, &[&view(&backdrop)]);
        let view = view(&tex);
        self.targets.insert(name, Target { tex, view, size, backdrop, backdrop_bind });
    }

    fn base(req: &Request, size: (u32, u32), kind: u32, r: Rect) -> Draw {
        let res = [size.0 as f32, size.1 as f32];
        Draw {
            rect: [r.x, r.y, r.w, r.h],
            a: [0.0; 4],
            b: [0.0; 4],
            key: [0.0; 4],
            opacity: 1.0,
            time: req.time,
            beat: req.beat,
            aspect: res[0] * r.w / (res[1] * r.h),
            res,
            level: req.levels.level,
            param: 0.0,
            kind,
            sub: 0,
            filter: 0,
            flags: 0,
        }
    }

    fn clip_item(&self, req: &Request, scene: &Scene, clip: &Clip, size: (u32, u32), rect: Rect) -> Option<Item> {
        let mut draw = Self::base(req, size, GENERATOR, rect);
        let mut texture = None;
        if clip.kind == Kind::Generator {
            draw.sub = clip.generator as u32;
            draw.param = clip.palette as u32 as f32;
        } else {
            let t = self.clips.get(&clip.id)?;
            let fitted = contain(rect, draw.aspect, t.size.0 as f32 / t.size.1 as f32);
            draw = Self::base(req, size, t.kind, fitted);
            draw.flags = t.flags;
            texture = Some(clip.id.clone());
        }
        draw.filter = clip.filter.unwrap_or(scene.filter) as u32;
        if scene.chroma.on {
            draw.flags |= 16;
            draw.key = hex(&scene.chroma.color);
            draw.key[3] = scene.chroma.tolerance;
        }
        Some(Item { draw, pipe: Pipe::Normal, clip: texture })
    }

    fn scene_items(&self, req: &Request, scene: &Scene, size: (u32, u32)) -> Vec<Item> {
        let mut items = Vec::new();
        for (layer, clip) in scene.active() {
            let Some(mut item) = self.clip_item(req, scene, clip, size, clip.rect) else { continue };
            let react = if layer.audio_reactive { (0.35 + req.levels.level * 0.65).min(1.0) } else { 1.0 };
            item.draw.opacity = layer.opacity * react * deck_gain(layer.deck, req.show.p.live.crossfade);
            item.pipe = match layer.blend {
                Blend::Add => Pipe::Add,
                Blend::Screen => Pipe::Screen,
                Blend::Multiply => Pipe::Multiply,
                Blend::Normal => Pipe::Normal,
                other => {
                    item.draw.flags |= (other as u32) << 8;
                    Pipe::Normal
                }
            };
            if item.draw.opacity > 0.0 {
                items.push(item);
            }
        }
        let viz = &scene.viz;
        if viz.style != VizStyle::Off {
            let mut draw = Self::base(req, size, VIZ, viz.rect);
            (draw.a, draw.b, draw.sub) = (hex(&viz.color_a), hex(&viz.color_b), viz.style as u32);
            items.push(Item { draw, pipe: Pipe::Screen, clip: None });
        }
        if req.flash > 0.0 {
            let mut draw = Self::base(req, size, SOLID, Rect::FULL);
            (draw.a, draw.opacity) = ([1.0; 4], req.flash);
            items.push(Item { draw, pipe: Pipe::Normal, clip: None });
        }
        items
    }

    /// Liefert Ausgaben, die sich nicht wiederherstellen ließen.
    pub fn render(&mut self, req: Request) -> Vec<(String, String)> {
        // Größe immer 16:9 und gerade
        let h = req.quality.min(self.device.limits().max_texture_dimension_2d * 9 / 16);
        let full = (h * 16 / 9, h);
        let (from, fade) = req.show.output();
        self.target("preview", MONITOR);
        self.target("a", full);
        if fade.is_some() {
            self.target("b", full);
            self.target("mix", full);
        }
        let program = if fade.is_some() { "mix" } else { "a" };

        let mut audio = [0.0f32; BANDS + WAVE];
        audio[..BANDS].copy_from_slice(&req.levels.bands);
        audio[BANDS..].copy_from_slice(&req.levels.wave);
        self.queue.write_buffer(&self.audio, 0, bytemuck::cast_slice(&audio));

        let single = |draw| vec![Item { draw, pipe: Pipe::Normal, clip: None }];
        let mut passes: Vec<(&'static str, Vec<Item>, Option<wgpu::BindGroup>)> = vec![
            ("preview", self.scene_items(&req, &req.show.p.scene, MONITOR), None),
            ("a", self.scene_items(&req, from, full), None),
        ];
        if let Some((to, p)) = fade {
            passes.push(("b", self.scene_items(&req, to, full), None));
            let mut mix = Self::base(&req, full, MIX, Rect::FULL);
            (mix.param, mix.sub) = (p, req.show.p.transition.style as u32);
            let bind = bind_textures(&self.device, &self.tex_layout, &[&self.targets["a"].view, &self.targets["b"].view]);
            passes.push(("mix", single(mix), Some(bind)));
        }
        let program_view = &self.targets[program].view;
        let program_bind = bind_textures(&self.device, &self.tex_layout, &[program_view, program_view]);
        let mut reads: Vec<(Shot, &'static str)> = Vec::new();
        for shot in &req.shots {
            match shot {
                Shot::Preview => reads.push((shot.clone(), "preview")),
                Shot::Program | Shot::Remote => {
                    let (name, size) = if *shot == Shot::Program { ("monitor", MONITOR) } else { ("remote", REMOTE) };
                    self.target(name, size);
                    passes.push((name, single(Self::base(&req, size, BLIT, Rect::FULL)), Some(program_bind.clone())));
                    reads.push((shot.clone(), name));
                }
                Shot::Thumb(id) => {
                    let scene = &req.show.p.scene;
                    let item = scene.clip(id).and_then(|c| self.clip_item(&req, &Scene::default(), c, THUMB, Rect::FULL));
                    if let Some(item) = item {
                        self.target("thumb", THUMB);
                        passes.push(("thumb", vec![item], None));
                        reads.push((shot.clone(), "thumb"));
                    }
                }
            }
        }

        let mut data = Vec::new();
        let mut enc = self.device.create_command_encoder(&Default::default());
        for (name, items, bind) in &passes {
            self.encode(&mut enc, &self.targets[name], items, bind.as_ref(), &mut data);
        }
        let mut presents = Vec::new();
        let mut lost = Vec::new();
        for (id, o) in &mut self.outputs {
            use wgpu::CurrentSurfaceTexture as T;
            let size = o._window.inner_size();
            if size.width > 0 && size.height > 0 && (size.width, size.height) != (o.config.width, o.config.height) {
                (o.config.width, o.config.height) = (size.width, size.height);
                o.broken |= o.configure(&self.device).is_err();
            }
            if o.broken {
                lost.push((id.clone(), o._window.clone()));
                continue;
            }
            let frame = match o.surface.get_current_texture() {
                T::Success(f) | T::Suboptimal(f) => f,
                T::Outdated => {
                    o.broken |= o.configure(&self.device).is_err();
                    continue;
                }
                T::Lost => {
                    lost.push((id.clone(), o._window.clone()));
                    continue;
                }
                _ => continue,
            };
            let size = (o.config.width, o.config.height);
            let r = contain(Rect::FULL, size.0 as f32 / size.1 as f32, 16.0 / 9.0);
            let offset = push(&mut data, Self::base(&req, size, BLIT, r));
            let target = view(&frame.texture);
            let mut pass = begin(&mut enc, &target, true);
            pass.set_pipeline(&self.surface_pipes[&o.config.format]);
            pass.set_bind_group(0, &self.globals, &[offset]);
            pass.set_bind_group(1, &program_bind, &[]);
            pass.set_bind_group(2, &self.targets["preview"].backdrop_bind, &[]);
            pass.draw(0..4, 0..1);
            drop(pass);
            presents.push(frame);
        }
        let buffers: Vec<_> = reads.into_iter().filter_map(|(shot, name)| self.copy_out(&mut enc, shot, &self.targets[name])).collect();
        self.queue.write_buffer(&self.draws, 0, &data);
        let this_frame = self.queue.submit([enc.finish()]);
        for frame in presents {
            self.queue.present(frame);
        }
        for (shot, size, buffer) in buffers {
            self.deliver(shot, size, buffer);
        }
        // Höchstens ein Bild Vorlauf: sonst staut eine langsame Grafikkarte Bilder an und hinkt immer weiter nach.
        let poll = match std::mem::replace(&mut self.last_frame, this_frame) {
            Some(frame) => wgpu::PollType::Wait { submission_index: Some(frame), timeout: Some(std::time::Duration::from_secs(1)) },
            None => wgpu::PollType::Poll,
        };
        let _ = self.device.poll(poll);
        let mut failed = Vec::new();
        for (id, window) in lost {
            self.outputs.remove(&id);
            if let Err(e) = self.open_output(id.clone(), window) {
                failed.push((id, e));
            }
        }
        failed
    }

    fn encode(&self, enc: &mut wgpu::CommandEncoder, target: &Target, items: &[Item], bind: Option<&wgpu::BindGroup>, data: &mut Vec<u8>) {
        let mut pass = begin(enc, &target.view, true);
        for item in items {
            if data.len() >= STRIDE as usize * (MAX_DRAWS - 64) {
                break;
            }
            if item.draw.flags >> 8 != 0 {
                drop(pass);
                let size = target.tex.size();
                enc.copy_texture_to_texture(target.tex.as_image_copy(), target.backdrop.as_image_copy(), size);
                pass = begin(enc, &target.view, false);
            }
            let offset = push(data, item.draw);
            let clip = item.clip.as_ref().map(|c| &self.clips[c].bind);
            let (kind, sub) = (item.draw.kind, if matches!(item.draw.kind, GENERATOR | VIZ) { item.draw.sub } else { 0 });
            let pipe = self.pipes[slot(kind, sub, item.pipe)]
                .get_or_init(|| pipeline(&self.device, &self.layout, &self.shader, FORMAT, (kind, sub), item.pipe));
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &self.globals, &[offset]);
            pass.set_bind_group(1, bind.or(clip).unwrap_or(&self.blank), &[]);
            pass.set_bind_group(2, &target.backdrop_bind, &[]);
            pass.draw(0..4, 0..1);
        }
    }

    fn copy_out(&self, enc: &mut wgpu::CommandEncoder, shot: Shot, t: &Target) -> Option<(Shot, (u32, u32), wgpu::Buffer)> {
        if !self.pending.lock().unwrap().insert(shot.clone()) {
            return None;
        }
        let row = (t.size.0 * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (row * t.size.1) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
        enc.copy_texture_to_buffer(t.tex.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &buffer, layout }, t.tex.size());
        Some((shot, t.size, buffer))
    }

    fn deliver(&self, shot: Shot, (w, h): (u32, u32), buffer: wgpu::Buffer) {
        let (tx, pending, buf) = (self.pictures.clone(), self.pending.clone(), buffer.clone());
        buffer.map_async(wgpu::MapMode::Read, .., move |r| {
            pending.lock().unwrap().remove(&shot);
            let Ok(data) = r.map_err(|_| ()).and_then(|_| buf.get_mapped_range(..).map_err(|_| ())) else { return };
            let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) as usize;
            let mut rgba = Vec::with_capacity((w * h * 4) as usize);
            data.chunks(row).for_each(|r| rgba.extend_from_slice(&r[..w as usize * 4]));
            let _ = tx.send(Picture { shot, w, h, rgba });
        });
    }

    #[cfg(test)]
    fn wait(&self) {
        self.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }
}

fn push(data: &mut Vec<u8>, draw: Draw) -> u32 {
    let offset = data.len();
    data.extend_from_slice(bytemuck::bytes_of(&draw));
    data.resize(offset + STRIDE as usize, 0);
    offset as u32
}

fn begin<'e>(enc: &'e mut wgpu::CommandEncoder, view: &wgpu::TextureView, clear: bool) -> wgpu::RenderPass<'e> {
    let load = if clear { wgpu::LoadOp::Clear(wgpu::Color::BLACK) } else { wgpu::LoadOp::Load };
    enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
        })],
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver};

    struct Rig {
        gpu: Gpu,
        rx: Receiver<Picture>,
        show: Show,
        _turn: std::sync::MutexGuard<'static, ()>,
    }

    /// Windows stürzt ab, wenn mehrere DirectX-Geräte gleichzeitig entstehen und verschwinden. Die App hat nur eins.
    static TURN: Mutex<()> = Mutex::new(());

    impl Rig {
        /// Zwei Ebenen: oben ein kleines Feld `top`, darunter vollflächig `bottom`.
        fn new(top: [u8; 4], bottom: [u8; 4]) -> Self {
            let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
            let (tx, rx) = channel();
            let mut gpu = pollster::block_on(Gpu::new(tx)).expect("GPU");
            let mut show = Show::new(Project::default());
            for (id, color) in [("bottom", bottom), ("top", top)] {
                show.add_clips(vec![Clip { id: id.into(), kind: Kind::Image, ..Default::default() }]);
                let px = Pixels::Rgba(color.repeat(16 * 9));
                gpu.upload(id, &Frame { pts: 0.0, duration: 1.0, w: 16, h: 9, px, bt601: false, full_range: true, rotation: 0 });
            }
            let top = show.p.scene.clips.iter_mut().find(|c| c.id == "top").unwrap();
            top.rect = Rect { x: 0.5, y: 0.5, w: 0.5, h: 0.5 };
            Self { gpu, rx, show, _turn }
        }

        fn shoot(&mut self, shot: Shot, flash: f32) -> impl Fn(f32, f32) -> [i32; 3] {
            let levels = Levels::default();
            let show = &self.show;
            self.gpu.render(Request { show, levels: &levels, time: 1.0, beat: 0.0, flash, quality: 540, shots: vec![shot] });
            self.gpu.wait();
            let p = self.rx.recv().unwrap();
            move |x, y| {
                let i = ((y * p.h as f32) as usize * p.w as usize + (x * p.w as f32) as usize) * 4;
                [0, 1, 2].map(|c| p.rgba[i + c] as i32)
            }
        }
    }

    fn near(got: [i32; 3], want: [i32; 3]) {
        assert!(got.iter().zip(want).all(|(a, b)| (a - b).abs() <= 4), "{got:?} statt {want:?}");
    }

    #[test]
    fn layers_blend_modes_and_opacity() {
        let mut rig = Rig::new([200, 100, 50, 255], [100, 100, 200, 255]);
        let expected = [
            (Blend::Normal, [200, 100, 50]),
            (Blend::Add, [255, 200, 250]),
            (Blend::Screen, [222, 161, 211]),
            (Blend::Multiply, [78, 39, 39]),
            (Blend::Overlay, [157, 78, 167]),
            (Blend::Difference, [100, 0, 150]),
            (Blend::Lighten, [200, 100, 200]),
            (Blend::Darken, [100, 100, 50]),
            (Blend::Subtract, [0, 0, 150]),
        ];
        for (mode, want) in expected {
            rig.show.p.scene.layers[0].blend = mode;
            let px = rig.shoot(Shot::Preview, 0.0);
            near(px(0.75, 0.75), want);
            near(px(0.25, 0.25), [100, 100, 200]);
        }
        rig.show.p.scene.layers[0].blend = Blend::Normal;
        rig.show.p.scene.layers[0].opacity = 0.5;
        near(rig.shoot(Shot::Preview, 0.0)(0.75, 0.75), [150, 100, 125]);
    }

    #[test]
    fn program_changes_only_with_the_transition() {
        let mut rig = Rig::new([255, 0, 0, 255], [0, 0, 255, 255]);
        near(rig.shoot(Shot::Program, 0.0)(0.75, 0.75), [0, 0, 0]);
        rig.show.scrub(0.5);
        near(rig.shoot(Shot::Program, 0.0)(0.75, 0.75), [128, 0, 0]);
        for (style, left, right) in [
            (TransitionStyle::Wipe, [0, 0, 255], [0, 0, 0]),
            (TransitionStyle::Push, [0, 0, 0], [0, 0, 255]),
            (TransitionStyle::Dip, [0, 0, 0], [0, 0, 0]),
        ] {
            rig.show.p.transition.style = style;
            let px = rig.shoot(Shot::Remote, 0.0);
            near(px(0.25, 0.25), left);
            near(px(0.8, 0.25), right);
        }
        rig.show.scrub(1.0);
        near(rig.shoot(Shot::Remote, 0.0)(0.75, 0.75), [255, 0, 0]);
    }

    #[test]
    fn looks_chroma_key_and_strobe() {
        let mut rig = Rig::new([0, 255, 0, 255], [40, 80, 120, 255]);
        rig.show.p.scene.chroma.on = true;
        near(rig.shoot(Shot::Preview, 0.0)(0.75, 0.75), [40, 80, 120]);
        rig.show.p.scene.chroma.on = false;
        rig.show.p.scene.filter = Filter::Invert;
        rig.show.p.scene.clips[1].filter = Some(Filter::Mono);
        let px = rig.shoot(Shot::Preview, 0.0);
        near(px(0.25, 0.25), [215, 175, 135]);
        near(px(0.75, 0.75), [182, 182, 182]);
        near(rig.shoot(Shot::Preview, 0.5)(0.25, 0.25), [235, 215, 195]);
    }

    #[test]
    fn generators_and_visualizers_draw_something() {
        let mut rig = Rig::new([0; 4], [0; 4]);
        rig.show.p.scene = Scene::default();
        rig.show.add_clips(vec![Clip { kind: Kind::Generator, ..Default::default() }]);
        let lit = |px: &dyn Fn(f32, f32) -> [i32; 3]| {
            (0..400).filter(|i| px((i % 20) as f32 / 20.0, (i / 20) as f32 / 20.0).iter().sum::<i32>() > 40).count()
        };
        use Generator as G;
        for g in [G::Plasma, G::Tunnel, G::Bars, G::Rings, G::Noise, G::Kaleido, G::Gradient, G::Strobe, G::Checker] {
            rig.show.p.scene.clips[0].generator = g;
            let n = lit(&rig.shoot(Shot::Preview, 0.0));
            assert!(n > 40, "{g:?} zeichnet nur {n} Punkte");
        }
        rig.show.p.scene.clips.clear();
        rig.show.p.scene.viz.rect = Rect::FULL;
        use VizStyle as V;
        for v in [V::Bars, V::Mirror, V::Wave, V::Scope, V::Circle, V::Radial, V::Spectrum, V::Pulse] {
            rig.show.p.scene.viz.style = v;
            let n = lit(&rig.shoot(Shot::Preview, 0.0));
            assert!(n > 2, "{v:?} zeichnet nur {n} Punkte");
        }
    }
}
