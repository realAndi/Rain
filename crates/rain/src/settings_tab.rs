//! The settings tab. Changes apply at once and are saved to the settings file.

use std::{collections::HashMap, path::Path};

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, CursorStyle, Div, Entity, EventEmitter, FocusHandle,
    Focusable, HitboxBehavior, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Role, ScrollHandle, SharedString, Stateful, Subscription, Toggled, Window, canvas, div, fill,
    point, prelude::*, px, size,
};
use rain_theme::{
    Config, Interface, Part,
    config::{self, CursorShape, InputMode, InputStyle, Tab, Value},
    theme::partner,
};

use crate::{
    actions::*,
    field::{Changed, Field},
    glass, input,
    picker::{Picker, PickerEvent},
    settings::{self, Metrics, Settings, dim_color, faint_color, hsla},
    update::{self, Offer, Updates},
};

const WIDTH: f32 = 680.0;
/// Shorter windows have no room for the sample.
const ROOM_FOR_SAMPLE: f32 = 460.0;

const MODES: [InputMode; 2] = [InputMode::Bar, InputMode::Standard];
const STYLES: [InputStyle; 2] = [InputStyle::Bubble, InputStyle::Separator];
const TABS: [Tab; 2] = [Tab::Accept, Tab::Menu];
const CURSORS: [CursorShape; 3] = [CursorShape::Bar, CursorShape::Block, CursorShape::Underline];

/// What the tab asks the window to show.
pub enum SettingsEvent {
    /// The themes, to pick one for dark or light mode.
    PickTheme {
        dark: bool,
    },
    PickFont,
}

/// How a setting is changed.
enum Control {
    Toggle {
        get: fn(&Config) -> bool,
        set: fn(&mut Config, bool),
    },
    /// Typed, or changed in steps.
    Number {
        get: fn(&Config) -> f32,
        set: fn(&mut Config, f32),
        range: (f32, f32),
        step: f32,
    },
    /// A share from 0 to 1.
    Slider {
        get: fn(&Config) -> f32,
        set: fn(&mut Config, f32),
        range: (f32, f32),
    },
    /// One of a few values, given by their names in the file and on screen.
    Choice {
        get: fn(&Config) -> usize,
        set: fn(&mut Config, usize),
        options: &'static [(&'static str, &'static str)],
    },
    Theme,
    /// The colours of the theme in use.
    Colors,
    Font,
    Shell,
    /// The version of Rain, and what can be done about it.
    Version,
    File,
}

struct Setting {
    /// Where it is in the settings file: the section and the name.
    keys: &'static [&'static str],
    label: &'static str,
    hint: &'static str,
    control: Control,
}

enum Line {
    Heading(&'static str),
    Setting(Setting),
}

macro_rules! toggle {
    ($section:ident.$name:ident, $label:literal, $hint:literal) => {
        Line::Setting(Setting {
            keys: &[stringify!($section), stringify!($name)],
            label: $label,
            hint: $hint,
            control: Control::Toggle {
                get: |config| config.$section.$name,
                set: |config, on| config.$section.$name = on,
            },
        })
    };
}

macro_rules! number {
    ($section:ident.$name:ident, $range:expr, $step:literal, $label:literal, $hint:literal) => {
        Line::Setting(Setting {
            keys: &[stringify!($section), stringify!($name)],
            label: $label,
            hint: $hint,
            control: Control::Number {
                get: |config| config.$section.$name as f32,
                set: |config, value| config.$section.$name = value as _,
                range: (*$range.start() as f32, *$range.end() as f32),
                step: $step,
            },
        })
    };
}

macro_rules! choice {
    ($section:ident.$name:ident, $values:ident, $options:expr, $label:literal, $hint:literal) => {
        Line::Setting(Setting {
            keys: &[stringify!($section), stringify!($name)],
            label: $label,
            hint: $hint,
            control: Control::Choice {
                get: |config| $values.iter().position(|value| *value == config.$section.$name).unwrap_or(0),
                set: |config, index| config.$section.$name = $values[index],
                options: $options,
            },
        })
    };
}

const LINES: &[Line] = &[
    Line::Heading("Appearance"),
    Line::Setting(Setting { keys: &["theme"], label: "Theme", hint: "", control: Control::Theme }),
    Line::Setting(Setting { keys: &["colors"], label: "Colours", hint: "", control: Control::Colors }),
    Line::Setting(Setting {
        keys: &["window", "opacity"],
        label: "Opacity",
        hint: "Lower lets more of the desktop show through",
        control: Control::Slider {
            get: |config| config.window.opacity,
            set: |config, value| config.window.opacity = value,
            range: (settings::LOWEST_OPACITY, *config::OPACITY.end()),
        },
    }),
    Line::Setting(Setting {
        keys: &["window", "blur"],
        label: "Blur amount",
        hint: "How much to blur what shows through",
        control: Control::Slider {
            get: |config| config.window.blur,
            set: |config, value| config.window.blur = value,
            range: (*config::BLUR.start(), *config::BLUR.end()),
        },
    }),
    toggle!(window.glass, "Liquid Glass", "Make panels out of glass"),
    Line::Setting(Setting { keys: &["font", "family"], label: "Font", hint: "", control: Control::Font }),
    number!(font.size, config::FONT_SIZE, 1.0, "Text size", ""),
    number!(font.line_height, config::LINE_HEIGHT, 0.05, "Line height", "1 leaves no space between lines"),
    toggle!(font.ligatures, "Ligatures", "Join characters such as != and => if the font can"),
    Line::Heading("Window"),
    number!(window.padding, config::PADDING, 1.0, "Margin", "Space beside the text"),
    number!(
        window.columns,
        config::COLUMNS,
        5.0,
        "Columns",
        "Starting width in characters, until you resize the window"
    ),
    number!(window.rows, config::ROWS, 1.0, "Rows", "Starting height in lines, until you resize the window"),
    toggle!(window.restore_tabs, "Reopen tabs", "Start with the tabs, splits and directories from last time"),
    toggle!(window.confirm_close, "Ask before closing", "If something is still running"),
    Line::Heading("Typing"),
    choice!(
        input.mode,
        MODES,
        &[("bar", "Input Bar"), ("standard", "Standard")],
        "Type commands in",
        "Standard is a plain terminal with your shell's own prompt"
    ),
    choice!(input.style, STYLES, &[("bubble", "Bubble"), ("separator", "Separator")], "Input bar style", ""),
    choice!(
        input.tab,
        TABS,
        &[("accept", "Accept"), ("menu", "Open menu")],
        "Tab key",
        "What it does while a suggestion is showing"
    ),
    toggle!(input.suggestions, "Suggestions", "Finish commands from your history"),
    toggle!(input.predict_next, "Predict the next command", "Suggest one before you type"),
    toggle!(input.menu_as_you_type, "Menu as you type", "Open the completion menu without pressing a key"),
    toggle!(input.highlight, "Colour commands", "Show the parts of a command and unknown names"),
    Line::Heading("Terminal"),
    choice!(
        terminal.cursor,
        CURSORS,
        &[("bar", "Bar"), ("block", "Block"), ("underline", "Underline")],
        "Cursor",
        ""
    ),
    toggle!(terminal.cursor_blink, "Blinking cursor", ""),
    toggle!(terminal.copy_on_select, "Copy on select", "Copy text as soon as you select it"),
    toggle!(terminal.option_as_alt, "Option key as Alt", "Programs see Alt instead of characters like å"),
    toggle!(
        terminal.secure_input,
        "Protect passwords",
        "Other apps can't read the keyboard while a program asks for one"
    ),
    Line::Setting(Setting {
        keys: &["terminal", "shell"],
        label: "Shell",
        hint: "For new tabs",
        control: Control::Shell,
    }),
    number!(
        terminal.scrollback_lines,
        config::SCROLLBACK_LINES,
        1000.0,
        "Lines kept",
        "In each tab or split. The oldest go first"
    ),
    Line::Heading("Updates"),
    toggle!(updates.automatic, "Automatic updates", "Get new versions from GitHub when they come out"),
    Line::Setting(Setting {
        keys: &[],
        label: concat!("Rain ", env!("CARGO_PKG_VERSION")),
        hint: "",
        control: Control::Version,
    }),
    Line::Heading("More"),
    Line::Setting(Setting {
        keys: &[],
        label: "Shortcuts and environment variables",
        hint: "These are only in the settings file",
        control: Control::File,
    }),
];

pub struct SettingsTab {
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// The text fields, by the line they are on.
    fields: HashMap<usize, Entity<Field>>,
    /// One for each line, to find the one in use.
    lines: Vec<FocusHandle>,
    /// The parts of the theme are listed.
    colors_open: bool,
    /// The colour being picked, if any.
    picking: Option<Picking>,
    /// The line whose slider is being dragged.
    dragged: Option<usize>,
    /// Where the sample is, in the window, if there is room for it.
    sample: Option<Bounds<Pixels>>,
    _changes: Vec<Subscription>,
}

struct Picking {
    part: Part,
    picker: Entity<Picker>,
    _events: Subscription,
}

impl EventEmitter<SettingsEvent> for SettingsTab {}

impl Focusable for SettingsTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SettingsTab {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut fields = HashMap::new();
        let mut changes = vec![
            cx.observe_global::<Settings>(|_, cx| cx.notify()),
            cx.observe_global::<Updates>(|_, cx| cx.notify()),
        ];
        for (index, line) in LINES.iter().enumerate() {
            let Line::Setting(Setting { control: Control::Number { .. } | Control::Shell, .. }) = line else {
                continue;
            };
            let field = cx.new(|cx| Field::new("", "", cx));
            changes.push(cx.subscribe(&field, move |tab, _, _: &Changed, cx| tab.typed(index, cx)));
            fields.insert(index, field);
        }
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            fields,
            lines: LINES.iter().map(|_| cx.focus_handle()).collect(),
            colors_open: false,
            picking: None,
            dragged: None,
            sample: None,
            _changes: changes,
        }
    }

    pub fn sample_bottom(&self) -> Option<Pixels> {
        self.sample.map(|bounds| bounds.bottom())
    }

    fn toggle_colors(&mut self, cx: &mut Context<Self>) {
        self.colors_open = !self.colors_open;
        self.picking = None;
        cx.notify();
    }

    /// Goes to the theme's colours, and lists them.
    pub fn show_colors(&mut self, cx: &mut Context<Self>) {
        self.colors_open = true;
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }

    /// Goes to the version of Rain and the news about it.
    pub fn show_updates(&mut self, cx: &mut Context<Self>) {
        let is_version =
            |line: &Line| matches!(line, Line::Setting(Setting { control: Control::Version, .. }));
        if let Some(index) = LINES.iter().position(is_version) {
            self.scroll.scroll_to_item(index);
        }
        cx.notify();
    }

    /// Opens the picker for a colour, or closes it if it is that one's.
    fn pick(&mut self, part: Part, cx: &mut Context<Self>) {
        let open = self.picking.take().is_some_and(|picking| picking.part == part);
        if !open {
            let color = cx.global::<Settings>().theme.part(part);
            let picker = cx.new(|cx| Picker::new(color, cx));
            let events = cx.subscribe(&picker, move |_, _, event, cx| match event {
                PickerEvent::Moved(color) => settings::try_color(cx, part, *color),
                PickerEvent::Settled(color) => settings::change_color(cx, part, Some(*color)),
            });
            self.picking = Some(Picking { part, picker, _events: events });
        }
        cx.notify();
    }

    fn setting(index: usize) -> Option<&'static Setting> {
        match LINES.get(index)? {
            Line::Setting(setting) => Some(setting),
            Line::Heading(_) => None,
        }
    }

    fn set_number(&mut self, index: usize, value: f32, cx: &mut Context<Self>) {
        let Some(Setting { keys, control: Control::Number { set, range, .. }, .. }) = Self::setting(index)
        else {
            return;
        };
        let value = value.clamp(range.0, range.1);
        settings::change(cx, keys, number_value(keys, value), |config| set(config, value));
        if *keys == ["font", "size"] {
            // Text made larger with the keyboard would hide the change.
            cx.update_global::<Settings, _>(|settings, _| settings.zoom = 0.0);
        }
    }

    fn step(&mut self, index: usize, up: bool, cx: &mut Context<Self>) {
        let Some(Setting { control: Control::Number { get, step, .. }, .. }) = Self::setting(index) else {
            return;
        };
        let now = get(&cx.global::<Settings>().config);
        let steps = now / step;
        // To the next round number: from 110 to 115, and from 112 to 115 too.
        let next = if up { (steps + 0.01).floor() + 1.0 } else { (steps - 0.01).ceil() - 1.0 };
        self.set_number(index, next * step, cx);
        let value = get(&cx.global::<Settings>().config);
        self.show_in_field(index, &number_text(value), cx);
    }

    /// Applies what is typed in a field, unless it isn't valid (yet).
    fn typed(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(setting) = Self::setting(index) else { return };
        let text = self.fields[&index].read(cx).text().trim().to_owned();
        match &setting.control {
            Control::Number { get, range, .. } => {
                // Too little may be the start of a longer number.
                let value = text.parse::<f32>().ok().filter(|value| *value >= range.0);
                let value = value.map(|value| value.min(range.1));
                let now = get(&cx.global::<Settings>().config);
                if let Some(value) = value
                    && number_text(value) != number_text(now)
                {
                    self.set_number(index, value, cx);
                }
            }
            Control::Shell if shell_problem(&text).is_none() => {
                let shell = (!text.is_empty()).then(|| text.clone().into());
                if cx.global::<Settings>().config.terminal.shell != shell {
                    settings::change(cx, setting.keys, text.into(), |config| config.terminal.shell = shell);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn show_in_field(&self, index: usize, text: &str, cx: &mut Context<Self>) {
        if let Some(field) = self.fields.get(&index)
            && field.read(cx).text() != text
        {
            field.update(cx, |field, cx| field.set_text(text, cx));
        }
    }

    /// Shows the settings in use in every field that isn't being typed in.
    fn refresh_fields(&self, window: &Window, cx: &mut Context<Self>) {
        if let Some(Picking { part, picker, .. }) = &self.picking {
            let color = cx.global::<Settings>().theme.part(*part);
            picker.update(cx, |picker, cx| picker.show(color, cx));
        }
        for (index, field) in &self.fields {
            if field.focus_handle(cx).is_focused(window) {
                continue;
            }
            let config = &cx.global::<Settings>().config;
            let text = match Self::setting(*index).map(|setting| &setting.control) {
                Some(Control::Number { get, .. }) => number_text(get(config)),
                Some(Control::Shell) => {
                    config.terminal.shell.as_ref().map(|path| path.display().to_string()).unwrap_or_default()
                }
                _ => continue,
            };
            self.show_in_field(*index, &text, cx);
        }
    }

    fn slide(&mut self, index: usize, value: f32, cx: &mut Context<Self>) {
        let Some(Setting { control: Control::Slider { set, range, .. }, .. }) = Self::setting(index) else {
            return;
        };
        // Whole percents.
        let value = (value * 100.0).round() / 100.0;
        cx.update_global::<Settings, _>(|settings, _| {
            set(&mut settings.config, value.clamp(range.0, range.1));
        });
    }

    /// Saves a slider's value, which only needs doing when it stops moving.
    fn save_slider(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(Setting { keys, control: Control::Slider { get, .. }, .. }) = Self::setting(index) else {
            return;
        };
        let value = get(&cx.global::<Settings>().config);
        settings::change(cx, keys, config::decimal(value), |_| {});
    }

    fn follow_system(&mut self, follow: bool, cx: &mut Context<Self>) {
        let settings = cx.global::<Settings>();
        let current = settings.config.theme_name(settings::system_is_dark(cx)).to_owned();
        let theme = match (follow, settings.theme.is_dark()) {
            (false, _) => current,
            (true, true) => config::theme_pair(partner(&current, false), &current),
            (true, false) => config::theme_pair(&current, partner(&current, true)),
        };
        settings::change(cx, &["theme"], theme.clone().into(), |config| config.theme = theme);
    }

    fn reset(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(setting) = Self::setting(index) else { return };
        let default = Config::default();
        let keys = setting.keys;
        match &setting.control {
            Control::Toggle { get, set } => {
                let on = get(&default);
                settings::change(cx, keys, on.into(), |config| set(config, on));
            }
            Control::Number { get, .. } => {
                self.set_number(index, get(&default), cx);
                self.show_in_field(index, &number_text(get(&default)), cx);
            }
            Control::Slider { get, .. } => {
                self.slide(index, get(&default), cx);
                self.save_slider(index, cx);
            }
            Control::Choice { get, set, options } => {
                let choice = get(&default);
                settings::change(cx, keys, options[choice].0.into(), |config| set(config, choice));
            }
            Control::Theme => {
                settings::change(cx, keys, default.theme.clone().into(), |c| c.theme = default.theme);
            }
            Control::Colors => {
                for part in cx.global::<Settings>().changed_colors() {
                    settings::change_color(cx, part, None);
                }
            }
            Control::Font => {
                let family = default.font.family;
                settings::change(cx, keys, family.clone().into(), |config| config.font.family = family);
            }
            // The field's change saves it.
            Control::Shell => self.show_in_field(index, "", cx),
            Control::Version | Control::File => {}
        }
    }

    fn move_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if forward {
            window.focus_next(cx)
        } else {
            window.focus_prev(cx)
        }
        if let Some(index) = self.lines.iter().position(|line| line.contains_focused(window, cx)) {
            self.scroll.scroll_to_item(index);
        }
        cx.notify();
    }

    // ---- Rendering ----

    fn render_control(&self, index: usize, setting: &'static Setting, cx: &mut Context<Self>) -> AnyElement {
        let settings = cx.global::<Settings>();
        let (ui, config) = (settings.ui, &settings.config);
        let keys = setting.keys;
        match &setting.control {
            Control::Toggle { get, set } => {
                let on = get(config);
                switch(("switch", index), on, setting.label, ui)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        settings::change(cx, keys, (!on).into(), |config| set(config, !on));
                    }))
                    .into_any_element()
            }
            Control::Number { .. } => {
                let step = |up: bool, sign: &'static str| {
                    div()
                        .id((if up { "more" } else { "less" }, index))
                        .role(Role::Button)
                        .aria_label(format!("{} {}", if up { "More" } else { "Less" }, setting.label))
                        .size(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(dim_color(ui))
                        .hover(|button| button.bg(hsla(ui.text).opacity(0.08)))
                        .on_click(cx.listener(move |tab, _, _, cx| tab.step(index, up, cx)))
                        .child(sign)
                };
                frame(ui)
                    .overflow_hidden()
                    .on_key_down(cx.listener(move |tab, event: &KeyDownEvent, _, cx| {
                        match event.keystroke.key.as_str() {
                            "up" => tab.step(index, true, cx),
                            "down" => tab.step(index, false, cx),
                            _ => {}
                        }
                    }))
                    .child(step(false, "−"))
                    .child(div().w(px(60.0)).px(px(4.0)).children(self.fields.get(&index).cloned()))
                    .child(step(true, "+"))
                    .into_any_element()
            }
            Control::Slider { get, range, .. } => {
                self.render_slider(index, setting.label, get(config), *range, ui, cx)
            }
            Control::Choice { get, set, options } => {
                let current = get(config);
                let options = options.iter().enumerate().map(|(choice, (name, label))| {
                    let selected = choice == current;
                    div()
                        .id((*name, index))
                        .tab_index(0)
                        .role(Role::RadioButton)
                        .aria_label(*label)
                        .aria_toggled(if selected { Toggled::True } else { Toggled::False })
                        .h(px(24.0))
                        .px(px(11.0))
                        .flex()
                        .items_center()
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .rounded(px(6.0))
                        .text_color(if selected { hsla(ui.text) } else { dim_color(ui) })
                        .when(selected, |option| option.bg(hsla(ui.accent).opacity(0.28)))
                        .when(!selected, |option| option.hover(|o| o.bg(hsla(ui.text).opacity(0.08))))
                        .focus_visible(|option| option.border_color(hsla(ui.accent)))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            settings::change(cx, keys, (*name).into(), |config| set(config, choice));
                        }))
                        .child(*label)
                });
                frame(ui).children(options).into_any_element()
            }
            Control::Theme => self.render_themes(ui, cx).into_any_element(),
            Control::Colors => {
                // Chevrons, down and right.
                let (label, icon) =
                    if self.colors_open { ("Close", "\u{f078}") } else { ("Customise", "\u{f054}") };
                let icon =
                    div().font(settings.font()).text_size(px(9.0)).text_color(dim_color(ui)).child(icon);
                button(("colours", index), label, ui)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(icon)
                    .aria_label("Customise the colours of the theme")
                    .aria_expanded(self.colors_open)
                    .on_click(cx.listener(|tab, _: &ClickEvent, _, cx| tab.toggle_colors(cx)))
                    .into_any_element()
            }
            Control::Font => button(("font", index), config.font.family.clone(), ui)
                .font_family(config.font.family.clone())
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(SettingsEvent::PickFont)))
                .into_any_element(),
            Control::Shell => frame(ui)
                .relative()
                .w(px(230.0))
                .px(px(9.0))
                // Which shell it is if none is set.
                .when(self.fields[&index].read(cx).text().is_empty(), |frame| {
                    let shell = rain_term::shell::default_shell().display().to_string();
                    frame.child(div().absolute().left(px(9.0)).text_color(faint_color(ui)).child(shell))
                })
                .children(self.fields.get(&index).cloned())
                .into_any_element(),
            Control::Version => {
                let offer = cx.global::<Updates>().offer();
                let label = match offer {
                    Offer::Look => "Check now",
                    Offer::Restart => "Restart now",
                    Offer::OpenReleases => "Open the releases",
                };
                button(("version", index), label, ui)
                    .on_click(move |_, _, cx| match offer {
                        Offer::Look => update::look_now(cx),
                        Offer::Restart => update::restart(cx),
                        Offer::OpenReleases => cx.open_url(update::RELEASES),
                    })
                    .into_any_element()
            }
            Control::File => button(("file", index), "Open the settings file", ui)
                .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenSettingsFile), cx))
                .into_any_element(),
        }
    }

    /// The theme, or one for light and one for dark mode.
    fn render_themes(&self, ui: Interface, cx: &mut Context<Self>) -> Div {
        let config = &cx.global::<Settings>().config;
        let follows = config.follows_system();
        let pick = |dark: bool, icon: &str| {
            button(if dark { "dark" } else { "light" }, format!("{icon}{}", config.theme_name(dark)), ui)
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(SettingsEvent::PickTheme { dark });
                }))
        };
        let buttons = div().flex().flex_wrap().justify_end().gap(px(6.0));
        let buttons = if follows {
            buttons.child(pick(false, "☀ ")).child(pick(true, "☾ "))
        } else {
            buttons.child(pick(settings::system_is_dark(cx), ""))
        };
        let label = "Follow light and dark mode";
        div().flex().flex_col().items_end().gap(px(9.0)).py(px(4.0)).child(buttons).child(
            div()
                .flex()
                .items_center()
                .gap(px(9.0))
                .text_size(px(11.5))
                .text_color(dim_color(ui))
                .child(label)
                .child(
                    switch("follow", follows, label, ui)
                        .on_click(cx.listener(move |tab, _, _, cx| tab.follow_system(!follows, cx))),
                ),
        )
    }

    /// Every part of the theme by name. A press opens the picker below it.
    fn render_parts(&self, ui: Interface, cx: &mut Context<Self>) -> Div {
        let note = |text: &'static str| {
            div()
                .px(px(10.0))
                .pt(px(12.0))
                .pb(px(4.0))
                .text_size(px(11.5))
                .text_color(dim_color(ui))
                .child(text)
        };
        let picking = |parts: &[Part], cx: &mut Context<Self>| {
            let picking = self.picking.as_ref().filter(|picking| parts.contains(&picking.part));
            picking.map(|picking| self.render_picking(picking, ui, cx))
        };
        let mut list = div().w_full().flex().flex_col().pb(px(4.0));
        for part in Part::MAIN {
            list = list.child(self.render_part(part, ui, cx)).children(picking(&[part], cx));
        }
        list = list.child(note("Programs such as ls and git choose from these"));
        // Each next to its bright version.
        for index in 0..8 {
            let pair = [Part::Ansi(index), Part::Ansi(index + 8)];
            let cells = pair.map(|part| self.render_part(part, ui, cx).flex_1().min_w_0());
            list = list.child(div().flex().gap(px(6.0)).children(cells)).children(picking(&pair, cx));
        }
        list
    }

    fn render_part(&self, part: Part, ui: Interface, cx: &mut Context<Self>) -> Stateful<Div> {
        let settings = cx.global::<Settings>();
        let color = hsla(settings.theme.part(part));
        let changed = settings.changed_colors().contains(&part);
        let open = self.picking.as_ref().is_some_and(|picking| picking.part == part);
        let name = SharedString::from(part.name());
        let label = part.label();
        div()
            .id(name.clone())
            .tab_index(0)
            .role(Role::Button)
            .aria_label(format!("Change the colour of {label}"))
            .aria_expanded(open)
            .h(px(34.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .when(open, |row| row.bg(hsla(ui.text).opacity(0.07)))
            .hover(|row| row.bg(hsla(ui.text).opacity(0.07)))
            .focus_visible(|row| row.border_color(hsla(ui.accent)))
            .on_click(cx.listener(move |tab, _: &ClickEvent, _, cx| tab.pick(part, cx)))
            .child(div().flex_none().child(label.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(dim_color(ui))
                    .child(part.purpose()),
            )
            .when(changed, |row| {
                let id = SharedString::from(format!("reset {name}"));
                row.child(reset(id, format!("Reset {label}"), ui).on_click(move |_: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    settings::change_color(cx, part, None);
                }))
            })
            .child(
                div()
                    .flex_none()
                    .w(px(34.0))
                    .h(px(18.0))
                    .rounded(px(5.0))
                    .bg(color)
                    .border_1()
                    .border_color(hsla(ui.text).opacity(0.25)),
            )
    }

    fn render_picking(&self, picking: &Picking, ui: Interface, cx: &mut Context<Self>) -> Div {
        let field = picking.picker.read(cx).field.clone();
        let code = div()
            .px(px(3.0))
            .flex()
            .items_center()
            .justify_between()
            .text_color(dim_color(ui))
            .child("Code")
            .child(frame(ui).w(px(84.0)).px(px(9.0)).text_color(hsla(ui.text)).child(field));
        let picker = div().max_w_full().px(px(7.0)).pt(px(4.0)).pb(px(10.0)).flex().flex_col().gap(px(7.0));
        // As wide as the picker, which sits under the colours on the right.
        div().w_full().flex().justify_end().child(picker.child(picking.picker.clone()).child(code))
    }

    fn render_slider(
        &self,
        index: usize,
        label: &'static str,
        value: f32,
        range: (f32, f32),
        ui: Interface,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const KNOB: f32 = 16.0;
        let share = ((value - range.0) / (range.1 - range.0)).clamp(0.0, 1.0);
        let tab = cx.entity();
        let value_at = move |bounds: Bounds<Pixels>, x: Pixels| {
            let along = (x - bounds.left() - px(KNOB / 2.0)) / (bounds.size.width - px(KNOB));
            range.0 + along.clamp(0.0, 1.0) * (range.1 - range.0)
        };
        let track = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                let middle = bounds.center().y;
                let bar =
                    Bounds::new(point(bounds.left(), middle - px(2.0)), size(bounds.size.width, px(4.0)));
                let knob = bounds.left() + (bounds.size.width - px(KNOB)) * share;
                let done = Bounds::new(bar.origin, size(knob + px(KNOB / 2.0) - bounds.left(), px(4.0)));
                window.paint_quad(fill(bar, hsla(ui.text).opacity(0.18)).corner_radii(px(2.0)));
                window.paint_quad(fill(done, hsla(ui.accent)).corner_radii(px(2.0)));
                let knob = Bounds::new(point(knob, middle - px(KNOB / 2.0)), size(px(KNOB), px(KNOB)));
                window.paint_quad(fill(knob, hsla(ui.text)).corner_radii(px(KNOB / 2.0)));

                // The window hears about moves outside the slider too.
                let (down, moved, up) = (tab.clone(), tab.clone(), tab);
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase.bubble() && event.button == MouseButton::Left && hitbox.is_hovered(window) {
                        down.update(cx, |tab, cx| {
                            tab.dragged = Some(index);
                            tab.slide(index, value_at(bounds, event.position.x), cx);
                        });
                    }
                });
                // Always listening, because a quick tap can be over before the
                // slider is drawn again.
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase.capture() && moved.read(cx).dragged == Some(index) {
                        moved.update(cx, |tab, cx| tab.slide(index, value_at(bounds, event.position.x), cx));
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && up.read(cx).dragged == Some(index) {
                        up.update(cx, |tab, cx| {
                            tab.dragged = None;
                            tab.save_slider(index, cx);
                        });
                    }
                });
            },
        );
        let percent = format!("{:.0}%", value * 100.0);
        let slider = div()
            .id(("slider", index))
            .tab_index(0)
            .role(Role::Slider)
            .aria_label(label)
            .aria_value(percent.clone())
            .w(px(190.0))
            .h(px(24.0))
            .px(px(4.0))
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded(px(8.0))
            .cursor(CursorStyle::PointingHand)
            .focus_visible(|slider| slider.border_color(hsla(ui.accent)))
            .on_key_down(cx.listener(move |tab, event: &KeyDownEvent, _, cx| {
                let by = match event.keystroke.key.as_str() {
                    "left" | "down" => -0.05,
                    "right" | "up" => 0.05,
                    _ => return,
                };
                tab.slide(index, value + by, cx);
                tab.save_slider(index, cx);
            }))
            .child(track.size_full());
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(slider)
            .child(div().w(px(36.0)).text_right().child(percent))
            .into_any_element()
    }

    fn render_line(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let ui = cx.global::<Settings>().ui;
        let line = div().w_full().max_w(px(WIDTH)).mx_auto().flex_none();
        let setting = match &LINES[index] {
            Line::Heading(text) => {
                return line
                    .px(px(14.0))
                    .pt(px(if index == 0 { 6.0 } else { 24.0 }))
                    .pb(px(8.0))
                    .text_size(px(12.0))
                    .text_color(dim_color(ui))
                    .child(*text)
                    .into_any_element();
            }
            Line::Setting(setting) => setting,
        };
        let is_heading = |index: usize| matches!(LINES.get(index), None | Some(Line::Heading(_)));
        let (first, last) = (is_heading(index - 1), is_heading(index + 1));
        let settings = cx.global::<Settings>();
        let changed = is_changed(setting, &settings.config, &settings.theme.name);
        let (hint, wrong) = self.hint(index, setting, cx);
        let edge = hsla(ui.text).opacity(0.08);
        let reset = reset(("reset", index), format!("Reset {}", setting.label), ui)
            .on_click(cx.listener(move |tab, _: &ClickEvent, _, cx| tab.reset(index, cx)));
        let row = div()
            .w_full()
            .min_h(px(46.0))
            .px(px(14.0))
            .py(px(7.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(div().flex_1().min_w(px(90.0)).flex().flex_col().gap(px(2.0)).child(setting.label).when(
                !hint.is_empty(),
                |text| {
                    let color = if wrong { hsla(ui.error) } else { dim_color(ui) };
                    text.child(div().text_size(px(11.5)).text_color(color).child(hint))
                },
            ))
            .when(changed, |line| line.child(reset))
            .child(self.render_control(index, setting, cx));
        let parts = (matches!(setting.control, Control::Colors) && self.colors_open)
            .then(|| self.render_parts(ui, cx).px(px(4.0)));
        line.track_focus(&self.lines[index])
            .bg(hsla(ui.text).opacity(0.035))
            .border_color(edge)
            .border_x_1()
            .border_b_1()
            .when(first, |line| line.border_t_1().rounded_t(px(11.0)))
            .when(last, |line| line.rounded_b(px(11.0)))
            .child(row)
            .children(parts)
            .into_any_element()
    }

    /// The text under a setting's name, and whether it is about a mistake.
    fn hint(&self, index: usize, setting: &Setting, cx: &App) -> (SharedString, bool) {
        let settings = cx.global::<Settings>();
        let see_through = matches!(setting.keys, ["window", "opacity" | "blur" | "glass"]);
        if see_through && settings.is_solid() {
            return ("Off while macOS is set to reduce transparency".into(), false);
        }
        if setting.keys == ["window", "glass"] && !glass::is_available() {
            return ("Needs macOS 26 or later".into(), false);
        }
        if matches!(setting.control, Control::Version) {
            let (text, wrong) = cx.global::<Updates>().explain(settings.config.updates.automatic);
            return (text.into(), wrong);
        }
        if matches!(setting.control, Control::Colors) {
            let theme = &settings.theme.name;
            return match settings.changed_colors().len() {
                0 => (format!("Make {theme} your own").into(), false),
                count => (format!("You changed {count} in {theme}").into(), false),
            };
        }
        let needs_bar = matches!(setting.keys, ["input", "style" | "highlight"]);
        if needs_bar && settings.config.input.mode == InputMode::Standard {
            return ("Only with the input bar".into(), false);
        }
        if matches!(setting.control, Control::Shell)
            && let Some(problem) = shell_problem(self.fields[&index].read(cx).text().trim())
        {
            return (problem.into(), true);
        }
        (setting.hint.into(), false)
    }

    /// A few lines of terminal that show the theme, font and cursor.
    fn render_sample(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tab = cx.entity();
        let measure =
            canvas(move |bounds, _, cx| tab.update(cx, |tab, _| tab.sample = Some(bounds)), |_, (), _, _| {});
        let settings = cx.global::<Settings>();
        let (ui, theme) = (settings.ui, &settings.theme);
        let metrics = Metrics::new(window, cx);
        let shape = settings.config.terminal.cursor;
        let cursor_color = hsla(theme.cursor);
        let ansi = |index: usize| hsla(theme.ansi[index]);
        let word = |text: &'static str, color| div().text_color(color).child(text);
        let line = |words: Vec<Div>| {
            div().h(metrics.line).flex().flex_none().items_center().whitespace_nowrap().children(words)
        };
        let text = hsla(theme.foreground);
        let input_settings = &settings.config.input;
        let standard = input_settings.mode == InputMode::Standard;
        let prompt = || if standard { word("~ % ", text) } else { word("❯ ", hsla(ui.accent)) };
        let typed = |color| if standard || !input_settings.highlight { text } else { hsla(color) };
        let cell = metrics.cell;
        let cursor = {
            let metrics = metrics.clone();
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    input::paint_cursor(shape, bounds.origin, &metrics, 1, cursor_color, window);
                },
            )
        };
        let typing = line(vec![
            prompt(),
            word("git ", typed(ui.command)),
            word("commit ", text),
            word("-m ", typed(ui.option)),
            word("\"It rains\"", typed(ui.quoted)),
        ])
        .child(cursor.w(cell).h(metrics.line));
        let typing = match (standard, input_settings.style) {
            (true, _) => typing,
            (_, InputStyle::Bubble) => div()
                .mx(px(-9.0))
                .mt(px(6.0))
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(9.0))
                .border_1()
                .border_color(hsla(ui.text).opacity(0.12))
                .bg(hsla(ui.text).opacity(0.05))
                .child(typing),
            (_, InputStyle::Separator) => div()
                .mx(px(-16.0))
                .mt(px(6.0))
                .px(px(16.0))
                .pt(px(6.0))
                .border_t_1()
                .border_color(hsla(ui.border))
                .child(typing),
        };
        let colors =
            theme.ansi.iter().map(|color| div().flex_1().h(px(5.0)).rounded(px(2.0)).bg(hsla(*color)));
        div()
            .w_full()
            .max_w(px(WIDTH))
            .mx_auto()
            .rounded(px(11.0))
            .border_1()
            .border_color(hsla(ui.text).opacity(0.12))
            .relative()
            .child(measure.absolute().size_full())
            .child(
                div()
                    .px(px(16.0))
                    .my(px(11.0))
                    .max_h(px(146.0))
                    .overflow_hidden()
                    .font(metrics.font.clone())
                    .text_size(metrics.font_size)
                    .child(line(vec![
                        prompt(),
                        word("ls ", typed(ui.command)),
                        word("-a ", typed(ui.option)),
                        word("~/weather", text),
                    ]))
                    .child(line(vec![
                        word("clouds/  ", ansi(4)),
                        word("forecast.sh  ", ansi(2)),
                        word("storm.log  ", ansi(1)),
                        word("today.md  ", text),
                        word("rain.png", ansi(5)),
                    ]))
                    .child(line(vec![
                        word("if ", ansi(5)),
                        word("clouds >= 3 && wind != 0 ", text),
                        word("=> ", ansi(6)),
                        word("\"rain\"  ", ansi(3)),
                        word("0O 1lI", ansi(8)),
                    ]))
                    .child(typing),
            )
            .child(div().flex().gap(px(3.0)).px(px(16.0)).pb(px(11.0)).children(colors))
    }
}

/// Whether a setting differs from its default, or a colour from `theme`'s own.
fn is_changed(setting: &Setting, config: &Config, theme: &str) -> bool {
    let default = Config::default();
    match &setting.control {
        Control::Toggle { get, .. } => get(config) != get(&default),
        Control::Number { get, .. } | Control::Slider { get, .. } => get(config) != get(&default),
        Control::Choice { get, .. } => get(config) != get(&default),
        Control::Theme => config.theme != default.theme,
        Control::Colors => config.changes_to(theme).is_some_and(|(_, changes)| !changes.is_empty()),
        Control::Font => config.font.family != default.font.family,
        Control::Shell => config.terminal.shell.is_some(),
        Control::Version | Control::File => false,
    }
}

/// A number as the settings file has it: with a decimal point only for the
/// settings that can have one.
fn number_value(keys: &[&str], value: f32) -> Value {
    if matches!(keys, ["font", _] | ["window", "padding"]) {
        config::decimal(value)
    } else {
        (value.round() as i64).into()
    }
}

fn number_text(value: f32) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Why a shell can't be used. An empty path stands for the login shell.
fn shell_problem(path: &str) -> Option<&'static str> {
    use std::os::unix::fs::PermissionsExt;
    if path.is_empty() {
        return None;
    }
    if !path.starts_with('/') {
        return Some("Type the whole path, such as /bin/zsh");
    }
    match Path::new(path).metadata() {
        Ok(meta) if meta.is_file() && meta.permissions().mode() & 0o111 != 0 => None,
        Ok(_) => Some("This is not a program"),
        Err(_) => Some("There is nothing at this path"),
    }
}

/// The outline around a field or a group of buttons.
fn frame(ui: Interface) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(7.0))
        .border_1()
        .border_color(hsla(ui.text).opacity(0.14))
        .bg(hsla(ui.text).opacity(0.04))
}

/// Goes back to what a setting was at first.
fn reset(id: impl Into<gpui::ElementId>, label: String, ui: Interface) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex_none()
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(6.0))
        .text_size(px(11.5))
        .text_color(faint_color(ui))
        .hover(|button| button.text_color(hsla(ui.text)).bg(hsla(ui.text).opacity(0.08)))
        .child("Reset")
}

fn button(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, ui: Interface) -> Stateful<Div> {
    let label = label.into();
    frame(ui)
        .id(id)
        .tab_index(0)
        .role(Role::Button)
        .aria_label(label.clone())
        .max_w(px(260.0))
        .h(px(26.0))
        .px(px(11.0))
        .hover(|button| button.bg(hsla(ui.text).opacity(0.1)))
        .focus_visible(|button| button.border_color(hsla(ui.accent)))
        .child(div().truncate().child(label))
}

fn switch(id: impl Into<gpui::ElementId>, on: bool, label: &'static str, ui: Interface) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .role(Role::Switch)
        .aria_label(label)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .flex_none()
        .w(px(38.0))
        .h(px(22.0))
        .p(px(2.0))
        .flex()
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|switch| switch.border_color(hsla(ui.text)))
        .bg(if on { hsla(ui.accent) } else { hsla(ui.text).opacity(0.2) })
        .when(on, |switch| switch.justify_end())
        .child(div().size(px(16.0)).rounded_full().bg(if on { hsla(ui.raised) } else { hsla(ui.text) }))
}

impl Render for SettingsTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_fields(window, cx);
        let ui = cx.global::<Settings>().ui;
        let lines: Vec<AnyElement> = (0..LINES.len()).map(|index| self.render_line(index, cx)).collect();
        self.sample = None;
        let roomy = window.viewport_size().height > px(ROOM_FOR_SAMPLE);
        div()
            .size_full()
            .flex()
            .flex_col()
            .key_context("Settings")
            .track_focus(&self.focus)
            .text_size(px(13.0))
            .text_color(hsla(ui.text))
            .on_action(cx.listener(|tab, _: &NextControl, window, cx| tab.move_focus(true, window, cx)))
            .on_action(cx.listener(|tab, _: &PreviousControl, window, cx| tab.move_focus(false, window, cx)))
            .on_action(cx.listener(|tab, _: &LeaveField, window, cx| {
                window.focus(&tab.focus, cx);
                cx.notify();
            }))
            .when(roomy, |tab| {
                let sample = self.render_sample(window, cx);
                tab.child(div().flex_none().px(px(20.0)).pt(px(8.0)).pb(px(10.0)).child(sample))
            })
            .child(
                div()
                    .id("settings")
                    .flex_1()
                    .min_h_0()
                    .px(px(20.0))
                    .pb(px(24.0))
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(lines),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> impl Iterator<Item = &'static Setting> {
        (0..LINES.len()).filter_map(SettingsTab::setting)
    }

    /// What a control saves must be what it shows.
    #[test]
    fn saved_settings_read_back_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut config = Config::default();
        for setting in settings() {
            let save = |value| config::save(&path, setting.keys, value).unwrap();
            match &setting.control {
                Control::Toggle { get, set } => {
                    let on = !get(&config);
                    set(&mut config, on);
                    save(on.into());
                }
                Control::Number { set, range, .. } => {
                    for value in [range.0, range.1] {
                        set(&mut config, value);
                        save(number_value(setting.keys, value));
                        assert_eq!(Config::load(&path).unwrap(), config, "{:?}", setting.keys);
                    }
                }
                Control::Slider { set, .. } => {
                    set(&mut config, 0.37);
                    save(config::decimal(0.37));
                }
                Control::Choice { set, options, .. } => {
                    for (choice, (name, _)) in options.iter().enumerate() {
                        set(&mut config, choice);
                        save((*name).into());
                        assert_eq!(Config::load(&path).unwrap(), config, "{:?}", setting.keys);
                    }
                }
                Control::Theme
                | Control::Colors
                | Control::Font
                | Control::Shell
                | Control::Version
                | Control::File => {
                    continue;
                }
            }
            assert_eq!(Config::load(&path).unwrap(), config, "{:?}", setting.keys);
            assert!(is_changed(setting, &config, ""), "{:?}", setting.keys);
        }
    }

    #[test]
    fn every_setting_in_the_file_is_in_the_tab() {
        let mut section = "";
        for line in config::TEMPLATE.lines() {
            if let Some(name) = line.strip_prefix('[') {
                section = name.trim_end_matches(']');
            }
            let Some((name, _)) = line.trim_start_matches("# ").split_once(" = ") else { continue };
            let is_name = name.chars().all(|c| c.is_ascii_lowercase() || c == '_');
            // The number of lines is limited too, and one limit is enough here.
            if is_name && name != "max_blocks" && !matches!(section, "" | "env" | "keys") {
                assert!(settings().any(|s| s.keys == [section, name]), "{section}.{name} is missing");
            }
        }
    }

    #[test]
    fn numbers_look_right() {
        assert_eq!(number_text(13.0), "13");
        assert_eq!(number_text(1.35), "1.35");
        assert_eq!(number_text(10_000.0), "10000");
    }

    #[test]
    fn shells_are_checked() {
        assert_eq!(shell_problem(""), None);
        assert_eq!(shell_problem("/bin/zsh"), None);
        assert!(shell_problem("zsh").is_some());
        assert!(shell_problem("/bin").is_some());
        assert!(shell_problem("/bin/no-such-shell").is_some());
    }
}
