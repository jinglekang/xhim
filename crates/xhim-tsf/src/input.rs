use windows::Win32::UI::Input::KeyboardAndMouse::*;
pub use xhim_ipc::Key;
#[cfg(test)]
mod tests;
#[derive(Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub other: bool,
    pub caps: bool,
}

impl Modifiers {
    pub fn current() -> Self {
        let down = |v: VIRTUAL_KEY| unsafe { GetKeyState(v.0.into()) < 0 };
        Self {
            shift: down(VK_SHIFT),
            ctrl: down(VK_CONTROL),
            other: down(VK_MENU) || down(VK_LWIN) || down(VK_RWIN),
            caps: unsafe { GetKeyState(VK_CAPITAL.0.into()) & 1 != 0 },
        }
    }
}

pub fn shift(vk: usize) -> bool {
    matches!(VIRTUAL_KEY(vk as u16), VK_SHIFT | VK_LSHIFT | VK_RSHIFT)
}

// Testing a key must never mutate the composition. An active composition
// reserves one number key per slot, or none while F3 is enabled.
pub fn translate(vk: usize, m: Modifiers, enabled: bool, active: Option<usize>) -> Option<Key> {
    use Key::*;
    if m.other || vk > 255 {
        return None;
    }
    let key = VIRTUAL_KEY(vk as u16);
    if m.ctrl {
        return (key == VK_SPACE && !m.shift).then_some(Toggle);
    }
    if !enabled || (m.caps && active.is_none()) {
        return None;
    }
    if (0x41..=0x5a).contains(&vk) {
        let ch = vk as u8 as char;
        return Some(Type(if m.shift ^ m.caps {
            ch
        } else {
            ch.to_ascii_lowercase()
        }));
    }
    let symbol = match key {
        VK_OEM_COMMA => Some(if m.shift { '<' } else { ',' }),
        VK_OEM_PERIOD => Some(if m.shift { '>' } else { '.' }),
        VK_OEM_2 => Some(if m.shift { '?' } else { '/' }),
        VK_OEM_4 => Some(if m.shift { '{' } else { '[' }),
        VK_OEM_6 => Some(if m.shift { '}' } else { ']' }),
        VK_OEM_5 => Some(if m.shift { '|' } else { '\\' }),
        VK_OEM_7 => Some(if m.shift { '"' } else { '\'' }),
        VK_OEM_1 => Some(if m.shift { ':' } else { ';' }),
        VK_OEM_MINUS if m.shift => Some('_'),
        VK_OEM_PLUS if m.shift => Some('+'),
        _ if (0x30..=0x39).contains(&vk) && m.shift => Some(b")!@#$%^&*("[vk - 0x30] as char),
        _ => None,
    };
    if let Some(ch) = symbol {
        return if active.is_some() {
            Some(Type(ch))
        } else {
            (!matches!(
                ch,
                '/' | '{' | '}' | '|' | '+' | '@' | '#' | '%' | '&' | '*'
            ))
            .then_some(Punctuation(ch))
        };
    }
    let slots = active?;
    Some(match key {
        VK_ESCAPE => Cancel,
        VK_RETURN => Literal,
        VK_SPACE => Confirm,
        VK_UP | VK_DOWN if !m.shift => Step(key == VK_DOWN),
        VK_BACK => Erase(true),
        VK_DELETE => Erase(false),
        VK_LEFT => Move(xhim_ipc::Direction::Left, m.shift),
        VK_RIGHT => Move(xhim_ipc::Direction::Right, m.shift),
        VK_HOME => Move(xhim_ipc::Direction::Home, m.shift),
        VK_END => Move(xhim_ipc::Direction::End, m.shift),
        VK_F2 => Lock(m.shift),
        VK_F3 if !m.shift => Digits,
        VK_PRIOR | VK_OEM_MINUS if !m.shift => Page(false),
        VK_NEXT | VK_OEM_PLUS if !m.shift => Page(true),
        VK_DECIMAL => Type('.'),
        _ if (0x30..=0x39).contains(&vk) => {
            let digit = vk as u8 as char;
            xhim_ipc::selection_index(digit, slots).map_or(Type(digit), Pick)
        }
        _ if (0x60..=0x69).contains(&vk) => Type((b'0' + (vk - 0x60) as u8) as char),
        _ => return None,
    })
}
