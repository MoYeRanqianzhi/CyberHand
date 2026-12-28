//! A constant Direct2D color matrix evaluated by the desktop compositor.
//! It turns the blurred pixels directly beneath the type into high-contrast
//! ink. Text contrast follows the desktop independently of the lens,
//! including while the application waits for a fresh sample.
//!
//! A single letter or icon can intentionally be black on one side and
//! white on the other. A glass surface may straddle two windows, and a
//! color chosen for the whole glyph could disappear over either window.
//! Evaluate the backdrop per pixel so both sides remain readable even
//! while the underlying windows move and the UI thread is idle.
use windows::{
    Foundation::{IPropertyValue, PropertyValue},
    Graphics::Effects::{
        IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource, IGraphicsEffectSource_Impl,
    },
    UI::Composition::{
        CompositionBackdropBrush, CompositionEffectBrush, CompositionEffectFactory,
        CompositionEffectSourceParameter, Compositor,
    },
    Win32::{
        Foundation::{E_INVALIDARG, E_NOTIMPL},
        Graphics::Direct2D::CLSID_D2D1ColorMatrix,
        System::WinRT::Graphics::Direct2D::{
            GRAPHICS_EFFECT_PROPERTY_MAPPING, IGraphicsEffectD2D1Interop,
            IGraphicsEffectD2D1Interop_Impl,
        },
    },
    core::{GUID, HSTRING, Interface, PCWSTR, Result, implement},
};

const SOURCE: &str = "Glass";

// Compile the constant graph once per compositor. Each target still
// supplies its own host backdrop, including when it overlaps the editor.
pub(super) fn factory(compositor: &Compositor) -> Result<CompositionEffectFactory> {
    let source = CompositionEffectSourceParameter::Create(&HSTRING::from(SOURCE))?;
    let effect: IGraphicsEffect = Contrast(source.cast()?).into();
    compositor.CreateEffectFactory(&effect)
}

pub(super) fn ink(
    factory: &CompositionEffectFactory,
    desktop_blur: &CompositionBackdropBrush,
) -> Result<CompositionEffectBrush> {
    let brush = factory.CreateBrush()?;
    // Use the host blur before the window's own decorations. A selection
    // highlight or a caret crossing a letter must never invert its ink.
    brush.SetSourceParameter(&HSTRING::from(SOURCE), desktop_blur)?;
    Ok(brush)
}

// WinRT consumes the standard Direct2D effect description through COM. This
// immutable graph has one input and no named or animatable properties.
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Contrast(IGraphicsEffectSource);

impl IGraphicsEffectSource_Impl for Contrast_Impl {}

impl IGraphicsEffect_Impl for Contrast_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(HSTRING::new())
    }

    fn SetName(&self, _: &HSTRING) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

impl IGraphicsEffectD2D1Interop_Impl for Contrast_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(CLSID_D2D1ColorMatrix)
    }

    fn GetNamedPropertyMapping(
        &self,
        _: &PCWSTR,
        _: *mut u32,
        _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(3)
    }

    fn GetProperty(&self, index: u32) -> Result<IPropertyValue> {
        // Cross from white to black within one 8-bit luma step. A wider
        // transition erases thin strokes over gently varying backgrounds.
        // The glyph mask still supplies the antialiased edges.
        let gain = 255.;
        let r = -gain * 0.2126;
        let g = -gain * 0.7152;
        let b = -gain * 0.0722;
        let k = 0.5 + gain * 0.47;
        match index {
            0 => PropertyValue::CreateSingleArray(&[
                r, r, r, 0., g, g, g, 0., b, b, b, 0., 0., 0., 0., 1., k, k, k, 0.,
            ])?,
            1 => PropertyValue::CreateUInt32(1)?, // premultiplied alpha
            2 => PropertyValue::CreateBoolean(true)?, // clamp output
            _ => return Err(E_INVALIDARG.into()),
        }
        .cast()
    }

    fn GetSourceCount(&self) -> Result<u32> {
        Ok(1)
    }

    fn GetSource(&self, index: u32) -> Result<IGraphicsEffectSource> {
        match index {
            0 => Ok(self.0.clone()),
            _ => Err(E_INVALIDARG.into()),
        }
    }
}
