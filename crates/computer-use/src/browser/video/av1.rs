//! A thread-local AV1 encoder. Keep all FFI pointers inside this module.
//! The input consists of three tightly packed, even-sized 8-bit planes.
//! Only owned packets leave the encoder, never a pointer to codec storage.
use super::{Config, Sample};
use anyhow::{Result, ensure};
use libaom_sys as aom;
use std::{mem::MaybeUninit, ptr};

pub(super) struct Encoder {
    ctx: Box<aom::aom_codec_ctx_t>,
    size: (usize, usize),
}

fn ok(status: aom::aom_codec_err_t) -> Result<()> {
    ensure!(
        status == aom::AOM_CODEC_OK,
        "AV1 encoder returned error {status}"
    );
    Ok(())
}

impl Encoder {
    pub fn new(cfg: &Config) -> Result<Self> {
        // SAFETY: libaom initializes both out parameters on success.
        // No failure path reads uninitialized memory. Keep the context
        // at its initial address through destruction, including errors
        // when setting the typed codec controls.
        unsafe {
            let iface = aom::aom_codec_av1_cx();
            let mut options = MaybeUninit::uninit();
            ok(aom::aom_codec_enc_config_default(
                iface,
                options.as_mut_ptr(),
                aom::AOM_USAGE_REALTIME,
            ))?;
            let mut options = options.assume_init();
            options.g_w = cfg.width as u32;
            options.g_h = cfg.height as u32;
            options.g_timebase.num = 1;
            options.g_timebase.den = 1000;
            options.g_threads =
                std::thread::available_parallelism().map_or(1, |n| n.get().min(4)) as u32;
            options.g_lag_in_frames = 0;
            options.rc_end_usage = aom::AOM_Q;
            options.kf_max_dist = cfg.fps * 5;
            let mut ctx = Box::<aom::aom_codec_ctx_t>::new_uninit();
            ok(aom::aom_codec_enc_init_ver(
                ctx.as_mut_ptr(),
                iface,
                &options,
                0,
                aom::AOM_ENCODER_ABI_VERSION as i32,
            ))?;
            let mut encoder = Self {
                ctx: ctx.assume_init(),
                size: (cfg.width, cfg.height),
            };
            ok(aom::aom_codec_control(
                &mut *encoder.ctx,
                aom::AOME_SET_CPUUSED as i32,
                10i32,
            ))?;
            ok(aom::aom_codec_control(
                &mut *encoder.ctx,
                aom::AOME_SET_CQ_LEVEL as i32,
                27u32,
            ))?;
            ok(aom::aom_codec_control(
                &mut *encoder.ctx,
                aom::AV1E_SET_ROW_MT as i32,
                1u32,
            ))?;
            Ok(encoder)
        }
    }
    pub fn frame(&mut self, ms: u64, planes: [Vec<u8>; 3]) -> Result<Sample> {
        let (w, h) = self.size;
        let mut pixels = planes.concat();
        ensure!(
            w.is_multiple_of(2) && h.is_multiple_of(2) && pixels.len() == w * h * 3 / 2,
            "invalid I420 image"
        );
        // SAFETY: the validated packed buffer lives throughout encode.
        // img_wrap with a caller-supplied descriptor and storage does not
        // allocate either. The data pointer is valid until the next codec
        // operation, so copy it before advancing the output iterator.
        unsafe {
            let mut image = MaybeUninit::uninit();
            let img = aom::aom_img_wrap(
                image.as_mut_ptr(),
                aom::AOM_IMG_FMT_I420,
                w as u32,
                h as u32,
                1,
                pixels.as_mut_ptr(),
            );
            ensure!(!img.is_null(), "failed to wrap AV1 frame");
            ok(aom::aom_codec_encode(&mut *self.ctx, img, ms as i64, 1, 0))?;
            let mut iter = ptr::null();
            let mut sample = None;
            while let Some(packet) = aom::aom_codec_get_cx_data(&mut *self.ctx, &mut iter).as_ref()
            {
                if packet.kind != aom::AOM_CODEC_CX_FRAME_PKT {
                    continue;
                }
                let f = packet.data.frame;
                ensure!(
                    !f.buf.is_null() && f.sz > 0 && f.sz <= 60 << 20 && sample.is_none(),
                    "unexpected AV1 output"
                );
                sample = Some(Sample {
                    ms,
                    key: f.flags & aom::AOM_FRAME_IS_KEY != 0,
                    data: std::slice::from_raw_parts(f.buf.cast::<u8>(), f.sz).to_vec(),
                });
            }
            sample.ok_or_else(|| anyhow::anyhow!("AV1 encoder delayed a realtime frame"))
        }
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: successful initialization is the only constructor.
        // No other thread or packet retains this context.
        unsafe {
            aom::aom_codec_destroy(&mut *self.ctx);
        }
    }
}
