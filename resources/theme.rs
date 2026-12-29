use cpui::{Color, Theme};

pub const RED: Color = Color::hex(0xab372d);
pub const SOFT: Color = Color::hex(0xf7f8fa);
pub const LINE: Color = Color::hex(0xe1e4e8);
pub const MUTED: Color = Color::hex(0x596575);
pub const INK: Color = Color::hex(0x1b2636);
pub const GREEN: Color = Color::hex(0x137453);

pub fn theme() -> Theme {
    Theme {
        foreground: INK,
        muted_foreground: MUTED,
        muted: Color::hex(0xeff1f4),
        border: LINE,
        border_strong: Color::hex(0xc5cbd4),
        success: GREEN,
        ring: RED.alpha(0.27),
        ..Theme::light().with_accent(RED).with_radius(6)
    }
}
