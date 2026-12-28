//! What Rain shares with other apps: the clipboard and links.
//!
//! A script for the driver gets a clipboard of its own, and the links it opens
//! are only printed. It must not change what the person at the Mac copied, let
//! alone run it.

#[cfg(not(feature = "driver"))]
pub use real::*;
#[cfg(feature = "driver")]
pub use scripted::*;

#[cfg(not(feature = "driver"))]
mod real {
    use gpui::{App, ClipboardItem};

    /// Puts text on the clipboard.
    pub fn copy(text: String, cx: &App) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// The text on the clipboard.
    pub fn copied(cx: &App) -> Option<String> {
        cx.read_from_clipboard()?.text()
    }

    /// Opens a link in the browser, or in the app that is for it.
    pub fn open(address: &str, cx: &App) {
        cx.open_url(address);
    }
}

#[cfg(feature = "driver")]
mod scripted {
    use std::cell::RefCell;

    use gpui::App;

    thread_local! {
        static CLIPBOARD: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    pub fn copy(text: String, _: &App) {
        eprintln!("copied: {text}");
        CLIPBOARD.set(Some(text));
    }

    pub fn copied(_: &App) -> Option<String> {
        CLIPBOARD.with_borrow(Clone::clone)
    }

    pub fn open(address: &str, _: &App) {
        eprintln!("opened: {address}");
    }
}
