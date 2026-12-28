//! Rain, a terminal built on Ghostty's engine.

mod actions;
mod activity;
#[cfg(feature = "bench")]
mod bench;
mod blocks;
mod blur;
mod closing;
mod context_menu;
#[cfg(feature = "driver")]
mod driver;
mod editor;
mod field;
mod find;
mod fonts;
mod glass;
mod input;
mod memory;
mod outside;
mod paint;
mod palette;
mod pane;
mod picker;
mod placement;
mod reopen;
mod scrollbar;
mod secure;
mod settings;
mod settings_tab;
mod splits;
mod sprites;
mod strip;
mod text_input;
mod update;
mod watermark;
mod workspace;

use gpui::{
    Action, App, Bounds, KeyBinding, Menu, MenuItem, Task, TitlebarOptions, WindowBounds, WindowHandle,
    WindowOptions, point, prelude::*, px, size,
};

use rain_theme::config::InputMode;

use actions::*;
use reopen::SavedWindow;
use settings::Settings;
use workspace::Workspace;

#[global_allocator]
static ALLOCATOR: memory::Allocator = memory::Allocator;

/// What the command palette and the menus offer.
pub fn commands() -> Vec<(&'static str, Box<dyn Action>)> {
    vec![
        ("New tab", Box::new(NewTab)),
        ("Split right", Box::new(SplitRight)),
        ("Split down", Box::new(SplitDown)),
        ("Zoom the pane in or out", Box::new(ZoomPane)),
        ("Make panes the same size", Box::new(EqualizePanes)),
        ("Close pane", Box::new(ClosePane)),
        ("Close tab", Box::new(CloseTab)),
        ("Next tab", Box::new(NextTab)),
        ("Previous tab", Box::new(PreviousTab)),
        ("New window", Box::new(NewWindow)),
        ("Change theme", Box::new(PickTheme)),
        ("Search history", Box::new(SearchHistory)),
        ("Search output", Box::new(FindInOutput)),
        ("Scroll to the top", Box::new(ScrollToTop)),
        ("Scroll to the latest output", Box::new(ScrollToBottom)),
        ("Clear blocks", Box::new(ClearBlocks)),
        ("Select the block above", Box::new(SelectOlderBlock)),
        ("Select the block below", Box::new(SelectNewerBlock)),
        ("More transparent", Box::new(MoreTransparent)),
        ("Less transparent", Box::new(LessTransparent)),
        ("Larger text", Box::new(ZoomIn)),
        ("Smaller text", Box::new(ZoomOut)),
        ("Reset text size", Box::new(ZoomReset)),
        ("Open settings", Box::new(OpenSettings)),
        ("Check for updates", Box::new(CheckForUpdates)),
        ("Open the settings file", Box::new(OpenSettingsFile)),
        ("Quit Rain", Box::new(Quit)),
    ]
}

/// Sets up every shortcut, with those from the settings file on top.
pub fn bind_keys(cx: &mut App) {
    let editor = Some("Editor");
    let palette = Some("Palette || ContextMenu");
    let find = Some("Find");
    let field = Some("Field");
    let mut keys = vec![
        KeyBinding::new("cmd-t", NewTab, None),
        KeyBinding::new("cmd-w", ClosePane, None),
        KeyBinding::new("cmd-alt-w", CloseTab, None),
        KeyBinding::new("cmd-d", SplitRight, None),
        KeyBinding::new("cmd-shift-d", SplitDown, None),
        KeyBinding::new("cmd-alt-left", FocusLeft, None),
        KeyBinding::new("cmd-alt-right", FocusRight, None),
        KeyBinding::new("cmd-alt-up", FocusUp, None),
        KeyBinding::new("cmd-alt-down", FocusDown, None),
        KeyBinding::new("cmd-]", NextPane, None),
        KeyBinding::new("cmd-[", PreviousPane, None),
        KeyBinding::new("cmd-ctrl-left", GrowLeft, None),
        KeyBinding::new("cmd-ctrl-right", GrowRight, None),
        KeyBinding::new("cmd-ctrl-up", GrowUp, None),
        KeyBinding::new("cmd-ctrl-down", GrowDown, None),
        KeyBinding::new("cmd-ctrl-=", EqualizePanes, None),
        KeyBinding::new("cmd-shift-enter", ZoomPane, None),
        KeyBinding::new("cmd-alt--", MoreTransparent, None),
        KeyBinding::new("cmd-alt-=", LessTransparent, None),
        KeyBinding::new("cmd-f", FindInOutput, Some("Pane")),
        KeyBinding::new("cmd-g", FindOlder, Some("Pane")),
        KeyBinding::new("cmd-shift-g", FindNewer, Some("Pane")),
        KeyBinding::new("enter", FindOlder, find),
        KeyBinding::new("shift-enter", FindNewer, find),
        KeyBinding::new("up", FindOlder, find),
        KeyBinding::new("down", FindNewer, find),
        KeyBinding::new("escape", CloseFind, find),
        KeyBinding::new("cmd-shift-]", NextTab, None),
        KeyBinding::new("cmd-shift-[", PreviousTab, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, None),
        KeyBinding::new("cmd-n", NewWindow, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-shift-t", PickTheme, None),
        KeyBinding::new("cmd-shift-p", ShowCommands, None),
        KeyBinding::new("cmd-=", ZoomIn, None),
        KeyBinding::new("cmd-+", ZoomIn, None),
        KeyBinding::new("cmd--", ZoomOut, None),
        KeyBinding::new("cmd-0", ZoomReset, None),
        KeyBinding::new("cmd-k", ClearBlocks, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-c", Copy, None),
        KeyBinding::new("cmd-v", Paste, None),
        KeyBinding::new("cmd-a", SelectAll, Some("Pane")),
        KeyBinding::new("cmd-up", SelectOlderBlock, Some("Pane")),
        KeyBinding::new("cmd-down", SelectNewerBlock, Some("Pane")),
        KeyBinding::new("shift-pageup", PageUp, Some("Pane")),
        KeyBinding::new("shift-pagedown", PageDown, Some("Pane")),
        KeyBinding::new("cmd-pageup", PageUp, Some("Pane")),
        KeyBinding::new("cmd-pagedown", PageDown, Some("Pane")),
        KeyBinding::new("cmd-home", ScrollToTop, Some("Pane")),
        KeyBinding::new("cmd-end", ScrollToBottom, Some("Pane")),
        KeyBinding::new("pageup", PageUp, editor),
        KeyBinding::new("pagedown", PageDown, editor),
        KeyBinding::new("ctrl-r", SearchHistory, editor),
        KeyBinding::new("ctrl-l", ClearBlocks, editor),
        KeyBinding::new("tab", Complete, editor),
        KeyBinding::new("shift-tab", CompleteBack, editor),
        KeyBinding::new("ctrl-space", OpenMenu, editor),
        KeyBinding::new("enter", Submit, editor),
        KeyBinding::new("shift-enter", InsertNewline, editor),
        KeyBinding::new("alt-enter", InsertNewline, editor),
        KeyBinding::new("escape", Cancel, editor),
        KeyBinding::new("ctrl-c", ClearLine, editor),
        KeyBinding::new("ctrl-d", DeleteOrExit, editor),
        KeyBinding::new("up", MoveUp, editor),
        KeyBinding::new("down", MoveDown, editor),
        KeyBinding::new("ctrl-p", MoveUp, editor),
        KeyBinding::new("ctrl-n", MoveDown, editor),
        KeyBinding::new("ctrl-y", Yank, editor),
        KeyBinding::new("down", SelectNext, palette),
        KeyBinding::new("up", SelectPrevious, palette),
        KeyBinding::new("ctrl-n", SelectNext, palette),
        KeyBinding::new("ctrl-p", SelectPrevious, palette),
        KeyBinding::new("ctrl-r", SelectNext, palette),
        KeyBinding::new("tab", SelectNext, palette),
        KeyBinding::new("shift-tab", SelectPrevious, palette),
        KeyBinding::new("enter", Confirm, palette),
        KeyBinding::new("cmd-enter", Customize, palette),
        KeyBinding::new("escape", Dismiss, palette),
        KeyBinding::new("ctrl-c", Dismiss, palette),
    ];
    // What Mac apps do with these, wherever there is a line to type in.
    let program = Some("Program");
    keys.extend([
        KeyBinding::new("cmd-backspace", DeleteToLineStart, program),
        KeyBinding::new("cmd-delete", DeleteToLineEnd, program),
        KeyBinding::new("cmd-left", MoveLineStart, program),
        KeyBinding::new("cmd-right", MoveLineEnd, program),
        KeyBinding::new("alt-left", MoveWordLeft, program),
        KeyBinding::new("alt-right", MoveWordRight, program),
        KeyBinding::new("alt-delete", DeleteWordRight, program),
        KeyBinding::new("cmd-.", Interrupt, program),
    ]);
    // The shell's own prompt. All other keys there are the shell's.
    let line = Some("Line");
    let line_menu = Some("Line && Menu");
    keys.extend([
        KeyBinding::new("tab", Complete, line),
        KeyBinding::new("ctrl-space", OpenMenu, line),
        KeyBinding::new("right", MoveRight, line),
        KeyBinding::new("ctrl-f", MoveRight, line),
        KeyBinding::new("ctrl-e", MoveLineEnd, line),
        KeyBinding::new("home", MoveLineStart, line),
        KeyBinding::new("end", MoveLineEnd, line),
        KeyBinding::new("cmd-z", Undo, line),
        KeyBinding::new("pageup", PageUp, line),
        KeyBinding::new("pagedown", PageDown, line),
        KeyBinding::new("alt-f", MoveWordRight, Some("Line && !OptionTypes")),
        KeyBinding::new("shift-tab", CompleteBack, line_menu),
        KeyBinding::new("up", MoveUp, line_menu),
        KeyBinding::new("down", MoveDown, line_menu),
        KeyBinding::new("ctrl-p", MoveUp, line_menu),
        KeyBinding::new("ctrl-n", MoveDown, line_menu),
        KeyBinding::new("enter", Submit, line_menu),
        KeyBinding::new("escape", Cancel, line_menu),
    ]);
    let settings = Some("Settings");
    let settings_field = Some("Settings > Field");
    keys.extend([
        KeyBinding::new("tab", NextControl, settings),
        KeyBinding::new("shift-tab", PreviousControl, settings),
        KeyBinding::new("enter", LeaveField, settings_field),
        KeyBinding::new("escape", LeaveField, settings_field),
    ]);
    for context in [editor, field] {
        keys.extend([
            KeyBinding::new("left", MoveLeft, context),
            KeyBinding::new("right", MoveRight, context),
            KeyBinding::new("ctrl-b", MoveLeft, context),
            KeyBinding::new("ctrl-f", MoveRight, context),
            KeyBinding::new("alt-left", MoveWordLeft, context),
            KeyBinding::new("alt-right", MoveWordRight, context),
            KeyBinding::new("alt-b", MoveWordLeft, context),
            KeyBinding::new("alt-f", MoveWordRight, context),
            KeyBinding::new("cmd-left", MoveLineStart, context),
            KeyBinding::new("cmd-right", MoveLineEnd, context),
            KeyBinding::new("ctrl-a", MoveLineStart, context),
            KeyBinding::new("ctrl-e", MoveLineEnd, context),
            KeyBinding::new("home", MoveToStart, context),
            KeyBinding::new("end", MoveToEnd, context),
            KeyBinding::new("shift-left", SelectLeft, context),
            KeyBinding::new("shift-right", SelectRight, context),
            KeyBinding::new("alt-shift-left", SelectWordLeft, context),
            KeyBinding::new("alt-shift-right", SelectWordRight, context),
            KeyBinding::new("cmd-shift-left", SelectLineStart, context),
            KeyBinding::new("cmd-shift-right", SelectLineEnd, context),
            KeyBinding::new("cmd-a", SelectAll, context),
            KeyBinding::new("delete", DeleteRight, context),
            KeyBinding::new("alt-delete", DeleteWordRight, context),
            KeyBinding::new("alt-d", DeleteWordRight, context),
            KeyBinding::new("ctrl-k", DeleteToLineEnd, context),
            KeyBinding::new("cmd-x", Cut, context),
            KeyBinding::new("cmd-z", Undo, context),
            KeyBinding::new("cmd-shift-z", Redo, context),
            KeyBinding::new("backspace", DeleteLeft, context),
            KeyBinding::new("shift-backspace", DeleteLeft, context),
            KeyBinding::new("ctrl-h", DeleteLeft, context),
            KeyBinding::new("alt-backspace", DeleteWordLeft, context),
            KeyBinding::new("ctrl-w", DeleteWordLeft, context),
            KeyBinding::new("cmd-backspace", DeleteToLineStart, context),
            KeyBinding::new("ctrl-u", DeleteToLineStart, context),
        ]);
    }
    for (number, key) in ["cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9"]
        .into_iter()
        .enumerate()
    {
        keys.push(KeyBinding::new(key, GoToTab(number + 1), None));
    }

    let mut problems = Vec::new();
    for (key, name) in cx.global::<Settings>().config.keys.clone() {
        // Rain leaves the key alone, so the shell or the program gets it.
        let none = name.eq_ignore_ascii_case("none");
        let action = match if none { Ok(gpui::NoAction.boxed_clone()) } else { cx.build_action(&name, None) }
        {
            Ok(action) => action,
            Err(_) => {
                problems.push(format!("[keys] {key}: there is no action called {name:?}"));
                continue;
            }
        };
        match KeyBinding::load(&key, action, None, false, None, cx) {
            Ok(binding) => keys.push(binding),
            Err(error) => problems.push(format!("[keys] {key}: {error}")),
        }
    }
    cx.clear_key_bindings();
    cx.bind_keys(keys);
    if !problems.is_empty() {
        cx.update_global::<Settings, _>(|settings, _| settings.problem = Some(problems.join("\n")));
    }
}

fn set_menus(cx: &App) {
    cx.set_menus([
        Menu::new("Rain").items([
            MenuItem::action("Check for Updates…", CheckForUpdates),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::action("Change Theme…", PickTheme),
            MenuItem::separator(),
            MenuItem::action("Quit Rain", Quit),
        ]),
        Menu::new("Shell").items([
            MenuItem::action("New Tab", NewTab),
            MenuItem::action("New Window", NewWindow),
            MenuItem::separator(),
            MenuItem::action("Split Right", SplitRight),
            MenuItem::action("Split Down", SplitDown),
            MenuItem::separator(),
            MenuItem::action("Close Pane", ClosePane),
            MenuItem::action("Close Tab", CloseTab),
        ]),
        Menu::new("Edit").items([
            MenuItem::action("Undo", Undo),
            MenuItem::action("Redo", Redo),
            MenuItem::separator(),
            MenuItem::action("Cut", Cut),
            MenuItem::action("Copy", Copy),
            MenuItem::action("Paste", Paste),
            MenuItem::action("Select All", SelectAll),
            MenuItem::separator(),
            MenuItem::action("Find…", FindInOutput),
            MenuItem::action("Search History…", SearchHistory),
            MenuItem::action("Clear Blocks", ClearBlocks),
        ]),
        Menu::new("View").items([
            MenuItem::action("Commands…", ShowCommands),
            MenuItem::separator(),
            MenuItem::action("Larger Text", ZoomIn),
            MenuItem::action("Smaller Text", ZoomOut),
            MenuItem::action("Reset Text Size", ZoomReset),
            MenuItem::separator(),
            MenuItem::action("More Transparent", MoreTransparent),
            MenuItem::action("Less Transparent", LessTransparent),
            MenuItem::separator(),
            MenuItem::action("Zoom Pane", ZoomPane),
            MenuItem::action("Next Tab", NextTab),
            MenuItem::action("Previous Tab", PreviousTab),
        ]),
    ]);
}

/// Opens a window, with the tabs it had before if there are any.
fn open_window(saved: Option<SavedWindow>, cx: &mut App) -> Task<anyhow::Result<WindowHandle<Workspace>>> {
    let settings = cx.global::<Settings>();
    let config = &settings.config;
    // JetBrains Mono is 0.6 em wide, and close to most others.
    let cell = settings.font_size() * 0.6;
    let line = settings.font_size() * config.font.line_height;
    let rail = if config.input.mode == InputMode::Bar { blocks::RAIL } else { 0.0 };
    let width = f32::from(config.window.columns) * cell + config.window.padding * 2.0 + rail;
    let height = f32::from(config.window.rows) * line + workspace::TITLE_BAR;
    let (bounds, display_id) =
        match placement::load(saved.as_ref().and_then(|saved| saved.place.as_deref()), cx) {
            Some((bounds, display)) => (bounds, Some(display)),
            None => (Bounds::centered(None, size(px(width), px(height)), cx), None),
        };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id,
        titlebar: Some(TitlebarOptions {
            title: Some("Rain".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(13.0), px((workspace::TITLE_BAR - 14.0) / 2.0))),
        }),
        window_background: settings::background_appearance(settings),
        window_min_size: Some(size(px(360.0), px(220.0))),
        app_id: Some("dev.rain.terminal".into()),
        ..Default::default()
    };
    #[cfg(feature = "driver")]
    let options = driver::hidden(options);
    #[cfg(feature = "bench")]
    let options = bench::hidden(options);
    cx.open_window(options, |window, cx| cx.new(|cx| Workspace::new(saved, window, cx)))
}

/// Opens what was open when Rain last quit, or one new window.
fn open_first_windows(cx: &mut App) {
    let mut saved = reopen::load(cx);
    let front = saved.pop();
    for window in saved {
        open_window(Some(window), cx).detach_and_log_err(cx);
    }
    let front = open_window(front, cx);
    #[cfg(feature = "driver")]
    driver::run(front, cx);
    #[cfg(feature = "bench")]
    bench::run(front, cx);
    #[cfg(not(any(feature = "driver", feature = "bench")))]
    front.detach_and_log_err(cx);
}

fn main() {
    env_logger::init();
    closing::guard_quit();
    gpui_platform::application().run(|cx: &mut App| {
        let settings = Settings::load(cx);
        fonts::load(&settings.paths.cache, cx);
        cx.set_global(settings);
        bind_keys(cx);
        closing::started(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &NewWindow, cx| open_window(None, cx).detach_and_log_err(cx));
        set_menus(cx);
        settings::watch(cx);
        update::start(cx);
        cx.on_window_closed(|cx, id| {
            if cx.windows().is_empty() {
                // This quits Rain, so the window's tabs come back next time.
                cx.quit();
            } else {
                reopen::forget(id, cx);
            }
        })
        .detach();
        cx.on_app_quit(|cx| {
            secure::stop();
            reopen::save(cx);
            update::finish(cx);
            async {}
        })
        .detach();
        open_first_windows(cx);
        if cfg!(not(any(feature = "driver", feature = "bench"))) {
            cx.activate(true);
        }
    });
}
