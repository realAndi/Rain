//! Blurs what shows through the window, by a chosen amount.
//!
//! GPUI's own blur has one strength. This is the same view from macOS,
//! `NSVisualEffectView`, with all but the blur taken off and its radius
//! changed. macOS has no public setting for that, so if a later version builds
//! the view in another way, the blur just keeps macOS's own strength.

use std::cell::Cell;

use gpui::Window;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool},
};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode,
};
use objc2_foundation::{NSArray, NSNumber, NSRect, NSString, ns_string};

use crate::{glass, settings::Settings};

/// The radius at full strength. A quarter of it is what macOS uses itself.
const MOST: f32 = 120.0;

/// The radius for an amount from 0 to 1. Small ones are easier to tell apart,
/// so they get more of the range.
fn radius(amount: f32) -> f32 {
    MOST * amount * amount
}

/// How finely to sample what is behind. macOS takes every eighth point, which
/// a small radius doesn't hide.
fn detail(radius: f32) -> f32 {
    (3.0 / radius).clamp(0.125, 1.0)
}

define_class!(
    // SAFETY: NSVisualEffectView may be subclassed, and this has no Drop.
    #[unsafe(super(NSVisualEffectView))]
    #[thread_kind = MainThreadOnly]
    #[name = "RainBlurView"]
    #[ivars = Cell<f32>]
    struct BlurView;

    impl BlurView {
        /// macOS makes the layers anew when the window turns light or dark,
        /// and then calls this.
        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            // SAFETY: the method it overrides, which takes and returns nothing.
            let _: () = unsafe { msg_send![super(self), updateLayer] };
            self.soften();
        }
    }
);

impl BlurView {
    fn new(frame: NSRect, amount: f32, main_thread: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(Cell::new(amount));
        // SAFETY: the initialiser every view has.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setMaterial(NSVisualEffectMaterial::UnderWindowBackground);
        view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        view.setState(NSVisualEffectState::Active);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        view
    }

    fn soften(&self) {
        // SAFETY: every view has this property.
        let layer: Option<Retained<AnyObject>> = unsafe { msg_send![self, layer] };
        if let Some(layer) = layer {
            soften(&layer, radius(self.ivars().get()));
        }
    }
}

/// Finds the layer that blurs, sets its radius and hides the ones beside it,
/// which tint. Returns whether it was `layer` or one inside.
fn soften(layer: &AnyObject, radius: f32) -> bool {
    // SAFETY: `layer` is a CALayer, and all of these are properties of CALayer
    // and CAFilter with these types.
    unsafe {
        let filters: Option<Retained<NSArray<AnyObject>>> = msg_send![layer, filters];
        let filters: Vec<_> = filters.iter().flatten().collect();
        // The names can end in a number: in light mode it's `gaussianBlur 2`.
        if let Some(blur) = filters.iter().map(|filter| name(filter)).find(|n| n.starts_with("gaussianBlur"))
        {
            // macOS makes colours stronger too.
            let saturates = |filter: &AnyObject| name(filter).starts_with("colorSaturate");
            let kept: Vec<_> = filters.into_iter().filter(|filter| !saturates(filter)).collect();
            let _: () = msg_send![layer, setFilters: &*NSArray::from_retained_slice(&kept)];
            let path = NSString::from_str(&format!("filters.{blur}.inputRadius"));
            let _: () = msg_send![layer, setValue: &*NSNumber::new_f32(radius), forKeyPath: &*path];
            let scale = NSNumber::new_f32(detail(radius));
            let _: () = msg_send![layer, setValue: &*scale, forKey: ns_string!("scale")];
            return true;
        }
        let inside: Option<Retained<NSArray<AnyObject>>> = msg_send![layer, sublayers];
        let inside: Vec<_> = inside.iter().flatten().collect();
        let Some(found) = inside.iter().position(|layer| soften(layer, radius)) else { return false };
        for (index, layer) in inside.iter().enumerate() {
            if index != found {
                let _: () = msg_send![&**layer, setHidden: Bool::YES];
            }
        }
        true
    }
}

fn name(filter: &AnyObject) -> String {
    // SAFETY: every CAFilter has a name.
    let name: Option<Retained<NSString>> = unsafe { msg_send![filter, valueForKey: ns_string!("name")] };
    name.map(|name| name.to_string()).unwrap_or_default()
}

/// The blur behind one window. Dropping it takes it away.
pub struct Blur(Retained<BlurView>);

impl Blur {
    /// Makes, updates or removes the blur in `slot` to match the settings.
    pub fn sync(slot: &mut Option<Self>, settings: &Settings, window: &Window) {
        let amount = settings.blur();
        if amount <= 0.0 {
            *slot = None;
        } else if let Some(Self(view)) = slot {
            if view.ivars().replace(amount) != amount {
                view.soften();
            }
        } else {
            *slot = Self::new(amount, window);
        }
    }

    fn new(amount: f32, window: &Window) -> Option<Self> {
        let main_thread = MainThreadMarker::new()?;
        let content = glass::native_window(window)?.contentView()?;
        let view = BlurView::new(content.bounds(), amount, main_thread);
        // Below what GPUI draws, and below the glass.
        let bottom: Option<&NSView> = None;
        content.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, bottom);
        Some(Self(view))
    }
}

impl Drop for Blur {
    fn drop(&mut self) {
        self.0.removeFromSuperview();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_is_what_macos_does() {
        assert_eq!(radius(0.5), 30.0);
        assert_eq!(detail(radius(0.5)), 0.125);
        assert_eq!(detail(radius(0.1)), 1.0);
    }
}
