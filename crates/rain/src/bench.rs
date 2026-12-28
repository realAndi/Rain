//! Times the real app in a hidden window:
//!
//!     cargo run --release --features bench
//!
//! First come frames in which all of the screen changes, for a few kinds of
//! output, and then `cat` with a large file while frames are drawn. What the
//! GPU does isn't included. Close other programs, and compare medians of a few
//! runs: a busy Mac easily doubles a number.

use std::{
    fmt::Write,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use gpui::{AnyWindowHandle, App, AsyncApp, Entity, Task, WindowHandle, WindowOptions};

use crate::{pane::Pane, workspace::Workspace};

const FRAMES: usize = 100;
/// Frames before those that count, which fill caches.
const WARM_UP: usize = 5;
const FLOOD: usize = 50_000_000;
/// How often a display at 120 Hz shows something new.
const REFRESH: Duration = Duration::from_micros(8333);

pub fn hidden(options: WindowOptions) -> WindowOptions {
    WindowOptions { show: false, focus: false, inactive_frame_interval: None, ..options }
}

pub fn run(window: Task<Result<WindowHandle<Workspace>>>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let result = measure(window, cx).await;
        if let Err(error) = &result {
            eprintln!("bench: {error:#}");
        }
        std::process::exit(i32::from(result.is_err()));
    })
    .detach();
}

/// Output that differs in every row and every frame.
fn output(kind: &str, frame: usize, (cols, rows): (usize, usize)) -> String {
    let mut out = String::new();
    let cols = cols - 1;
    for row in 0..rows {
        let id = frame * rows + row;
        match kind {
            "plain" => {
                let line = format!("{id:08} compiling module {} with {} warnings ", id * 7, id % 13);
                let _ = write!(out, "\r\n{}", &line.repeat(cols / line.len() + 1)[..cols]);
            }
            "words" => {
                out.push_str("\r\n");
                for word in 0..cols / 9 {
                    let _ = write!(out, "\x1b[38;5;{}mw{:07}\x1b[0m ", 17 + (id + word * 7) % 200, id + word);
                }
            }
            "code" => {
                let _ = write!(
                    out,
                    "\r\n\x1b[90m{id:6}\x1b[0m \x1b[35mlet\x1b[0m x{id} = \x1b[34mread\x1b[0m(&\x1b[33mrow\x1b[0m[\
                     \x1b[36m{id}\x1b[0m])?.\x1b[34mmap\x1b[0m(|\x1b[33mcell\x1b[0m| cell.col != \x1b[36m0x{id:x}\
                     \x1b[0m); \x1b[3;90m// → row {id}\x1b[0m"
                );
            }
            "wide" => {
                out.push_str("\r\n");
                for cell in 0..cols / 2 {
                    out.extend(char::from_u32(0x4e00 + ((id * 31 + cell * 7) % 500) as u32));
                }
            }
            "cells" => {
                out.push_str("\r\n");
                for cell in 0..cols {
                    let ch = char::from(b'a' + ((id + cell) % 26) as u8);
                    let _ = write!(out, "\x1b[38;2;{};{};90m{ch}", (id * 3 + cell) % 256, cell % 256);
                }
            }
            "boxes" => {
                let _ = write!(out, "\x1b[{};1H", row + 1);
                for cell in 0..cols {
                    let ch = ['│', '─', '█', '▄', '⣿', '⡇', '┼', '▁'][(id + cell) % 8];
                    let _ = write!(out, "\x1b[38;5;{}m{ch}", 17 + (row * 3 + cell / 4 + frame) % 200);
                }
            }
            _ => {}
        }
    }
    out
}

fn draw(window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<()> {
    window.update(cx, |_, window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    })
}

async fn wait(ms: u64, cx: &AsyncApp) {
    cx.background_executor().timer(Duration::from_millis(ms)).await;
}

async fn wait_until(pane: &Entity<Pane>, running: bool, cx: &mut AsyncApp) {
    while pane.update(cx, |pane, _| pane.is_running() != running) {
        wait(1, cx).await;
    }
}

fn milliseconds(times: &mut [Duration]) -> (f64, f64) {
    times.sort();
    let at = |share: usize| times[(times.len() * share / 100).min(times.len() - 1)].as_secs_f64() * 1e3;
    (at(50), at(95))
}

async fn measure(window: Task<Result<WindowHandle<Workspace>>>, cx: &mut AsyncApp) -> Result<()> {
    let window = window.await?;
    let pane = window.update(cx, |workspace, _, _| workspace.pane().cloned())?.context("there is no pane")?;
    let window: AnyWindowHandle = window.into();
    draw(window, cx)?;
    while pane.update(cx, |pane, _| pane.session.is_starting()) {
        wait(5, cx).await;
    }

    // `cat` waits for input, and what it seems to print comes from here.
    pane.update(cx, |pane, cx| pane.run("cat", cx));
    wait_until(&pane, true, cx).await;
    wait(200, cx).await;
    draw(window, cx)?;
    let size = pane.update(cx, |pane, _| pane.session.running().map(|block| block.screen.size()));
    let size = size.context("cat isn't running")?;
    let size = (usize::from(size.cols), usize::from(size.rows));
    println!("{} by {} cells. Milliseconds for a frame:\n", size.0, size.1);
    println!("{:8} {:>7} {:>7} {:>7}", "", "parse", "draw", "95%");
    let feed = |text: &str, cx: &mut AsyncApp| {
        pane.update(cx, |pane, cx| {
            cx.notify();
            pane.session.feed(text.as_bytes())
        })
    };
    for kind in ["nothing", "key", "plain", "words", "code", "wide", "cells", "boxes"] {
        match kind {
            // These need something on the screen that stays.
            "nothing" | "key" => feed(&output("words", 9_000, size), cx)?,
            "boxes" => feed("\x1b[?1049h", cx)?,
            _ => {}
        }
        let (mut parsed, mut drawn) = (Vec::new(), Vec::new());
        for frame in 0..FRAMES + WARM_UP {
            let text = if kind == "key" { "x".to_owned() } else { output(kind, frame, size) };
            let started = Instant::now();
            feed(&text, cx)?;
            parsed.push(started.elapsed());
            let started = Instant::now();
            draw(window, cx)?;
            drawn.push(started.elapsed());
        }
        let ((parse, _), (draw, slow)) =
            (milliseconds(&mut parsed[WARM_UP..]), milliseconds(&mut drawn[WARM_UP..]));
        println!("{kind:8} {parse:7.2} {draw:7.2} {slow:7.2}");
    }
    feed("\x1b[?1049l\r\n", cx)?;
    // The first ends the line, the second the input.
    pane.update(cx, |pane, _| pane.session.text("\x04\x04"));
    wait_until(&pane, false, cx).await;

    println!("\n`cat` with {} MB, drawing at 120 Hz:\n", FLOOD / 1_000_000);
    println!("{:8} {:>7} {:>7} {:>16}", "", "MB/s", "frames", "worst delay, ms");
    let file = std::env::temp_dir().join(format!("rain-bench-{}", std::process::id()));
    for kind in ["plain", "words"] {
        let mut text = String::new();
        while text.len() < FLOOD {
            text.push_str(&output(kind, text.len(), (size.0, 1000)));
        }
        std::fs::write(&file, &text)?;
        let started = Instant::now();
        pane.update(cx, |pane, cx| pane.run(&format!("cat {}", file.display()), cx));
        wait_until(&pane, true, cx).await;
        let (mut frames, mut worst) = (0, Duration::ZERO);
        while pane.update(cx, |pane, _| pane.is_running()) {
            // A key would have to wait just as long as this does.
            let due = Instant::now() + REFRESH;
            cx.background_executor().timer(REFRESH).await;
            worst = worst.max(due.elapsed());
            draw(window, cx)?;
            frames += 1;
        }
        let speed = text.len() as f64 / 1e6 / started.elapsed().as_secs_f64();
        println!("{kind:8} {speed:7.0} {frames:7} {:16.1}", worst.as_secs_f64() * 1e3);
        wait(200, cx).await;
    }
    std::fs::remove_file(&file)?;
    Ok(())
}
