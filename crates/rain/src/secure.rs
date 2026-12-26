//! Keeps other apps from reading a password as it is typed.
//!
//! macOS can hand keys only to the app in front, and to nothing that listens in
//! on the keyboard. That holds for the whole Mac: it also stops text expanders
//! and shortcuts of other apps. So it has to be off again right away, and
//! nothing here trusts a single event to do that. While it is on, Rain keeps
//! checking whether it should be. macOS turns it off if Rain is gone.

use std::{cell::Cell, time::Duration};

use gpui::{App, WindowHandle};
use objc2::{class, msg_send, runtime::AnyObject};

use crate::{settings::Settings, workspace::Workspace};

const CHECK: Duration = Duration::from_millis(200);

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    /// These two are counted, so every call of one needs one of the other.
    fn EnableSecureEventInput() -> i32;
    fn DisableSecureEventInput() -> i32;
}

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
}

fn switch(on: bool) {
    if ON.replace(on) == on {
        return;
    }
    // SAFETY: plain calls on the main thread, where all of Rain's windows are.
    let status = unsafe { if on { EnableSecureEventInput() } else { DisableSecureEventInput() } };
    if status != 0 {
        log::warn!("could not switch secure keyboard entry: {status}");
    }
}

/// The window that gets the keys, if it is one of Rain's.
fn front(cx: &App) -> Option<WindowHandle<Workspace>> {
    // A hidden window never has them, so a script has to ask for this.
    if cfg!(feature = "driver") && std::env::var_os("RAIN_SECURE").is_some() {
        return cx.windows().first()?.downcast();
    }
    // SAFETY: plain AppKit calls on the main thread.
    let active: bool = unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        msg_send![app, isActive]
    };
    cx.active_window().filter(|_| active)?.downcast()
}

fn is_wanted(cx: &App) -> bool {
    if !cx.global::<Settings>().config.terminal.secure_input {
        return false;
    }
    let pane = front(cx).and_then(|window| window.read(cx).ok()?.pane());
    pane.is_some_and(|pane| pane.read(cx).session.wants_password())
}

/// Turns it on or off to match what is in front. Call outside of any window's
/// update, which would hide that window from this.
pub fn check(cx: &mut App) {
    let was_on = ON.get();
    switch(is_wanted(cx));
    if was_on || !ON.get() {
        return;
    }
    cx.spawn(async move |cx| {
        while ON.get() {
            cx.background_executor().timer(CHECK).await;
            cx.update(|cx| switch(is_wanted(cx)));
        }
    })
    .detach();
}

/// Turns it off whatever is going on.
pub fn stop() {
    switch(false);
}
