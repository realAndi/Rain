//! Floating panels, made of Liquid Glass where macOS has it.
//!
//! The glass is Apple's own `NSGlassEffectView`, placed beneath what GPUI
//! draws. It shows what is behind the window, so a panel over text stays
//! readable. A wash of the theme's colour goes on top, so a bright wallpaper
//! can't drown the text either.

use std::{cell::Cell, ptr::NonNull};

use gpui::{
    App, Bounds, Div, Hsla, NativeView, PathBuilder, Pixels, Window, canvas, div, point, prelude::*, px,
};
use objc2::{MainThreadMarker, rc::Retained, runtime::AnyClass};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSColor,
    NSGlassEffectView, NSGlassEffectViewStyle, NSView, NSWindow, NSWorkspace,
};
use objc2_core_foundation::CGFloat;
use rain_theme::Color;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::settings::{Settings, hsla};

/// How much of the theme's colour covers the glass.
const WASH: f32 = 0.72;

/// Whether this Mac has Liquid Glass, which came with macOS 26.
pub fn is_available() -> bool {
    AnyClass::get(c"NSGlassEffectView").is_some()
}

/// Whether the person asked macOS for less see-through surfaces.
pub fn is_unwanted() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency()
}

/// Whether the person asked macOS for less movement.
pub fn is_motion_unwanted() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// One piece of glass. It belongs to the window it was made in.
pub struct Glass {
    native: NativeView,
    view: Retained<NSGlassEffectView>,
    radius: f32,
    /// The colours it was last given: raised, and whether the theme is dark.
    colors: Cell<Option<(Color, bool)>>,
}

impl Glass {
    fn new(radius: f32, window: &mut Window, cx: &mut App) -> Option<Self> {
        let main_thread = MainThreadMarker::new()?;
        let view = NSGlassEffectView::new(main_thread);
        view.setStyle(NSGlassEffectViewStyle::Regular);
        view.setCornerRadius(CGFloat::from(radius));
        let pointer = NonNull::from(&*view).cast();
        // SAFETY: the view was just made and is in no other hierarchy. GPUI
        // retains it, and nothing here moves or resizes it.
        let native = unsafe { NativeView::new(pointer, window, cx) };
        let native = native.map_err(|error| log::warn!("no glass: {error:#}")).ok()?;
        Some(Self { native, view, radius, colors: Cell::new(None) })
    }

    /// Makes, updates or removes the glass in `slot` to match the settings.
    pub fn sync<'a>(
        slot: &'a mut Option<Self>,
        radius: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<&'a Self> {
        if !cx.global::<Settings>().has_glass() {
            *slot = None;
            return None;
        }
        if slot.is_none() {
            *slot = Self::new(radius, window, cx);
        }
        let glass = slot.as_ref()?;
        glass.recolor(cx.global::<Settings>());
        Some(glass)
    }

    fn recolor(&self, settings: &Settings) {
        let colors = (settings.ui.raised, settings.theme.is_dark());
        if self.colors.replace(Some(colors)) == Some(colors) {
            return;
        }
        let (raised, dark) = colors;
        let part = |value: u8| CGFloat::from(value) / 255.0;
        let tint =
            NSColor::colorWithSRGBRed_green_blue_alpha(part(raised.r), part(raised.g), part(raised.b), 0.5);
        self.view.setTintColor(Some(&tint));
        self.view.setAppearance(appearance(dark).as_deref());
    }
}

fn appearance(dark: bool) -> Option<Retained<NSAppearance>> {
    // SAFETY: these are constants AppKit always provides.
    let name = unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
    NSAppearance::appearanceNamed(name)
}

/// Makes the parts macOS draws, such as the window buttons and the shade of
/// the glass, suit the theme instead of the system's light or dark mode.
pub fn match_window(window: &Window, dark: bool) {
    if let Some(window) = native_window(window) {
        window.setAppearance(appearance(dark).as_deref());
    }
}

/// The window as macOS knows it.
pub fn native_window(window: &Window) -> Option<Retained<NSWindow>> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return None };
    // SAFETY: the handle points to the window's own view, which outlives this
    // call, and GPUI only runs on the main thread.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    view.window()
}

/// The backing of a floating panel. Put its content in with `child`.
pub fn panel(glass: Option<&Glass>, radius: f32, settings: &Settings) -> Div {
    let ui = settings.ui;
    let edge = hsla(ui.text).opacity(if settings.theme.is_dark() { 0.1 } else { 0.14 });
    let face = div().absolute().inset_0().rounded(px(radius)).border_1().border_color(edge).occlude();
    let Some(glass) = glass else {
        return div().relative().rounded(px(radius)).child(face.bg(hsla(ui.raised)));
    };
    let behind = settings.window_color();
    let radius = glass.radius;
    let corners = canvas(|_, _, _| {}, move |bounds, (), window, _| corners(bounds, radius, behind, window));
    div()
        .relative()
        .rounded(px(radius))
        .child(div().absolute().inset_0().child(glass.native.clone()))
        .child(corners.absolute().inset_0().size_full())
        .child(face.bg(hsla(ui.raised).opacity(WASH)))
}

/// GPUI cuts a rectangle out of its drawing where the glass is. This puts the
/// window's colour back outside the round corners.
fn corners(bounds: Bounds<Pixels>, radius: f32, color: Hsla, window: &mut Window) {
    // Distance of a Bézier handle that makes a quarter circle.
    let (radius, handle) = (px(radius), px(radius * 0.447_7));
    let zero = px(0.0);
    for (corner, right, down) in [
        (bounds.origin, 1.0, 1.0),
        (bounds.top_right(), -1.0, 1.0),
        (bounds.bottom_left(), 1.0, -1.0),
        (bounds.bottom_right(), -1.0, -1.0),
    ] {
        let at = |x: Pixels, y: Pixels| corner + point(x * right, y * down);
        let mut path = PathBuilder::fill();
        path.move_to(corner);
        path.line_to(at(radius, zero));
        path.cubic_bezier_to(at(zero, radius), at(handle, zero), at(zero, handle));
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
}
