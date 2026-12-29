//! The desktop chooses a click recipient before winit delivers a pointer
//! event. Give it the glass silhouette, independent of animated opacity,
//! so another application can receive the very first click in the margins.
use super::Frame;
use crate::placement::{Footprint, GLASS_HEIGHT, Glass, HistoryBar, center_y};
use anyhow::Result;
use std::sync::Arc;
use winit::{dpi::PhysicalSize, window::Window};

pub(super) struct InputRegion {
    window: Arc<Window>,
    size: PhysicalSize<u32>,
    outline: Outline,
    #[cfg(target_os = "linux")]
    pub(super) display: super::x11::Display,
}

impl InputRegion {
    pub fn new(window: Arc<Window>, size: PhysicalSize<u32>) -> Result<Self> {
        Ok(Self {
            window,
            size,
            outline: Outline::default(),
            #[cfg(target_os = "linux")]
            display: super::x11::Display::open()?,
        })
    }

    pub fn resize(&mut self, size: PhysicalSize<u32>) {
        self.size = size;
        self.outline = Outline::default();
    }

    pub fn update(&mut self, frame: &Frame) -> Result<()> {
        let Some(bands) = self.outline.update(self.size, frame) else {
            return Ok(());
        };
        #[cfg(target_os = "macos")]
        {
            let (body, header) = Glass::new(self.size, frame.scale, frame.popup()).with_header(
                frame.pages,
                frame.history,
                frame.scale,
            );
            let lenses = std::iter::once(body)
                .chain(header.into_iter().flatten())
                .map(|g| g.lens(frame.scale))
                .collect::<Vec<_>>();
            crate::macos::shape(
                &self.window,
                bands,
                &lenses,
                !frame.popup(),
                frame.sheet(),
                frame.appearance.frosted_glass,
            )
        }
        #[cfg(windows)]
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let RawWindowHandle::Win32(handle) = self.window.window_handle()?.as_raw() else {
                anyhow::bail!("expected a Win32 window");
            };
            // SetWindowRgn uses the *outer* window origin. A maximized
            // resizable HWND retains an invisible frame even without a
            // title bar. Winit and the compositor draw in client pixels.
            // Measure the inset at this DPI instead of clipping the right
            // and bottom edges or intercepting clicks above the glass.
            let offset = if frame.sheet() {
                let client = self.window.inner_position()?;
                let window = self.window.outer_position()?;
                [client.x - window.x, client.y - window.y]
            } else {
                [0, 0]
            };
            install(handle.hwnd.get() as _, bands, offset)
        }
        #[cfg(target_os = "linux")]
        // The settings sheet has popup optics but, unlike a transient
        // menu, can have a window manager's reparenting frame.
        self.display
            .shape(&self.window, frame.popup() && !frame.sheet(), bands)
    }
}

// Half-open rectangles in physical client pixels, ordered top to bottom
// and left to right. Coalesce adjacent spans before crossing the OS boundary.
pub(super) type Band = [i32; 4];

#[derive(Default)]
struct Outline {
    // On macOS the native material shares the region's independent
    // lenses. A finish change needs one native update even when all
    // their dimensions stayed fixed, never one per animation frame.
    #[cfg(target_os = "macos")]
    frosted: bool,
    scale: f32,
    popup: bool,
    pages: usize,
    history: Option<HistoryBar>,
    cards: Vec<Footprint>,
    bands: Vec<Band>,
}

impl Outline {
    fn update(&mut self, size: PhysicalSize<u32>, frame: &Frame) -> Option<&[Band]> {
        let scale = frame.scale;
        let popup = frame.popup();
        // On a material-only change reuse the scanlines, but present
        // them once to AppKit. Rebuilding the same outline would trip
        // the identical-bands check below and leave the old blur active.
        #[cfg(target_os = "macos")]
        let material_changed = {
            let changed = self.frosted != frame.appearance.frosted_glass;
            self.frosted = frame.appearance.frosted_glass;
            changed
        };
        #[cfg(not(target_os = "macos"))]
        let material_changed = false;
        let cards = frame.cards.iter().map(|c| c.footprint(frame.hovered));
        // On a history card a longer counter or a missing player changes
        // where a click lands. Hover and playback only repaint the same
        // controls, so they need no native region update.
        if self.scale == scale
            && self.popup == popup
            && self.pages == frame.pages.count
            && self.history == frame.history
            && self.cards.iter().copied().eq(cards.clone())
        {
            return material_changed.then_some(&self.bands);
        }
        self.scale = scale;
        self.popup = popup;
        self.pages = frame.pages.count;
        self.history = frame.history;
        self.cards.clear();
        self.cards.extend(cards);
        let (glass, lenses) =
            Glass::new(size, scale, popup).with_header(frame.pages, frame.history, scale);
        let mut bands: Vec<Band> = Vec::with_capacity(self.bands.len());
        let center = center_y(size.height, scale);
        let top = (frame.card_top() * scale).round() as i32;
        // A single span across the header would intercept clicks in the
        // clear space between buttons, including the absent player on
        // text cards. Emit each lens separately in scanline order.
        for y in 0..top {
            for lens in lenses.iter().flatten() {
                if let Some(row) = lens.row(y) {
                    bands.push([row.start, y, row.end, y + 1]);
                }
            }
        }
        for y in top..size.height as i32 {
            if let Some(row) = glass.row(y) {
                if let Some(previous) = bands.last_mut()
                    && previous[0] == row.start
                    && previous[2] == row.end
                {
                    previous[3] += 1;
                } else {
                    bands.push([row.start, y, row.end, y + 1]);
                }
                continue;
            }
            // Every tile straddles the flat lower lip. Only the exposed
            // portion can add pixels to the region. Keep gaps between
            // alternating rounded corners open to the underlying window.
            let dy = (y as f32 + 0.5 - center) / scale;
            if dy <= GLASS_HEIGHT * 0.5 {
                continue;
            }
            for tile in &self.cards {
                if let Some(row) = tile.row(dy, scale) {
                    if let Some(previous) = bands.last_mut()
                        && previous[1] == y
                        && row.start <= previous[2]
                    {
                        previous[2] = previous[2].max(row.end);
                    } else {
                        bands.push([row.start, y, row.end, y + 1]);
                    }
                }
            }
        }
        // The end of a lift animation may move by less than one pixel.
        // Avoid a window-position notification or X round trip in that case.
        if !material_changed && self.bands == bands {
            return None;
        }
        self.bands = bands;
        Some(&self.bands)
    }
}

#[cfg(windows)]
fn install(
    hwnd: windows_sys::Win32::Foundation::HWND,
    bands: &[Band],
    [dx, dy]: [i32; 2],
) -> Result<()> {
    use windows_sys::Win32::Graphics::Gdi::{
        DeleteObject, ExtCreateRegion, RDH_RECTANGLES, RGNDATAHEADER, SetWindowRgn,
    };
    // RGNDATA starts with a header and a variable-length RECT array.
    // Aligned storage permits a single GDI operation even at high DPI.
    const HEADER: usize = size_of::<RGNDATAHEADER>() / size_of::<Band>();
    const _: () = assert!(
        size_of::<RGNDATAHEADER>() == HEADER * size_of::<Band>()
            && align_of::<RGNDATAHEADER>() == align_of::<Band>()
    );
    let mut data = vec![[0; 4]; HEADER + bands.len()];
    let mut bounds = windows_sys::Win32::Foundation::RECT {
        left: i32::MAX,
        top: i32::MAX,
        ..Default::default()
    };
    for (out, &[x0, y0, x1, y1]) in data[HEADER..].iter_mut().zip(bands) {
        let [left, top, right, bottom] = [x0 + dx, y0 + dy, x1 + dx, y1 + dy];
        *out = [left, top, right, bottom];
        bounds.left = bounds.left.min(left);
        bounds.top = bounds.top.min(top);
        bounds.right = bounds.right.max(right);
        bounds.bottom = bounds.bottom.max(bottom);
    }
    let header = RGNDATAHEADER {
        dwSize: size_of::<RGNDATAHEADER>() as u32,
        iType: RDH_RECTANGLES,
        nCount: bands.len() as u32,
        nRgnSize: size_of_val(bands) as u32,
        rcBound: bounds,
    };
    // SAFETY: The buffer is aligned, contains the complete header and
    // sorted non-overlapping rectangles, and remains live for the call.
    // SetWindowRgn transfers ownership to the system only on success.
    unsafe {
        data.as_mut_ptr().cast::<RGNDATAHEADER>().write(header);
        let rgn = ExtCreateRegion(
            std::ptr::null(),
            size_of_val(data.as_slice()) as u32,
            data.as_ptr().cast(),
        );
        anyhow::ensure!(!rgn.is_null(), "cannot create glass window region");
        if SetWindowRgn(hwnd, rgn, 1) == 0 {
            DeleteObject(rgn);
            anyhow::bail!("cannot apply glass window region");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        input::{Kind, VoiceUi},
        placement::{Card, HEIGHT, Target, VOICE_WIDTH, WIDTH, hit},
    };

    fn contains(bands: &[Band], x: i32, y: i32) -> bool {
        bands
            .iter()
            .any(|&[l, t, r, b]| l <= x && x < r && t <= y && y < b)
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn changing_glass_finish_updates_appkit_once_without_a_resize() {
        let size = PhysicalSize::new(520, 106);
        let mut outline = Outline::default();
        let mut frame = Frame {
            scale: 1.,
            ..Default::default()
        };
        let clear = outline.update(size, &frame).unwrap().to_vec();
        for frosted in [true, false] {
            frame.appearance.frosted_glass = frosted;
            assert_eq!(outline.update(size, &frame), Some(clear.as_slice()));
            assert!(outline.update(size, &frame).is_none());
        }
    }

    #[test]
    fn physical_edges_and_hit_targets_match_at_fractional_scales() {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            for width in [WIDTH, VOICE_WIDTH] {
                let size = PhysicalSize::new((width * scale) as u32, (HEIGHT * scale) as u32);
                let mut outline = Outline::default();
                let mut frame = Frame {
                    scale,
                    ..Default::default()
                };
                let plain = outline.update(size, &frame).unwrap().to_vec();
                let inside =
                    |x: f32, y: f32| contains(&plain, (scale * x) as i32, (scale * y) as i32);
                assert!(!inside(31., 60.) && inside(32., 60.));
                assert!(inside(width - 33., 60.) && !inside(width - 32., 60.));
                assert!(!inside(36., 32.) && !inside(width - 37., 86.));
                assert!(!inside(200., 27.) && inside(200., 28.));
                assert!(inside(200., 91.) && !inside(200., 92.));
                frame.seconds = 10.;
                frame.blink = 1.;
                frame.light = [17., 43., 1.];
                assert!(outline.update(size, &frame).is_none());

                for i in 0..4 {
                    frame
                        .cards
                        .push(Card::new(i, i, i as u64, Kind::Photo, false));
                }
                for (lift, hovered) in [(0., None), (0.42, Some(0)), (1., Some(0)), (1., None)] {
                    frame.hovered = hovered;
                    frame.cards[0].lift = lift;
                    outline.update(size, &frame);
                    let bands = &outline.bands;
                    assert!(bands.windows(2).all(|pair| {
                        pair[0][3] <= pair[1][1]
                            || (pair[0][1] == pair[1][1] && pair[0][2] < pair[1][0])
                    }));
                    // Include every pixel at the gaps between differently
                    // tilted cards as well as both sides of their lower lip.
                    for y in (92. * scale) as i32..(116. * scale) as i32 {
                        let row = bands
                            .iter()
                            .copied()
                            .filter(|b| b[1] <= y && y < b[3])
                            .collect::<Vec<_>>();
                        for x in (89. * scale) as i32..(246. * scale) as i32 {
                            let target = hit(
                                [x as f32, y as f32],
                                size,
                                scale,
                                &frame.cards,
                                hovered,
                                VoiceUi::None,
                                [0.; 2],
                            );
                            assert_eq!(
                                contains(&row, x, y),
                                matches!(target, Target::Card(_)),
                                "scale={scale} lift={lift} hovered={hovered:?} at {x},{y}"
                            );
                        }
                    }
                }
                frame.cards.clear();
                assert_eq!(outline.update(size, &frame).unwrap(), plain);
            }
        }
    }

    #[test]
    fn live_headers_leave_a_gap_between_the_markers_and_close_all() {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let mut outline = Outline::default();
            let size = PhysicalSize::new((456. * scale) as u32, (280. * scale) as u32);
            let mut frame = Frame {
                scale,
                info: [1., 0.],
                pages: crate::placement::Pages { index: 0, count: 2 },
                ..Default::default()
            };
            let bands = outline.update(size, &frame).unwrap();
            let inside = |x: f32, y: f32| contains(bands, (scale * x) as i32, (scale * y) as i32);
            assert!(inside(217., 15.) && inside(239., 15.));
            assert!(!inside(185., 15.) && !inside(271., 15.));
            assert!(!inside(228., 1.) && !inside(228., 31.));
            assert!(inside(228., 40.) && inside(416., 68.));
            assert!(inside(394., 15.) && !inside(355., 4.) && !inside(394., 31.));
            // The widest strip still leaves the underlying application
            // reachable between its last marker and the fixed action.
            frame.pages.count = 40;
            let wider = outline.update(size, &frame).unwrap();
            let header = |x: f32| contains(wider, (x * scale) as i32, (15. * scale) as i32);
            assert!(header(140.) && header(316.) && header(394.));
            assert!(!header(343.) && !header(439.));
            frame.pages.index = 4;
            assert!(outline.update(size, &frame).is_none());
        }
    }

    #[test]
    fn history_controls_leave_independent_gaps_and_keep_the_card_in_place() {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let size = PhysicalSize::new((456. * scale) as u32, (280. * scale) as u32);
            let mut outline = Outline::default();
            let mut frame = Frame {
                scale,
                info: [1., 0.],
                ..Default::default()
            };
            for (width, audio) in [(27., false), (27., true), (HistoryBar::MAX_TEXT, true)] {
                frame.history = Some(HistoryBar::new(width, audio));
                let bands = outline.update(size, &frame).unwrap();
                let inside =
                    |x: f32, y: f32| contains(bands, (x * scale) as i32, (y * scale) as i32);
                // Empty playback space, corners and both gaps belong to
                // the application behind the glass, even on first click.
                assert!(inside(39., 23.) && inside(73., 23.) && inside(107., 23.));
                assert!(inside(145., 23.) && inside(394., 23.));
                assert_eq!(inside(230., 23.), width == HistoryBar::MAX_TEXT);
                assert_eq!(inside(306., 23.), audio);
                assert!(!inside(262., 23.) && !inside(350., 23.));
                assert!(!inside(23., 8.) && !inside(433., 8.));
                assert!(!inside(73., 46.) && !inside(394., 46.));
                assert!(inside(228., 54.) && inside(416., 84.) && inside(228., 272.));
                frame.exhibit[1] = 12.;
                assert!(outline.update(size, &frame).is_none());
            }
        }
    }

    #[test]
    fn menus_notices_and_questions_have_their_own_rounded_outline() {
        for height in [54, 258, 430] {
            let mut outline = Outline::default();
            let size = PhysicalSize::new(470, height);
            let frame = Frame {
                scale: 1.,
                info: [1., 0.],
                ..Default::default()
            };
            let bands = outline.update(size, &frame).unwrap();
            assert!(!contains(bands, 8, 8));
            assert!(contains(bands, 235, 7));
            assert!(contains(bands, 7, height as i32 / 2));
            assert!(!contains(bands, 463, height as i32 / 2));
            assert!(!contains(bands, 235, height as i32 - 7));
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_preserves_the_card_overhang_until_the_attachment_is_removed() {
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::{
            Graphics::Gdi::{CreateRectRgn, DeleteObject, GetWindowRgn, PtInRegion},
            UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
            },
        };
        let size = PhysicalSize::new(936, 192);
        let mut outline = Outline::default();
        let mut frame = Frame {
            scale: 1.5,
            ..Default::default()
        };
        frame.cards.push(Card::new(0, 0, 0, Kind::Photo, false));
        // SAFETY: A private unmapped HWND never takes focus. Read back a
        // copy of the region so that its lifetime is independent of GDI's.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                windows_sys::w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                936,
                192,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!hwnd.is_null());
            let copy = CreateRectRgn(0, 0, 0, 0);
            assert!(!copy.is_null());
            for attached in [true, false] {
                let bands = outline.update(size, &frame).unwrap();
                install(hwnd, bands, [0, 0]).unwrap();
                assert_ne!(GetWindowRgn(hwnd, copy), 0);
                assert_eq!(PtInRegion(copy, 171, 156) != 0, attached);
                assert_eq!(PtInRegion(copy, 54, 48), 0);
                assert_ne!(PtInRegion(copy, 468, 90), 0);
                frame.cards.clear();
            }
            // The hidden frame on a maximized settings window belongs
            // outside both the input region and the visible surface.
            frame.info = Frame::SHEET;
            let sheet = outline.update(size, &frame).unwrap();
            install(hwnd, sheet, [11, 11]).unwrap();
            assert_ne!(GetWindowRgn(hwnd, copy), 0);
            assert_eq!(PtInRegion(copy, 468, 15), 0);
            assert_ne!(PtInRegion(copy, 468, 26), 0);
            assert_ne!(PtInRegion(copy, 926, 96), 0);
            assert_eq!(PtInRegion(copy, 937, 96), 0);
            DeleteObject(copy);
            DestroyWindow(hwnd);
        }
    }
}
