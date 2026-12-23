use std::sync::Arc;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::{Direct3D::*, Direct3D12::*, Dxgi::Common::*, Dxgi::*};
use windows::Win32::UI::WindowsAndMessaging::*;
use winit::{application::ApplicationHandler, event::WindowEvent, event_loop::*, window::*, raw_window_handle::*};
use winit::platform::windows::WindowAttributesExtWindows;

fn messages(q: &Option<IDXGIInfoQueue>) {
    let Some(q) = q else { return };
    unsafe {
        for i in 0..q.GetNumStoredMessages(DXGI_DEBUG_ALL) {
            let mut n = 0;
            let _ = q.GetMessage(DXGI_DEBUG_ALL, i, None, &mut n);
            let mut b = vec![0u64; n / 8 + 1];
            let m = b.as_mut_ptr() as *mut DXGI_INFO_QUEUE_MESSAGE;
            if q.GetMessage(DXGI_DEBUG_ALL, i, Some(m), &mut n).is_ok() {
                println!("      DXGI: {}", String::from_utf8_lossy(std::slice::from_raw_parts((*m).pDescription, (*m).DescriptionByteLength)));
            }
        }
        q.ClearStoredMessages(DXGI_DEBUG_ALL);
    }
}

fn probe(name: &str, hwnd: HWND) {
    unsafe {
        let info: Option<IDXGIInfoQueue> = DXGIGetDebugInterface1(0).ok();
        let mut r = RECT::default();
        let _ = GetClientRect(hwnd, &mut r);
        println!("== {name}: IsWindow {} sichtbar {} style {:x} ex {:x} client {}x{} debug {}", IsWindow(Some(hwnd)).as_bool(), IsWindowVisible(hwnd).as_bool(),
            GetWindowLongPtrW(hwnd, GWL_STYLE), GetWindowLongPtrW(hwnd, GWL_EXSTYLE), r.right, r.bottom, info.is_some());
        let f: IDXGIFactory4 = CreateDXGIFactory2(if info.is_some() { DXGI_CREATE_FACTORY_DEBUG } else { DXGI_CREATE_FACTORY_FLAGS(0) }).or_else(|_| CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))).unwrap();
        let mut tear = BOOL(0);
        let hr = f.cast::<IDXGIFactory5>().and_then(|f| f.CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING, &mut tear as *mut _ as _, 4));
        println!("   tearing {hr:?} {}", tear.as_bool());
        let a: IDXGIAdapter1 = f.EnumAdapters1(0).unwrap();
        println!("   adapter {}", String::from_utf16_lossy(&a.GetDesc1().unwrap().Description).trim_end_matches('\0'));
        let mut d: Option<ID3D12Device> = None;
        D3D12CreateDevice(&a, D3D_FEATURE_LEVEL_11_0, &mut d).unwrap();
        let q: ID3D12CommandQueue = d.unwrap().CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
        messages(&info);
        for (what, flags, alpha, buffers, effect, scaling) in [
            ("nichts", 0, DXGI_ALPHA_MODE_UNSPECIFIED, 2, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_SCALING_STRETCH),
            ("sequential", 0, DXGI_ALPHA_MODE_UNSPECIFIED, 2, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_SCALING_NONE),
            ("ignore", 0, DXGI_ALPHA_MODE_IGNORE, 3, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_SCALING_STRETCH),
            ("waitable", 64, DXGI_ALPHA_MODE_IGNORE, 3, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_SCALING_STRETCH),
            ("tearing", 2048, DXGI_ALPHA_MODE_IGNORE, 3, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_SCALING_STRETCH),
            ("beides", 2112, DXGI_ALPHA_MODE_IGNORE, 3, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_SCALING_STRETCH),
        ] {
            let desc = DXGI_SWAP_CHAIN_DESC1 { Width: r.right as u32, Height: r.bottom as u32, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT, BufferCount: buffers, Scaling: scaling, SwapEffect: effect, AlphaMode: alpha, Flags: flags, ..Default::default() };
            let r = f.CreateSwapChainForHwnd(&q, hwnd, &desc, None, None);
            println!("   {what:11} {:?}", r.as_ref().map(|_| "ok").map_err(|e| e.code()));
            messages(&info);
        }
    }
}

struct App;
impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        let m = el.primary_monitor().or(el.available_monitors().next()).unwrap();
        let base = || Window::default_attributes().with_title("probe");
        let full = |m: &winit::monitor::MonitorHandle| Some(Fullscreen::Borderless(Some(m.clone())));
        let cases = vec![
            ("einfach", base()),
            ("ohne Rahmen", base().with_decorations(false)),
            ("Vollbild", base().with_fullscreen(full(&m))),
            ("oben", base().with_window_level(WindowLevel::AlwaysOnTop)),
            ("wie App", base().with_position(m.position()).with_inner_size(m.size()).with_decorations(false).with_window_level(WindowLevel::AlwaysOnTop).with_active(false).with_fullscreen(full(&m)).with_skip_taskbar(true)),
        ];
        let mut keep = vec![];
        for (name, attrs) in cases {
            let w = Arc::new(el.create_window(attrs).unwrap());
            let RawWindowHandle::Win32(h) = w.window_handle().unwrap().as_raw() else { panic!() };
            probe(name, HWND(h.hwnd.get() as _));
            keep.push((name, w, h.hwnd.get()));
        }
        // aus einem anderen Thread, während hier Nachrichten laufen
        let proxy: Vec<_> = keep.iter().map(|k| (k.0, k.2)).collect();
        std::mem::forget(keep);
        std::thread::spawn(move || {
            for (n, h) in proxy { probe(&format!("{n}, anderer Thread"), HWND(h as _)); }
            std::process::exit(0);
        });
    }
    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}
fn main() {
    let el = EventLoop::new().unwrap();
    el.run_app(&mut App).unwrap();
}
