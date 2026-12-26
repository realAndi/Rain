//! Turns key and mouse input into the bytes a program expects, following the
//! modes that program has set.

use anyhow::Result;
use libghostty_vt::{key, mode::Mode, mouse};

use crate::screen::Screen;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyInput {
    /// Name of the key without modifiers: `a`, `enter`, `f5`, `up`.
    pub key: String,
    /// Text the key would type, with the keyboard layout applied.
    pub text: Option<String>,
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub command: bool,
    pub repeat: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MouseInput {
    pub action: MouseAction,
    pub button: Option<MouseButton>,
    /// Position in device pixels from the grid's top left corner.
    pub x: f32,
    pub y: f32,
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
}

pub struct Keyboard {
    keys: key::Encoder<'static>,
    event: key::Event<'static>,
    mouse: mouse::Encoder<'static>,
    mouse_event: mouse::Event<'static>,
    pub option_as_alt: bool,
}

/// Maps a key name to Ghostty's key and its character without Shift.
fn lookup(name: &str) -> (key::Key, Option<char>) {
    use key::Key;
    let mut chars = name.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        let lower = ch.to_ascii_lowercase();
        let key = match lower {
            'a'..='z' => Key::try_from(Key::A as i32 + (lower as i32 - 'a' as i32)).ok(),
            '0'..='9' => Key::try_from(Key::Digit0 as i32 + (lower as i32 - '0' as i32)).ok(),
            '`' => Some(Key::Backquote),
            '\\' => Some(Key::Backslash),
            '[' => Some(Key::BracketLeft),
            ']' => Some(Key::BracketRight),
            ',' => Some(Key::Comma),
            '=' => Some(Key::Equal),
            '-' => Some(Key::Minus),
            '.' => Some(Key::Period),
            '\'' => Some(Key::Quote),
            ';' => Some(Key::Semicolon),
            '/' => Some(Key::Slash),
            ' ' => Some(Key::Space),
            _ => None,
        };
        return (key.unwrap_or(Key::Unidentified), Some(lower));
    }
    let key = match name {
        "enter" => Key::Enter,
        "tab" => Key::Tab,
        "space" => return (Key::Space, Some(' ')),
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "escape" => Key::Escape,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "insert" => Key::Insert,
        _ => name
            .strip_prefix('f')
            .and_then(|n| n.parse::<i32>().ok())
            .filter(|n| (1..=24).contains(n))
            .and_then(|n| Key::try_from(Key::F1 as i32 + n - 1).ok())
            .unwrap_or(Key::Unidentified),
    };
    (key, None)
}

impl Keyboard {
    pub fn new() -> Result<Self> {
        Ok(Self {
            keys: key::Encoder::new()?,
            event: key::Event::new()?,
            mouse: mouse::Encoder::new()?,
            mouse_event: mouse::Event::new()?,
            option_as_alt: true,
        })
    }

    pub fn encode(&mut self, screen: &Screen, input: &KeyInput) -> Result<Vec<u8>> {
        let (key, unshifted) = lookup(&input.key);
        let mut mods = key::Mods::empty();
        mods.set(key::Mods::SHIFT, input.shift);
        mods.set(key::Mods::CTRL, input.control);
        mods.set(key::Mods::ALT, input.alt);
        mods.set(key::Mods::SUPER, input.command);

        // With Option as Alt, Option-F means Alt-F rather than "ƒ".
        let text = if input.alt && self.option_as_alt {
            unshifted.map(|ch| if input.shift { ch.to_ascii_uppercase() } else { ch }.to_string())
        } else if input.control {
            // The platform reports no text for Ctrl-C, but the encoder derives
            // the control code from it.
            input.text.clone().or_else(|| unshifted.map(String::from))
        } else {
            input.text.clone()
        };
        let text = text.filter(|text| !text.chars().any(char::is_control));
        // Shift that only picked the character isn't a modifier of its own.
        let shifted = input.shift
            && text
                .as_ref()
                .is_some_and(|text| unshifted.is_some_and(|ch| !text.starts_with(ch)) && !input.control);
        let consumed = if shifted { key::Mods::SHIFT } else { key::Mods::empty() };

        let Some(terminal) = screen.terminal() else { return Ok(Vec::new()) };
        self.keys.set_options_from_terminal(terminal).set_macos_option_as_alt(if self.option_as_alt {
            key::OptionAsAlt::True
        } else {
            key::OptionAsAlt::False
        });
        self.event
            .set_action(if input.repeat { key::Action::Repeat } else { key::Action::Press })
            .set_key(key)
            .set_mods(mods)
            .set_consumed_mods(consumed)
            .set_composing(false)
            .set_utf8(text)
            .set_unshifted_codepoint(unshifted.unwrap_or('\0'));
        let mut out = Vec::new();
        self.keys.encode_to_vec(&self.event, &mut out)?;
        Ok(out)
    }

    /// Encodes a mouse event. Empty if the program doesn't want it.
    pub fn encode_mouse(&mut self, screen: &Screen, input: &MouseInput) -> Result<Vec<u8>> {
        let size = screen.size();
        let mut mods = key::Mods::empty();
        mods.set(key::Mods::SHIFT, input.shift);
        mods.set(key::Mods::CTRL, input.control);
        mods.set(key::Mods::ALT, input.alt);
        let button = input.button.map(|button| match button {
            MouseButton::Left => mouse::Button::Left,
            MouseButton::Middle => mouse::Button::Middle,
            MouseButton::Right => mouse::Button::Right,
            MouseButton::WheelUp => mouse::Button::Four,
            MouseButton::WheelDown => mouse::Button::Five,
        });
        let Some(terminal) = screen.terminal() else { return Ok(Vec::new()) };
        self.mouse
            .set_options_from_terminal(terminal)
            .set_any_button_pressed(input.action == MouseAction::Move && button.is_some())
            .set_track_last_cell(true)
            .set_size(mouse::EncoderSize {
                screen_width: u32::from(size.cols) * size.cell_width,
                screen_height: u32::from(size.rows) * size.cell_height,
                cell_width: size.cell_width.max(1),
                cell_height: size.cell_height.max(1),
                ..Default::default()
            })?;
        self.mouse_event
            .set_action(match input.action {
                MouseAction::Press => mouse::Action::Press,
                MouseAction::Release => mouse::Action::Release,
                MouseAction::Move => mouse::Action::Motion,
            })
            .set_button(button)
            .set_mods(mods)
            .set_position(mouse::Position { x: input.x, y: input.y });
        let mut out = Vec::new();
        self.mouse.encode_to_vec(&self.mouse_event, &mut out)?;
        Ok(out)
    }

    /// What the wheel sends to a full-screen program without mouse support,
    /// so `less` and `man` scroll.
    pub fn encode_scroll(&mut self, screen: &Screen, lines: i32) -> Result<Vec<u8>> {
        if !screen.is_alternate() || !screen.mode(Mode::ALT_SCROLL) {
            return Ok(Vec::new());
        }
        let key = if lines < 0 { "up" } else { "down" };
        let input = KeyInput { key: key.into(), ..Default::default() };
        Ok(self.encode(screen, &input)?.repeat(lines.unsigned_abs() as usize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::tests::{SIZE, colors};

    fn encode(setup: &[u8], input: KeyInput) -> String {
        let mut screen = Screen::new(SIZE, &colors(), 0).unwrap();
        screen.write(setup);
        let bytes = Keyboard::new().unwrap().encode(&screen, &input).unwrap();
        bytes.escape_ascii().to_string()
    }

    fn key(name: &str) -> KeyInput {
        let text = (name.chars().count() == 1).then(|| name.to_owned());
        KeyInput { key: name.into(), text, ..Default::default() }
    }

    #[test]
    fn plain_and_control_keys() {
        assert_eq!(encode(b"", key("a")), "a");
        assert_eq!(encode(b"", KeyInput { control: true, ..key("c") }), "\\x03");
        assert_eq!(encode(b"", KeyInput { control: true, text: None, ..key("d") }), "\\x04");
        assert_eq!(encode(b"", key("enter")), "\\r");
        assert_eq!(encode(b"", key("tab")), "\\t");
        assert_eq!(encode(b"", KeyInput { shift: true, ..key("tab") }), "\\x1b[Z");
        assert_eq!(encode(b"", key("backspace")), "\\x7f");
        assert_eq!(encode(b"", key("f5")), "\\x1b[15~");
        let upper = KeyInput { shift: true, text: Some("A".into()), ..key("a") };
        assert_eq!(encode(b"", upper), "A");
    }

    #[test]
    fn arrows_follow_application_mode() {
        assert_eq!(encode(b"", key("up")), "\\x1b[A");
        assert_eq!(encode(b"\x1b[?1h", key("up")), "\\x1bOA");
    }

    #[test]
    fn option_acts_as_alt() {
        let input = KeyInput { alt: true, text: Some("ƒ".into()), ..key("f") };
        assert_eq!(encode(b"", input), "\\x1bf");
    }

    #[test]
    fn kitty_keyboard_protocol_is_followed() {
        let input = KeyInput { control: true, ..key("c") };
        assert_eq!(encode(b"\x1b[>1u", input), "\\x1b[99;5u");
        assert_eq!(encode(b"\x1b[>1u", KeyInput { shift: true, ..key("enter") }), "\\x1b[13;2u");
    }

    #[test]
    fn mouse_is_reported_only_when_asked() {
        let mut keyboard = Keyboard::new().unwrap();
        let mut screen = Screen::new(SIZE, &colors(), 0).unwrap();
        let click = MouseInput {
            action: MouseAction::Press,
            button: Some(MouseButton::Left),
            x: 25.0,
            y: 45.0,
            shift: false,
            control: false,
            alt: false,
        };
        assert!(keyboard.encode_mouse(&screen, &click).unwrap().is_empty());
        screen.write(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(keyboard.encode_mouse(&screen, &click).unwrap(), b"\x1b[<0;3;3M");
    }

    #[test]
    fn wheel_scrolls_pagers() {
        let mut keyboard = Keyboard::new().unwrap();
        let mut screen = Screen::new(SIZE, &colors(), 0).unwrap();
        assert!(keyboard.encode_scroll(&screen, 2).unwrap().is_empty());
        screen.write(b"\x1b[?1049h");
        assert_eq!(keyboard.encode_scroll(&screen, 2).unwrap(), b"\x1b[B\x1b[B");
    }
}
