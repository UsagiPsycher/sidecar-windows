/// USB HID usage (Keyboard/Keypad page 0x07) → macOS virtual key code (`kVK_*` in
/// Carbon/HIToolbox/Events.h). Like HID usages, virtual key codes name physical positions:
/// the Mac's input source decides which character a key types.
public enum KeyMap {
    public static let hidToMac: [UInt16: UInt16] = [
        // Letters
        0x04: 0x00, 0x05: 0x0B, 0x06: 0x08, 0x07: 0x02, 0x08: 0x0E, 0x09: 0x03, // A B C D E F
        0x0A: 0x05, 0x0B: 0x04, 0x0C: 0x22, 0x0D: 0x26, 0x0E: 0x28, 0x0F: 0x25, // G H I J K L
        0x10: 0x2E, 0x11: 0x2D, 0x12: 0x1F, 0x13: 0x23, 0x14: 0x0C, 0x15: 0x0F, // M N O P Q R
        0x16: 0x01, 0x17: 0x11, 0x18: 0x20, 0x19: 0x09, 0x1A: 0x0D, 0x1B: 0x07, // S T U V W X
        0x1C: 0x10, 0x1D: 0x06,                                                 // Y Z
        // Digits row
        0x1E: 0x12, 0x1F: 0x13, 0x20: 0x14, 0x21: 0x15, 0x22: 0x17, // 1 2 3 4 5
        0x23: 0x16, 0x24: 0x1A, 0x25: 0x1C, 0x26: 0x19, 0x27: 0x1D, // 6 7 8 9 0
        // Editing and punctuation
        0x28: 0x24, // Return
        0x29: 0x35, // Escape
        0x2A: 0x33, // Backspace → Delete
        0x2B: 0x30, // Tab
        0x2C: 0x31, // Space
        0x2D: 0x1B, // Minus
        0x2E: 0x18, // Equal
        0x2F: 0x21, // [
        0x30: 0x1E, // ]
        0x31: 0x2A, // Backslash
        0x32: 0x2A, // Non-US # (ISO): same position as Backslash on Mac ISO keyboards
        0x33: 0x29, // Semicolon
        0x34: 0x27, // Quote
        0x35: 0x32, // Grave
        0x36: 0x2B, // Comma
        0x37: 0x2F, // Period
        0x38: 0x2C, // Slash
        0x39: 0x39, // Caps Lock
        // Function keys
        0x3A: 0x7A, 0x3B: 0x78, 0x3C: 0x63, 0x3D: 0x76, 0x3E: 0x60, 0x3F: 0x61, // F1-F6
        0x40: 0x62, 0x41: 0x64, 0x42: 0x65, 0x43: 0x6D, 0x44: 0x67, 0x45: 0x6F, // F7-F12
        0x46: 0x69, // Print Screen → F13
        0x47: 0x6B, // Scroll Lock → F14
        0x48: 0x71, // Pause → F15
        0x49: 0x72, // Insert → Help
        0x4A: 0x73, // Home
        0x4B: 0x74, // Page Up
        0x4C: 0x75, // Delete → Forward Delete
        0x4D: 0x77, // End
        0x4E: 0x79, // Page Down
        0x4F: 0x7C, 0x50: 0x7B, 0x51: 0x7D, 0x52: 0x7E, // Right Left Down Up
        // Keypad
        0x53: 0x47, // Num Lock → Keypad Clear
        0x54: 0x4B, 0x55: 0x43, 0x56: 0x4E, 0x57: 0x45, 0x58: 0x4C, // / * - + Enter
        0x59: 0x53, 0x5A: 0x54, 0x5B: 0x55, 0x5C: 0x56, 0x5D: 0x57, // 1-5
        0x5E: 0x58, 0x5F: 0x59, 0x60: 0x5B, 0x61: 0x5C, 0x62: 0x52, // 6-9 0
        0x63: 0x41, // Keypad .
        0x64: 0x0A, // Non-US \ (ISO key left of Z) → ISO Section
        0x65: 0x6E, // Context Menu
        0x67: 0x51, // Keypad =
        0x68: 0x69, 0x69: 0x6B, 0x6A: 0x71, 0x6B: 0x6A, 0x6C: 0x40, // F13-F17
        0x6D: 0x4F, 0x6E: 0x50, 0x6F: 0x5A,                         // F18-F20
        0x75: 0x72, // Help
        0x7F: 0x4A, 0x80: 0x48, 0x81: 0x49, // Mute, Volume Up, Volume Down (see MAC.md)
        0x85: 0x5F, // Keypad , (JIS)
        0x87: 0x5E, // International1 (JIS _ / Ro)
        0x89: 0x5D, // International3 (JIS Yen)
        0x90: 0x68, // LANG1 → Kana
        0x91: 0x66, // LANG2 → Eisu
        // Modifiers
        0xE0: 0x3B, 0xE1: 0x38, 0xE2: 0x3A, 0xE3: 0x37, // Left Control, Shift, Option, Command
        0xE4: 0x3E, 0xE5: 0x3C, 0xE6: 0x3D, 0xE7: 0x36, // Right Control, Shift, Option, Command
    ]

    public static func macKeyCode(forHID hid: UInt16) -> UInt16? {
        hidToMac[hid]
    }
}

/// CGEventFlags values, duplicated here so the logic stays testable without CoreGraphics.
public enum EventFlags {
    public static let alphaShift: UInt64 = 0x0001_0000
    public static let shift: UInt64 = 0x0002_0000
    public static let control: UInt64 = 0x0004_0000
    public static let alternate: UInt64 = 0x0008_0000
    public static let command: UInt64 = 0x0010_0000
    public static let numericPad: UInt64 = 0x0020_0000
    public static let secondaryFn: UInt64 = 0x0080_0000
    // Device-dependent bits (IOKit NX_DEVICE*KEYMASK): some apps tell left from right with them.
    public static let deviceLeftControl: UInt64 = 0x0000_0001
    public static let deviceLeftShift: UInt64 = 0x0000_0002
    public static let deviceRightShift: UInt64 = 0x0000_0004
    public static let deviceLeftCommand: UInt64 = 0x0000_0008
    public static let deviceRightCommand: UInt64 = 0x0000_0010
    public static let deviceLeftAlternate: UInt64 = 0x0000_0020
    public static let deviceRightAlternate: UInt64 = 0x0000_0040
    public static let deviceRightControl: UInt64 = 0x0000_2000

    /// Flags contributed by a held modifier, by HID usage. Caps Lock is a toggle and handled apart.
    public static func modifierFlags(forHID hid: UInt16) -> UInt64? {
        switch hid {
        case 0xE0: return control | deviceLeftControl
        case 0xE1: return shift | deviceLeftShift
        case 0xE2: return alternate | deviceLeftAlternate
        case 0xE3: return command | deviceLeftCommand
        case 0xE4: return control | deviceRightControl
        case 0xE5: return shift | deviceRightShift
        case 0xE6: return alternate | deviceRightAlternate
        case 0xE7: return command | deviceRightCommand
        default: return nil
        }
    }

    /// Keys that macOS reports with the numeric-pad flag (keypad and arrows).
    public static func isNumericPad(hid: UInt16) -> Bool {
        (0x53...0x63).contains(hid) || hid == 0x67 || hid == 0x85 || (0x4F...0x52).contains(hid)
    }

    /// Keys macOS reports with the fn flag (arrows, function keys, navigation block).
    public static func isFunctionFlagKey(hid: UInt16) -> Bool {
        (0x3A...0x52).contains(hid) || (0x68...0x6F).contains(hid) || hid == 0x75
    }
}
