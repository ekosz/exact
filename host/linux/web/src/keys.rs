//! A key the host heard, as WPE takes it: the DOM's `code` and `key` become
//! an XKB keycode (the evdev code plus 8) and a keysym, which WebKit reads
//! back as `KeyboardEvent.code` and `key`, and types from.

/// The XKB keycode of the physical key a DOM `code` names; 0 when unknown.
pub fn keycode(code: &str) -> u32 {
    let evdev = match code {
        "Escape" => 1,
        "Digit1" => 2,
        "Digit2" => 3,
        "Digit3" => 4,
        "Digit4" => 5,
        "Digit5" => 6,
        "Digit6" => 7,
        "Digit7" => 8,
        "Digit8" => 9,
        "Digit9" => 10,
        "Digit0" => 11,
        "Minus" => 12,
        "Equal" => 13,
        "Backspace" => 14,
        "Tab" => 15,
        "KeyQ" => 16,
        "KeyW" => 17,
        "KeyE" => 18,
        "KeyR" => 19,
        "KeyT" => 20,
        "KeyY" => 21,
        "KeyU" => 22,
        "KeyI" => 23,
        "KeyO" => 24,
        "KeyP" => 25,
        "BracketLeft" => 26,
        "BracketRight" => 27,
        "Enter" => 28,
        "ControlLeft" => 29,
        "KeyA" => 30,
        "KeyS" => 31,
        "KeyD" => 32,
        "KeyF" => 33,
        "KeyG" => 34,
        "KeyH" => 35,
        "KeyJ" => 36,
        "KeyK" => 37,
        "KeyL" => 38,
        "Semicolon" => 39,
        "Quote" => 40,
        "Backquote" => 41,
        "ShiftLeft" => 42,
        "Backslash" => 43,
        "KeyZ" => 44,
        "KeyX" => 45,
        "KeyC" => 46,
        "KeyV" => 47,
        "KeyB" => 48,
        "KeyN" => 49,
        "KeyM" => 50,
        "Comma" => 51,
        "Period" => 52,
        "Slash" => 53,
        "ShiftRight" => 54,
        "NumpadMultiply" => 55,
        "AltLeft" => 56,
        "Space" => 57,
        "CapsLock" => 58,
        "F1" => 59,
        "F2" => 60,
        "F3" => 61,
        "F4" => 62,
        "F5" => 63,
        "F6" => 64,
        "F7" => 65,
        "F8" => 66,
        "F9" => 67,
        "F10" => 68,
        "Numpad7" => 71,
        "Numpad8" => 72,
        "Numpad9" => 73,
        "NumpadSubtract" => 74,
        "Numpad4" => 75,
        "Numpad5" => 76,
        "Numpad6" => 77,
        "NumpadAdd" => 78,
        "Numpad1" => 79,
        "Numpad2" => 80,
        "Numpad3" => 81,
        "Numpad0" => 82,
        "NumpadDecimal" => 83,
        "F11" => 87,
        "F12" => 88,
        "NumpadEnter" => 96,
        "ControlRight" => 97,
        "NumpadDivide" => 98,
        "AltRight" => 100,
        "Home" => 102,
        "ArrowUp" => 103,
        "PageUp" => 104,
        "ArrowLeft" => 105,
        "ArrowRight" => 106,
        "End" => 107,
        "ArrowDown" => 108,
        "PageDown" => 109,
        "Insert" => 110,
        "Delete" => 111,
        "MetaLeft" => 125,
        "MetaRight" => 126,
        "ContextMenu" => 127,
        _ => return 0,
    };
    evdev + 8
}

/// The keysym of a key the DOM names by `code` and `key`: the keypad's own
/// (`XK_KP_Enter`, `XK_KP_0`…), which WebKit reports at `location` 3, for a
/// key of the keypad with Num Lock on; else [`keysym`]'s.
pub fn keysym_at(code: &str, key: &str) -> u32 {
    let keypad = match (code, key) {
        ("NumpadEnter", _) => 0xff8d,
        ("NumpadMultiply", "*") => 0xffaa,
        ("NumpadAdd", "+") => 0xffab,
        ("NumpadSubtract", "-") => 0xffad,
        ("NumpadDecimal", "." | ",") => 0xffae,
        ("NumpadDivide", "/") => 0xffaf,
        (code, key) => match (code.strip_prefix("Numpad"), key.as_bytes()) {
            (Some(digit), [d]) if digit.as_bytes() == [*d] && d.is_ascii_digit() => {
                0xffb0 + u32::from(d - b'0')
            }
            _ => return keysym(key),
        },
    };
    keypad
}

/// The keysym of a DOM `key`: a character's own (Latin-1 by its code point,
/// the rest as `0x01000000` plus it, as `xkb_utf32_to_keysym` gives), or a
/// named key's; 0 (`NoSymbol`) when unknown.
pub fn keysym(key: &str) -> u32 {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let c = u32::from(c);
        return match c {
            0x20..=0x7e | 0xa0..=0xff => c,
            0..=0x1f | 0x7f..=0x9f => 0,
            _ => 0x0100_0000 + c,
        };
    }
    match key {
        // A window's name for the space bar, whose DOM `key` is " ".
        "Space" => 0x20,
        "Backspace" => 0xff08,
        "Tab" => 0xff09,
        "Enter" => 0xff0d,
        "Escape" => 0xff1b,
        "Delete" => 0xffff,
        "Home" => 0xff50,
        "ArrowLeft" => 0xff51,
        "ArrowUp" => 0xff52,
        "ArrowRight" => 0xff53,
        "ArrowDown" => 0xff54,
        "PageUp" => 0xff55,
        "PageDown" => 0xff56,
        "End" => 0xff57,
        "Insert" => 0xff63,
        "ContextMenu" => 0xff67,
        "Shift" => 0xffe1,
        "Control" => 0xffe3,
        "CapsLock" => 0xffe5,
        "Meta" => 0xffe7,
        "Alt" => 0xffe9,
        "F1" => 0xffbe,
        "F2" => 0xffbf,
        "F3" => 0xffc0,
        "F4" => 0xffc1,
        "F5" => 0xffc2,
        "F6" => 0xffc3,
        "F7" => 0xffc4,
        "F8" => 0xffc5,
        "F9" => 0xffc6,
        "F10" => 0xffc7,
        "F11" => 0xffc8,
        "F12" => 0xffc9,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_its_xkb_keycode_and_keysym() {
        assert_eq!((keycode("KeyA"), keysym("a")), (38, 0x61));
        assert_eq!((keycode("KeyA"), keysym("A")), (38, 0x41));
        assert_eq!((keycode("Enter"), keysym("Enter")), (36, 0xff0d));
        assert_eq!((keycode("Tab"), keysym("Tab")), (23, 0xff09));
        assert_eq!((keycode("ArrowDown"), keysym("ArrowDown")), (116, 0xff54));
        assert_eq!((keycode("F12"), keysym("F12")), (96, 0xffc9));
        assert_eq!(keysym("é"), 0xe9);
        assert_eq!(keysym("€"), 0x0100_20ac);
        assert_eq!(keysym(" "), 0x20);
        assert_eq!((keycode("Space"), keysym("Space")), (65, 0x20));
        assert_eq!((keycode("Lang1"), keysym("Unidentified")), (0, 0));
    }

    #[test]
    fn a_keypad_key_is_the_keypads_keysym() {
        assert_eq!(keysym_at("NumpadEnter", "Enter"), 0xff8d);
        assert_eq!(keysym_at("Numpad7", "7"), 0xffb7);
        assert_eq!(keysym_at("Numpad0", "0"), 0xffb0);
        assert_eq!(keysym_at("NumpadDecimal", "."), 0xffae);
        assert_eq!(keysym_at("NumpadAdd", "+"), 0xffab);
        assert_eq!(keysym_at("Enter", "Enter"), 0xff0d);
        assert_eq!(keysym_at("Digit7", "7"), 0x37);
        // With Num Lock off the keypad's 7 is Home, as the key says.
        assert_eq!(keysym_at("Numpad7", "Home"), 0xff50);
    }
}
