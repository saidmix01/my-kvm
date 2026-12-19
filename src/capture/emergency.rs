//! Atajos con Ctrl + Alt + Shift:
//! - **Escape**: libera el cursor local aunque el cliente no responda.
//! - **L**: bloquea los dos equipos.

use std::collections::HashSet;

const CTRL: [u32; 2] = [29, 97];
const ALT: [u32; 2] = [56, 100];
const SHIFT: [u32; 2] = [42, 54];
const ESCAPE: u32 = 1;
const KEY_L: u32 = 38;

#[derive(Debug)]
pub struct EmergencyDetector {
    trigger: u32,
    pressed: HashSet<u32>,
}

impl Default for EmergencyDetector {
    /// Detector del atajo de emergencia (Escape).
    fn default() -> Self {
        Self::with_trigger(ESCAPE)
    }
}

impl EmergencyDetector {
    /// Detector del atajo de bloqueo (L).
    pub fn lock() -> Self {
        Self::with_trigger(KEY_L)
    }

    fn with_trigger(trigger: u32) -> Self {
        Self {
            trigger,
            pressed: HashSet::new(),
        }
    }

    /// Registra una tecla (keycode evdev). Devuelve `true` al pulsar la tecla
    /// final mientras Ctrl, Alt y Shift están sostenidos.
    pub fn feed(&mut self, scan_code: u32, pressed: bool) -> bool {
        if pressed {
            self.pressed.insert(scan_code);
        } else {
            self.pressed.remove(&scan_code);
        }
        pressed
            && scan_code == self.trigger
            && self.holds_any(&CTRL)
            && self.holds_any(&ALT)
            && self.holds_any(&SHIFT)
    }

    fn holds_any(&self, codes: &[u32]) -> bool {
        codes.iter().any(|code| self.pressed.contains(code))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press_all(d: &mut EmergencyDetector, codes: &[u32]) {
        for &c in codes {
            assert!(!d.feed(c, true));
        }
    }

    #[test]
    fn fires_on_escape_with_all_modifiers() {
        let mut d = EmergencyDetector::default();
        press_all(&mut d, &[29, 56, 42]);
        assert!(d.feed(ESCAPE, true));
    }

    #[test]
    fn works_with_right_side_modifiers() {
        let mut d = EmergencyDetector::default();
        press_all(&mut d, &[97, 100, 54]);
        assert!(d.feed(ESCAPE, true));
    }

    #[test]
    fn does_not_fire_with_missing_modifier() {
        let mut d = EmergencyDetector::default();
        press_all(&mut d, &[29, 42]);
        assert!(!d.feed(ESCAPE, true));
    }

    #[test]
    fn does_not_fire_after_modifier_released() {
        let mut d = EmergencyDetector::default();
        press_all(&mut d, &[29, 56, 42]);
        assert!(!d.feed(42, false));
        assert!(!d.feed(ESCAPE, true));
    }

    #[test]
    fn lock_combo_needs_l_and_all_modifiers() {
        let mut d = EmergencyDetector::lock();
        press_all(&mut d, &[29, 56, 42]);
        assert!(!d.feed(ESCAPE, true));
        assert!(d.feed(KEY_L, true));
        let mut d = EmergencyDetector::lock();
        press_all(&mut d, &[29, 42]);
        assert!(!d.feed(KEY_L, true));
    }

    #[test]
    fn does_not_fire_on_escape_release() {
        let mut d = EmergencyDetector::default();
        press_all(&mut d, &[29, 56, 42]);
        assert!(!d.feed(ESCAPE, false));
    }
}
