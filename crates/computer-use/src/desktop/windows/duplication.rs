//! Opportunistic desktop duplication for sustained large reads. Every
//! request still obtains a new picture. Timeouts, pointer-only notifications,
//! unsupported outputs and device loss all leave the GDI read available.
use super::{Bitmap, Display, PhysicalPixels, Point, Region, monitor_at, verify_display};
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
        Graphics::Gdi::{BITMAP, DeleteObject, GetObjectW},
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        UI::WindowsAndMessaging::{
            CURSOR_SHOWING, CURSORINFO, GetCursorInfo, GetIconInfo, ICONINFO,
        },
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
    pub(super) fn start(&mut self, display: &Display, size: Point) {
        if matches!(self, Self::Cold) {
            let display = display.clone();
            *self = thread::Builder::new()
                .name("cyberhand-duplication".into())
                .spawn(move || Device::open(display, size))
                .map_or(Self::Unavailable, |task| {
                    Self::Starting(Startup(Some(task)))
                });
        }
    }

    pub(super) fn read(&mut self, at: Point) -> Option<&[u8]> {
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
        let mapped = match device.read(at) {
            Ok(Some(frame)) => {
                device.misses = 0;
                frame
            }
            Ok(None) if device.misses < 3 => {
                device.misses += 1;
                return None;
            }
            Err(_) | Ok(None) => {
                // A lost output may now name a different monitor. Also
                // retire the device after four consecutive fallbacks so
                // static outputs do not keep paying for two capture paths.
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
    origin: Point,
    size: Point,
    separate_pointer: bool,
    cursor: CursorCheck,
    misses: u8,
    mapped: bool,
    packed: Vec<u8>,
    // COM releases may execute code in either module. Fields drop in order.
    _d3d: Module,
    _dxgi: Module,
}

impl Device {
    fn open(display: Display, size: Point) -> Result<Self> {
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
            let [w, h] = size;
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
                origin: display.origin,
                size,
                separate_pointer: false,
                cursor: CursorCheck::default(),
                misses: 0,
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

    fn read(&mut self, at: Point) -> Result<Option<D3D11_MAPPED_SUBRESOURCE>> {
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
            let cursor = CursorCheck::current()?;
            let mut copied = false;
            for wait in [0, 17] {
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource = None;
                match self
                    .duplication
                    .AcquireNextFrame(wait, &mut info, &mut resource)
                {
                    // A fast encoder can finish before the next refresh.
                    // Allow up to one 60 Hz refresh, even on an empty
                    // queue. After a miss, fall back immediately on an
                    // empty queue until a presentation signals activity.
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        if wait == 0 && self.misses == 0 {
                            continue;
                        }
                        return Ok(None);
                    }
                    result => result?,
                }
                if info.LastMouseUpdateTime != 0 {
                    self.separate_pointer = info.PointerPosition.Visible.as_bool();
                }
                if info.LastPresentTime < requested {
                    self.duplication.ReleaseFrame()?;
                    continue;
                }
                let result = self.copy(resource, at);
                self.duplication.ReleaseFrame()?;
                result?;
                copied = true;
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
            let [w, h] = self.size;
            ensure!(
                !data.pData.is_null()
                    && pitch >= w as usize * 4
                    && pitch <= isize::MAX as usize / h as usize,
                "invalid mapped desktop texture"
            );
            let region = Region {
                at,
                size: self.size,
            };
            if !self.separate_pointer && !self.cursor.matches(cursor, region, data)? {
                self.unmap();
                return Ok(None);
            }
            Ok(Some(data))
        }
    }

    fn copy(&mut self, resource: Option<IDXGIResource>, at: Point) -> Result<()> {
        let source = resource
            .context("missing desktop texture")?
            .cast::<ID3D11Texture2D>()?;
        // The texture is output-local, while cursor verification and GDI
        // use absolute coordinates. A crop can move while the device opens.
        let [x, y] = [at[0] - self.origin[0], at[1] - self.origin[1]];
        let area = D3D11_BOX {
            left: x as u32,
            top: y as u32,
            right: (x + self.size[0]) as u32,
            bottom: (y + self.size[1]) as u32,
            front: 0,
            back: 1,
        };
        // SAFETY: the complete crop was checked against this output before
        // acquisition. Its dimensions match the immutable staging texture.
        unsafe {
            self.context
                .CopySubresourceRegion(&self.staging, 0, 0, 0, 0, &source, 0, Some(&area));
        }
        Ok(())
    }

    fn pixels(&mut self, data: D3D11_MAPPED_SUBRESOURCE) -> &[u8] {
        let width = self.size[0] as usize * 4;
        let height = self.size[1] as usize;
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

// Some drivers report an invisible DXGI pointer even when GetCursorInfo
// reports a visible hardware cursor. Compare the entire cursor footprint
// against GDI. Only a match permits use of the fresh GPU frame. The small
// reference is never copied into an image or used to answer a request.
#[derive(Default)]
struct CursorCheck {
    reference: Option<(Region, Vec<u8>)>,
}

impl CursorCheck {
    fn current() -> Result<CURSORINFO> {
        let mut cursor = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: the capture thread is in the physical coordinate space.
        ensure!(
            unsafe { GetCursorInfo(&mut cursor) } != 0,
            "cursor unavailable"
        );
        Ok(cursor)
    }

    fn bounds(cursor: &CURSORINFO, region: Region) -> Result<Option<Region>> {
        if cursor.flags & CURSOR_SHOWING == 0 {
            return Ok(None);
        }
        let mut icon = ICONINFO::default();
        let mut mask = BITMAP::default();
        // SAFETY: GetIconInfo transfers two bitmap handles for a color
        // cursor or a double-height mask alone for a monochrome cursor.
        // Release all returned handles even when inspecting the mask fails.
        unsafe {
            ensure!(
                GetIconInfo(cursor.hCursor, &mut icon) != 0,
                "cursor shape unavailable"
            );
            let len = size_of::<BITMAP>() as i32;
            let got = GetObjectW(icon.hbmMask, len, (&raw mut mask).cast());
            DeleteObject(icon.hbmMask);
            if icon.hbmColor.is_null() {
                mask.bmHeight /= 2;
            } else {
                DeleteObject(icon.hbmColor);
            }
            ensure!(got == len, "cursor bounds unavailable");
            // An application can supply its own cursor. Never let that
            // expand the small verification buffer into a second screen.
            ensure!(
                (1..=256).contains(&mask.bmWidth) && (1..=256).contains(&mask.bmHeight),
                "unsupported cursor size"
            );
        }
        // Clip in wide coordinates. A hotspot can lie outside the crop
        // while part of the cursor still overlaps its first row or column.
        let [x, y] = region.at.map(i64::from);
        let [w, h] = region.size.map(i64::from);
        let left = i64::from(cursor.ptScreenPos.x) - i64::from(icon.xHotspot);
        let top = i64::from(cursor.ptScreenPos.y) - i64::from(icon.yHotspot);
        let (a, b) = (x.max(left), y.max(top));
        let width = (x + w).min(left + i64::from(mask.bmWidth)) - a;
        let height = (y + h).min(top + i64::from(mask.bmHeight)) - b;
        Ok((width > 0 && height > 0).then_some(Region {
            at: [a as i32, b as i32],
            size: [width as i32, height as i32],
        }))
    }

    fn matches(
        &mut self,
        cursor: CURSORINFO,
        region: Region,
        data: D3D11_MAPPED_SUBRESOURCE,
    ) -> Result<bool> {
        if let Some(area) = Self::bounds(&cursor, region)? {
            let x = (area.at[0] - region.at[0]) as usize;
            let y = (area.at[1] - region.at[1]) as usize;
            let width = area.size[0] as usize * 4;
            let same = |bytes: &[u8]| {
                bytes
                    .chunks_exact(width)
                    .enumerate()
                    .all(|(row, expected)| {
                        let offset = (y + row) * data.RowPitch as usize + x * 4;
                        // SAFETY: bounds clipped the area to the checked live
                        // mapping. Each reference contains exactly area.size
                        // pixels. The fourth byte has no color information.
                        let actual = unsafe {
                            std::slice::from_raw_parts(data.pData.cast::<u8>().add(offset), width)
                        };
                        expected
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .zip(actual.as_chunks::<4>().0)
                            .all(|(a, b)| a[..3] == b[..3])
                    })
            };
            if !matches!(&self.reference, Some((old, bytes)) if *old == area && same(bytes)) {
                let mut bitmap = Bitmap::new(area.size)?;
                let bytes = bitmap.capture(area)?;
                if !same(bytes) {
                    return Ok(false);
                }
                self.reference = Some((area, bytes.to_vec()));
            }
        }
        let now = Self::current()?;
        Ok(now.flags == cursor.flags
            && now.hCursor == cursor.hCursor
            && now.ptScreenPos.x == cursor.ptScreenPos.x
            && now.ptScreenPos.y == cursor.ptScreenPos.y)
    }
}
