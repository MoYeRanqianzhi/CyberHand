//! Generate a standalone shortcut icon on the build host.
//! Compile the two glass stages once on a native Windows build. The same
//! validated WGSL remains the source for other hosts and graphics backends.

mod icon;

fn main() {
    // Cargo runs build scripts on the host even when targeting a Mac.
    // Keep Objective-C, Core Audio and Metal entirely out of the CLI.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo::rerun-if-changed=src/macos");
        cc::Build::new()
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .file("src/macos/window.m")
            .file("src/macos/tray.m")
            .file("src/macos/paste.m")
            .file("src/macos/audio.m")
            .compile("cyberhand_harness_apple");
        for framework in [
            "AppKit",
            "AVFoundation",
            "AudioToolbox",
            "Carbon",
            "CoreAudio",
            "CoreGraphics",
            "Foundation",
            "ImageIO",
            "QuartzCore",
        ] {
            println!("cargo::rustc-link-lib=framework={framework}");
        }
        // TCC needs a purpose string even when launching the standalone
        // binary from a terminal rather than through Launch Services.
        let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        println!(
            "cargo::rustc-link-arg-bin=cyberhand-harness=-Wl,-sectcreate,__TEXT,__info_plist,{root}/src/macos/Info.plist"
        );
    }
    println!("cargo::rerun-if-changed=icon.rs");
    icon::main();
    println!("cargo::rustc-check-cfg=cfg(glass_dxbc)");
    println!("cargo::rerun-if-changed=src/glass.wgsl");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        dx12::compile();
        println!("cargo::rustc-cfg=glass_dxbc");
    }
}

#[cfg(windows)]
mod dx12 {
    use naga::{
        ResourceBinding, ShaderStage, TypeInner,
        back::{hlsl, pipeline_constants},
        valid::{Capabilities, ValidationFlags, Validator},
    };
    use std::{ffi::CString, fs, path::PathBuf};
    use windows::{
        Win32::Graphics::Direct3D::{Fxc::*, ID3DBlob},
        core::{PCSTR, s},
    };

    fn register(register: u32) -> hlsl::BindTarget {
        hlsl::BindTarget {
            register,
            ..Default::default()
        }
    }

    pub fn compile() {
        let output = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let module = naga::front::wgsl::parse_str(include_str!("src/glass.wgsl"))
            .expect("parse glass shader");
        let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .expect("validate glass shader");
        // Wgpu 29 DX12 packs CBVs and SRVs independently, then appends
        // the group's sampler indices after the texture SRVs. The next
        // CBV carries first_vertex and first_instance for attachment draws.
        let mut options = hlsl::Options {
            fake_missing_bindings: false,
            special_constants_binding: Some(register(1)),
            ..Default::default()
        };
        options.sampler_heap_target.comparison_samplers = register(2048);
        options
            .sampler_buffer_binding_map
            .insert(hlsl::SamplerIndexBufferKey { group: 0 }, register(3));
        for (binding, index) in [0, 0, 1, 0, 2].into_iter().enumerate() {
            options.binding_map.insert(
                ResourceBinding {
                    group: 0,
                    binding: binding as u32,
                },
                register(index),
            );
        }
        // A change of uniform layout must also update the Rust frame
        // buffer. Passthrough modules have no runtime WGSL reflection.
        let uniform = module
            .global_variables
            .iter()
            .find(|(_, v)| {
                v.binding
                    == Some(ResourceBinding {
                        group: 0,
                        binding: 0,
                    })
            })
            .expect("missing glass frame")
            .1;
        let TypeInner::Struct { span, .. } = module.types[uniform.ty].inner else {
            panic!("expected a glass frame structure");
        };
        fs::write(output.join("glass_size.rs"), span.to_string()).unwrap();
        let fragment =
            hlsl::FragmentEntryPoint::new(&module, "fragment").expect("missing fragment stage");
        for (stage, name, profile) in [
            (ShaderStage::Vertex, "vertex", s!("vs_5_1")),
            (ShaderStage::Fragment, "fragment", s!("ps_5_1")),
        ] {
            let (program, metadata) = pipeline_constants::process_overrides(
                &module,
                &info,
                Some((stage, name)),
                &Default::default(),
            )
            .expect("select glass entry point");
            let pipeline = hlsl::PipelineOptions {
                entry_point: Some((stage, name.into())),
            };
            let mut source = String::new();
            let mut writer = hlsl::Writer::new(&mut source, &options, &pipeline);
            let link = (stage == ShaderStage::Vertex).then_some(&fragment);
            let reflection = writer
                .write(&program, &metadata, link)
                .expect("generate glass HLSL");
            let entry = reflection.entry_point_names[0]
                .as_ref()
                .expect("link glass shader");
            let code = bytecode(&source, entry, profile);
            fs::write(output.join(format!("{name}.dxbc")), bytes(&code)).unwrap();
        }
    }

    fn bytes(blob: &ID3DBlob) -> &[u8] {
        // SAFETY: Both size and pointer belong to this immutable COM
        // blob. The slice cannot outlive the owning interface.
        unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
    }

    fn bytecode(source: &str, entry: &str, profile: PCSTR) -> ID3DBlob {
        let entry = CString::new(entry).unwrap();
        let (mut code, mut diagnostics) = (None, None);
        // SAFETY: FXC reads only the supplied source bytes and terminated
        // names during this call. No filesystem include handler is enabled.
        let result = unsafe {
            D3DCompile(
                source.as_ptr().cast(),
                source.len(),
                s!("glass.wgsl"),
                None,
                None,
                PCSTR(entry.as_ptr().cast()),
                profile,
                D3DCOMPILE_ENABLE_STRICTNESS,
                0,
                &mut code,
                Some(&mut diagnostics),
            )
        };
        if let Err(error) = result {
            let message = diagnostics.as_ref().map(bytes).unwrap_or_default();
            panic!(
                "compile glass shader: {error} {}",
                String::from_utf8_lossy(message)
            );
        }
        code.expect("empty shader from FXC")
    }
}
