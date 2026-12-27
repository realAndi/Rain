//! Asks before closing something that is still running.

use std::cell::{Cell, RefCell};

use gpui::{App, AsyncApp, Entity, PromptButton, PromptLevel, Window, WindowHandle};
use objc2::{
    ffi::class_addMethod,
    runtime::{AnyClass, AnyObject, Imp, Sel},
    sel,
};

use crate::{
    pane::{Pane, UNNAMED},
    settings::Settings,
    update,
    workspace::Workspace,
};

/// Names listed in a question. Any others are only counted.
const LISTED: usize = 5;
/// Characters of a command to show.
const LONGEST: usize = 60;

/// What is about to close.
#[derive(Debug, Clone, Copy)]
pub enum Closing {
    Pane,
    Tab,
    Window,
    Rain,
}

/// What would stop if these panes closed. Nothing if the settings say not to
/// ask.
pub fn running(panes: &[Entity<Pane>], cx: &App) -> Vec<String> {
    if !cx.global::<Settings>().config.window.confirm_close {
        return Vec::new();
    }
    panes.iter().filter_map(|pane| pane.read(cx).busy_with()).collect()
}

/// Shows the question. The answer is whether to go on.
pub fn ask(
    what: Closing,
    running: &[String],
    window: &mut Window,
    cx: &mut App,
) -> impl Future<Output = bool> + use<> {
    let (question, button) = match what {
        Closing::Pane => ("Close this pane?", "Close"),
        Closing::Tab => ("Close this tab?", "Close"),
        Closing::Window => ("Close this window?", "Close"),
        Closing::Rain => ("Quit Rain?", "Quit"),
    };
    let buttons = [PromptButton::ok(button), PromptButton::cancel("Cancel")];
    let answer = window.prompt(PromptLevel::Warning, question, Some(&explain(running)), &buttons, cx);
    async move { answer.await == Ok(0) }
}

fn explain(running: &[String]) -> String {
    let shorten = |command: &String| match command.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", command[..end].trim_end()),
        None => command.clone(),
    };
    if let [command] = running {
        let name = if command == UNNAMED { command.clone() } else { format!("“{}”", shorten(command)) };
        return format!("{name} is still running and will be stopped.");
    }
    let mut lines = vec![format!("{} commands are still running and will be stopped:", running.len())];
    lines.extend(running.iter().take(LISTED).map(shorten));
    if running.len() > LISTED {
        lines.push(format!("and {} more", running.len() - LISTED));
    }
    lines.join("\n")
}

thread_local! {
    static APP: RefCell<Option<AsyncApp>> = const { RefCell::new(None) };
    /// The person was asked and wants to quit.
    static AGREED: Cell<bool> = const { Cell::new(false) };
}

/// Adds the question to every way of quitting: the menu, the Dock, logging
/// out. macOS asks the app's delegate, which GPUI provides without an answer
/// to this. Call before the app starts.
pub fn guard_quit() {
    let Some(delegate) = AnyClass::get(c"GPUIApplicationDelegate") else { return };
    let answer: extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> usize = should_terminate;
    // SAFETY: the function has the signature that the type string and AppKit's
    // `applicationShouldTerminate:` give it. The class stays registered.
    unsafe {
        let answer = std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> usize, Imp>(
            answer,
        );
        let delegate = std::ptr::from_ref(delegate).cast_mut();
        class_addMethod(delegate, sel!(applicationShouldTerminate:), answer, c"Q@:@".as_ptr());
    }
}

/// Lets the question reach the app's windows, once there is an app.
pub fn started(cx: &App) {
    APP.set(Some(cx.to_async()));
}

extern "C-unwind" fn should_terminate(_: &AnyObject, _: Sel, _: *mut AnyObject) -> usize {
    // From NSApplicationTerminateReply.
    const CANCEL: usize = 0;
    const NOW: usize = 1;
    let app = APP.with_borrow(Clone::clone);
    if app.is_none_or(|app| app.update(may_quit)) { NOW } else { CANCEL }
}

/// Whether Rain can quit right away. If not, this asks, and quits later.
fn may_quit(cx: &mut App) -> bool {
    if AGREED.get() {
        return true;
    }
    let windows: Vec<WindowHandle<Workspace>> =
        cx.windows().into_iter().filter_map(|window| window.downcast()).collect();
    let open = windows.iter().filter_map(|window| window.read(cx).ok());
    let running: Vec<String> = open.flat_map(|workspace| workspace.running(cx)).collect();
    if running.is_empty() {
        return true;
    }
    let front = cx.active_window().and_then(|window| window.downcast()).or(windows.last().copied());
    let Some(front) = front else { return true };
    // The Dock can ask while another app is in front. Scripts mustn't take the
    // focus from what the person is doing.
    if cfg!(not(feature = "driver")) {
        cx.activate(true);
    }
    // If the answer is no, quitting some other time shouldn't restart Rain.
    let reopen = update::take_reopen(cx);
    let asked = front.update(cx, |workspace, window, cx| {
        window.activate_window();
        workspace.ask(Closing::Rain, running, window, cx, move |_, _, cx| {
            AGREED.set(true);
            update::set_reopen(reopen, cx);
            cx.quit();
        });
    });
    asked.is_err()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_would_be_stopped() {
        let commands = |count: usize| (1..=count).map(|n| format!("job {n}")).collect::<Vec<_>>();
        assert_eq!(explain(&commands(1)), "“job 1” is still running and will be stopped.");
        assert_eq!(explain(&commands(2)), "2 commands are still running and will be stopped:\njob 1\njob 2");
        assert!(explain(&commands(8)).ends_with("\njob 5\nand 3 more"));
        assert_eq!(explain(&[UNNAMED.into()]), "A program is still running and will be stopped.");
        let long = explain(&["é".repeat(200)]);
        assert!(long.contains(&format!("“{}…”", "é".repeat(LONGEST))), "{long}");
    }
}
