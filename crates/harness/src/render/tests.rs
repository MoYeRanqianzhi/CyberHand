//! Deterministic backgrounds exercise the same shader without capturing a
//! user's desktop. Only this test binary can export frames to PNG.
use super::*;
use crate::{
    input::{Input, Reply, Segment, Voice},
    placement::{HEIGHT, VOICE_WIDTH, WIDTH},
};

// The X11 preview keeps one EGL instance for the UI thread. A context
// cannot be current on two test threads, including during adapter drop.
#[cfg(target_os = "linux")]
static EGL: std::sync::Mutex<()> = std::sync::Mutex::new(());

// Thin ridges and curved bands make it easy to see where light is bent
// at the lip, where the desktop is defocused, and where it is untouched.
fn wallpaper(x: f32, y: f32) -> [u8; 4] {
    let t = y * 0.26 + (x * 5.3 + 0.4).cos() * 0.23 + x * 0.63;
    let v = (t * 4.4).fract();
    let rim = (-60. * v).exp();
    let light = v * v * 0.46 + rim * 0.45;
    let hue = (x * 4.5 - y * 0.5).sin() * 0.5 + 0.5;
    let rgb = [
        0.09 + 0.59 * hue,
        0.24 + 0.15 * hue,
        0.54 + 0.19 * (1. - hue),
    ]
    .map(|c| (255. * (c + light)) as u8);
    [rgb[2], rgb[1], rgb[0], 255]
}

#[test]
fn voice_bar_crops_only_the_pre_map_desktop_sample() {
    // Both editors switch to the narrower voice geometry. The frozen
    // background keeps its old width, whereas ScreenCaptureKit already
    // returns a crop matching the new window.
    let mut frame = Frame {
        backdrop_fraction: 0.5,
        ..Frame::default()
    };
    assert_eq!(frame.backdrop_uv(128), [0.5, 1., 0.25, 0.]);
    frame.blend = DesktopBlend::Sampled;
    assert_eq!(frame.backdrop_uv(128), [1., 1., 0., 0.]);
}

#[test]
fn popup_storage_keeps_the_software_sampler_variant_across_growth() {
    // The full and filtered picker may each be the first size seen.
    assert_eq!(panel_axis(32, 432, 8192), 512);
    assert_eq!(panel_axis(32, 92, 8192), 128);
    assert_eq!(panel_axis(128, 432, 8192), 512);
    // Fractional DPI often keeps both axes non-power-of-two already.
    assert_eq!(panel_axis(48, 648, 8192), 648);
    assert_eq!(panel_axis(440, 470, 8192), 470);
    assert_eq!(panel_axis(440, 512, 8192), 513);
    assert_eq!(panel_axis(440, 512, 512), 512);
    assert_eq!(panel_axis(32, 432, 500), 432);
}

#[test]
#[ignore = "requires a GPU adapter"]
fn partial_editor_writes_match_fresh_rasters_after_backspace_and_batched_edits() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Bgra8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let bg = Backdrop {
        width: 1,
        height: 1,
        rgba: vec![128, 128, 128, 255],
    };
    let mut frame = Frame {
        scale: 1.5,
        blend: DesktopBlend::Live,
        ..Frame::default()
    };
    let mut input = Input::default();
    let mut line = Line::new(936, frame.scale);
    input.replace("/");
    line.layout(&input, &mut frame);
    let retained = Renderer::new(gpu.clone(), &line, &bg, &frame)?;
    let fresh = Renderer::new(gpu.clone(), &line, &bg, &frame)?;
    let mut actual = offscreen::Offscreen::new(&gpu.device, 936, 192 + line.height, format);
    let mut reference = offscreen::Offscreen::new(&gpu.device, 936, 192 + line.height, format);
    let mut written = 0;
    let mut old = line.mask.clone();
    for token in ["/n", "/ne", "/new", "/ne", "/new"] {
        // The unpainted intermediate state must never become the
        // reference for the next delta, including a same-frame undo.
        input.set_command("/stale");
        line.layout(&input, &mut frame);
        input.set_command(token);
        line.layout(&input, &mut frame);
        if let Some(change) = damage::Damage::between(retained.ink_size, &old, &line.mask) {
            written += change.width * change.height;
        }
        retained.update_changed(&old, &line.mask);
        old.clone_from(&line.mask);
        fresh.update_text(&line);
        assert!(
            actual.draw(&retained, &frame)? == reference.draw(&fresh, &frame)?,
            "{token}"
        );
    }
    let full = 5 * line.width * line.height;
    eprintln!("editor coverage bytes: {written} of {full}");
    assert!(written < full);
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn editor_scissor_preserves_visible_rows_attachments_and_live_coverage() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Bgra8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let bg = Backdrop {
        width: 2,
        height: 1,
        rgba: vec![0, 0, 0, 255, 255, 255, 255, 255],
    };
    for scale in [1., 1.25, 1.5, 2.] {
        let size = PhysicalSize::new((WIDTH * scale) as u32, (HEIGHT * scale) as u32);
        let mut line = Line::new(size.width, scale);
        let mut draft = Input::default();
        draft.replace("/new");
        let mut frame = Frame {
            scale,
            blink: 1.,
            ..Default::default()
        };
        for attached in [false, true] {
            if attached {
                // Local commands reject file drops. Switch from the bare
                // command to a message so the second pass really exercises
                // the lifted cards below the editor's usual clipping area.
                draft.fill_text("Compare ");
                assert!(draft.attach("note.txt".into()));
                assert!(draft.attach("frame.png".into()));
            }
            line.layout(&draft, &mut frame);
            if attached {
                assert_eq!(frame.cards.len(), 2);
                frame.hovered = Some(frame.cards[0].id);
                frame.cards[0].lift = 0.42;
            }
            let renderer = Renderer::new(gpu.clone(), &line, &bg, &frame)?;
            let [top, bottom] = region::editor_rows(size, &frame);
            if attached {
                assert!(bottom > (92. * scale) as u32);
            } else {
                assert_eq!(bottom - top, size.height / 2);
            }
            for blend in [
                DesktopBlend::Alpha,
                DesktopBlend::Live,
                #[cfg(target_os = "linux")]
                DesktopBlend::Shaped,
            ] {
                frame.blend = blend;
                let h = size.height + if frame.live() { line.height } else { 0 };
                let mut target = offscreen::Offscreen::new(&gpu.device, size.width, h, format);
                let full = target.draw(&renderer, &frame)?.to_vec();
                let pixels = target.draw_rows(&renderer, &frame, Some([top, bottom]))?;
                let row = |y: u32| (size.width * y * 4) as usize;
                let visible = row(top)..row(bottom);
                if frame.live() {
                    // A second scissor paints the entire mask, even on
                    // editor frames with no visible change to the text.
                    assert!(pixels[visible.clone()] == full[visible]);
                    assert!(pixels[row(size.height)..] == full[row(size.height)..]);
                    assert!(pixels[..row(top)].iter().all(|b| *b == 0));
                } else {
                    // Only these rows cross the software X11 connection.
                    assert!(pixels == &full[visible]);
                }
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn filtered_live_menu_matches_new_material_and_ink_at_every_height() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Bgra8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let controls = crate::controls::Controls::default();
    let backdrop = Backdrop {
        width: 1,
        height: 1,
        rgba: vec![128, 128, 128, 255],
    };
    // At fractional scale the two halves must meet at the rounded
    // physical edge. A stale coverage texel is visible as an extra letter
    // even if the material above it is completely transparent.
    for scale in [1., 1.25, 1.5] {
        let mut line = Line::new((624.0_f32 * scale).round() as u32, scale);
        let parent = Renderer::new(gpu.clone(), &line, &backdrop, &Frame::default())?;
        let mut query = |token| {
            crate::palette::Panel::query(&controls, crate::Task::Idle, token)
                .contents(&mut line, scale, 470.)
        };
        let full = query("");
        let bounds = PhysicalSize::new(full.width, full.height);
        // Exercise both allocations on Linux even when the test adapter
        // is a hardware GPU. The visible mask and the comparison below
        // must not depend on any padding in the retained texture.
        #[cfg(target_os = "linux")]
        let mut parent = {
            let mut source = parent;
            source.gpu.software_gl = true;
            source
        };
        let mut retained = parent.detail(bounds, &full.mask, None, None);
        #[cfg(target_os = "linux")]
        {
            if scale == 1. {
                assert_eq!(retained.text.height(), 512);
            }
            parent.gpu.software_gl = false;
        }
        let mut previous = full.mask;
        let mut target =
            offscreen::Offscreen::new(&gpu.device, full.width, 2 * full.height, format);
        for token in ["n", "ne", "new", "newww", "newwww", "ne", ""] {
            let next = query(token);
            let size = PhysicalSize::new(next.width, next.height);
            let state = Frame {
                scale,
                info: next.info,
                blend: DesktopBlend::Live,
                ..Frame::default()
            };
            retained.ink_size = size;
            retained.update_changed(&previous, &next.mask);
            let actual = target.draw(&retained, &state)?;
            let fresh = parent.detail(size, &next.mask, None, None);
            previous[..next.mask.len()].copy_from_slice(&next.mask);
            let mut exact =
                offscreen::Offscreen::new(&gpu.device, size.width, 2 * size.height, format);
            let expected = exact.draw(&fresh, &state)?;
            assert!(actual[..expected.len()] == *expected, "{scale} /{token}");
            assert!(actual[expected.len()..].iter().all(|&v| v == 0));
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn cached_inline_panel_matches_direct_draw_over_new_editor_frames() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Bgra8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let mut line = Line::new(624, 1.);
    let mut frame = Frame {
        scale: 1.,
        matte: true,
        ..Default::default()
    };
    let mut input = Input::default();
    input.replace("/");
    line.layout(&input, &mut frame);
    let bg = Backdrop {
        width: 1,
        height: 1,
        rgba: vec![0; 4],
    };
    let editor = Renderer::new(gpu.clone(), &line, &bg, &frame)?;
    let controls = crate::controls::Controls::default();
    let mut panel = crate::palette::Panel::query(&controls, crate::Task::Idle, "");
    let contents = panel.contents(&mut line, 1., 470.);
    let bounds = PhysicalSize::new(contents.width, contents.height);
    let mut menu = editor.detail(bounds, &contents.mask, None, None);
    let layer = editor.layer(bounds);
    // Redrawing the editor must not overwrite the popup's constants.
    // A selection change, shrink and subsequent expansion must invalidate
    // that image even when the menu's allocation does not change.
    for token in ["", "new", "ne", ""] {
        input.set_command(&format!("/{token}"));
        line.layout(&input, &mut frame);
        editor.update_text(&line);
        panel.filter(crate::palette::Panel::query(
            &controls,
            crate::Task::Idle,
            token,
        ));
        let next = panel.contents(&mut line, 1., 470.);
        menu.ink_size = PhysicalSize::new(next.width, next.height);
        menu.update_ink([0, 0], next.width, next.height, &next.mask);
        let mut popup = Frame {
            scale: 1.,
            matte: true,
            info: next.info,
            ..Default::default()
        };
        let target = || offscreen::Offscreen::new(&gpu.device, 624, 128 + next.height, format);
        let mut reference = target();
        for (i, valid) in [false, true, false, true].into_iter().enumerate() {
            if i == 2 && token != "new" {
                let previous = popup.info[1];
                popup.info[1] -= crate::palette::ROW;
                popup.menu_damage =
                    MenuDamage::highlight(previous, popup.info[1], popup.scale, next.height);
            }
            frame.seconds += 0.4;
            frame.blink = f32::from(valid);
            let mut fresh = target();
            let actual = fresh.composed(&editor, &frame, &menu, &popup, Some((&layer, valid)))?;
            let expected = reference.composed(&editor, &frame, &menu, &popup, None)?;
            assert!(actual == expected, "/{token} frame {i}");
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn retained_highlights_match_a_fresh_menu_after_navigation_and_expose() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Bgra8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let bg = Backdrop {
        width: 2,
        height: 1,
        rgba: vec![17, 30, 45, 255, 222, 234, 247, 255],
    };
    let controls = crate::controls::Controls::default();
    for scale in [1., 1.25, 1.5, 2.] {
        let mut line = Line::new((624. * scale) as u32, scale);
        let labels = crate::palette::Panel::query(&controls, crate::Task::Idle, "")
            .contents(&mut line, scale, 470.);
        let size = PhysicalSize::new(labels.width, labels.height);
        let parent = Renderer::new(gpu.clone(), &line, &bg, &Frame::default())?;
        let menu = parent.detail(size, &labels.mask, None, Some(&bg));
        let target = || offscreen::Offscreen::new(&gpu.device, size.width, size.height, format);
        let mut cached = target();
        let mut reference = target();
        let mut popup = Frame {
            info: labels.info,
            gesture: [418., 112., 68., 0.],
            scale,
            ..Default::default()
        };
        cached.draw_menu(&menu, &popup)?;
        // Reverse direction, jump across the viewport, expose an
        // unchanged image and revisit the original row at the top.
        for index in [1, 2, 1, 10, 9, 9, 0] {
            let center = -(crate::palette::TOP + (index as f32 + 0.5) * crate::palette::ROW);
            popup.menu_damage = MenuDamage::highlight(popup.info[1], center, scale, size.height);
            popup.info[1] = center;
            let actual = cached.draw_menu(&menu, &popup)?;
            let expected = reference.draw(&menu, &popup)?;
            assert!(actual == expected, "DPI {scale}, row {index}");
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn cropped_picker_reads_the_correct_end_of_its_sample_and_only_visible_rows() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    use winit::dpi::PhysicalPosition;
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Bgra8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let scale = 1.25;
    let mut line = Line::new(780, scale);
    let controls = crate::controls::Controls::default();
    let mut query = |token| {
        crate::palette::Panel::query(&controls, crate::Task::Idle, token)
            .contents(&mut line, scale, 470.)
    };
    let full = query("");
    let single = query("new");
    let bounds = PhysicalSize::new(full.width, full.height);
    let size = PhysicalSize::new(single.width, single.height);
    let origin = PhysicalPosition::new(-1000, -540);
    let sample = PanelSample::new(origin, bounds);
    // Equal-sized dark and light bands force opposite foreground inks.
    // An incorrectly stretched sample would show both on the same row
    // of the comparison, even if the glyph texture itself was correct.
    let dark = [18, 24, 36, 255];
    let light = [232, 238, 246, 255];
    let bg = Backdrop {
        width: 1,
        height: 4,
        rgba: [dark, dark, light, light].concat(),
    };
    let parent = Renderer::new(gpu.clone(), &line, &bg, &Frame::default())?;
    let mut retained = parent.detail(bounds, &full.mask, None, None);
    let mut target = offscreen::Offscreen::new(&gpu.device, bounds.width, bounds.height, format);
    let mut exact = offscreen::Offscreen::new(&gpu.device, size.width, size.height, format);
    retained.ink_size = size;
    retained.update_changed(&full.mask, &single.mask);
    for (dy, rgba) in [(0, dark), (bounds.height - size.height, light)] {
        let at = PhysicalPosition::new(origin.x, origin.y + dy as i32);
        let mut frame = Frame {
            scale,
            info: single.info,
            panel_sample: sample.crop(at, size),
            ..Default::default()
        };
        let actual = target.draw(&retained, &frame)?;
        assert_eq!(actual.len(), (size.width * size.height * 4) as usize);
        let field = Backdrop {
            width: 1,
            height: 1,
            rgba: rgba.into(),
        };
        let fresh = parent.detail(size, &single.mask, None, Some(&field));
        frame.panel_sample = None;
        assert!(actual == exact.draw(&fresh, &frame)?, "sample offset {dy}");
    }
    Ok(())
}

#[test]
#[cfg(glass_dxbc)]
#[ignore = "requires a D3D12 adapter"]
fn embedded_stages_match_an_optimized_wgsl_draw() -> Result<()> {
    // Wgpu's shader translation determines the DX12 register layout.
    // Exercise every sampled texture and the second draw's base instance
    // against that translation, using the release compiler flags for both.
    let mut options = InstanceDescriptor::new_without_display_handle();
    options.flags.remove(InstanceFlags::DEBUG);
    options.backend_options.dx12.shader_compiler = Dx12Compiler::Fxc;
    let instance = Instance::new(options);
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Bgra8Unorm;
    let mut gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let (w, h) = (WIDTH as u32, HEIGHT as u32);
    let mut line = Line::new(w, 1.);
    let mut frame = Frame {
        scale: 1.,
        seconds: 1.5,
        ..Default::default()
    };
    let mut draft = Input::default();
    draft.replace("Compare ");
    draft.attach("blue.png".into());
    draft.attach("sample.txt".into());
    line.layout(&draft, &mut frame);
    frame.cards[0].photo = Some(0);
    let bg = Backdrop {
        width: 1,
        height: 1,
        rgba: vec![219, 132, 47, 255],
    };
    let mut target = offscreen::Offscreen::new(&gpu.device, w, h, format);
    let mut render = |gpu: Graphics| -> Result<Vec<u8>> {
        let renderer = Renderer::new(gpu, &line, &bg, &frame)?;
        renderer.upload_photo(0, &[32, 72, 240, 255].repeat((SIDE * SIDE) as usize));
        Ok(target.draw(&renderer, &frame)?.to_vec())
    };
    let precompiled = render(gpu.clone())?;
    let module = gpu
        .device
        .create_shader_module(include_wgsl!("../glass.wgsl"));
    gpu.pipeline = Graphics::pipeline(&gpu.device, format, (module.clone(), module));
    let reference = render(gpu)?;
    assert!(
        reference
            .iter()
            .zip(precompiled)
            .all(|(a, b)| a.abs_diff(b) <= 1)
    );
    Ok(())
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires a GPU adapter"]
fn shaped_windows_transmit_full_color_and_clip_the_desktop_after_a_move() -> Result<()> {
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Bgra8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let (w, h) = (780, 160);
    let mut line = Line::new(w, 1.25);
    let mut frame = Frame {
        scale: 1.25,
        blend: DesktopBlend::Shaped,
        ..Default::default()
    };
    let mut input = Input::default();
    input.attach("sample.png".into());
    line.layout(&input, &mut frame);
    let bg = Backdrop {
        width: 1,
        height: 1,
        rgba: vec![230, 148, 62, 255],
    };
    let mut target = offscreen::Offscreen::new(&gpu.device, w, h, format);
    let renderer = Renderer::new(gpu, &line, &bg, &frame)?;
    let center = (75 * w as usize + 390) * 4;
    let card = (130 * w as usize + 142) * 4;
    let pixels = target.draw(&renderer, &frame)?;
    assert_eq!(&pixels[center..center + 4], &[62, 148, 230, 255]);
    assert_eq!(pixels[card + 3], 255);
    assert_eq!(pixels[3], 0);
    frame.stale = true;
    let moved = target.draw(&renderer, &frame)?;
    assert!(
        moved[center..center + 3]
            .iter()
            .all(|c| c.abs_diff(128) <= 1)
    );
    assert_eq!(moved[center + 3], 255);
    assert_eq!(moved[3], 0);
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn refraction_moves_only_the_desktop_and_tracks_the_round_ends() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Rgba8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    for scale in [1.25, 2.] {
        let (w, h) = ((WIDTH * scale) as u32, (HEIGHT * scale) as u32);
        let mut line = Line::new(w, scale);
        let mut frame = Frame {
            scale,
            blend: DesktopBlend::Live,
            ..Frame::default()
        };
        let mut input = Input::default();
        input.replace("Glass");
        line.layout(&input, &mut frame);
        let flat = Backdrop {
            width: 2,
            height: 2,
            rgba: [32, 32, 32, 255].repeat(4),
        };
        let mut renderer = Renderer::new(gpu.clone(), &line, &flat, &frame)?;
        let mut target =
            offscreen::Offscreen::new(&renderer.gpu.device, w, h + line.height, format);
        let at = |x, y| (4 * (y * w + x)) as usize;
        let center = w / 2;
        let mid = center_y(h, scale) as u32;
        let mask = at(0, h);
        let original = target.draw(&renderer, &frame)?.to_vec();
        assert!(original[mask..].iter().any(|&a| a > 190));
        {
            // A live Mac sample goes through the same inline ink pass as
            // the other sampled backends. Metal must not allocate a mask
            // strip or a tint over a uniform patch of dark desktop.
            let mut plane = offscreen::Offscreen::new(&gpu.device, w, h, format);
            frame.blend = DesktopBlend::Sampled;
            frame.stale = true; // No pre-map sample, as in the Mac editor.
            let glass = plane.draw(&renderer, &frame)?;
            let i = at(center, mid);
            assert!(glass[i + 3].abs_diff(128) <= 1);
            assert!(glass[i..i + 3].iter().all(|v| v.abs_diff(16) <= 1));
            // A single vertical stroke crosses a horizontal desktop edge.
            // Sampling at the text midline would give both halves the same
            // ink. Use a synthetic stroke to avoid font-dependent coverage.
            let [x, y] = text_origin(h, scale, line.height);
            let column = 15;
            let mut stroke = line.mask.clone();
            for row in stroke.chunks_exact_mut(line.width as usize) {
                row[column] = 255;
            }
            std::mem::swap(&mut line.mask, &mut stroke);
            renderer.update_text(&line);
            let band = Backdrop {
                width: 2,
                height: h,
                rgba: (0..h)
                    .flat_map(|row| {
                        if row < mid {
                            [0, 0, 0, 255].repeat(2)
                        } else {
                            vec![255; 8]
                        }
                    })
                    .collect(),
            };
            renderer.update_background(&band);
            let image = plane.draw(&renderer, &frame)?;
            let sx = x as u32 + column as u32;
            let offset = (line.height / 4).min(7);
            assert!(y as u32 + offset < mid);
            assert!(image[at(sx, mid - offset)] > 230);
            assert!(image[at(sx, mid + offset)] < 28);
            renderer.update_background(&Backdrop::empty());
            let cleared = plane.draw(&renderer, &frame)?;
            assert_eq!(&cleared[i..i + 4], &[0; 4]);
            std::mem::swap(&mut line.mask, &mut stroke);
            renderer.update_text(&line);
            renderer.update_background(&flat);
            frame.blend = DesktopBlend::Live;
            frame.stale = false;
        }

        // A white strip with two vertical edges at equal offsets lets us
        // measure magnification from pixels independently of the shader.
        let span = (160. * scale) as u32;
        let mut pixels = [32, 32, 32, 255].repeat((w * h) as usize);
        for y in 0..h {
            pixels[at(center - span, y)..at(center + span, y)].fill(224);
        }
        let stripes = Backdrop::blur(&pixels, w, h, scale);
        renderer.update_background(&stripes);
        let layer = target.draw(&renderer, &frame)?;
        assert!(layer[mask..] == original[mask..]);
        let transmitted = |x| {
            let i = at(x, mid);
            u32::from(layer[i]) + u32::from(255 - layer[i + 3]) * u32::from(pixels[i]) / 255
        };
        let mut strip = (center - span - 24..center + span + 24).filter(|&x| transmitted(x) >= 128);
        let (left, right) = (strip.next().unwrap(), strip.next_back().unwrap() + 1);
        let zoom = (right - left) as f32 / (2 * span) as f32;
        assert!((1.020..=1.032).contains(&zoom), "{scale}x zoom {zoom}");
        assert!(center.abs_diff(left.midpoint(right)) <= 1);
        assert_eq!(layer[at(center, mid) + 3], 0);

        // A late field must disappear completely on move. The image
        // before and after that invalidation has the very same ink mask.
        frame.stale = true;
        assert!(target.draw(&renderer, &frame)? == original);
        frame.stale = false;
        // Move the two edges to the rounded ends and update a texture
        // of the same size. Light two pixels inside each lip travels
        // farther than it would under uniform magnification alone.
        let inset = ((SHADOW + 11.) * scale) as u32;
        for y in 0..h {
            pixels[at(inset, y)..at(w - inset, y)].fill(224);
        }
        renderer.update_background(&Backdrop::blur(&pixels, w, h, scale));
        let ends = target.draw(&renderer, &frame)?.to_vec();
        let x = ((SHADOW + 2.) * scale) as u32;
        for end in [x, w - 1 - x] {
            let i = at(end, mid);
            assert!(
                ends[i] > 110,
                "dim return at {scale}x, x={end}: {}",
                ends[i]
            );
        }
        frame.light = [-275., 0., 1.];
        let lit = target.draw(&renderer, &frame)?;
        assert!(lit[at(0, mid)..at(inset, mid)] != ends[at(0, mid)..at(inset, mid)]);
        assert!(lit[at(w - inset, mid)..at(w, mid)] == ends[at(w - inset, mid)..at(w, mid)]);
        assert!(lit[mask..] == original[mask..]);
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn activation_sweeps_stay_inside_the_editor_and_settle() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Rgba8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let (w, h) = (WIDTH as u32, HEIGHT as u32);
    let mut line = Line::new(w, 1.);
    let mut frame = Frame {
        scale: 1.,
        ..Frame::default()
    };
    let mut input = Input::default();
    input.replace("CyberHand");
    line.layout(&input, &mut frame);
    let color = [24u8, 34, 63, 255];
    let bg = Backdrop {
        width: 2,
        height: 2,
        rgba: color.repeat(4),
    };
    let renderer = Renderer::new(gpu, &line, &bg, &frame)?;
    let mut target = offscreen::Offscreen::new(&renderer.gpu.device, w, h, format);
    let baseline = target.draw(&renderer, &frame)?.to_vec();
    let now = std::time::Instant::now();
    for (mode, filename) in [
        (activation::ULTRAHAND, "ultrahand.png"),
        (activation::PERSISTENT, "persistent.png"),
        (
            activation::ULTRAHAND | activation::PERSISTENT,
            "combined.png",
        ),
    ] {
        frame.seconds = 0.;
        let mut light = activation::ActivationLight::default();
        light.sample(mode, true, now);
        frame.activation = light.sample(mode, true, now + std::time::Duration::from_millis(515));
        let lit = target.draw(&renderer, &frame)?;
        let changed = lit
            .iter()
            .zip(&baseline)
            .filter(|(a, b)| a.abs_diff(**b) > 12)
            .count();
        assert!(changed > 350);
        for (i, pixel) in baseline.as_chunks::<4>().0.iter().enumerate() {
            if pixel[3] == 0 {
                assert_eq!(lit.as_chunks::<4>().0[i], *pixel);
            }
        }
        frame.activation = light.sample(mode, true, now + std::time::Duration::from_secs(2));
        assert!(target.draw(&renderer, &frame)? == baseline);

        // Optional review frames come from the production shader over a
        // synthetic background. This never captures the contributor's screen.
        if let Some(dir) = std::env::var_os("CYBERHAND_HARNESS_PREVIEW") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir)?;
            let mut encoder =
                png::Encoder::new(std::fs::File::create_new(dir.join(filename))?, w, h);
            encoder.set_animated(45, 0)?;
            encoder.set_frame_delay(1, 30)?;
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header()?;
            let mut light = activation::ActivationLight::default();
            for i in 0..45 {
                frame.seconds = i as f32 / 30.;
                frame.activation = light.sample(
                    mode,
                    true,
                    now + std::time::Duration::from_secs_f32(frame.seconds),
                );
                let pixels = target.draw(&renderer, &frame)?;
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    for c in 0..3 {
                        pixel[c] = pixel[c].saturating_add(
                            ((255 - pixel[3] as u32) * color[c] as u32 / 255) as u8,
                        );
                    }
                    pixel[3] = 255;
                }
                writer.write_image_data(pixels)?;
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn preview_glass_on_contrasting_desktops() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::var_os("CYBERHAND_HARNESS_PREVIEW").map(std::path::PathBuf::from);
    if let Some(path) = &dir {
        std::fs::create_dir_all(path)?;
    }
    let w = (WIDTH * 2.) as u32;
    let h = (HEIGHT * 2.) as u32;
    let instance = instance();
    let mut line = Line::new(w, 2.);
    let chinese = line.chinese;
    for (i, color) in [
        ("pearl", [235, 229, 224, 255]),
        ("night", [53, 34, 26, 255]),
        ("split", [0; 4]),
        ("silk", [0; 4]),
    ] {
        let mut desktop = color.repeat((w * h) as usize);
        if i == "split" || i == "silk" {
            for (j, p) in desktop.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = (j as u32 % w) as f32 / w as f32;
                let y = (j as u32 / w) as f32 / h as f32;
                let tone = if i == "silk" {
                    wallpaper(x, y)
                } else if x + y * 0.18 < 0.52 {
                    [74, 39, 15, 255]
                } else {
                    [208, 222, 249, 255]
                };
                p.copy_from_slice(&tone);
            }
        }
        let bg = Backdrop::blur(&desktop, w, h, 2.);
        // Exercise the wider English invitation even on CJK desktops.
        line.chinese = chinese && i != "silk";
        line.resize(w, 2.);
        let mut frame = Frame {
            scale: 2.,
            blink: 1.,
            ..Frame::default()
        };
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        line.layout(&input, &mut frame);
        let format = TextureFormat::Rgba8Unorm;
        let gpu = pollster::block_on(adapter(&instance, None)).context("no graphics adapter")?;
        let gpu = pollster::block_on(Graphics::get(instance.clone(), gpu, format, None))?;
        let mut renderer = Renderer::new(gpu, &line, &bg, &Frame::default())?;
        let mut target = offscreen::Offscreen::new(&renderer.gpu.device, w, h, format);
        // Leave room for the compositor's separate text mask. Measure
        // the coverage of controls without counting refracted patterns
        // as button edges or microphone activity. Uniform fields must
        // remain fully clear even with the refraction pass enabled.
        let mut live = offscreen::Offscreen::new(&renderer.gpu.device, w, h + line.height, format);
        let mut surface_width = w;
        for (state, action, seconds) in [
            ("empty", Action::Voice, 0.),
            ("typing", Action::Send, 2.),
            ("running", Action::Stop, 3.),
            ("steer", Action::Steer, 4.),
            ("stopped", Action::Start, 5.),
            ("attached", Action::Send, 0.7),
            ("long", Action::Send, 0.7),
            ("native", Action::Send, 1.2),
            ("paused", Action::Send, 1.2),
            ("waiting", Action::Stop, 1.2),
            ("dictation", Action::Transcribe, 1.2),
            ("unavailable", Action::Disabled, 1.2),
        ] {
            match action {
                Action::Disabled => input = Input::default(),
                Action::Transcribe => {
                    input = Input::default();
                    input.set_voice(Voice::Dictation);
                    input.replace("明天见");
                    assert!(input.toggle_voice());
                }
                Action::Voice => {}
                Action::Send if state == "native" => {
                    input = Input::default();
                    input.set_voice(Voice::Native);
                    assert!(input.toggle_voice());
                    input.attach("photo.jpg".into());
                }
                Action::Send if state == "paused" => {
                    assert!(input.segment(Segment::Pause));
                }
                Action::Send if state == "attached" => {
                    input = Input::default();
                    input.replace("按照");
                    input.attach("脚本.md".into());
                    input.replace("给");
                    input.attach("片头.mp4".into());
                    input.replace("加上");
                    input.attach("配乐.mp3".into());
                }
                Action::Send if state == "long" => {
                    input = Input::default();
                    input.attach("2026年的旅行记录第一章秋日湖畔与山谷的日落完整版终稿.jpg".into());
                    input.replace(" 做成明信片");
                }
                Action::Send => input.replace("把今天的会议记录整理成一份简报"),
                Action::Stop => assert_eq!(input.activate(true), Some(Action::Send)),
                Action::Steer => input.replace("把待办事项放在最前面"),
                Action::Start => {
                    assert_eq!(input.activate(true), Some(Action::Steer));
                    assert_eq!(input.activate(false), Some(Action::Stop));
                }
            }
            let full = w;
            let w = if input.native() {
                (VOICE_WIDTH * frame.scale) as u32
            } else {
                full
            };
            if surface_width != w {
                surface_width = w;
                line.resize(w, frame.scale);
                renderer.resize_text(&line);
                frame.backdrop_fraction = w as f32 / full as f32;
                target = offscreen::Offscreen::new(&renderer.gpu.device, w, h, format);
                live = offscreen::Offscreen::new(&renderer.gpu.device, w, h + line.height, format);
            }
            let pixel = |x: u32, y: u32| (4 * (y * w + x)) as usize;
            line.layout(&input, &mut frame);
            assert_eq!(frame.action, action);
            frame.blink = if input.native() { 0. } else { 1. };
            renderer.update_text(&line);
            frame.seconds = seconds;
            frame.blend = DesktopBlend::Live;
            frame.stale = matches!(i, "split" | "silk");
            if matches!(frame.voice, VoiceUi::Speaking | VoiceUi::Dictating) {
                frame.bars.fill(0.);
                let silence = live.draw(&renderer, &frame)?;
                let [left, right] = frame.wave.map(|x| ((92. + x) * 2.).round() as u32);
                let mid = 120 - (frame.rise * 2.) as u32;
                // The halo extends past a silent dot. Only microphone
                // energy should produce an opaque stroke above that glow.
                let glow = (left..right)
                    .map(|x| silence[pixel(x, mid - 9) + 3])
                    .max()
                    .unwrap();
                assert!(glow < 85, "unexpected silent bar in {state}: {glow}");
                assert!((left..right).all(|x| silence[pixel(x, mid - 16) + 3] < 20));
                frame.bars = crate::audio::test_bars();
            }
            let layer = live.draw(&renderer, &frame)?;
            // Measure the lens by coverage. Its color and highlights
            // change with time and should never define the hit geometry.
            let alpha = |x, y| layer[pixel(x, y) + 3];
            if action == Action::Disabled {
                assert!(alpha(1118, 120) < 115);
                assert!((1008..1068).all(|x| alpha(x, 120) < 13));
            } else {
                let mut face = (w - 174..w - 86).filter(|&x| alpha(x, 120) > 115);
                assert_eq!(
                    (face.next(), face.next_back()),
                    (Some(w - 164), Some(w - 97))
                );
            }
            if input.native() || action == Action::Transcribe {
                // The keyboard/cancel switch is outside the text mask.
                assert!((w - 240..w - 180).any(|x| alpha(x, 120) > 190));
                let [left, right] = frame.wave.map(|x| ((92. + x) * 2.).round() as u32);
                let mid = 120 - (frame.rise * 2.) as u32;
                if input.voice_ui() == VoiceUi::Ready {
                    assert_eq!(frame.voice, VoiceUi::Ready);
                    assert_eq!(frame.voice_seconds, None);
                    // Outside the invitation both flanks should have
                    // quiet dots, with no bars left over from speaking.
                    let end = w / 2 - (frame.caret + 16. * frame.scale).ceil() as u32;
                    for dots in [left..end, w - end..right] {
                        assert!(dots.clone().all(|x| alpha(x, mid - 9) < 20));
                        assert!(dots.clone().any(|x| alpha(x, mid) > 100), "{dots:?}");
                    }
                } else if state == "paused" {
                    assert_eq!(frame.voice, VoiceUi::Paused);
                    assert!(frame.voice_seconds.is_some());
                    // Both controls have visible type on their own side
                    // of the gap, with the meter completely replaced.
                    for span in [left..w / 2 - 8, w / 2 + 8..right] {
                        let strokes = (mid - 13..mid + 13)
                            .flat_map(|y| span.clone().map(move |x| (x, y)))
                            .filter(|&(x, y)| alpha(x, y) > 200)
                            .count();
                        assert!(strokes > 60);
                    }
                } else {
                    assert!((left..right).filter(|&x| alpha(x, mid) > 190).count() > 30);
                    assert!((left..right).any(|x| alpha(x, mid - 9) > 180));
                }
                if input.native() {
                    assert_eq!(left + right, w);
                    // The glass layer owns these glyphs. A second copy
                    // in the live contrast mask would paint over them.
                    assert!(layer[pixel(0, h)..].iter().all(|&a| a == 0));
                    let [x0, y0] = text_origin(h, frame.scale, line.height);
                    // No capsule, rim or fill above or below the glyphs.
                    let center = if frame.voice == VoiceUi::Ready {
                        w / 2
                    } else {
                        (x0 + frame.caret).round() as u32
                    };
                    for dy in 19..31 {
                        assert!(alpha(center, mid - dy) < 13 && alpha(center, mid + dy) < 13);
                    }
                    let mut strokes = 0;
                    for (j, &a) in line.mask.iter().enumerate() {
                        if a < 240 {
                            continue;
                        }
                        let x = x0 as u32 + j as u32 % line.width;
                        let y = y0 as u32 + j as u32 / line.width;
                        assert!(layer[pixel(x, y) + 2] > 225);
                        strokes += 1;
                    }
                    assert!(strokes > 30);
                } else {
                    assert!(left > w * 2 / 3);
                    assert!(layer[pixel(0, h)..].iter().any(|&a| a > 190));
                }
            }
            // A fallback font can put the last attachment chip over a
            // fixed point inside the draft. Sample the gap just past
            // the editor's clip, before the meter or action button.
            // Native voice has no editor, so use the gap between the
            // waveform and the keyboard switch instead.
            let clear = if input.native() {
                w - 245
            } else {
                let [start, _] = text_origin(h, frame.scale, line.height);
                (start + frame.text_width + 2. * frame.scale).round() as u32
            };
            // Neither a uniform field nor an unavailable background
            // should paint a tint between the controls.
            assert_eq!(
                &layer[pixel(clear, 120)..pixel(clear + 1, 120)],
                &[0; 4],
                "{i}/{state} at x={clear}"
            );
            if state == "attached" || state == "long" {
                // Both ends of the inline icon and the upper half
                // of the first card must survive the live mask strip.
                let icon = (frame.chips[0].left * frame.scale + 208.).round() as u32;
                assert!(alpha(icon, 103) > 210 && alpha(icon, 121) > 210);
                assert!(alpha(228, 151) > 210 && alpha(228, 216) > 210);
            }
            frame.blend = DesktopBlend::Alpha;
            frame.stale = false;
            let pixels = target.draw(&renderer, &frame)?;
            assert_eq!(pixels[3], 0);
            if matches!(i, "night" | "pearl") {
                // In flat areas the sampled path blends equal parts of
                // the blurred field and the actual desktop underneath.
                let index = pixel(clear, 120);
                assert!((127..=128).contains(&pixels[index + 3]));
                for (channel, expected) in [color[2], color[1], color[0]].into_iter().enumerate() {
                    let transmitted = pixels[index + channel];
                    assert!(transmitted.abs_diff(expected / 2) <= 1);
                }
            }
            // Measure the rendered silhouette at 2x, excluding the low
            // alpha shadow. This catches a shifted origin or mismatched
            // uniform layout even if the placement arithmetic is correct.
            let inside = |x, y| pixels[pixel(x, y) + 3] > 64;
            assert_eq!((0..w).filter(|&x| inside(x, 120)).count(), w as usize - 128);
            if state == "attached" || state == "long" {
                // At 2x, each 40-DIP tile crosses the glass edge at
                // y=184. Inspect both sides of the edge and the area
                // immediately under the first shadow.
                assert!(inside(228, 151) && inside(228, 216));
                assert!(!inside(228, 237));
                assert_eq!(inside(372, 216), state == "attached");
            }
            // A spoken turn centers its photo on the bottom lip. Check
            // the card there and measure the glass beside it.
            let column = if matches!(state, "native" | "paused") {
                assert!(inside(w / 2, 216) && !inside(w / 2, 237));
                w / 2 + 80
            } else {
                w / 2
            };
            assert_eq!((0..h).filter(|&y| inside(column, y)).count(), 128);
            // The light side of a split desktop should remain clear even
            // when the prompt begins on the dark side.
            if i == "split" {
                // The meter crosses the old three-quarter mark. Sample
                // the same clear glass used for the alpha check above.
                let p = pixel(clear, h / 2);
                // The texture stores premultiplied colors. Compare the
                // reflected red channel independently of transmission.
                assert!(u32::from(pixels[p]) * 255 > 190 * u32::from(pixels[p + 3]));
            }
            // Only the emblem settles when paused. Restrict the sample
            // to its interior so the animated outer rim cannot mask a
            // frozen running pointer or introduce a false positive.
            if i == "night" && matches!(action, Action::Stop | Action::Start) {
                let patch = |rgba: &[u8]| {
                    (100..140)
                        .flat_map(|y| &rgba[pixel(112, y)..pixel(150, y)])
                        .copied()
                        .collect::<Vec<_>>()
                };
                frame.blend = DesktopBlend::Live;
                frame.seconds = 0.74;
                let after = patch(live.draw(&renderer, &frame)?);
                frame.seconds = seconds;
                let baseline = patch(live.draw(&renderer, &frame)?);
                frame.blend = DesktopBlend::Alpha;
                // Subpixel contributions from the glass can differ
                // by one quantization step on different backends.
                let changed = baseline.iter().zip(after).any(|(a, b)| a.abs_diff(b) > 3);
                assert_eq!(changed, action == Action::Stop);
            }
            if matches!(state, "native" | "waiting") && i == "split" {
                // Drop and limit messages temporarily replace the meter
                // and must reach the live desktop's regular text brush.
                input.hovering_files = state == "native";
                input.overflow = state == "waiting";
                line.layout(&input, &mut frame);
                renderer.update_text(&line);
                frame.blend = DesktopBlend::Live;
                let notice = live.draw(&renderer, &frame)?;
                assert!(notice[pixel(0, h)..].iter().any(|&a| a > 190));
                input.hovering_files = false;
                input.overflow = false;
            }
            let Some(dir) = &dir else { continue };
            // Composite premultiplied pixels over the unblurred desktop.
            for (j, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let offset = (full - w) / 2;
                let index = j as u32 / w * full + j as u32 % w + offset;
                let bg = &desktop.as_chunks::<4>().0[index as usize];
                let transmission = 255 - p[3] as u32;
                for c in 0..3 {
                    p[c] =
                        p[c].saturating_add(((transmission * bg[2 - c] as u32 + 127) / 255) as u8);
                }
                p[3] = 255;
            }
            let out = std::fs::File::create_new(dir.join(format!("{i}-{state}.png")))?;
            let mut encoder = png::Encoder::new(out, w, h);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header()?.write_image_data(pixels)?;
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn page_strip_transmits_the_same_desktop_as_the_show_card() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Rgba8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let scale = 1.5;
    let (w, h) = ((crate::show::WIDTH * scale) as u32, 216);
    let mut line = Line::new(w, scale);
    line.width = w;
    line.height = h;
    line.mask = vec![0; (w * h) as usize];
    // A stroke at the center of Close all must reach either the native
    // contrast mask or the sampled glass, without coloring the markers.
    let stroke = (15. * scale) as usize * w as usize + (394. * scale) as usize;
    line.mask[stroke] = 255;
    let white = Backdrop {
        width: 2,
        height: 2,
        rgba: vec![255; 16],
    };
    let renderer = Renderer::new(gpu, &line, &white, &Frame::default())?;
    for blend in [
        DesktopBlend::Live,
        DesktopBlend::Alpha,
        DesktopBlend::Sampled,
    ] {
        let mut frame = Frame {
            scale,
            blend,
            info: [1., 0.],
            exhibit: [-1., 0., 0., 0.],
            ..Default::default()
        };
        let height = if frame.live() { h * 2 } else { h };
        let mut target = offscreen::Offscreen::new(&renderer.gpu.device, w, height, format);
        // Two notices leave a gap at the center. With overflow the selected
        // square sits there, so sample half a cell to its right instead.
        for (count, index, gap, selected_x) in [(2, 1, 0., 11.), (40, 20, 11., 0.)] {
            frame.pages = crate::placement::Pages { index, count };
            let image = target.draw(&renderer, &frame)?;
            let pixel = |dx: f32, y: f32| {
                let x = (w as f32 * 0.5 + dx * scale) as u32;
                let i = (4 * ((y * scale) as u32 * w + x)) as usize;
                &image[i..i + 4]
            };
            // Compare both premultiplied color and coverage. A dark wash dims
            // sampled white and also obscures a native compositor's blur.
            let clear = pixel(gap, 15.);
            let body = pixel(gap, 80.);
            assert!(
                clear.iter().zip(body).all(|(a, b)| a.abs_diff(*b) <= 2),
                "{count} pages: strip {clear:?}, card {body:?}"
            );
            assert!(pixel(gap, 4.)[3] > 75);
            let selected = pixel(selected_x, 15.);
            assert!(selected[3] > 225 && selected[2] > selected[0]);
            if frame.live() {
                let mask = &image[(w * h * 4) as usize..];
                assert_eq!(mask[stroke * 4 + 3], 255);
                assert!(mask[..stroke * 4].iter().all(|v| *v == 0));
            } else {
                assert!(image[stroke * 4] < 30 && image[stroke * 4 + 3] == 255);
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn settings_glass_keeps_controls_and_contrast_aligned_at_fractional_dpi() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Rgba8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let (w, h) = (495, 267);
    let mut line = Line::new(w, 1.25);
    line.width = w;
    line.height = h;
    line.mask = vec![0; (w * h) as usize];
    let at = |x: u32, y: u32| (y * w + x) as usize;
    // One glyph crosses a light/dark boundary. A sample far from the
    // origin also catches accidentally binding the small thumbnail atlas.
    for x in 206..286 {
        line.mask[at(x, 137)] = 255;
    }
    let mut controls = vec![0; (w * h * 4) as usize];
    let spot = at(422, 211) * 4;
    controls[spot..spot + 4].copy_from_slice(&[16, 40, 71, 81]);
    let bg = Backdrop {
        width: w,
        height: 1,
        rgba: (0..w)
            .flat_map(|x| if x < w / 2 { [0, 0, 0, 255] } else { [255; 4] })
            .collect(),
    };
    let mut frame = Frame {
        scale: 1.25,
        info: Frame::SHEET,
        ..Frame::default()
    };
    let renderer = Renderer::new(gpu, &line, &bg, &frame)?;
    renderer.update_sheet(&controls);
    let mut target = offscreen::Offscreen::new(&renderer.gpu.device, w, h, format);
    let sampled = target.draw(&renderer, &frame)?;
    assert!(sampled[4 * at(208, 137)] > 240 && sampled[4 * at(281, 137)] < 30);
    assert!(sampled[4 * at(208, 136)] < 10 && sampled[4 * at(281, 136)] > 215);
    // A missing or invalidated sample cannot continue affecting the ink.
    frame.matte = true;
    let fallback = target.draw(&renderer, &frame)?;
    assert!(fallback[4 * at(208, 137)] < 30);
    assert_eq!(fallback[4 * at(208, 136)], fallback[4 * at(281, 136)]);
    frame.matte = false;
    frame.blend = DesktopBlend::Live;
    let mut live = offscreen::Offscreen::new(&renderer.gpu.device, w, h * 2, format);
    let layers = live.draw(&renderer, &frame)?;
    assert_eq!(&layers[spot..spot + 4], &controls[spot..spot + 4]);
    assert_eq!(layers[spot - 1], 0);
    assert_eq!(layers[4 * at(208, 137) + 3], 0);
    assert_eq!(layers[4 * at(208, 137 + h) + 3], 255);
    assert_eq!(layers[4 * at(281, 137 + h) + 3], 255);
    assert_eq!(layers[3], 0);
    // The classic caption parks the translucent logo beneath the red
    // light's future position. Preserve the full frame as the reference.
    let original = layers.to_owned();

    // Change material on this same surface. The mask must stay live
    // under frost alone and disappear entirely for inline uniform ink.
    // Any remaining coverage would invert the new glyphs a second time.
    frame.appearance.frosted_glass = true;
    let frost = live.draw(&renderer, &frame)?;
    assert!((75..145).contains(&frost[4 * at(208, 110) + 3]));
    assert_eq!(frost[4 * at(208, 137 + h) + 3], 255);
    assert_eq!(frost[3], 0);
    frame.appearance.uniform_text = true;
    for dark in [false, true] {
        frame.appearance.dark = dark;
        for frosted in [false, true] {
            frame.appearance.frosted_glass = frosted;
            let ink = live.draw(&renderer, &frame)?;
            assert!(ink[4 * at(0, h)..].iter().all(|&v| v == 0));
            let left = ink[4 * at(208, 137)];
            assert_eq!(left, ink[4 * at(281, 137)]);
            assert!(if dark { left > 240 } else { left < 30 });
            let sampled = target.draw(
                &renderer,
                &Frame {
                    scale: frame.scale,
                    info: frame.info,
                    appearance: frame.appearance,
                    ..Default::default()
                },
            )?;
            assert_eq!(left, sampled[4 * at(208, 137)]);
            assert_eq!(left, sampled[4 * at(281, 137)]);
        }
    }
    // Place the same centers used by the pointer hit map on the
    // fractional-DPI sheet. Hovering any lens reveals the whole group.
    frame.appearance = Appearance::default();
    frame.lights = Some(traffic::SETTINGS);
    let pixel = |light| {
        let [x, y, _] = traffic::SETTINGS.cell(light);
        at((x * 1.25) as u32, (y * 1.25) as u32) * 4
    };
    let buttons = live.draw(&renderer, &frame)?.to_owned();
    let red = pixel(traffic::Light::Close);
    let yellow = pixel(traffic::Light::Minimize);
    let green = pixel(traffic::Light::Zoom);
    // Measure the premultiplied layer before desktop composition. A
    // solid pastel can look like tinted glass on one wallpaper but
    // would hide the desktop on every other one. The side lip five
    // points from center should carry substantially more pigment.
    for center in [red, yellow, green] {
        let alpha = buttons[center + 3];
        assert!((65..117).contains(&alpha), "center alpha {alpha}");
        assert!(buttons[center + 7 * 4 + 3] > alpha + 48);
    }
    assert!(buttons[red] > 2 * buttons[red + 1]);
    assert!(buttons[yellow] > buttons[yellow + 1] && buttons[yellow + 1] > buttons[yellow + 2]);
    assert!(buttons[green + 1] > 2 * buttons[green]);
    frame.lights.as_mut().unwrap().hover = Some(traffic::Light::Zoom);
    let hover = live.draw(&renderer, &frame)?;
    assert!(hover[red] < buttons[red] / 2 && hover[yellow] < buttons[yellow] / 2);
    frame.lights = None;
    let clear = live.draw(&renderer, &frame)?;
    assert!(clear == original);
    assert_eq!(clear[4 * at(208, 137 + h) + 3], 255);
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn history_lenses_keep_their_gaps_and_follow_local_contrast() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Rgba8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let (w, h) = (crate::show::WIDTH as u32, 180);
    let mut line = Line::new(w, 1.);
    line.width = w;
    line.height = h;
    line.mask = vec![0; (w * h) as usize];
    // A solid stroke straddles a desktop edge. Both halves should remain
    // legible, even though they belong to the same letter.
    let at = |x: u32, y: u32| (y * w + x) as usize;
    for y in 17..30 {
        line.mask[at(400, y)] = 255;
    }
    let bg = Backdrop {
        width: 1,
        height: h,
        rgba: (0..h)
            .flat_map(|y| if y < 22 { [0, 0, 0, 255] } else { [255; 4] })
            .collect(),
    };
    let renderer = Renderer::new(gpu, &line, &bg, &Frame::default())?;
    for blend in [DesktopBlend::Alpha, DesktopBlend::Live] {
        let height = if blend == DesktopBlend::Live {
            h * 2
        } else {
            h
        };
        let mut target = offscreen::Offscreen::new(&renderer.gpu.device, w, height, format);
        let mut frame = Frame {
            scale: 1.,
            blend,
            info: [1., 0.],
            exhibit: [-1., 0., 0., 3.],
            history: Some(HistoryBar::new(27., false)),
            ..Default::default()
        };
        let card = target.draw(&renderer, &frame)?.to_vec();
        let alpha = |x, y| card[at(x, y) * 4 + 3];
        assert!(alpha(73, 23) > 0 && alpha(394, 23) > 0);
        assert!(alpha(228, 23) == 0 && alpha(306, 23) == 0 && alpha(394, 43) == 0);
        if blend == DesktopBlend::Live {
            // The system compositor colors the entire stroke in real time.
            assert!((17..30).all(|y| alpha(400, h + y) == 255));
            // Check the coverage mask rather than the tinted button.
            // At 1x the ring must stay open and the rail must still reach
            // both events. Three disconnected bullets would fail here.
            assert_eq!(alpha(73, h + 23), 0);
            assert!(
                [16, 18, 20, 25, 27, 29]
                    .iter()
                    .all(|&y| alpha(73, h + y) > 128)
            );
        } else {
            assert!(card[at(400, 18) * 4] > 220 && card[at(400, 28) * 4] < 36);
        }
        frame.history = Some(HistoryBar::new(27., true));
        let speech = target.draw(&renderer, &frame)?;
        assert!(speech[at(306, 23) * 4 + 3] > 0 && speech[at(350, 23) * 4 + 3] == 0);
        // Only the header knows whether this message has a recording.
        // A byte comparison catches even a one-pixel shift of the body.
        let body = at(0, HistoryBar::HEIGHT as u32) * 4;
        let bottom = at(0, h) * 4;
        assert_eq!(card[body..bottom], speech[body..bottom]);
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn result_keeps_the_click_at_the_original_tip_and_stops_when_disabled() -> Result<()> {
    #[cfg(target_os = "linux")]
    let _egl = EGL.lock().unwrap_or_else(|e| e.into_inner());
    use crate::show;
    let instance = instance();
    let gpu = pollster::block_on(adapter(&instance, None)).context("no graphics adapter")?;
    let photo = show::landscape()?;
    let scale = 2.;
    let mut line = Line::new((show::WIDTH * scale) as u32, scale);
    let labels = line.show_text(scale);
    let (w, h) = (labels.width, labels.height);
    let bg = Backdrop {
        width: 1,
        height: 1,
        rgba: vec![30, 41, 74, 255],
    };
    let format = TextureFormat::Rgba8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, gpu, format, None))?;
    let renderer = Renderer::new(gpu, &line, &bg, &Frame::default())?.detail(
        PhysicalSize::new(w, h),
        &labels.mask,
        Some(&photo),
        None,
    );
    let mut target = offscreen::Offscreen::new(&renderer.gpu.device, w, h, format);
    let mut frame = Frame {
        scale,
        info: labels.info,
        hover: 1.,
        action: Action::Send,
        exhibit: [1., 5., 186., 92.],
        ..Frame::default()
    };
    let mut reply = Reply::new(&mut line, scale);
    let ink = reply.layout(&mut line, &mut frame);
    renderer.update_ink(reply.origin, ink.width, ink.height, &ink.mask);
    let base = target.draw(&renderer, &frame)?.to_vec();
    frame.gesture = [186., 92., 0., 1.];
    let tip = target.draw(&renderer, &frame)?.to_vec();
    let at = |x: usize, y: usize| (y * w as usize + x) * 4;
    let hotspot = at(372, 184);
    assert!(tip[hotspot] > 215 && tip[hotspot + 2] > 215);
    assert_eq!(tip[at(365, 175)], base[at(365, 175)]);
    frame.seconds = 0.95;
    let glint = target.draw(&renderer, &frame)?;
    assert!(
        glint
            .iter()
            .zip(&tip)
            .filter(|(a, b)| a.abs_diff(**b) > 10)
            .count()
            > 100
    );
    // Move the pointer sixty DIPs away before rendering the press.
    // At half life the ring radius should be 19.25 DIPs.
    frame.exhibit[2] += 60.;
    frame.gesture[2] = 0.5;
    let ripple = target.draw(&renderer, &frame)?;
    assert_ne!(
        ripple[at(410, 184)..at(411, 184)],
        base[at(410, 184)..at(411, 184)]
    );
    assert_eq!(ripple[hotspot..hotspot + 4], base[hotspot..hotspot + 4]);
    frame.gesture = [0.; 4];
    assert!(target.draw(&renderer, &frame)? == base);
    frame.exhibit[0] = 2.;
    frame.hover = 2.;
    let cool = target.draw(&renderer, &frame)?.to_vec();
    assert_ne!(cool[hotspot..hotspot + 4], base[hotspot..hotspot + 4]);
    // Only the picture blends. During the transition, a click still
    // addresses the new selection and the same submit button.
    frame.exhibit[0] = 1.5;
    let blend = target.draw(&renderer, &frame)?;
    for i in hotspot..hotspot + 3 {
        assert!(blend[i].abs_diff(base[i].midpoint(cool[i])) <= 1);
    }
    assert_eq!(blend[at(0, 400)..], cool[at(0, 400)..]);
    frame.exhibit[0] = 2.;
    let row = |y: f32| at(330, (y * scale) as usize);
    let first = row(show::FIRST_ROW);
    let second = row(show::FIRST_ROW + show::ROW_STEP);
    assert!(base[first + 2] > cool[first + 2]);
    assert!(base[second + 2] < cool[second + 2]);

    // An edit changes only the last strip of ink. The picture stays at
    // its last palette while the active row and insertion point move.
    frame.hover = 3.;
    frame.blink = 1.;
    frame.action = Action::Disabled;
    let disabled = target.draw(&renderer, &frame)?.to_vec();
    reply.input.replace(if line.chinese {
        "保留蓝调，加一点暖光"
    } else {
        "Blue hour with a warmer glow"
    });
    let ink = reply.layout(&mut line, &mut frame);
    renderer.update_ink(reply.origin, ink.width, ink.height, &ink.mask);
    frame.action = Action::Send;
    let other = target.draw(&renderer, &frame)?.to_vec();
    assert_eq!(other[..at(0, 400)], cool[..at(0, 400)]);
    let caret = at(frame.caret as usize, (show::REPLY_Y * scale) as usize);
    assert!(other[caret + 2] > 180);
    // Every valid answer shares the footer. The return symbol and label
    // stay visible when the last row is empty, with reduced contrast.
    let footer = at(0, ((show::SUBMIT_Y - 18.) * scale) as usize);
    assert_eq!(base[footer..], cool[footer..]);
    assert_eq!(base[footer..], other[footer..]);
    let button = |x: f32, y: f32| {
        at(
            ((show::SUBMIT_X + x) * scale) as usize,
            ((show::SUBMIT_Y + y) * scale) as usize,
        )
    };
    let arrow = button(24., 2.);
    // Locate an actual letter in the uploaded mask independently of
    // locale, font metrics and the colors produced by the shader.
    let glyph = (0..(20. * scale) as usize)
        .flat_map(|i| {
            let y = i as f32 / scale - 10.;
            (button(-40., y)..button(17., y)).step_by(4)
        })
        .max_by_key(|&i| labels.mask[i / 4])
        .unwrap();
    assert!(labels.mask[glyph / 4] > 220);
    // Check real glyphs as well as the return stroke. Neither should
    // lose contrast when the background changes.
    for point in [arrow, glyph] {
        assert!(base[point + 1] > 220);
        assert!(disabled[point + 1] > 85 && disabled[point + 1] < 175);
    }
    frame.exhibit[1] = 6.;
    let over = target.draw(&renderer, &frame)?;
    assert_eq!(other[..footer], over[..footer]);
    let fill = button(-38., 0.);
    assert!(over[fill + 2] > other[fill + 2]);
    frame.exhibit[1] = 0.;

    // Live glass has a second text layer. The label is painted once,
    // directly on the button, while the keyboard hints use that layer.
    frame.blend = DesktopBlend::Live;
    let mut live = offscreen::Offscreen::new(&renderer.gpu.device, w, h * 2, format);
    let layers = live.draw(&renderer, &frame)?;
    let mask = &layers[at(0, h as usize)..];
    // Unselected rows and whitespace must reveal the live desktop
    // without an overlay, even on the larger result surface.
    assert_eq!(&layers[first..first + 4], &[0; 4]);
    assert_eq!(&layers[second..second + 4], &[0; 4]);
    assert_eq!(layers[at(450, 450) + 3], 0);
    assert!(layers[glyph + 1] > 220 && layers[arrow + 1] > 220);
    assert!(mask[footer..].iter().any(|&a| a > 180));
    for y in ((show::SUBMIT_Y - 16.) * scale) as usize..((show::SUBMIT_Y + 16.) * scale) as usize {
        assert!(
            mask[at(((show::SUBMIT_X - 50.) * scale) as usize, y)..at(w as usize, y)]
                .iter()
                .all(|&a| a == 0)
        );
    }
    frame.blend = DesktopBlend::Alpha;

    // Very light backgrounds expose both a tinted center and white
    // lettering accidentally carried over from the dark desktop.
    let pale = Backdrop {
        width: 1,
        height: 1,
        rgba: vec![241, 237, 232, 255],
    };
    let daylight = renderer.detail(
        PhysicalSize::new(w, h),
        &labels.mask,
        Some(&photo),
        Some(&pale),
    );
    let mut daylight_frame = Frame {
        scale,
        info: labels.info,
        hover: 1.,
        action: Action::Send,
        exhibit: [1., 0., 0., 0.],
        ..Frame::default()
    };
    let mut empty = Reply::new(&mut line, scale);
    let placeholder = empty.layout(&mut line, &mut daylight_frame);
    daylight.update_ink(
        empty.origin,
        placeholder.width,
        placeholder.height,
        &placeholder.mask,
    );
    let light = target.draw(&daylight, &daylight_frame)?;
    let title = (at(0, 426)..at(0, 478))
        .step_by(4)
        .max_by_key(|&i| labels.mask[i / 4])
        .unwrap();
    assert!(base[title] > 210 && light[title] < 60);
    for (i, &c) in pale.rgba[..3].iter().enumerate() {
        assert!(light[second + i].abs_diff((f32::from(c) * 0.88) as u8) <= 1);
    }

    let Some(dir) = std::env::var_os("CYBERHAND_HARNESS_PREVIEW") else {
        return Ok(());
    };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir)?;
    let write = |name: &str, pixels: &[u8]| -> Result<()> {
        let mut encoder = png::Encoder::new(std::fs::File::create_new(dir.join(name))?, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(pixels)?;
        Ok(())
    };
    write("show-cool.png", &cool)?;
    write("show-light.png", light)?;
    write("show-answer.png", &other)?;
    write("show-disabled.png", &disabled)?;
    reply.input.place(0, false);
    reply.input.place(usize::MAX, true);
    reply.input.replace("");
    let ink = reply.layout(&mut line, &mut frame);
    renderer.update_ink(reply.origin, ink.width, ink.height, &ink.mask);
    frame.blink = 0.;
    frame.hover = 1.;
    frame.exhibit = [1., 5., 186., 92.];
    frame.gesture = [186., 92., 0.73, 1.];
    write("show.png", target.draw(&renderer, &frame)?)?;

    // Export just the area of moving light. The animation is produced by
    // the same shader and premultiplied blend as the interactive window.
    let mut encoder = png::Encoder::new(
        std::fs::File::create_new(dir.join("pointer.png"))?,
        384,
        240,
    );
    encoder.set_animated(60, 0)?;
    encoder.set_frame_delay(1, 30)?;
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    for i in 0..60 {
        let t = i as f32 / 30.;
        let arc = (t * std::f32::consts::PI).cos();
        frame.seconds = t;
        frame.exhibit[2..].copy_from_slice(&[222. - 36. * arc, 90. + 11. * arc]);
        frame.gesture = [
            258.,
            79.,
            if i < 30 {
                0.
            } else {
                (1. - (t - 1.) / 0.55).max(0.)
            },
            1.,
        ];
        let pixels = target.draw(&renderer, &frame)?;
        let region: Vec<u8> = (60..300)
            .flat_map(|y| pixels[at(252, y)..at(636, y)].iter().copied())
            .collect();
        writer.write_image_data(&region)?;
    }
    writer.finish()?;
    Ok(())
}
