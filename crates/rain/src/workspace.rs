//! A window: its tabs, and what is shown over them.

use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, Entity, EntityId, ExternalPaths, FocusHandle, Focusable,
    FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, PlatformInput, Role, SharedString,
    Subscription, Task, Window, WindowId, canvas, div, prelude::*, px, relative,
};
use rain_theme::{Theme, config};

use crate::{
    actions::*,
    blur::Blur,
    closing::{self, Closing},
    fonts,
    glass::{self, Glass},
    palette::{Choice, Item, Palette, PaletteEvent},
    pane::{Pane, PaneEvent},
    placement,
    reopen::{self, SavedTab, SavedWindow},
    secure,
    settings::{self, Settings, dim_color, faint_color, hover_color, hsla},
    settings_tab::{SettingsEvent, SettingsTab},
    splits::{Axis, Direction, Divider, Splits},
    strip::{Kind, Place, Shown, Strip},
    update::{self, Updates},
};

pub const TITLE_BAR: f32 = 32.0;
/// The row of tabs below it, with the space around it.
const TAB_ROW: f32 = 36.0;
const TABS: f32 = 28.0;
/// Narrower tabs have no room for their shortcut.
const ROOM_FOR_SHORTCUT: f32 = 110.0;
/// In even narrower ones, the close button lies over the title.
const ROOM_FOR_CLOSE: f32 = 84.0;
/// Room for the window buttons.
const TRAFFIC_LIGHTS: f32 = 86.0;
/// Beside the row of tabs, and the button after it with the space before that.
const EDGE: f32 = 10.0;
const NEW_TAB: f32 = 28.0;
const NEW_TAB_GAP: f32 = 6.0;
/// A press that moves less than this is a click.
const STEADY: f32 = 5.0;

struct Overlay {
    palette: Entity<Palette>,
    /// What to go back to if nothing is picked.
    before: Option<Before>,
    /// Whether a theme is for dark mode, if Rain follows the system.
    dark: bool,
    _events: Subscription,
}

/// What a preview replaced.
enum Before {
    Theme(Theme),
    Font(String),
}

enum Tab {
    Shell(ShellTab),
    /// At most one in each window.
    Settings(Entity<SettingsTab>),
}

struct ShellTab {
    splits: Splits<Entity<Pane>>,
    active: Entity<Pane>,
    /// Only the active pane is shown.
    zoomed: bool,
    /// A program rang the bell while nobody was looking.
    rang: bool,
}

/// A tab that was pressed, and may be dragged.
struct PressedTab {
    index: usize,
    /// Where it was pressed, in the window.
    at: Pixels,
    /// How far that is from the tab's left edge, once it is being dragged.
    grip: Option<f32>,
}

impl Tab {
    fn shell(&self) -> Option<&ShellTab> {
        match self {
            Self::Shell(shell) => Some(shell),
            Self::Settings(_) => None,
        }
    }

    fn shell_mut(&mut self) -> Option<&mut ShellTab> {
        match self {
            Self::Shell(shell) => Some(shell),
            Self::Settings(_) => None,
        }
    }

    fn panes(&self) -> Vec<Entity<Pane>> {
        self.shell().map(ShellTab::panes).unwrap_or_default()
    }

    fn title(&self, cx: &App) -> String {
        match self {
            Self::Shell(shell) => shell.active.read(cx).title(),
            Self::Settings(_) => "Settings".to_owned(),
        }
    }

    fn long_title(&self, cx: &App) -> String {
        match self {
            Self::Shell(shell) => shell.active.read(cx).long_title(),
            Self::Settings(_) => self.title(cx),
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Self::Shell(shell) => shell.active.focus_handle(cx),
            Self::Settings(settings) => settings.focus_handle(cx),
        }
    }
}

impl ShellTab {
    fn panes(&self) -> Vec<Entity<Pane>> {
        self.splits.panes().into_iter().map(|(pane, _)| pane).collect()
    }
}

pub struct Workspace {
    tabs: Vec<Tab>,
    active: usize,
    events: HashMap<EntityId, Subscription>,
    overlay: Option<Overlay>,
    failure: Option<SharedString>,
    /// The divider being dragged.
    dragged: Option<Divider>,
    pressed: Option<PressedTab>,
    /// Where the panes are, in the window.
    area: Bounds<Pixels>,
    strip: Strip,
    tabs_glass: Option<Glass>,
    blur: Option<Blur>,
    /// Whether macOS was last told that the theme is dark.
    dark: Option<bool>,
    /// Whether macOS itself was dark when last checked.
    system_dark: bool,
    /// Where the window was last, and the task that will save that.
    placed: Bounds<Pixels>,
    placing: Option<Task<()>>,
    /// The same place in the form it is saved in.
    place: Option<String>,
    id: WindowId,
    /// A question about closing something is on screen.
    asking: bool,
}

impl Workspace {
    pub fn new(saved: Option<SavedWindow>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut workspace = Self {
            tabs: Vec::new(),
            active: 0,
            events: HashMap::new(),
            overlay: None,
            failure: None,
            dragged: None,
            pressed: None,
            area: Bounds::default(),
            strip: Strip::new(glass::is_motion_unwanted()),
            tabs_glass: None,
            blur: None,
            dark: None,
            system_dark: settings::system_is_dark(cx),
            placed: window.window_bounds().get_bounds(),
            placing: None,
            place: placement::of(window, cx),
            id: window.window_handle().window_id(),
            asking: false,
        };
        if let Some(saved) = saved {
            workspace.reopen(saved, window, cx);
        }
        if workspace.tabs.is_empty() {
            let home = cx.global::<Settings>().paths.home.clone();
            // Started from a shell, Rain opens where that shell is.
            workspace.open_tab(reopen::shell_directory().unwrap_or(home), window, cx);
        }
        cx.observe_window_appearance(window, |workspace, window, cx| {
            // Matching the window to a theme gets here too, and must not undo
            // the preview that caused it.
            let dark = settings::system_is_dark(cx);
            if std::mem::replace(&mut workspace.system_dark, dark) == dark {
                return;
            }
            cx.update_global::<Settings, _>(|settings, cx| settings.apply_theme(cx));
            window.refresh();
        })
        .detach();
        cx.observe_global::<Settings>(|_, cx| cx.notify()).detach();
        cx.observe_global::<Updates>(|_, cx| cx.notify()).detach();
        cx.observe_window_bounds(window, Self::window_moved).detach();
        // Right away as well, so windows are known in the order they opened.
        reopen::remember(workspace.id, workspace.saved(cx), cx);
        cx.observe_self(|workspace, cx| reopen::remember(workspace.id, workspace.saved(cx), cx)).detach();
        cx.observe_window_activation(window, |workspace, window, cx| {
            if window.is_window_active() {
                reopen::used(workspace.id, cx);
                workspace.stop_ringing(cx);
            }
            cx.defer(secure::check);
        })
        .detach();
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let asked = this.update(cx, |workspace, cx| {
                let running = workspace.running(cx);
                let ask = !running.is_empty();
                if ask {
                    workspace
                        .ask(Closing::Window, running, window, cx, |_, window, _| window.remove_window());
                }
                ask
            });
            !asked.unwrap_or(false)
        });
        workspace
    }

    /// Opens the tabs a window had before, with new shells.
    fn reopen(&mut self, saved: SavedWindow, window: &mut Window, cx: &mut Context<Self>) {
        let home = cx.global::<Settings>().paths.home.clone();
        for tab in saved.tabs {
            let splits = tab.splits.try_map(|cwd| {
                // It may have been deleted, or be on a disk that isn't there.
                let cwd = if cwd.is_dir() { cwd } else { &home };
                self.open_pane(cwd.clone(), window, cx)
            });
            let Some(splits) = splits else { continue };
            let panes: Vec<Entity<Pane>> = splits.panes().into_iter().map(|(pane, _)| pane).collect();
            let active = panes[tab.active.min(panes.len() - 1)].clone();
            let zoomed = tab.zoomed && panes.len() > 1;
            self.tabs.push(Tab::Shell(ShellTab { splits, active, zoomed, rang: false }));
            self.strip.found(self.tabs.len() - 1, Instant::now());
        }
        if !self.tabs.is_empty() {
            self.activate(saved.active, window, cx);
        }
    }

    /// What to bring back at the next start. The settings stay closed then.
    fn saved(&self, cx: &App) -> SavedWindow {
        let save = |tab: &ShellTab| {
            Some(SavedTab {
                splits: tab.splits.try_map(|pane| Some(pane.read(cx).session.cwd().to_owned()))?,
                active: tab.panes().iter().position(|pane| *pane == tab.active)?,
                zoomed: tab.zoomed,
            })
        };
        let tabs = self.tabs.iter().filter_map(Tab::shell).filter_map(save).collect();
        let before = self.tabs.iter().take(self.active + 1).filter(|tab| tab.shell().is_some()).count();
        SavedWindow { place: self.place.clone(), tabs, active: before.saturating_sub(1) }
    }

    /// What would stop if the window closed.
    pub fn running(&self, cx: &App) -> Vec<String> {
        let panes: Vec<Entity<Pane>> = self.tabs.iter().flat_map(Tab::panes).collect();
        closing::running(&panes, cx)
    }

    /// Closes something with `close`. If that would stop what is `running`, it
    /// first asks whether to.
    pub fn ask(
        &mut self,
        what: Closing,
        running: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
        close: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if running.is_empty() {
            close(self, window, cx);
            return;
        }
        // One question at a time.
        if std::mem::replace(&mut self.asking, true) {
            return;
        }
        let answer = closing::ask(what, &running, window, cx);
        cx.spawn_in(window, async move |workspace, cx| {
            let agreed = answer.await;
            let _ = workspace.update_in(cx, |workspace, window, cx| {
                workspace.asking = false;
                if agreed {
                    close(workspace, window, cx);
                }
            });
        })
        .detach();
    }

    /// Remembers the window's place once it stops moving.
    fn window_moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = window.window_bounds().get_bounds();
        if std::mem::replace(&mut self.placed, bounds) == bounds {
            return;
        }
        self.placing = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = this.update_in(cx, |workspace, window, cx| {
                let Some(place) = placement::of(window, cx) else { return };
                if let Err(error) = placement::save(&place, cx) {
                    log::warn!("could not remember the window's size: {error:#}");
                }
                workspace.place = Some(place);
                cx.notify();
            });
        }));
    }

    /// The current tab, if it has shells in it.
    fn tab(&mut self) -> Option<&mut ShellTab> {
        self.tabs.get_mut(self.active)?.shell_mut()
    }

    pub fn pane(&self) -> Option<&Entity<Pane>> {
        self.tabs.get(self.active)?.shell().map(|tab| &tab.active)
    }

    /// Starts a shell in a new pane, which still has to be put somewhere.
    fn open_pane(
        &mut self,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Pane>> {
        let (session, output) = match Pane::start_shell(cwd, cx) {
            Ok(started) => started,
            Err(error) => {
                self.failure = Some(format!("The shell didn't start: {error:#}").into());
                cx.notify();
                return None;
            }
        };
        let pane = cx.new(|cx| Pane::new(session, output, window, cx));
        let events = cx.subscribe_in(&pane, window, |workspace, pane, event, window, cx| match event {
            PaneEvent::Exited => workspace.close_pane(&pane.clone(), window, cx),
            PaneEvent::TitleChanged => cx.notify(),
            // Palettes, dividers and the menu of another pane lie over panes.
            PaneEvent::Clicked
                if workspace.overlay.is_none()
                    && workspace.dragged.is_none()
                    && !workspace
                        .pane()
                        .is_some_and(|active| active.read(cx).menu_covers(window.mouse_position(), cx)) =>
            {
                workspace.focused(pane, cx);
            }
            PaneEvent::Clicked => {}
            PaneEvent::Dropped => {
                workspace.close_overlay(cx);
                workspace.focus_pane(pane, window, cx);
            }
            PaneEvent::Bell => workspace.ring(pane, window, cx),
        });
        self.events.insert(pane.entity_id(), events);
        Some(pane)
    }

    fn open_tab(&mut self, cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.open_pane(cwd, window, cx) else { return };
        self.let_go_of_tab(cx);
        let at = (self.active + 1).min(self.tabs.len());
        let tab = ShellTab { splits: Splits::new(pane.clone()), active: pane, zoomed: false, rang: false };
        self.tabs.insert(at, Tab::Shell(tab));
        self.strip.opened(at, Instant::now());
        self.activate(at, window, cx);
    }

    fn split(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.pane().cloned() else { return };
        let cwd = from.read(cx).session.cwd().to_owned();
        let Some(pane) = self.open_pane(cwd, window, cx) else { return };
        if let Some(tab) = self.tab() {
            tab.splits.split(&from, pane.clone(), axis);
            tab.zoomed = false;
        }
        self.focus_pane(&pane, window, cx);
    }

    /// Notes which pane has the focus.
    fn focused(&mut self, pane: &Entity<Pane>, cx: &mut Context<Self>) {
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            let Some(tab) = tab.shell_mut() else { continue };
            let panes = tab.panes();
            if panes.contains(pane) {
                tab.active = pane.clone();
                self.active = index;
                for other in &panes {
                    let split = panes.len() > 1;
                    let dimmed = split && other != pane;
                    other.update(cx, |other, cx| {
                        if (other.split, other.dimmed) != (split, dimmed) {
                            (other.split, other.dimmed) = (split, dimmed);
                            cx.notify();
                        }
                    });
                }
                cx.notify();
                return;
            }
        }
    }

    fn focus_pane(&mut self, pane: &Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) {
        self.focused(pane, cx);
        window.focus(&pane.focus_handle(cx), cx);
        window.set_window_title(&pane.read(cx).title());
    }

    fn move_focus(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab() else { return };
        if let Some(pane) = tab.splits.neighbour(&tab.active, direction) {
            tab.zoomed = false;
            self.focus_pane(&pane, window, cx);
        }
    }

    fn cycle_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab() else { return };
        if let Some(pane) = tab.splits.next(&tab.active, forward) {
            self.focus_pane(&pane, window, cx);
        }
    }

    fn grow(&mut self, direction: Direction, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab() {
            tab.splits.resize(&tab.active.clone(), direction, 0.04);
            cx.notify();
        }
    }

    /// Marks the tab of a program that rang the bell, unless it is in view. If
    /// Rain isn't in front, its icon in the Dock jumps as well.
    fn ring(&mut self, pane: &Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|tab| tab.panes().contains(pane)) else { return };
        let in_front = window.is_window_active();
        let Some(tab) = self.tabs[index].shell_mut() else { return };
        let in_view = in_front && index == self.active && (!tab.zoomed || tab.active == *pane);
        // Once is enough, however often it rings.
        if in_view || std::mem::replace(&mut tab.rang, true) {
            return;
        }
        if !in_front && cfg!(not(feature = "driver")) {
            window.request_attention();
        }
        cx.notify();
    }

    /// Takes the mark off the current tab.
    fn stop_ringing(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab()
            && std::mem::take(&mut tab.rang)
        {
            cx.notify();
        }
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index.min(self.tabs.len().saturating_sub(1));
        self.stop_ringing(cx);
        self.close_overlay(cx);
        if let Some(pane) = self.pane().cloned() {
            self.focus_pane(&pane, window, cx);
        } else if let Some(tab) = self.tabs.get(self.active) {
            window.focus(&tab.focus_handle(cx), cx);
            window.set_window_title(&tab.title(cx));
        }
        cx.notify();
    }

    fn close_pane(&mut self, pane: &Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|tab| tab.panes().contains(pane)) else { return };
        let Some(tab) = self.tabs[index].shell_mut() else { return };
        let Some(next) = tab.splits.remove(pane) else {
            self.close_tab(index, window, cx);
            return;
        };
        self.events.remove(&pane.entity_id());
        let was_active = tab.active == *pane;
        if was_active {
            tab.active = next.clone();
            tab.zoomed = false;
        }
        let active = tab.active.clone();
        if index == self.active && was_active {
            self.focus_pane(&next, window, cx);
        } else if index == self.active {
            // One pane fewer can mean there is nothing left to dim.
            self.focused(&active, cx);
        }
        cx.notify();
    }

    /// Closes the current pane, or the settings.
    fn ask_to_close_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab() else {
            self.close_tab(self.active, window, cx);
            return;
        };
        let pane = tab.active.clone();
        let what = if tab.panes().len() > 1 { Closing::Pane } else { Closing::Tab };
        let running = closing::running(std::slice::from_ref(&pane), cx);
        self.ask(what, running, window, cx, move |workspace, window, cx| {
            workspace.close_pane(&pane, window, cx);
        });
    }

    fn ask_to_close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panes) = self.tabs.get(index).map(Tab::panes) else { return };
        let running = closing::running(&panes, cx);
        if running.is_empty() {
            self.close_tab(index, window, cx);
            return;
        }
        self.ask(Closing::Tab, running, window, cx, move |workspace, window, cx| {
            // Others may have closed by themselves in the meantime.
            let is_it = |tab: &Tab| tab.panes().iter().any(|pane| panes.contains(pane));
            if let Some(index) = workspace.tabs.iter().position(is_it) {
                workspace.close_tab(index, window, cx);
            }
        });
    }

    /// Closes a tab without asking.
    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.let_go_of_tab(cx);
        let tab = self.tabs.remove(index);
        self.strip.closed(index, tab.title(cx), Instant::now());
        for pane in tab.panes() {
            self.events.remove(&pane.entity_id());
        }
        if let Tab::Settings(settings) = &tab {
            self.events.remove(&settings.entity_id());
        }
        if self.tabs.is_empty() {
            // Nothing is left to bring back.
            reopen::forget(self.id, cx);
            window.remove_window();
            return;
        }
        let active = if index < self.active { self.active - 1 } else { self.active };
        self.activate(active, window, cx);
    }

    fn new_tab(&mut self, _: &NewTab, window: &mut Window, cx: &mut Context<Self>) {
        let home = cx.global::<Settings>().paths.home.clone();
        // The settings have no directory, so another tab's is used there.
        let pane = self.pane().or_else(|| self.tabs.iter().rev().find_map(Tab::shell).map(|tab| &tab.active));
        let cwd = pane.map_or(home, |pane| pane.read(cx).session.cwd().to_owned());
        self.open_tab(cwd, window, cx);
    }

    /// How wide all tabs are together.
    fn tabs_width(window: &Window) -> Pixels {
        window.viewport_size().width - px(EDGE * 2.0 + NEW_TAB + NEW_TAB_GAP)
    }

    /// Moves the tab that is being dragged, and changes its position once it
    /// covers half of another one.
    fn drag_tab(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(PressedTab { index, at, grip }) = self.pressed else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.let_go_of_tab(cx);
            return;
        }
        let width = Self::tabs_width(window);
        let along = |x: Pixels| (x - px(EDGE)) / width;
        let grip = match grip {
            Some(grip) => grip,
            None if (event.position.x - at).abs() < px(STEADY) => return,
            None => {
                let grip = along(at) - self.strip.left(index);
                self.activate(index, window, cx);
                grip
            }
        };
        let to = self.strip.hold(index, along(event.position.x) - grip);
        if to != index {
            let tab = self.tabs.remove(index);
            self.tabs.insert(to, tab);
            self.active = to;
            self.strip.moved(index, to, Instant::now());
        }
        self.pressed = Some(PressedTab { index: to, at, grip: Some(grip) });
        cx.notify();
    }

    fn let_go_of_tab(&mut self, cx: &mut Context<Self>) {
        if self.pressed.take().is_some_and(|pressed| pressed.grip.is_some()) {
            self.strip.release(Instant::now());
            cx.notify();
        }
    }

    fn drag_divider(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(divider) = self.dragged.clone() else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragged = None;
            cx.notify();
            return;
        }
        let from = (event.position - self.area.origin, self.area.size);
        let at = match divider.axis {
            Axis::Horizontal => (from.0.x / from.1.width - divider.area.x) / divider.area.width,
            Axis::Vertical => (from.0.y / from.1.height - divider.area.y) / divider.area.height,
        };
        if let Some(tab) = self.tab() {
            tab.splits.move_divider(&divider.id, at);
        }
        cx.notify();
    }

    fn change_opacity(&mut self, by: f32, cx: &mut Context<Self>) {
        let opacity =
            (cx.global::<Settings>().config.window.opacity + by).clamp(settings::LOWEST_OPACITY, 1.0);
        settings::change(cx, &["window", "opacity"], config::decimal(opacity), |config| {
            config.window.opacity = opacity;
        });
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len() as isize;
        self.activate((self.active as isize + by).rem_euclid(count) as usize, window, cx);
    }

    fn zoom(&mut self, by: Option<f32>, cx: &mut Context<Self>) {
        cx.update_global::<Settings, _>(|settings, _| {
            settings.zoom = by.map_or(0.0, |by| settings.zoom + by);
        });
    }

    // ---- Palettes ----

    fn open_palette(
        &mut self,
        palette: Entity<Palette>,
        before: Option<Before>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay(cx);
        let events = cx.subscribe_in(&palette, window, Self::palette_event);
        window.focus(&palette.focus_handle(cx), cx);
        let dark = settings::system_is_dark(cx);
        self.overlay = Some(Overlay { palette, before, dark, _events: events });
        cx.notify();
    }

    fn palette_event(
        &mut self,
        _: &Entity<Palette>,
        event: &PaletteEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PaletteEvent::Selected(Choice::Theme(name)) => preview(name, cx),
            PaletteEvent::Selected(Choice::Font(name)) => {
                cx.update_global::<Settings, _>(|settings, _| settings.config.font.family = name.clone());
            }
            PaletteEvent::Selected(_) => {}
            PaletteEvent::Dismissed => self.dismiss(window, cx),
            PaletteEvent::Confirmed(choice) | PaletteEvent::Customized(choice) => {
                let dark = self.overlay.as_ref().is_some_and(|overlay| overlay.dark);
                self.dismiss(window, cx);
                match choice.clone() {
                    Choice::Theme(name) => settings::change_theme(cx, &name, dark),
                    Choice::Font(name) => {
                        settings::change(cx, &["font", "family"], name.clone().into(), |config| {
                            config.font.family = name;
                        });
                    }
                    Choice::History(command) => {
                        if let Some(pane) = self.pane().cloned() {
                            pane.update(cx, |pane, cx| pane.set_command(&command, cx));
                        }
                    }
                    Choice::Command(action) => window.dispatch_action(action.boxed_clone(), cx),
                }
                if matches!(event, PaletteEvent::Customized(_)) {
                    self.open_settings(&OpenSettings, window, cx);
                    if let Some(Tab::Settings(settings)) = self.tabs.get(self.active) {
                        settings.update(cx, |settings, cx| settings.show_colors(cx));
                    }
                }
            }
        }
    }

    /// Closes the palette and undoes what it previewed.
    fn close_overlay(&mut self, cx: &mut Context<Self>) {
        let Some(before) = self.overlay.take().and_then(|overlay| overlay.before) else { return };
        cx.update_global::<Settings, _>(|settings, _| match before {
            Before::Theme(theme) => settings.set_theme(theme),
            Before::Font(family) => settings.config.font.family = family,
        });
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(cx);
        if let Some(tab) = self.tabs.get(self.active) {
            window.focus(&tab.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn pick_theme(&mut self, _: &PickTheme, window: &mut Window, cx: &mut Context<Self>) {
        self.open_themes(settings::system_is_dark(cx), window, cx);
    }

    /// Offers the themes. `dark` says which mode to pick one for, which only
    /// matters if Rain follows the system.
    fn open_themes(&mut self, dark: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(cx);
        let settings = cx.global::<Settings>();
        let current = settings.theme.clone();
        let chosen = settings.config.theme_name(dark);
        let names = settings.library.names(chosen);
        let selected = names.iter().position(|name| name.eq_ignore_ascii_case(chosen)).unwrap_or(0);
        let items = names
            .into_iter()
            .map(|name| Item { label: name.clone(), detail: String::new(), choice: Choice::Theme(name) })
            .collect();
        let palette = cx.new(|cx| Palette::new("Try on a theme", items, "", selected, cx));
        self.open_palette(palette, Some(Before::Theme(current)), window, cx);
        if let Some(overlay) = &mut self.overlay {
            overlay.dark = dark;
        }
    }

    fn open_fonts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(cx);
        let current = cx.global::<Settings>().config.font.family.clone();
        let families = fonts::families();
        let selected = families.iter().position(|(name, _)| *name == current).unwrap_or(0);
        let items = families
            .into_iter()
            .map(|(name, fixed)| Item {
                label: name.clone(),
                detail: if fixed { String::new() } else { "uneven widths".to_owned() },
                choice: Choice::Font(name),
            })
            .collect();
        let palette = cx.new(|cx| Palette::new("Try on a font", items, "", selected, cx));
        self.open_palette(palette, Some(Before::Font(current)), window, cx);
    }

    fn search_history(&mut self, _: &SearchHistory, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.pane().map(|pane| pane.read(cx).typed().to_owned()).unwrap_or_default();
        let history = cx.global::<Settings>().history.clone();
        let items = history
            .borrow()
            .recent()
            .map(|command| Item {
                label: command.to_owned(),
                detail: String::new(),
                choice: Choice::History(command.to_owned()),
            })
            .collect();
        let palette = cx.new(|cx| Palette::new("Search history", items, &typed, 0, cx));
        self.open_palette(palette, None, window, cx);
    }

    fn show_commands(&mut self, _: &ShowCommands, window: &mut Window, cx: &mut Context<Self>) {
        let items = crate::commands()
            .into_iter()
            .map(|(label, action)| {
                let bindings = window.bindings_for_action(action.as_ref());
                let detail = bindings.last().map(shortcut).unwrap_or_default();
                Item { label: label.to_owned(), detail, choice: Choice::Command(action.into()) }
            })
            .collect();
        let palette = cx.new(|cx| Palette::new("What do you want to do?", items, "", 0, cx));
        self.open_palette(palette, None, window, cx);
    }

    fn open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.tabs.iter().position(|tab| matches!(tab, Tab::Settings(_)));
        let index = open.unwrap_or_else(|| {
            let tab = cx.new(SettingsTab::new);
            let events = cx.subscribe_in(&tab, window, |workspace, _, event, window, cx| match event {
                SettingsEvent::PickTheme { dark } => workspace.open_themes(*dark, window, cx),
                SettingsEvent::PickFont => workspace.open_fonts(window, cx),
            });
            self.events.insert(tab.entity_id(), events);
            let at = (self.active + 1).min(self.tabs.len());
            self.tabs.insert(at, Tab::Settings(tab));
            self.strip.opened(at, Instant::now());
            at
        });
        self.activate(index, window, cx);
    }

    fn check_for_updates(&mut self, _: &CheckForUpdates, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(&OpenSettings, window, cx);
        if let Some(Tab::Settings(settings)) = self.tabs.get(self.active) {
            settings.update(cx, |settings, cx| settings.show_updates(cx));
        }
        update::look_now(cx);
    }

    fn open_settings_file(&mut self, _: &OpenSettingsFile, _: &mut Window, cx: &mut Context<Self>) {
        let path = cx.global::<Settings>().paths.config_file();
        match config::ensure_file(&path) {
            // `open -t` uses the default text editor whatever the extension.
            Ok(()) => {
                let _ = std::process::Command::new("/usr/bin/open").arg("-t").arg(path).spawn();
            }
            Err(error) => self.failure = Some(format!("{error:#}").into()),
        }
        cx.notify();
    }

    // ---- Rendering ----

    /// How much of the window the title and the tabs take up.
    fn top_height(&self, window: &Window) -> Pixels {
        let tabs = self.strip.is_needed(Instant::now());
        // macOS hides the window buttons in full screen, and the title is in
        // the tabs then.
        let title = match (window.is_fullscreen(), tabs) {
            (false, _) => TITLE_BAR,
            (true, true) => 8.0,
            (true, false) => 0.0,
        };
        px(title + if tabs { TAB_ROW } else { 0.0 })
    }

    fn render_tab(
        &self,
        index: usize,
        width: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        const SIDE: f32 = 18.0;
        let ui = cx.global::<Settings>().ui;
        let active = index == self.active;
        let tab = &self.tabs[index];
        let title = tab.title(cx);
        let panes = tab.panes();
        let running = panes.iter().any(|pane| pane.read(cx).is_running());
        let rang = tab.shell().is_some_and(|tab| tab.rang);
        let count = (panes.len() > 1).then(|| panes.len().to_string());
        let group = SharedString::from(format!("tab-{index}"));
        // ⌘9 goes to the last tab, however many there are.
        let number = if index < 8 { index + 1 } else { 9 };
        let keys = (index < 8 || index + 1 == self.tabs.len())
            .then(|| window.bindings_for_action(&GoToTab(number)).last().map(shortcut))
            .flatten()
            .filter(|_| width >= px(ROOM_FOR_SHORTCUT));
        let close = div()
            .id("close")
            .size(px(SIDE))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .text_color(dim_color(ui))
            .invisible()
            .group_hover(group.clone(), |button| button.visible())
            .hover(|button| button.bg(hsla(ui.border)))
            .on_click(cx.listener(move |workspace, _, window, cx| {
                cx.stop_propagation();
                workspace.ask_to_close_tab(index, window, cx);
            }))
            .child("×");
        // Both sides are as wide, so the title is in the middle.
        let side = match f32::from(width) {
            ROOM_FOR_SHORTCUT.. => 30.0,
            ROOM_FOR_CLOSE.. => SIDE,
            _ => 0.0,
        };
        let side = || div().flex_none().w(px(side));
        div()
            .id(index)
            .group(group)
            .size_full()
            .px(px(5.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .rounded(px(TABS / 2.0 - 2.0))
            .text_color(if active || rang { hsla(ui.text) } else { dim_color(ui) })
            .when(!active, |tab| tab.hover(|tab| tab.bg(hover_color(ui))))
            .on_click(cx.listener(move |workspace, _, window, cx| workspace.activate(index, window, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |workspace, event: &MouseDownEvent, _, _| {
                    workspace.pressed = Some(PressedTab { index, at: event.position.x, grip: None });
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |workspace, _, window, cx| workspace.ask_to_close_tab(index, window, cx)),
            )
            .child(side().child(close))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(7.0))
                    .when(rang, |tab| tab.child(bell(cx)))
                    .when(running && !rang, |tab| {
                        tab.child(div().flex_none().size(px(6.0)).rounded_full().bg(hsla(ui.accent)))
                    })
                    .child(div().min_w_0().truncate().child(SharedString::from(title)))
                    .children(count.map(|count| div().flex_none().text_color(dim_color(ui)).child(count))),
            )
            .child(
                side()
                    .flex()
                    .justify_end()
                    .pr(px(4.0))
                    .text_size(px(11.0))
                    .text_color(if active { dim_color(ui) } else { faint_color(ui) })
                    .children(keys),
            )
    }

    /// The tabs side by side, each with the same share once they rest.
    fn render_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let layout = self.strip.layout(self.active, Instant::now());
        if layout.moving {
            window.request_animation_frame();
        }
        let whole = Self::tabs_width(window);
        let ui = cx.global::<Settings>().ui;
        let at = |place: Place| {
            div().absolute().top_0().bottom_0().left(relative(place.left)).w(relative(place.width)).p(px(2.0))
        };
        let mark = at(layout.mark)
            .child(div().size_full().rounded(px(TABS / 2.0 - 2.0)).bg(hsla(ui.text).opacity(0.13)));
        // Between two tabs, unless the mark already sets one of them apart.
        let borders = layout.tabs.windows(2).filter_map(|pair| {
            let edge = pair[0].place.right();
            let near_mark = edge > layout.mark.left - 0.01 && edge < layout.mark.right() + 0.01;
            let dragging = pair[0].held || pair[1].held;
            (!near_mark && !dragging).then(|| {
                let line = div().absolute().left(relative(edge)).top(px(8.0)).bottom(px(8.0)).w(px(1.0));
                line.bg(hsla(ui.text).opacity(0.14)).into_any_element()
            })
        });
        let borders: Vec<AnyElement> = borders.collect();
        // The one being dragged goes over the others.
        let (above, below): (Vec<&Shown>, Vec<&Shown>) = layout.tabs.iter().partition(|tab| tab.held);
        let tabs: Vec<AnyElement> = below
            .into_iter()
            .chain(above)
            .map(|Shown { place, grown, kind, held }| {
                let tab = at(*place).overflow_hidden().opacity(*grown);
                let tab = tab.when(*held, |tab| {
                    // Hides the titles of those it passes.
                    let cover = div().absolute().inset(px(2.0)).rounded(px(TABS / 2.0 - 2.0));
                    let shade =
                        div().size_full().rounded(px(TABS / 2.0 - 2.0)).bg(hsla(ui.text).opacity(0.13));
                    tab.child(cover.bg(hsla(ui.raised)).child(shade))
                });
                match kind {
                    Kind::Open(index) => {
                        tab.child(self.render_tab(*index, whole * place.width, window, cx)).into_any_element()
                    }
                    Kind::Closed(title) => {
                        let title = div().min_w_0().truncate().child(SharedString::from(title.clone()));
                        tab.flex()
                            .items_center()
                            .justify_center()
                            .text_color(dim_color(ui))
                            .child(title)
                            .into_any_element()
                    }
                }
            })
            .collect();
        let backing = Glass::sync(&mut self.tabs_glass, TABS / 2.0, window, cx);
        let bar = glass::panel(backing, TABS / 2.0, cx.global::<Settings>())
            .flex_1()
            .min_w_0()
            .h(px(TABS))
            .child(div().absolute().inset_0().child(mark).children(borders).children(tabs));
        let new_tab = div()
            .id("new-tab")
            .flex_none()
            .size(px(NEW_TAB))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .text_size(px(16.0))
            .text_color(dim_color(ui))
            .hover(|button| button.bg(hover_color(ui)))
            .on_click(cx.listener(|workspace, _, window, cx| workspace.new_tab(&NewTab, window, cx)))
            .child("+");
        div()
            .h(px(TAB_ROW))
            .px(px(EDGE))
            .flex()
            .items_start()
            .gap(px(NEW_TAB_GAP))
            .text_size(px(12.5))
            .child(bar)
            .child(new_tab)
    }

    /// The title beside the window buttons, and the tabs below it if there is
    /// more than one.
    fn render_top(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ui = cx.global::<Settings>().ui;
        let height = self.top_height(window);
        let title = self.tabs.get(self.active).map(|tab| tab.long_title(cx)).unwrap_or_default();
        let rang = self.tabs.get(self.active).and_then(Tab::shell).is_some_and(|tab| tab.rang);
        let title = div()
            .h(px(TITLE_BAR))
            .pl(px(TRAFFIC_LIGHTS))
            .pr(px(14.0))
            .flex()
            .items_center()
            .gap(px(7.0))
            .text_size(px(12.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(dim_color(ui))
            .when(rang, |title| title.child(bell(cx)))
            .child(div().flex_1().min_w_0().truncate().child(SharedString::from(title)))
            .children(cx.global::<Updates>().ready().map(|version| {
                let label = format!("Restart Rain to update it to {version}");
                div()
                    .id("update")
                    .role(Role::Button)
                    .aria_label(label)
                    .flex_none()
                    .occlude()
                    .px(px(9.0))
                    .py(px(2.0))
                    .rounded_full()
                    .text_size(px(11.5))
                    .text_color(hsla(ui.text))
                    .bg(hsla(ui.accent).opacity(0.22))
                    .hover(|button| button.bg(hsla(ui.accent).opacity(0.36)))
                    .on_click(|_, _, cx| update::restart(cx))
                    .child("Restart to update")
            }));
        let tabs = if self.strip.is_needed(Instant::now()) {
            Some(self.render_tabs(window, cx))
        } else {
            self.tabs_glass = None;
            None
        };
        let fullscreen = window.is_fullscreen();
        div()
            .flex_none()
            .h(height)
            .flex()
            .flex_col()
            .when(fullscreen && tabs.is_some(), |top| top.pt(px(8.0)))
            .when(!fullscreen, |top| top.child(title))
            .children(tabs)
    }

    fn render_panes(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let workspace = cx.entity();
        let measure = canvas(
            move |bounds, _, cx| workspace.update(cx, |workspace, _| workspace.area = bounds),
            |_, (), _, _| {},
        );
        let area = div().flex_1().min_h_0().relative().child(measure.absolute().size_full());
        let tab = match self.tabs.get(self.active) {
            Some(Tab::Shell(tab)) => tab,
            Some(Tab::Settings(settings)) => return area.child(settings.clone()),
            None => return area,
        };
        if tab.zoomed {
            return area.child(tab.active.clone());
        }
        let line = hsla(cx.global::<Settings>().ui.border);
        let panes = tab.splits.panes().into_iter().map(|(pane, area)| {
            div()
                .absolute()
                .left(relative(area.x))
                .top(relative(area.y))
                .w(relative(area.width))
                .h(relative(area.height))
                .overflow_hidden()
                .child(pane)
        });
        let dividers = tab.splits.dividers().into_iter().enumerate().map(|(index, divider)| {
            let sideways = divider.axis == Axis::Horizontal;
            let area = divider.area;
            let at = divider.at;
            // Wider than the line, so it is easy to grab.
            let grip = div()
                .id(("divider", index))
                .absolute()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |workspace, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        if event.click_count == 2 {
                            if let Some(tab) = workspace.tab() {
                                tab.splits.move_divider(&divider.id, 0.5);
                            }
                        } else {
                            workspace.dragged = Some(divider.clone());
                        }
                        cx.notify();
                    }),
                );
            if sideways {
                grip.left(relative(area.x + area.width * at))
                    .ml(px(-4.0))
                    .w(px(8.0))
                    .top(relative(area.y))
                    .h(relative(area.height))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .child(div().w(px(1.0)).h_full().bg(line))
            } else {
                grip.top(relative(area.y + area.height * at))
                    .mt(px(-4.0))
                    .h(px(8.0))
                    .left(relative(area.x))
                    .w(relative(area.width))
                    .cursor(CursorStyle::ResizeUpDown)
                    .child(div().h(px(1.0)).w_full().bg(line))
            }
        });
        // While dragging, nothing under the pointer should react to it.
        let shield = self.dragged.as_ref().map(|divider| {
            div()
                .absolute()
                .inset_0()
                .occlude()
                .cursor(match divider.axis {
                    Axis::Horizontal => CursorStyle::ResizeLeftRight,
                    Axis::Vertical => CursorStyle::ResizeUpDown,
                })
                .on_mouse_move(cx.listener(Self::drag_divider))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|workspace, _, _, cx| {
                        workspace.dragged = None;
                        cx.notify();
                    }),
                )
        });
        area.children(panes).children(dividers).children(shield)
    }

    fn render_problem(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let settings = cx.global::<Settings>();
        let ui = settings.ui;
        let from_settings = settings.problem.clone();
        let text = self.failure.clone().or_else(|| from_settings.map(SharedString::from))?;
        Some(
            div()
                .id("problem")
                .absolute()
                .top(self.top_height(window) + px(8.0))
                .right(px(14.0))
                .max_w(px(520.0))
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(9.0))
                .border_1()
                .border_color(hsla(ui.error))
                .bg(hsla(ui.raised))
                .shadow_lg()
                .occlude()
                .cursor_pointer()
                .text_size(px(12.5))
                .text_color(hsla(ui.text))
                .whitespace_normal()
                .child(text)
                .on_click(cx.listener(|workspace, _, _, cx| {
                    workspace.failure = None;
                    cx.update_global::<Settings, _>(|settings, _| settings.problem = None);
                    cx.notify();
                })),
        )
    }
}

/// The mark for a program that rang the bell.
fn bell(cx: &App) -> gpui::Div {
    let settings = cx.global::<Settings>();
    div()
        .flex_none()
        .font(settings.font())
        .text_size(px(11.0))
        .text_color(hsla(settings.ui.accent))
        .child("\u{f0f3}")
}

/// Writes a key binding the way macOS menus do.
pub fn shortcut(binding: &gpui::KeyBinding) -> String {
    binding
        .keystrokes()
        .iter()
        .map(|keystroke| {
            let modifiers = keystroke.modifiers();
            let mut out = String::new();
            for (on, symbol) in [
                (modifiers.control, "⌃"),
                (modifiers.alt, "⌥"),
                (modifiers.shift, "⇧"),
                (modifiers.platform, "⌘"),
            ] {
                if on {
                    out.push_str(symbol);
                }
            }
            out.push_str(&match keystroke.key() {
                "up" => "↑".to_owned(),
                "down" => "↓".to_owned(),
                "enter" => "⏎".to_owned(),
                "tab" => "⇥".to_owned(),
                key => key.to_uppercase(),
            });
            out
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn preview(name: &str, cx: &mut App) {
    let theme = cx.global::<Settings>().theme_named(name);
    if let Ok(theme) = theme {
        cx.update_global::<Settings, _>(|settings, _| settings.set_theme(theme));
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = cx.global::<Settings>();
        let background = settings.window_color();
        settings::apply_window_background(settings, window);
        Blur::sync(&mut self.blur, settings, window);
        let dark = settings.theme.is_dark();
        if self.dark.replace(dark) != Some(dark) {
            // Not while drawing: it makes macOS ask the app for things.
            window.defer(cx, move |window, _| glass::match_window(window, dark));
        }
        // In the settings, lists open below the sample they change.
        let top = match self.tabs.get(self.active) {
            Some(Tab::Settings(settings)) => settings.read(cx).sample_bottom().map(|bottom| bottom + px(8.0)),
            _ => None,
        };
        let top = top.unwrap_or_else(|| self.top_height(window) + px(46.0));
        let room = window.viewport_size().height - top - px(12.0);
        let overlay = self.overlay.as_ref().map(|overlay| {
            overlay.palette.update(cx, |palette, _| palette.room = room);
            div()
                .absolute()
                .inset_0()
                .pt(top)
                .flex()
                .flex_col()
                .items_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|workspace, _, window, cx| workspace.dismiss(window, cx)),
                )
                .child(overlay.palette.clone())
        });
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .font_family(".SystemUIFont")
            .bg(background)
            .key_context("Workspace")
            .on_drag_move::<ExternalPaths>(|drag, window, cx| {
                // After a key, GPUI ignores the pointer until it moves, and
                // doesn't count files being dragged in. So tell it.
                if window.last_input_was_keyboard() {
                    let moved = PlatformInput::MouseMove(drag.event.clone());
                    window.defer(cx, |window, cx| {
                        window.dispatch_event(moved, cx);
                    });
                }
            })
            .on_action(cx.listener(Self::new_tab))
            .on_action(cx.listener(|w, _: &ClosePane, window, cx| w.ask_to_close_pane(window, cx)))
            .on_action(cx.listener(|w, _: &CloseTab, window, cx| w.ask_to_close_tab(w.active, window, cx)))
            .on_action(cx.listener(|w, _: &SplitRight, window, cx| w.split(Axis::Horizontal, window, cx)))
            .on_action(cx.listener(|w, _: &SplitDown, window, cx| w.split(Axis::Vertical, window, cx)))
            .on_action(cx.listener(|w, _: &FocusLeft, window, cx| w.move_focus(Direction::Left, window, cx)))
            .on_action(
                cx.listener(|w, _: &FocusRight, window, cx| w.move_focus(Direction::Right, window, cx)),
            )
            .on_action(cx.listener(|w, _: &FocusUp, window, cx| w.move_focus(Direction::Up, window, cx)))
            .on_action(cx.listener(|w, _: &FocusDown, window, cx| w.move_focus(Direction::Down, window, cx)))
            .on_action(cx.listener(|w, _: &NextPane, window, cx| w.cycle_focus(true, window, cx)))
            .on_action(cx.listener(|w, _: &PreviousPane, window, cx| w.cycle_focus(false, window, cx)))
            .on_action(cx.listener(|w, _: &GrowLeft, _, cx| w.grow(Direction::Left, cx)))
            .on_action(cx.listener(|w, _: &GrowRight, _, cx| w.grow(Direction::Right, cx)))
            .on_action(cx.listener(|w, _: &GrowUp, _, cx| w.grow(Direction::Up, cx)))
            .on_action(cx.listener(|w, _: &GrowDown, _, cx| w.grow(Direction::Down, cx)))
            .on_action(cx.listener(|w, _: &EqualizePanes, _, cx| {
                if let Some(tab) = w.tab() {
                    tab.splits.equalize();
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|w, _: &ZoomPane, _, cx| {
                if let Some(tab) = w.tab() {
                    tab.zoomed = !tab.zoomed && tab.panes().len() > 1;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|w, _: &MoreTransparent, _, cx| w.change_opacity(-0.05, cx)))
            .on_action(cx.listener(|w, _: &LessTransparent, _, cx| w.change_opacity(0.05, cx)))
            .on_action(cx.listener(|w, _: &NextTab, window, cx| w.step(1, window, cx)))
            .on_action(cx.listener(|w, _: &PreviousTab, window, cx| w.step(-1, window, cx)))
            .on_action(cx.listener(|w, tab: &GoToTab, window, cx| {
                let last = w.tabs.len().saturating_sub(1);
                w.activate(if tab.0 >= 9 { last } else { (tab.0 - 1).min(last) }, window, cx);
            }))
            .on_action(cx.listener(|w, _: &ZoomIn, _, cx| w.zoom(Some(1.0), cx)))
            .on_action(cx.listener(|w, _: &ZoomOut, _, cx| w.zoom(Some(-1.0), cx)))
            .on_action(cx.listener(|w, _: &ZoomReset, _, cx| w.zoom(None, cx)))
            .on_action(cx.listener(Self::pick_theme))
            .on_action(cx.listener(Self::search_history))
            .on_action(cx.listener(Self::show_commands))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::check_for_updates))
            .on_action(cx.listener(Self::open_settings_file))
            .child(self.render_top(window, cx))
            .child(self.render_panes(cx))
            .children(overlay)
            .children(self.render_problem(window, cx))
            .on_mouse_move(cx.listener(Self::drag_tab))
            .on_mouse_up(MouseButton::Left, cx.listener(|w, _, _, cx| w.let_go_of_tab(cx)))
            .when(self.pressed.as_ref().is_some_and(|pressed| pressed.grip.is_some()), |window| {
                // While dragging, nothing else should react to the pointer.
                let shield = div().absolute().inset_0().occlude();
                let shield = shield.on_mouse_move(cx.listener(Self::drag_tab));
                window.child(
                    shield.on_mouse_up(MouseButton::Left, cx.listener(|w, _, _, cx| w.let_go_of_tab(cx))),
                )
            })
    }
}
