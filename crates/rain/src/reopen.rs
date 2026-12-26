//! Remembers what is open, so that the next start can bring it back: every
//! window with its tabs, how they are split, and their directories.

use std::{
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::Result;
use gpui::{App, Global, Task, WindowId};
use serde::{Deserialize, Serialize};

use crate::{settings::Settings, splits::Splits};

/// Changes often come several at a time.
const PAUSE: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedTab {
    pub splits: Splits<PathBuf>,
    /// The pane in use, counted in reading order.
    pub active: usize,
    pub zoomed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    /// Its size and place, as `placement` writes them.
    pub place: Option<String>,
    pub tabs: Vec<SavedTab>,
    pub active: usize,
}

/// What is open at the moment.
#[derive(Default)]
struct Open {
    /// The window used last is at the end.
    windows: Vec<(WindowId, SavedWindow)>,
    saving: Option<Task<()>>,
}

impl Global for Open {}

/// The directory of the shell that started Rain. Apps started by macOS are in
/// the root directory.
pub fn shell_directory() -> Option<PathBuf> {
    std::env::current_dir().ok().filter(|dir| dir.as_path() != "/")
}

/// Started from a shell, Rain opens there and nothing else. What it remembers
/// stays as it is, for the next ordinary start.
fn is_wanted(cx: &App) -> bool {
    cx.global::<Settings>().config.window.restore_tabs && shell_directory().is_none()
}

fn file(cx: &App) -> PathBuf {
    cx.global::<Settings>().paths.data.join("tabs.json")
}

/// The windows to open at the start. The last one belongs in front.
pub fn load(cx: &App) -> Vec<SavedWindow> {
    if !is_wanted(cx) {
        return Vec::new();
    }
    fs::read_to_string(file(cx)).map(|text| parse(&text)).unwrap_or_default()
}

fn parse(text: &str) -> Vec<SavedWindow> {
    let mut windows: Vec<SavedWindow> = serde_json::from_str(text).unwrap_or_else(|error| {
        log::warn!("could not read which tabs were open: {error}");
        Vec::new()
    });
    for window in &mut windows {
        window.tabs.retain(|tab| tab.splits.is_sound());
    }
    windows.retain(|window| !window.tabs.is_empty());
    windows
}

/// Notes what a window has open now.
pub fn remember(id: WindowId, window: SavedWindow, cx: &mut App) {
    let windows = &mut cx.default_global::<Open>().windows;
    match windows.iter_mut().find(|(other, _)| *other == id) {
        Some((_, known)) if *known == window => return,
        Some((_, known)) => *known = window,
        None => windows.push((id, window)),
    }
    save_soon(cx);
}

/// Notes that a window is the one in use.
pub fn used(id: WindowId, cx: &mut App) {
    let windows = &mut cx.default_global::<Open>().windows;
    if let Some(at) = windows.iter().position(|(other, _)| *other == id)
        && at + 1 < windows.len()
    {
        let window = windows.remove(at);
        windows.push(window);
        save_soon(cx);
    }
}

/// Call when a window is closed for good, rather than by quitting.
pub fn forget(id: WindowId, cx: &mut App) {
    cx.default_global::<Open>().windows.retain(|(other, _)| *other != id);
    save_soon(cx);
}

fn save_soon(cx: &mut App) {
    let saving = cx.spawn(async move |cx| {
        cx.background_executor().timer(PAUSE).await;
        cx.update(save);
    });
    cx.default_global::<Open>().saving = Some(saving);
}

/// Saves what has changed, if anything has.
pub fn save(cx: &mut App) {
    let open = cx.default_global::<Open>();
    if open.saving.take().is_none() {
        return;
    }
    let windows: Vec<SavedWindow> = open.windows.iter().map(|(_, window)| window.clone()).collect();
    if is_wanted(cx)
        && let Err(error) = write(&file(cx), &windows)
    {
        log::warn!("could not remember which tabs are open: {error:#}");
    }
}

fn write(file: &Path, windows: &[SavedWindow]) -> Result<()> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    // Replaced as a whole, so a crash can't leave half of it.
    let temporary = file.with_extension("tmp");
    let mut options = fs::OpenOptions::new();
    // Directories can say a lot, so they are nobody else's business.
    let mut out = options.write(true).create(true).truncate(true).mode(0o600).open(&temporary)?;
    out.write_all(serde_json::to_string(windows)?.as_bytes())?;
    Ok(fs::rename(&temporary, file)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::splits::Axis;

    fn window() -> SavedWindow {
        let (a, b) = (PathBuf::from("/a b/\"c\""), PathBuf::from("/é"));
        let mut splits = Splits::new(a.clone());
        splits.split(&a, b.clone(), Axis::Vertical);
        splits.split(&b, a, Axis::Horizontal);
        let tab = SavedTab { splits, active: 2, zoomed: true };
        SavedWindow { place: Some("1 2 3".into()), tabs: vec![tab.clone(), tab], active: 1 }
    }

    #[test]
    fn windows_read_back_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("rain/tabs.json");
        let windows = vec![window(), window()];
        write(&file, &windows).unwrap();
        assert_eq!(parse(&fs::read_to_string(&file).unwrap()), windows);
        write(&file, &[]).unwrap();
        assert_eq!(parse(&fs::read_to_string(&file).unwrap()), []);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn broken_files_are_left_out() {
        let text = serde_json::to_string(&[window()]).unwrap();
        assert_eq!(parse(&text).len(), 1);
        for broken in ["", "{}", "[{}]", &text[..text.len() / 2], &text.replace("0.5", "-3.0")] {
            assert_eq!(parse(broken), [], "{broken}");
        }
        let empty = serde_json::to_string(&[SavedWindow::default()]).unwrap();
        assert_eq!(parse(&empty), []);
    }
}
