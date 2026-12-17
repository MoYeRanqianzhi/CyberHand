//! Opportunistic desktop duplication for sustained large reads. Every
//! request still obtains a new picture. Timeouts, pointer-only notifications,
//! unsupported outputs and device loss all leave the GDI read available.
use super::{Display, PhysicalPixels, Region, monitor_at, verify_display};
use anyhow::{Context, Result, ensure};
use std::{ffi::c_void, ptr, thread};
use windows::{
    Win32::{
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL},
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
        System::Performance::QueryPerformanceCounter,
    },
    core::{GUID, HRESULT, Interface},
};
use windows_sys::{
    Win32::{
        Foundation::FreeLibrary,
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        UI::WindowsAndMessaging::{CURSOR_SHOWING, CURSORINFO, GetCursorInfo},
    },
    core::w,
};

#[derive(Default)]
pub(super) enum Stream {
    #[default]
    Cold,
    Starting(Startup),
    Active(Box<Device>),
    Unavailable,
}

// Changing rectangles must not leave a growing set of detached graphics
// initializers running in the background. A dropped stream waits for its
// one outstanding open, including the release of any unused COM references.
pub(super) struct Startup(Option<thread::JoinHandle<Result<Device>>>);

impl Drop for Startup {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            let _ = task.join();
        }
    }
}

impl Stream {
    pub(super) fn start(&mut self, display: &Display, region: Region) {
        if matches!(self, Self::Cold) {
            let display = display.clone();
            *self = thread::Builder::new()
                .name("cyberhand-duplication".into())
                .spawn(move || Device::open(display, region))
                .map_or(Self::Unavailable, |task| {
                    Self::Starting(Startup(Some(task)))
                });
        }
    }

    pub(super) fn read(&mut self) -> Option<&[u8]> {
        if let Self::Starting(Startup(task)) = self
            && task.as_ref()?.is_finished()
        {
            *self = match task.take()?.join() {
                Ok(Ok(device)) => Self::Active(Box::new(device)),
                _ => Self::Unavailable,
            };
        }
        let Self::Active(device) = self else {
            return None;
        };
        let mapped = match device.read() {
            Ok(frame) => frame?,
            Err(_) => {
                // A lost output may now name a different monitor. Never
                // rebind it implicitly or repeatedly try a failing driver.
                *self = Self::Unavailable;
                return None;
            }
        };
        // Borrow the still-live device only after the failure path above
        // has had a chance to discard it.
        let Self::Active(device) = self else {
            unreachable!()
        };
        Some(device.pixels(mapped))
    }
}

// Use the system directory exclusively. Importing the entry points at link
// time would load the graphics stack even in a one-shot pointer reader.
struct Module(usize);

impl Module {
    fn open(name: *const u16) -> Result<Self> {
        // SAFETY: the names are static, NUL-terminated UTF-16 literals.
        let module = unsafe { LoadLibraryExW(name, ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        ensure!(!module.is_null(), "graphics module unavailable");
        Ok(Self(module as usize))
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: a Module owns precisely one loader reference.
        unsafe { FreeLibrary(self.0 as _) };
    }
}

type FactoryFn = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
type DeviceFn = unsafe extern "system" fn(
    *mut c_void,
    i32,
    *mut c_void,
    u32,
    *const D3D_FEATURE_LEVEL,
    u32,
    u32,
    *mut *mut c_void,
    *mut D3D_FEATURE_LEVEL,
    *mut *mut c_void,
) -> HRESULT;

pub(super) struct Device {
    duplication: IDXGIOutputDuplication,
    context: ID3D11DeviceContext,
    staging: ID3D11Texture2D,
    area: D3D11_BOX,
    display: Display,
    separate_pointer: bool,
    mapped: bool,
    packed: Vec<u8>,
    // COM releases may execute code in either module. Fields drop in order.
    _d3d: Module,
    _dxgi: Module,
}

impl Device {
    fn open(display: Display, region: Region) -> Result<Self> {
        let _dpi = PhysicalPixels::enter()?;
        let dxgi = Module::open(w!("dxgi.dll"))?;
        let d3d = Module::open(w!("d3d11.dll"))?;
        // SAFETY: these are the native CreateDXGIFactory1 and D3D11CreateDevice
        // ABIs. The factory and device outputs each transfer a COM reference.
        // No single-threaded creation flag is used. The initialization thread
        // transfers exclusive ownership of the immediate context on join.
        unsafe {
            let factory_fn: FactoryFn = std::mem::transmute(
                GetProcAddress(dxgi.0 as _, c"CreateDXGIFactory1".as_ptr().cast())
                    .context("DXGI unavailable")?,
            );
            let device_fn: DeviceFn = std::mem::transmute(
                GetProcAddress(d3d.0 as _, c"D3D11CreateDevice".as_ptr().cast())
                    .context("Direct3D unavailable")?,
            );
            let mut factory = ptr::null_mut();
            factory_fn(&IDXGIFactory1::IID, &mut factory).ok()?;
            let factory = IDXGIFactory1::from_raw(factory);
            verify_display(&display)?;
            let monitor = monitor_at(display.origin);
            let (adapter, output) = 'search: {
                for i in 0.. {
                    let adapter = factory.EnumAdapters1(i)?;
                    for j in 0.. {
                        let output = match adapter.EnumOutputs(j) {
                            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                            result => result?,
                        };
                        let info = output.GetDesc()?;
                        if info.AttachedToDesktop.as_bool() && info.Monitor.0 == monitor {
                            break 'search (adapter, output.cast::<IDXGIOutput1>()?);
                        }
                    }
                }
                anyhow::bail!("output unavailable")
            };
            let mut device = ptr::null_mut();
            let mut context = ptr::null_mut();
            device_fn(
                adapter.as_raw(),
                D3D_DRIVER_TYPE_UNKNOWN.0,
                ptr::null_mut(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT.0,
                ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut device,
                ptr::null_mut(),
                &mut context,
            )
            .ok()?;
            let device = ID3D11Device::from_raw(device);
            let context = ID3D11DeviceContext::from_raw(context);
            let duplication = output.DuplicateOutput(&device)?;
            let desc = duplication.GetDesc();
            ensure!(
                desc.Rotation == DXGI_MODE_ROTATION_IDENTITY
                    && desc.ModeDesc.Format == DXGI_FORMAT_B8G8R8A8_UNORM
                    && desc.ModeDesc.Width == display.width as u32
                    && desc.ModeDesc.Height == display.height as u32,
                "non-native duplication surface"
            );
            let [x, y] = display.local_point(region.at)?;
            let [w, h] = region.size;
            let area = D3D11_BOX {
                left: x as u32,
                top: y as u32,
                right: (x + w) as u32,
                bottom: (y + h) as u32,
                front: 0,
                back: 1,
            };
            let mut staging = None;
            device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: w as u32,
                    Height: h as u32,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut staging),
            )?;
            verify_display(&display)?;
            Ok(Self {
                duplication,
                context,
                staging: staging.context("missing staging texture")?,
                area,
                display,
                separate_pointer: false,
                mapped: false,
                packed: Vec::new(),
                _d3d: d3d,
                _dxgi: dxgi,
            })
        }
    }

    fn unmap(&mut self) {
        if std::mem::take(&mut self.mapped) {
            // SAFETY: only a successful Map sets mapped. The unique borrow
            // rules out a consumer still reading the previous picture.
            unsafe { self.context.Unmap(&self.staging, 0) };
        }
    }

    fn read(&mut self) -> Result<Option<D3D11_MAPPED_SUBRESOURCE>> {
        self.unmap();
        // SAFETY: the exclusive stream holds at most one acquired frame.
        // Every successful acquire is paired with a release, including on
        // a rejected pointer update or a failed copy.
        unsafe {
            // A pending notification may predate the request, even after
            // the target's new pixels are already readable through GDI.
            // LastPresentTime uses the same QPC clock. Discard a queued
            // frame and allow one bounded wait for a newer presentation.
            let mut requested = 0;
            QueryPerformanceCounter(&mut requested)?;
            let mut copied = false;
            for wait in [0, 12] {
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource = None;
                match self
                    .duplication
                    .AcquireNextFrame(wait, &mut info, &mut resource)
                {
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                    result => result?,
                }
                if info.LastMouseUpdateTime != 0 {
                    self.separate_pointer = info.PointerPosition.Visible.as_bool();
                }
                if info.LastPresentTime < requested {
                    self.duplication.ReleaseFrame()?;
                    continue;
                }
                let result = self.copy(resource);
                self.duplication.ReleaseFrame()?;
                copied = result?;
                break;
            }
            if !copied {
                return Ok(None);
            }
            // The copy was submitted while the acquired texture was valid.
            // Map synchronizes that copy on our own staging resource.
            let mut data = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut data))?;
            self.mapped = true;
            let pitch = data.RowPitch as usize;
            let height = (self.area.bottom - self.area.top) as usize;
            ensure!(
                !data.pData.is_null()
                    && pitch >= (self.area.right - self.area.left) as usize * 4
                    && pitch <= isize::MAX as usize / height,
                "invalid mapped desktop texture"
            );
            Ok(Some(data))
        }
    }

    fn copy(&mut self, resource: Option<IDXGIResource>) -> Result<bool> {
        // A software cursor baked into the surface cannot be removed safely.
        if !self.separate_pointer {
            let mut cursor = CURSORINFO {
                cbSize: size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: the thread already uses physical monitor coordinates.
            ensure!(
                unsafe { GetCursorInfo(&mut cursor) } != 0,
                "cursor unavailable"
            );
            if cursor.flags == CURSOR_SHOWING
                && self
                    .display
                    .contains([cursor.ptScreenPos.x, cursor.ptScreenPos.y])
            {
                return Ok(false);
            }
        }
        let source = resource
            .context("missing desktop texture")?
            .cast::<ID3D11Texture2D>()?;
        // SAFETY: region and format were checked against the selected output.
        unsafe {
            self.context.CopySubresourceRegion(
                &self.staging,
                0,
                0,
                0,
                0,
                &source,
                0,
                Some(&self.area),
            );
        }
        Ok(true)
    }

    fn pixels(&mut self, data: D3D11_MAPPED_SUBRESOURCE) -> &[u8] {
        let width = (self.area.right - self.area.left) as usize * 4;
        let height = (self.area.bottom - self.area.top) as usize;
        let pitch = data.RowPitch as usize;
        let src = data.pData.cast::<u8>();
        // SAFETY: read checked the extent and pitch of the live mapping.
        // A tightly packed texture stays mapped until the next read or
        // Drop. For padded textures never expose or read padding bytes.
        unsafe {
            if pitch == width {
                return std::slice::from_raw_parts(src, width * height);
            }
            self.packed.resize(width * height, 0);
            for (row, dst) in self.packed.chunks_exact_mut(width).enumerate() {
                ptr::copy_nonoverlapping(src.add(row * pitch), dst.as_mut_ptr(), width);
            }
        }
        self.unmap();
        &self.packed
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.unmap();
    }
}
