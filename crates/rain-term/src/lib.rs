//! Rain's terminal engine: Ghostty's `libghostty-vt`, a pty, command blocks
//! and the image protocols Ghostty doesn't speak.

pub mod inline_image;
pub mod keys;
pub mod output;
pub mod scan;
pub mod screen;
pub mod session;
pub mod shell;
pub mod sixel;

pub use libghostty_vt::{color::Rgb, style::Underline, terminal::CursorStyle};
