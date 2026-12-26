pub struct Theme {
    pub background: u32,
    pub foreground: u32,
    pub cursor: u32,
    pub cursor_text: u32,
    pub palette: [u32; 16],
    pub font_family: &'static str,
    pub font_size: f32,
    pub line_height: f32,
}

impl Theme {
    pub const fn gruvbox_dark_medium() -> Self {
        Self {
            background: 0x282828,
            foreground: 0xd5c4a1,
            cursor: 0xd5c4a1,
            cursor_text: 0x282828,
            palette: [
                0x282828, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xd5c4a1,
                0x504945, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xfbf1c7,
            ],
            font_family: "JetBrainsMono Nerd Font Mono",
            font_size: 12.0,
            line_height: 16.0,
        }
    }

    pub fn indexed(&self, index: u8) -> u32 {
        match index {
            0..=15 => self.palette[usize::from(index)],
            16..=231 => {
                let value = index - 16;
                let r = value / 36;
                let g = (value % 36) / 6;
                let b = value % 6;
                let component = |c: u8| if c == 0 { 0 } else { 55 + c * 40 };
                u32::from(component(r)) << 16
                    | u32::from(component(g)) << 8
                    | u32::from(component(b))
            }
            _ => {
                let level = 8 + (index - 232) * 10;
                u32::from(level) << 16 | u32::from(level) << 8 | u32::from(level)
            }
        }
    }

    pub fn color(&self, color: vt100::Color, default: u32) -> u32 {
        match color {
            vt100::Color::Default => default,
            vt100::Color::Idx(index) => self.indexed(index),
            vt100::Color::Rgb(r, g, b) => u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b),
        }
    }
}
