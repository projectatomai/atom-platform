//! US keyboard layout for USB HID usages (keyboard page 0x07).

/// (plain, shifted) for usages 0x1e..=0x38.
const ROW: [(char, char); 27] = [
    ('1', '!'),
    ('2', '@'),
    ('3', '#'),
    ('4', '$'),
    ('5', '%'),
    ('6', '^'),
    ('7', '&'),
    ('8', '*'),
    ('9', '('),
    ('0', ')'),
    ('\n', '\n'),
    ('\x1b', '\x1b'),
    ('\x08', '\x08'),
    ('\t', '\t'),
    (' ', ' '),
    ('-', '_'),
    ('=', '+'),
    ('[', '{'),
    (']', '}'),
    ('\\', '|'),
    ('#', '~'), // non-US # (ISO keyboards)
    (';', ':'),
    ('\'', '"'),
    ('`', '~'),
    (',', '<'),
    ('.', '>'),
    ('/', '?'),
];

/// The character a key produces, or None (function keys, arrows, modifiers).
pub fn char_for(usage: u8, shift: bool, caps: bool, num: bool) -> Option<char> {
    match usage {
        0x04..=0x1d => {
            let c = (b'a' + usage - 0x04) as char;
            Some(if shift != caps { c.to_ascii_uppercase() } else { c })
        }
        0x1e..=0x38 => {
            let (a, b) = ROW[(usage - 0x1e) as usize];
            Some(if shift { b } else { a })
        }
        0x4c => Some('\x7f'), // Delete
        0x54 => Some('/'),
        0x55 => Some('*'),
        0x56 => Some('-'),
        0x57 => Some('+'),
        0x58 => Some('\n'),
        0x59..=0x61 if num => Some((b'1' + usage - 0x59) as char),
        0x62 if num => Some('0'),
        0x63 if num => Some('.'),
        0x64 => Some(if shift { '|' } else { '\\' }), // ISO key next to left shift
        0x67 => Some('='),
        _ => None,
    }
}

/// A short name for keys without a character, for the log.
pub fn name(usage: u8) -> &'static str {
    match usage {
        0x28 => "Enter",
        0x29 => "Esc",
        0x2a => "Backspace",
        0x2b => "Tab",
        0x2c => "Space",
        0x39 => "CapsLock",
        0x3a..=0x45 => "F-key",
        0x46 => "PrintScreen",
        0x47 => "ScrollLock",
        0x48 => "Pause",
        0x49 => "Insert",
        0x4a => "Home",
        0x4b => "PageUp",
        0x4c => "Delete",
        0x4d => "End",
        0x4e => "PageDown",
        0x4f => "Right",
        0x50 => "Left",
        0x51 => "Down",
        0x52 => "Up",
        0x53 => "NumLock",
        0x65 => "Menu",
        0xe0 => "LCtrl",
        0xe1 => "LShift",
        0xe2 => "LAlt",
        0xe3 => "LGui",
        0xe4 => "RCtrl",
        0xe5 => "RShift",
        0xe6 => "RAlt",
        0xe7 => "RGui",
        _ => "",
    }
}
