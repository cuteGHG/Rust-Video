//! Videos und Kameras über Windows Media Foundation – mit Hardware-Decoding, falls möglich.

use crate::media::{Decoder, Frame, Pixels};
use windows::core::{w, Interface, Result as WinResult, GUID, HSTRING, PWSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::LoadLibraryW;

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

pub struct Reader {
    reader: IMFSourceReader,
    /// Kodierte Größe (kann Füllzeilen enthalten) und sichtbarer Ausschnitt.
    coded: (usize, usize),
    visible: (usize, usize),
    bt601: bool,
    full_range: bool,
    rotation: u32,
    duration: f64,
    camera: bool,
}

/// Windows-N-Editionen haben kein Media Foundation; die DLLs werden deshalb verzögert geladen.
fn init() -> Result<(), String> {
    unsafe {
        for dll in [w!("mfplat.dll"), w!("mfreadwrite.dll"), w!("mf.dll")] {
            LoadLibraryW(dll).map_err(|_| "Windows Media Foundation fehlt (Media Feature Pack installieren)")?;
        }
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| e.message())
    }
}

fn attributes() -> WinResult<IMFAttributes> {
    let mut a = None;
    unsafe { MFCreateAttributes(&mut a, 4)? };
    Ok(a.unwrap())
}

unsafe fn d3d_manager() -> WinResult<IMFDXGIDeviceManager> {
    let mut device: Option<ID3D11Device> = None;
    let flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        HMODULE::default(),
        flags,
        None,
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        None,
    )?;
    let device = device.unwrap();
    let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
    let (mut token, mut manager) = (0, None);
    MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
    let manager = manager.unwrap();
    manager.ResetDevice(&device, token)?;
    Ok(manager)
}

fn camera_attributes() -> WinResult<IMFAttributes> {
    let a = attributes()?;
    unsafe {
        a.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
    }
    Ok(a)
}

/// Angeschlossene Kameras als (Kennung, Name).
pub fn cameras() -> Vec<(String, String)> {
    unsafe fn text(a: &IMFActivate, key: &GUID) -> WinResult<String> {
        let (mut p, mut len) = (PWSTR::null(), 0);
        a.GetAllocatedString(key, &mut p, &mut len)?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        Ok(s)
    }
    let list = || -> WinResult<Vec<(String, String)>> {
        unsafe {
            let (mut items, mut n) = (std::ptr::null_mut(), 0);
            MFEnumDeviceSources(&camera_attributes()?, &mut items, &mut n)?;
            let mut out = Vec::new();
            for i in 0..n as usize {
                // `read` übernimmt den Besitz, damit jedes Gerät freigegeben wird.
                let Some(a) = std::ptr::read(items.add(i)) else { continue };
                let id = text(&a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK);
                if let (Ok(id), Ok(name)) = (id, text(&a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)) {
                    out.push((id, name));
                }
            }
            CoTaskMemFree(Some(items as _));
            Ok(out)
        }
    };
    init().ok().and_then(|_| list().ok()).unwrap_or_default()
}

impl Reader {
    pub fn file(path: &str, hardware: bool) -> Result<Self, String> {
        init()?;
        (|| unsafe {
            let a = Self::reader_attributes(hardware)?;
            Self::new(MFCreateSourceReaderFromURL(&HSTRING::from(path), &a)?, false)
        })()
        .map_err(|e| e.message())
    }

    pub fn camera(id: &str) -> Result<Self, String> {
        init()?;
        (|| unsafe {
            let a = camera_attributes()?;
            a.SetString(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, &HSTRING::from(id))?;
            let source = MFCreateDeviceSource(&a)?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, &Self::reader_attributes(false)?)?;
            Self::pick_camera_mode(&reader);
            Self::new(reader, true)
        })()
        .map_err(|e| format!("Kamera nicht verfügbar: {}. Evtl. nutzt sie ein anderes Programm.", e.message()))
    }

    unsafe fn reader_attributes(hardware: bool) -> WinResult<IMFAttributes> {
        let a = attributes()?;
        a.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        if hardware {
            a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            a.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &d3d_manager()?)?;
        }
        Ok(a)
    }

    /// Größte Auflösung bis 1080p mit mindestens 24 Bildern/s wählen.
    unsafe fn pick_camera_mode(reader: &IMFSourceReader) {
        let mut best: Option<(u64, IMFMediaType)> = None;
        for i in 0.. {
            let Ok(t) = reader.GetNativeMediaType(VIDEO, i) else { break };
            let (size, rate) = (t.GetUINT64(&MF_MT_FRAME_SIZE), t.GetUINT64(&MF_MT_FRAME_RATE));
            let (Ok(size), Ok(rate)) = (size, rate) else { continue };
            let (w, h) = (size >> 32, size & 0xffff_ffff);
            let fps = (rate >> 32) / (rate & 0xffff_ffff).max(1);
            if h <= 1080 && fps >= 24 && best.as_ref().is_none_or(|b| w * h > b.0) {
                best = Some((w * h, t));
            }
        }
        if let Some((_, t)) = best {
            let _ = reader.SetCurrentMediaType(VIDEO, None, &t);
        }
    }

    unsafe fn new(reader: IMFSourceReader, camera: bool) -> WinResult<Self> {
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(VIDEO, true)?;
        let native = reader.GetNativeMediaType(VIDEO, 0)?;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        reader.SetCurrentMediaType(VIDEO, None, &t)?;
        let duration = reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .ok()
            .and_then(|v| u64::try_from(&v).ok())
            .map_or(0.0, |d| d as f64 / 1e7);
        let rotation = native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) / 90 % 4;
        let mut r = Self {
            reader,
            coded: (0, 0),
            visible: (0, 0),
            bt601: false,
            full_range: false,
            // MF gibt an, wie weit das Bild gegen den Uhrzeigersinn gedreht *ist*.
            rotation,
            duration,
            camera,
        };
        r.refresh()?;
        Ok(r)
    }

    unsafe fn refresh(&mut self) -> WinResult<()> {
        let t = self.reader.GetCurrentMediaType(VIDEO)?;
        let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
        self.coded = ((size >> 32) as usize, (size & 0xffff_ffff) as usize);
        let mut blob = [0u8; std::mem::size_of::<MFVideoArea>()];
        self.visible = match t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut blob, None) {
            Ok(()) => {
                let area = std::ptr::read_unaligned(blob.as_ptr() as *const MFVideoArea).Area;
                (area.cx as usize, area.cy as usize)
            }
            Err(_) => self.coded,
        };
        self.visible = (self.visible.0.min(self.coded.0) & !1, self.visible.1.min(self.coded.1) & !1);
        self.bt601 = match t.GetUINT32(&MF_MT_YUV_MATRIX) {
            Ok(m) => m == MFVideoTransferMatrix_BT601.0 as u32,
            Err(_) => self.coded.1 < 720,
        };
        self.full_range = t.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE) == Ok(MFNominalRange_0_255.0 as u32);
        Ok(())
    }

    unsafe fn read(&mut self) -> WinResult<Option<Frame>> {
        loop {
            let (mut flags, mut ts, mut sample) = (0u32, 0i64, None);
            self.reader.ReadSample(VIDEO, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                self.refresh()?;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
            let Some(sample) = sample else { continue };
            let duration = sample.GetSampleDuration().map_or(1.0 / 30.0, |d| d as f64 / 1e7);
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut data, None, Some(&mut len))?;
            let px = nv12(std::slice::from_raw_parts(data, len as usize), self.coded, self.visible);
            buffer.Unlock()?;
            let Some(px) = px else { return Err(MF_E_INVALIDMEDIATYPE.into()) };
            return Ok(Some(Frame {
                pts: if self.camera { 0.0 } else { ts as f64 / 1e7 },
                duration,
                w: self.visible.0 as u32,
                h: self.visible.1 as u32,
                px: Pixels::Nv12(px),
                bt601: self.bt601,
                full_range: self.full_range,
                rotation: self.rotation,
            }));
        }
    }
}

/// Schneidet Füllbytes des Decoders ab.
fn nv12(data: &[u8], (cw, ch): (usize, usize), (w, h): (usize, usize)) -> Option<Vec<u8>> {
    let stride = data.len() * 2 / (3 * ch.max(1));
    if w == 0 || h == 0 || stride < cw || data.len() < stride * ch * 3 / 2 {
        return None;
    }
    let mut out = Vec::with_capacity(w * h * 3 / 2);
    for row in (0..h).chain(ch..ch + h / 2) {
        out.extend_from_slice(&data[row * stride..][..w]);
    }
    Some(out)
}

impl Decoder for Reader {
    fn next(&mut self) -> Result<Option<Frame>, String> {
        unsafe { self.read() }.map_err(|e| e.message())
    }

    fn rewind(&mut self) -> Result<(), String> {
        unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(0i64)) }.map_err(|e| e.message())
    }

    fn duration(&self) -> f64 {
        self.duration
    }
}
