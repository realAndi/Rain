//! Plays a script against the real app in a hidden window.
//!
//! RAIN_SCRIPT names a file with one step per line:
//!
//!   type git sta        types text
//!   key cmd-shift-p     presses a key
//!   wait 200            waits this many milliseconds
//!   idle                waits until no command is running
//!   scroll 300          scrolls up by this many points
//!   move 200 300        moves the pointer (also: down, up, click, right). With
//!                       `cmd` at the end, ⌘ is held
//!   drop 200 300 /a|/b  drags files over the window and drops them there
//!   hold 200 300 /a|/b  the same without letting go of them
//!   quit                asks to quit, as the Dock does
//!   close               presses the window's red button
//!   size 900 600        resizes the window
//!   shot /tmp/a.png     saves the window as an image
//!   copy /tmp/a.txt     saves what ⌘C would copy, and leaves the clipboard alone
//!   time name           prints how long ago the last `time` or start was
//!   ready               waits until the shell has started
//!   run command         runs a shell command, with Rain's process id in $RAIN
//!
//! Links that are opened and text that is copied are printed instead.
//!
//! RAIN_SECURE=1 lets a password prompt switch on secure keyboard entry, as if
//! the window had the focus. That holds for the whole Mac.
//!
//! RAIN_UPDATES says where to look for updates: `github`, or the address of a
//! file like GitHub's. Without it, Rain doesn't look for any.
//!
//! RAIN_AT=x,y shows the window there, without giving it the focus, for looking
//! at what macOS draws: glass, blur and transparency aren't in `shot` images.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use gpui::{
    AnyWindowHandle, App, AsyncApp, ExternalPaths, FileDropEvent, KeyUpEvent, Keystroke, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta,
    ScrollEvent, Task, WindowHandle, WindowOptions, point, px, size,
};

use crate::workspace::Workspace;

pub fn hidden(options: WindowOptions) -> WindowOptions {
    let at = std::env::var("RAIN_AT").ok().and_then(|at| {
        let (x, y) = at.split_once(',')?;
        Some(point(px(x.parse().ok()?), px(y.parse().ok()?)))
    });
    let mut options =
        WindowOptions { show: at.is_some(), focus: false, inactive_frame_interval: None, ..options };
    if let (Some(at), Some(gpui::WindowBounds::Windowed(bounds))) = (at, &mut options.window_bounds) {
        bounds.origin = at;
    }
    options
}

pub fn run(window: Task<Result<WindowHandle<Workspace>>>, cx: &mut App) {
    // A sheet from macOS would show up on screen, without its window.
    if std::env::var_os("RAIN_AT").is_none() {
        cx.set_prompt_builder(gpui::fallback_prompt_renderer);
    }
    cx.spawn(async move |cx| {
        let done = async {
            let window = window.await?;
            if std::env::var_os("RAIN_AT").is_some() {
                show_without_focus();
            }
            let path = std::env::var("RAIN_SCRIPT").context("RAIN_SCRIPT is not set")?;
            let script = std::fs::read_to_string(path)?;
            let mut last = Instant::now();
            for line in script.lines().filter(|line| !line.trim().is_empty() && !line.starts_with('#')) {
                if let Some(name) = line.strip_prefix("time ") {
                    eprintln!("{name}: {:?}", last.elapsed());
                    last = Instant::now();
                    continue;
                }
                step(line, window, cx).await.with_context(|| line.to_owned())?;
            }
            anyhow::Ok(())
        };
        if let Err(error) = done.await {
            eprintln!("driver: {error:#}");
            std::process::exit(1);
        }
        std::process::exit(0);
    })
    .detach();
}

/// Puts Rain's windows on screen although another app is active.
fn show_without_focus() {
    use objc2::{class, msg_send, rc::Retained, runtime::NSObject};
    // SAFETY: plain AppKit calls on the main thread, which is where the app's
    // tasks run.
    unsafe {
        let app: Retained<NSObject> = msg_send![class!(NSApplication), sharedApplication];
        // An accessory app: Stage Manager would set a regular one aside.
        let _: bool = msg_send![&app, setActivationPolicy: 1isize];
        let windows: Retained<NSObject> = msg_send![&app, windows];
        let count: usize = msg_send![&windows, count];
        for index in 0..count {
            let window: Retained<NSObject> = msg_send![&windows, objectAtIndex: index];
            let _: () = msg_send![&window, orderFrontRegardless];
        }
    }
}

/// Presses the red button of the window that the script plays in.
fn press_close(window: &gpui::Window) -> Result<()> {
    use objc2::{msg_send, runtime::AnyObject};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).map_err(|error| anyhow::anyhow!("{error}"))?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else { anyhow::bail!("not a Mac window") };
    let view = handle.ns_view.as_ptr().cast::<AnyObject>();
    // SAFETY: plain AppKit calls on the main thread, with the window's own view.
    // The press waits for GPUI to be done with the window.
    unsafe {
        let window: *mut AnyObject = msg_send![view, window];
        let nothing = std::ptr::null_mut::<AnyObject>();
        let _: () = msg_send![window, performSelector: objc2::sel!(performClose:), withObject: nothing,
            afterDelay: 0.0f64];
    }
    Ok(())
}

async fn wait(ms: u64, cx: &AsyncApp) {
    cx.background_executor().timer(Duration::from_millis(ms)).await;
}

fn press(window: AnyWindowHandle, keystroke: Keystroke, cx: &mut AsyncApp) -> Result<()> {
    window.update(cx, |_, window, cx| {
        window.dispatch_keystroke(keystroke.clone(), cx);
        // Buttons act when the key comes up.
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
    })
}

fn draw(window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<()> {
    window.update(cx, |_, window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    })
}

async fn step(line: &str, window: WindowHandle<Workspace>, cx: &mut AsyncApp) -> Result<()> {
    let any: AnyWindowHandle = window.into();
    let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
    let numbers: Vec<f32> = rest.split(' ').filter_map(|word| word.parse().ok()).collect();
    let at = |numbers: &[f32]| -> Point<Pixels> { point(px(numbers[0]), px(numbers[1])) };
    let modifiers = if rest.ends_with("cmd") { Modifiers::command() } else { Modifiers::default() };
    match command {
        "type" => {
            for ch in rest.chars() {
                let key = if ch == ' ' { "space".to_owned() } else { ch.to_lowercase().to_string() };
                let keystroke = Keystroke {
                    modifiers: Modifiers { shift: ch.is_uppercase(), ..Default::default() },
                    key,
                    key_char: Some(ch.to_string()),
                };
                press(any, keystroke, cx)?;
            }
            wait(30, cx).await;
        }
        "key" => {
            press(any, Keystroke::parse(rest.to_owned().leak())?, cx)?;
            wait(30, cx).await;
        }
        "run" => {
            let mut command = std::process::Command::new("/bin/sh");
            command.arg("-c").arg(rest).env("RAIN", std::process::id().to_string());
            let status = cx.background_executor().spawn(async move { command.status() }).await?;
            anyhow::ensure!(status.success(), "{status}");
        }
        "wait" => wait(rest.parse()?, cx).await,
        "idle" => {
            wait(60, cx).await;
            let start = Instant::now();
            loop {
                let busy = window.update(cx, |workspace, _, cx| {
                    workspace.pane().is_some_and(|pane| pane.read(cx).is_running())
                })?;
                if !busy {
                    break;
                }
                anyhow::ensure!(start.elapsed() < Duration::from_secs(20), "a command is still running");
                wait(20, cx).await;
            }
            wait(120, cx).await;
        }
        "ready" => {
            while window.update(cx, |w, _, cx| w.pane().is_some_and(|p| p.read(cx).session.is_starting()))? {
                wait(5, cx).await;
            }
        }
        "size" => {
            any.update(cx, |_, window, _| window.resize(size(px(numbers[0]), px(numbers[1]))))?;
            wait(150, cx).await;
        }
        "scroll" => {
            any.update(cx, |_, window, cx| {
                let event = ScrollEvent {
                    // Low enough to be on the list in the settings tab.
                    position: point(px(300.0), px(300.0)),
                    delta: ScrollDelta::Pixels(point(px(0.0), px(numbers[0]))),
                    ..Default::default()
                };
                window.dispatch_event(PlatformInput::Scroll(event), cx);
            })?;
            wait(60, cx).await;
        }
        "move" | "down" | "up" | "click" | "right" | "drag" => {
            let position = at(&numbers);
            // A hidden window isn't drawn by itself, and what an event hits
            // depends on what was drawn.
            draw(any, cx)?;
            any.update(cx, |_, window, cx| {
                let button = if command == "right" { MouseButton::Right } else { MouseButton::Left };
                let pressed_button = (command == "drag").then_some(button);
                let motion = MouseMoveEvent { position, pressed_button, modifiers };
                window.dispatch_event(PlatformInput::MouseMove(motion), cx);
                if matches!(command, "down" | "click" | "right") {
                    let event =
                        MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
                    window.dispatch_event(PlatformInput::MouseDown(event), cx);
                }
                if matches!(command, "up" | "click" | "right") {
                    let event = MouseUpEvent { button, position, modifiers, click_count: 1 };
                    window.dispatch_event(PlatformInput::MouseUp(event), cx);
                }
            })?;
            draw(any, cx)?;
            wait(40, cx).await;
        }
        "drop" | "hold" => {
            let (_, paths) =
                rest.match_indices(' ').nth(1).map(|(at, _)| rest.split_at(at + 1)).context("no files")?;
            let (position, paths) = (at(&numbers), paths.split('|').map(Into::into).collect());
            let mut events = vec![
                PlatformInput::FileDrop(FileDropEvent::Entered { position, paths: ExternalPaths(paths) }),
                PlatformInput::FileDrop(FileDropEvent::Pending { position }),
            ];
            if command == "drop" {
                // What GPUI makes of `Submit`, which also brings Rain in front.
                let button = MouseButton::Left;
                let up = MouseUpEvent { button, position, modifiers, click_count: 1 };
                events.push(PlatformInput::MouseUp(up));
                events.push(PlatformInput::FileDrop(FileDropEvent::Exited));
            }
            for event in events {
                any.update(cx, |_, window, cx| window.dispatch_event(event, cx))?;
                draw(any, cx)?;
            }
            wait(60, cx).await;
        }
        "copy" => {
            let pane = window.update(cx, |workspace, _, _| workspace.pane().cloned())?.context("no pane")?;
            let text = pane.update(cx, |pane, _| pane.text_to_copy());
            std::fs::write(rest, text.unwrap_or_else(|| "(nothing)".to_owned()))?;
        }
        "close" => {
            any.update(cx, |_, window, _| press_close(window))??;
            wait(200, cx).await;
        }
        "quit" => {
            cx.update(|cx| cx.quit());
            wait(100, cx).await;
        }
        "shot" => {
            any.update(cx, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                let image = window.render_to_image()?;
                image.save(rest)?;
                anyhow::Ok(())
            })??;
        }
        _ => anyhow::bail!("there is no step called {command}"),
    }
    Ok(())
}
