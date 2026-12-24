//! Traducción del teclado local a «keysyms» de X11, que es lo que habla VNC.
pub mod fallback;
#[cfg(windows)]
pub mod windows;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEvent {
    Key { down: bool, sym: u32 },
    /// Ctrl+Alt+Mayús+F
    ToggleFullscreen,
}

pub mod sym {
    pub const BACKSPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const ESCAPE: u32 = 0xff1b;
    pub const DELETE: u32 = 0xffff;
    pub const SHIFT_L: u32 = 0xffe1;
    pub const SHIFT_R: u32 = 0xffe2;
    pub const CTRL_L: u32 = 0xffe3;
    pub const CTRL_R: u32 = 0xffe4;
    pub const ALT_L: u32 = 0xffe9;
    pub const ALT_R: u32 = 0xffea;
    pub const SUPER_L: u32 = 0xffeb;
    pub const SUPER_R: u32 = 0xffec;
    pub const F1: u32 = 0xffbe;
}

pub fn from_char(c: char) -> u32 {
    match c as u32 {
        0x20ac => 0x20ac, // €: tiene keysym propio y es el que más servidores entienden
        n @ (0x20..=0x7e | 0xa0..=0xff) => n,
        n => 0x0100_0000 | n,
    }
}

/// Une un acento de tecla muerta con lo siguiente que se escribe: `´` + `a` =
/// `á`. Con espacio sale el acento solo; si no combinan, salen los dos.
pub fn compose(dead: char, text: &str) -> String {
    let mark = match dead {
        '`' => '\u{300}',
        '´' | '\'' => '\u{301}',
        '^' => '\u{302}',
        '~' => '\u{303}',
        '¯' => '\u{304}',
        '˘' => '\u{306}',
        '˙' => '\u{307}',
        '¨' | '"' => '\u{308}',
        '°' | '˚' => '\u{30a}',
        '˝' => '\u{30b}',
        'ˇ' => '\u{30c}',
        '¸' => '\u{327}',
        '˛' => '\u{328}',
        _ => '\0',
    };
    let mut rest = text.chars();
    let first = rest.next();
    if first == Some(' ') {
        return std::iter::once(dead).chain(rest).collect();
    }
    match first.and_then(|c| unicode_normalization::char::compose(c, mark)) {
        Some(c) => std::iter::once(c).chain(rest).collect(),
        None => std::iter::once(dead).chain(text.chars()).collect(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dead_keys() {
        for (d, t, r) in [
            ('´', "a", "á"), ('´', "E", "É"), ('¨', "u", "ü"), ('`', "o", "ò"),
            ('^', "i", "î"), ('~', "n", "ñ"), ('´', " ", "´"), ('´', "x", "´x"),
        ] {
            assert_eq!(super::compose(d, t), r);
        }
    }

    #[test]
    fn spanish_characters() {
        for (c, s) in [('a', 0x61), ('ñ', 0xf1), ('Á', 0xc1), ('¿', 0xbf), ('€', 0x20ac), ('ł', 0x1000142)] {
            assert_eq!(super::from_char(c), s);
        }
    }
}
