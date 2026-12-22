//! Tabla de teclas. El protocolo transporta keycodes de Linux (evdev);
//! aquí se traducen a scancodes de Windows (set 1) y keycodes virtuales de macOS.
//!
//! Solo se incluyen las teclas habituales. Las teclas sin entrada se ignoran.

// En Linux los backends de Windows/macOS no existen: el código que solo ellos usan es esperado.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

/// Una fila de la tabla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEntry {
    /// Keycode de Linux (evdev).
    pub evdev: u32,
    /// Scancode de Windows (set 1).
    pub win: u16,
    /// `true` si el scancode de Windows lleva el prefijo `E0`.
    pub win_extended: bool,
    /// Keycode virtual de macOS (`kVK_*`).
    pub mac: u16,
}

const fn key(evdev: u32, win: u16, win_extended: bool, mac: u16) -> KeyEntry {
    KeyEntry {
        evdev,
        win,
        win_extended,
        mac,
    }
}

// Valores de referencia: linux/input-event-codes.h, scancodes de Windows y HIToolbox/Events.h.
const KEYS: &[KeyEntry] = &[
    key(1, 0x01, false, 0x35),  // ESC
    key(2, 0x02, false, 0x12),  // 1
    key(3, 0x03, false, 0x13),  // 2
    key(4, 0x04, false, 0x14),  // 3
    key(5, 0x05, false, 0x15),  // 4
    key(6, 0x06, false, 0x17),  // 5
    key(7, 0x07, false, 0x16),  // 6
    key(8, 0x08, false, 0x1A),  // 7
    key(9, 0x09, false, 0x1C),  // 8
    key(10, 0x0A, false, 0x19), // 9
    key(11, 0x0B, false, 0x1D), // 0
    key(12, 0x0C, false, 0x1B), // -
    key(13, 0x0D, false, 0x18), // =
    key(14, 0x0E, false, 0x33), // Backspace
    key(15, 0x0F, false, 0x30), // Tab
    key(16, 0x10, false, 0x0C), // Q
    key(17, 0x11, false, 0x0D), // W
    key(18, 0x12, false, 0x0E), // E
    key(19, 0x13, false, 0x0F), // R
    key(20, 0x14, false, 0x11), // T
    key(21, 0x15, false, 0x10), // Y
    key(22, 0x16, false, 0x20), // U
    key(23, 0x17, false, 0x22), // I
    key(24, 0x18, false, 0x1F), // O
    key(25, 0x19, false, 0x23), // P
    key(26, 0x1A, false, 0x21), // [
    key(27, 0x1B, false, 0x1E), // ]
    key(28, 0x1C, false, 0x24), // Enter
    key(29, 0x1D, false, 0x3B), // Ctrl izquierdo
    key(30, 0x1E, false, 0x00), // A
    key(31, 0x1F, false, 0x01), // S
    key(32, 0x20, false, 0x02), // D
    key(33, 0x21, false, 0x03), // F
    key(34, 0x22, false, 0x05), // G
    key(35, 0x23, false, 0x04), // H
    key(36, 0x24, false, 0x26), // J
    key(37, 0x25, false, 0x28), // K
    key(38, 0x26, false, 0x25), // L
    key(39, 0x27, false, 0x29), // ;
    key(40, 0x28, false, 0x27), // '
    key(41, 0x29, false, 0x32), // `
    key(42, 0x2A, false, 0x38), // Shift izquierdo
    key(43, 0x2B, false, 0x2A), // backslash
    key(44, 0x2C, false, 0x06), // Z
    key(45, 0x2D, false, 0x07), // X
    key(46, 0x2E, false, 0x08), // C
    key(47, 0x2F, false, 0x09), // V
    key(48, 0x30, false, 0x0B), // B
    key(49, 0x31, false, 0x2D), // N
    key(50, 0x32, false, 0x2E), // M
    key(51, 0x33, false, 0x2B), // ,
    key(52, 0x34, false, 0x2F), // .
    key(53, 0x35, false, 0x2C), // /
    key(54, 0x36, false, 0x3C), // Shift derecho
    key(56, 0x38, false, 0x3A), // Alt izquierdo
    key(57, 0x39, false, 0x31), // Espacio
    key(58, 0x3A, false, 0x39), // CapsLock
    key(59, 0x3B, false, 0x7A), // F1
    key(60, 0x3C, false, 0x78), // F2
    key(61, 0x3D, false, 0x63), // F3
    key(62, 0x3E, false, 0x76), // F4
    key(63, 0x3F, false, 0x60), // F5
    key(64, 0x40, false, 0x61), // F6
    key(65, 0x41, false, 0x62), // F7
    key(66, 0x42, false, 0x64), // F8
    key(67, 0x43, false, 0x65), // F9
    key(68, 0x44, false, 0x6D), // F10
    key(55, 0x37, false, 0x43), // Teclado numérico *
    key(69, 0x45, false, 0x47), // Bloq Num (Clear en macOS)
    key(70, 0x46, false, 0x6B), // Bloq Despl (F14 en macOS)
    key(71, 0x47, false, 0x59), // Numérico 7
    key(72, 0x48, false, 0x5B), // Numérico 8
    key(73, 0x49, false, 0x5C), // Numérico 9
    key(74, 0x4A, false, 0x4E), // Numérico -
    key(75, 0x4B, false, 0x56), // Numérico 4
    key(76, 0x4C, false, 0x57), // Numérico 5
    key(77, 0x4D, false, 0x58), // Numérico 6
    key(78, 0x4E, false, 0x45), // Numérico +
    key(79, 0x4F, false, 0x53), // Numérico 1
    key(80, 0x50, false, 0x54), // Numérico 2
    key(81, 0x51, false, 0x55), // Numérico 3
    key(82, 0x52, false, 0x52), // Numérico 0
    key(83, 0x53, false, 0x41), // Numérico .
    key(86, 0x56, false, 0x0A), // Tecla < > (ISO)
    key(87, 0x57, false, 0x67), // F11
    key(88, 0x58, false, 0x6F), // F12
    key(97, 0x1D, true, 0x3E),  // Ctrl derecho
    key(96, 0x1C, true, 0x4C),  // Numérico Enter
    key(98, 0x35, true, 0x4B),  // Numérico /
    key(99, 0x37, true, 0x69),  // Imprimir pantalla (F13 en macOS)
    key(100, 0x38, true, 0x3D), // Alt derecho (AltGr)
    key(102, 0x47, true, 0x73), // Home
    key(103, 0x48, true, 0x7E), // Flecha arriba
    key(104, 0x49, true, 0x74), // Page Up
    key(105, 0x4B, true, 0x7B), // Flecha izquierda
    key(106, 0x4D, true, 0x7C), // Flecha derecha
    key(107, 0x4F, true, 0x77), // End
    key(108, 0x50, true, 0x7D), // Flecha abajo
    key(109, 0x51, true, 0x79), // Page Down
    key(110, 0x52, true, 0x72), // Insert (Help en macOS)
    key(111, 0x53, true, 0x75), // Delete (forward delete en macOS)
    key(125, 0x5B, true, 0x37), // Meta izquierdo (Win / Command)
    key(126, 0x5C, true, 0x36), // Meta derecho
    key(127, 0x5D, true, 0x6E), // Menú contextual
];

/// Teclas multimedia. Solo Windows: macOS las trata como eventos del sistema, no como teclas.
/// Se inyectan por tecla virtual porque Windows no siempre las acepta por scancode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct MediaKey {
    /// Keycode de Linux (evdev).
    pub evdev: u32,
    /// Scancode de Windows (siempre con prefijo `E0`).
    pub win: u16,
    /// Tecla virtual de Windows (`VK_*`).
    pub vk: u16,
}

#[cfg_attr(not(windows), allow(dead_code))]
const MEDIA: &[MediaKey] = &[
    MediaKey {
        evdev: 113,
        win: 0x20,
        vk: 0xAD,
    }, // Silenciar
    MediaKey {
        evdev: 114,
        win: 0x2E,
        vk: 0xAE,
    }, // Bajar volumen
    MediaKey {
        evdev: 115,
        win: 0x30,
        vk: 0xAF,
    }, // Subir volumen
    MediaKey {
        evdev: 163,
        win: 0x19,
        vk: 0xB0,
    }, // Pista siguiente
    MediaKey {
        evdev: 164,
        win: 0x22,
        vk: 0xB3,
    }, // Reproducir / pausa
    MediaKey {
        evdev: 165,
        win: 0x10,
        vk: 0xB1,
    }, // Pista anterior
    MediaKey {
        evdev: 166,
        win: 0x24,
        vk: 0xB2,
    }, // Parar
];

/// Scancode y tecla virtual de una tecla multimedia, si `evdev` lo es.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_media(evdev: u32) -> Option<MediaKey> {
    MEDIA.iter().find(|m| m.evdev == evdev).copied()
}

fn find(evdev: u32) -> Option<&'static KeyEntry> {
    KEYS.iter().find(|entry| entry.evdev == evdev)
}

/// Scancode de Windows y si es extendido (`E0`), o `None` si la tecla no está en la tabla.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_scancode(evdev: u32) -> Option<(u16, bool)> {
    find(evdev).map(|e| (e.win, e.win_extended))
}

/// Keycode virtual de macOS, o `None` si la tecla no está en la tabla.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn mac_keycode(evdev: u32) -> Option<u16> {
    find(evdev).map(|e| e.mac)
}

/// Inverso de `windows_scancode`: keycode evdev a partir de un scancode de Windows.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn evdev_from_windows(scan: u16, extended: bool) -> Option<u32> {
    KEYS.iter()
        .find(|e| e.win == scan && e.win_extended == extended)
        .map(|e| e.evdev)
        .or_else(|| {
            MEDIA
                .iter()
                .find(|m| extended && m.win == scan)
                .map(|m| m.evdev)
        })
}

/// Inverso de `mac_keycode`: keycode evdev a partir de un keycode virtual de macOS.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn evdev_from_mac(code: u16) -> Option<u32> {
    KEYS.iter().find(|e| e.mac == code).map(|e| e.evdev)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn evdev_codes_are_unique() {
        let codes: HashSet<u32> = KEYS.iter().map(|e| e.evdev).collect();
        assert_eq!(codes.len(), KEYS.len());
    }

    #[test]
    fn windows_scancodes_are_unique() {
        let codes: HashSet<(u16, bool)> = KEYS.iter().map(|e| (e.win, e.win_extended)).collect();
        assert_eq!(codes.len(), KEYS.len());
    }

    #[test]
    fn mac_keycodes_are_unique() {
        let codes: HashSet<u16> = KEYS.iter().map(|e| e.mac).collect();
        assert_eq!(codes.len(), KEYS.len());
    }

    #[test]
    fn known_keys_map_correctly() {
        assert_eq!(windows_scancode(30), Some((0x1E, false))); // A
        assert_eq!(mac_keycode(30), Some(0x00));
        assert_eq!(windows_scancode(103), Some((0x48, true))); // flecha arriba
        assert_eq!(mac_keycode(103), Some(0x7E));
        assert_eq!(windows_scancode(28), Some((0x1C, false))); // Enter
        assert_eq!(mac_keycode(28), Some(0x24));
    }

    #[test]
    fn reverse_lookups_roundtrip_every_key() {
        for entry in KEYS {
            assert_eq!(
                evdev_from_windows(entry.win, entry.win_extended),
                Some(entry.evdev)
            );
            assert_eq!(evdev_from_mac(entry.mac), Some(entry.evdev));
        }
    }

    #[test]
    fn media_keys_do_not_collide_with_regular_keys() {
        for media in MEDIA {
            assert!(find(media.evdev).is_none());
            assert!(!KEYS.iter().any(|e| e.win == media.win && e.win_extended));
            assert_eq!(evdev_from_windows(media.win, true), Some(media.evdev));
            assert_eq!(windows_media(media.evdev), Some(*media));
        }
        assert_eq!(windows_media(30), None);
    }

    #[test]
    fn unknown_keys_are_not_mapped() {
        assert_eq!(windows_scancode(9999), None);
        assert_eq!(mac_keycode(9999), None);
    }
}
