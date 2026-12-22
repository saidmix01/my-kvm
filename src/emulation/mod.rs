//! Inyección de eventos de ratón y teclado en el sistema operativo.
//!
//! El trait [`InputEmulator`] tiene una implementación por plataforma:
//! - Windows: `SendInput` (`windows.rs`).
//! - macOS: `CGEvent` (`macos.rs`).
//! - Otras plataformas: `create()` devuelve error.
//!
//! Convenciones (ver `protocol.rs`):
//! - Teclas: keycodes de Linux (evdev). Se traducen en `keymap.rs`.
//! - Botones: `button::LEFT` … `button::FORWARD`.
//! - Scroll: `dy > 0` = arriba, `dx > 0` = derecha.

// En Linux los backends de Windows/macOS no existen: el código que solo ellos usan es esperado.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

pub mod keymap;

#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
mod macos;

use std::{
    collections::HashSet,
    fmt,
    time::{Duration, Instant},
};

use crate::protocol::Message;

/// Índices de botón del protocolo.
pub mod button {
    pub const LEFT: u8 = 0;
    pub const RIGHT: u8 = 1;
    pub const MIDDLE: u8 = 2;
    pub const BACK: u8 = 3;
    pub const FORWARD: u8 = 4;
}

#[derive(Debug)]
pub enum EmulationError {
    /// La plataforma no soporta emulación o falta un permiso.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Unavailable(String),
    /// El sistema operativo rechazó un evento.
    Os(String),
}

impl fmt::Display for EmulationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(msg) => write!(f, "emulación no disponible: {msg}"),
            Self::Os(msg) => write!(f, "el sistema rechazó el evento: {msg}"),
        }
    }
}

impl std::error::Error for EmulationError {}

/// Inyecta eventos de entrada en el sistema operativo.
pub trait InputEmulator {
    /// Movimiento relativo del cursor, en píxeles.
    fn move_relative(&mut self, dx: f64, dy: f64) -> Result<(), EmulationError>;
    /// Pulsa o suelta un botón del ratón.
    fn mouse_button(&mut self, button: u8, pressed: bool) -> Result<(), EmulationError>;
    /// Scroll en "muescas". `dy > 0` = arriba, `dx > 0` = derecha.
    fn scroll(&mut self, dx: f64, dy: f64) -> Result<(), EmulationError>;
    /// Pulsa o suelta una tecla por keycode de Linux (evdev).
    fn key(&mut self, scan_code: u32, pressed: bool) -> Result<(), EmulationError>;
    /// Suelta todos los botones y teclas que siguen pulsados.
    fn release_all(&mut self) -> Result<(), EmulationError>;
}

/// Crea el emulador de la plataforma actual.
#[cfg(windows)]
pub fn create() -> Result<Box<dyn InputEmulator>, EmulationError> {
    Ok(Box::new(windows::WindowsEmulator::new()))
}

/// Crea el emulador de la plataforma actual.
#[cfg(target_os = "macos")]
pub fn create() -> Result<Box<dyn InputEmulator>, EmulationError> {
    Ok(Box::new(macos::MacosEmulator::new()?))
}

/// Crea el emulador de la plataforma actual.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn create() -> Result<Box<dyn InputEmulator>, EmulationError> {
    Err(EmulationError::Unavailable(
        "plataforma no soportada (solo Windows y macOS)".into(),
    ))
}

/// Aplica un mensaje del servidor. Los mensajes que no son de entrada se ignoran.
pub fn apply(emulator: &mut dyn InputEmulator, msg: &Message) -> Result<(), EmulationError> {
    match *msg {
        Message::MouseMove { dx, dy } => emulator.move_relative(dx, dy),
        Message::MouseButton { button, pressed } => emulator.mouse_button(button, pressed),
        Message::MouseScroll { dx, dy } => emulator.scroll(dx, dy),
        Message::Key { scan_code, pressed } => emulator.key(scan_code, pressed),
        _ => Ok(()),
    }
}

/// Botones y teclas pulsados según los eventos recibidos, para poder soltarlos al desconectar.
#[derive(Debug, Default)]
pub struct PressedState {
    buttons: HashSet<u8>,
    keys: HashSet<u32>,
}

impl PressedState {
    pub fn set_button(&mut self, button: u8, pressed: bool) {
        if pressed {
            self.buttons.insert(button);
        } else {
            self.buttons.remove(&button);
        }
    }

    pub fn set_key(&mut self, scan_code: u32, pressed: bool) {
        if pressed {
            self.keys.insert(scan_code);
        } else {
            self.keys.remove(&scan_code);
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn holds_button(&self, button: u8) -> bool {
        self.buttons.contains(&button)
    }

    pub fn drain_buttons(&mut self) -> Vec<u8> {
        self.buttons.drain().collect()
    }

    pub fn drain_keys(&mut self) -> Vec<u32> {
        self.keys.drain().collect()
    }
}

/// Cuenta clics consecutivos (1 = simple, 2 = doble, 3 = triple).
///
/// macOS no lo deduce de los eventos sintéticos: cada evento de botón debe llevar la cuenta.
/// Windows sí lo calcula por su cuenta, así que allí no hace falta.
#[derive(Debug, Default)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct ClickTracker {
    /// Botón, instante y posición de la última pulsación.
    last: Option<(u8, Instant, f64, f64)>,
    count: i64,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl ClickTracker {
    /// Tiempo máximo entre pulsaciones (el valor por defecto de macOS).
    const INTERVAL: Duration = Duration::from_millis(500);
    /// Desplazamiento máximo, en puntos, entre pulsaciones.
    const SLOP: f64 = 5.0;

    /// Registra una pulsación y devuelve qué número de clic es.
    pub fn press(&mut self, button: u8, now: Instant, x: f64, y: f64) -> i64 {
        let repeated = self.last.is_some_and(|(b, t, lx, ly)| {
            b == button
                && now.saturating_duration_since(t) <= Self::INTERVAL
                && (x - lx).abs() <= Self::SLOP
                && (y - ly).abs() <= Self::SLOP
        });
        self.count = if repeated { self.count + 1 } else { 1 };
        self.last = Some((button, now, x, y));
        self.count
    }

    /// Cuenta de la pulsación en curso, para su liberación y sus arrastres.
    pub fn count(&self) -> i64 {
        self.count.max(1)
    }
}

/// Acumula fracciones de píxel o de muesca y entrega solo la parte entera.
/// Así un movimiento de 0.4 px no se pierde al redondear a 0.
#[derive(Debug, Default)]
pub struct Residual(f64);

impl Residual {
    pub fn whole(&mut self, value: f64) -> i32 {
        if !value.is_finite() {
            return 0;
        }
        self.0 += value;
        let whole = self.0.trunc();
        self.0 -= whole;
        whole as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    enum Call {
        Move(f64, f64),
        Button(u8, bool),
        Scroll(f64, f64),
        Key(u32, bool),
        ReleaseAll,
    }

    #[derive(Default)]
    struct Recorder(Vec<Call>);

    impl InputEmulator for Recorder {
        fn move_relative(&mut self, dx: f64, dy: f64) -> Result<(), EmulationError> {
            self.0.push(Call::Move(dx, dy));
            Ok(())
        }
        fn mouse_button(&mut self, button: u8, pressed: bool) -> Result<(), EmulationError> {
            self.0.push(Call::Button(button, pressed));
            Ok(())
        }
        fn scroll(&mut self, dx: f64, dy: f64) -> Result<(), EmulationError> {
            self.0.push(Call::Scroll(dx, dy));
            Ok(())
        }
        fn key(&mut self, scan_code: u32, pressed: bool) -> Result<(), EmulationError> {
            self.0.push(Call::Key(scan_code, pressed));
            Ok(())
        }
        fn release_all(&mut self) -> Result<(), EmulationError> {
            self.0.push(Call::ReleaseAll);
            Ok(())
        }
    }

    #[test]
    fn apply_dispatches_input_messages() {
        let mut rec = Recorder::default();
        apply(&mut rec, &Message::MouseMove { dx: 1.0, dy: -2.0 }).unwrap();
        apply(
            &mut rec,
            &Message::MouseButton {
                button: button::LEFT,
                pressed: true,
            },
        )
        .unwrap();
        apply(&mut rec, &Message::MouseScroll { dx: 0.0, dy: 1.0 }).unwrap();
        apply(
            &mut rec,
            &Message::Key {
                scan_code: 30,
                pressed: false,
            },
        )
        .unwrap();

        assert_eq!(
            rec.0,
            vec![
                Call::Move(1.0, -2.0),
                Call::Button(0, true),
                Call::Scroll(0.0, 1.0),
                Call::Key(30, false),
            ]
        );
    }

    #[test]
    fn apply_ignores_control_messages() {
        let mut rec = Recorder::default();
        apply(&mut rec, &Message::Ping).unwrap();
        apply(&mut rec, &Message::SwitchToClient).unwrap();
        apply(&mut rec, &Message::ClipboardText("x".into())).unwrap();
        assert!(rec.0.is_empty());
    }

    #[test]
    fn pressed_state_tracks_and_drains() {
        let mut state = PressedState::default();
        state.set_button(button::RIGHT, true);
        state.set_button(button::LEFT, true);
        state.set_button(button::LEFT, false);
        state.set_key(42, true);
        state.set_key(29, true);
        state.set_key(29, false);

        assert!(state.holds_button(button::RIGHT));
        assert!(!state.holds_button(button::LEFT));
        assert_eq!(state.drain_buttons(), vec![button::RIGHT]);
        assert_eq!(state.drain_keys(), vec![42]);
        assert!(state.drain_buttons().is_empty());
        assert!(state.drain_keys().is_empty());
    }

    #[test]
    fn click_tracker_counts_quick_clicks_in_place() {
        let mut c = ClickTracker::default();
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(c.press(button::LEFT, t, 10.0, 10.0), 1);
        assert_eq!(c.press(button::LEFT, t + ms(200), 12.0, 9.0), 2);
        assert_eq!(c.count(), 2);
        assert_eq!(c.press(button::LEFT, t + ms(400), 12.0, 9.0), 3);
        // Demasiado tarde, demasiado lejos u otro botón: se vuelve a empezar.
        assert_eq!(c.press(button::LEFT, t + ms(1000), 12.0, 9.0), 1);
        assert_eq!(c.press(button::LEFT, t + ms(1100), 80.0, 9.0), 1);
        assert_eq!(c.press(button::RIGHT, t + ms(1200), 80.0, 9.0), 1);
    }

    #[test]
    fn residual_keeps_fractions_until_they_add_up() {
        let mut r = Residual::default();
        assert_eq!(r.whole(0.4), 0);
        assert_eq!(r.whole(0.4), 0);
        assert_eq!(r.whole(0.4), 1); // 1.2 → 1, resto 0.2
        assert_eq!(r.whole(-0.5), 0); // -0.3 → 0 (trunc hacia cero)
        assert_eq!(r.whole(-0.8), -1);
    }

    #[test]
    fn residual_ignores_non_finite_values() {
        let mut r = Residual::default();
        assert_eq!(r.whole(f64::NAN), 0);
        assert_eq!(r.whole(f64::INFINITY), 0);
        assert_eq!(r.whole(2.0), 2);
    }
}
