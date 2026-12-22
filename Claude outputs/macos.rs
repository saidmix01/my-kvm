//! Emulación en macOS mediante `CGEvent`.
//!
//! Requiere el permiso de Accesibilidad para el proceso (Ajustes del sistema →
//! Privacidad y seguridad → Accesibilidad). Sin él, macOS descarta los eventos
//! en silencio; por eso `new` lo comprueba y se niega a arrancar si falta.

use core_graphics::{
    display::{CGDisplay, CGPoint},
    event::{
        CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton, EventField,
        ScrollEventUnit,
    },
    event_source::{CGEventSource, CGEventSourceStateID},
};
use std::time::{Duration, Instant};

use tracing::{debug, warn};

use super::{button, keymap, EmulationError, InputEmulator, PressedState, Residual};

/// Intervalo máximo entre dos pulsaciones para contarlas como doble clic (el de macOS por defecto).
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

pub struct MacosEmulator {
    source: CGEventSource,
    pressed: PressedState,
    /// Número de clic (1, 2, 3…) de la última pulsación de ratón. macOS lo necesita en cada
    /// evento de botón para reconocer el doble clic (abrir carpetas, selección de documentos).
    click_state: i64,
    /// Última pulsación: botón y momento, para contar los clics seguidos.
    last_press: Option<(u8, Instant)>,
    /// Modificadores activos, adjuntos a cada evento de teclado.
    modifiers: CGEventFlags,
    /// Estado de Bloq Mayús del lado del servidor, llevado aquí porque macOS no lo conmuta
    /// al recibir la tecla virtual. Se aplica como flag `AlphaShift` a cada tecla.
    caps_lock: bool,
    /// La tecla de Bloq Mayús sigue pulsada (ignora las repeticiones automáticas).
    caps_key_down: bool,
    move_x: Residual,
    move_y: Residual,
    scroll_v: Residual,
    scroll_h: Residual,
}

impl MacosEmulator {
    pub fn new() -> Result<Self, EmulationError> {
        // Antes que nada: sin el permiso el ratón dejaría de responder sin ningún error.
        crate::permissions::ensure_accessibility().map_err(EmulationError::Unavailable)?;

        let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
            .map_err(|_| EmulationError::Unavailable("no se pudo crear CGEventSource".into()))?;

        Ok(Self {
            source,
            pressed: PressedState::default(),
            click_state: 0,
            last_press: None,
            modifiers: CGEventFlags::empty(),
            caps_lock: false,
            caps_key_down: false,
            move_x: Residual::default(),
            move_y: Residual::default(),
            scroll_v: Residual::default(),
            scroll_h: Residual::default(),
        })
    }

    /// Posición actual del cursor en coordenadas globales.
    fn cursor(&self) -> Result<CGPoint, EmulationError> {
        let event = CGEvent::new(self.source.clone())
            .map_err(|_| EmulationError::Os("no se pudo leer la posición del cursor".into()))?;
        Ok(event.location())
    }

    /// Tipo de evento de movimiento: si hay botones pulsados, se envía como arrastre.
    fn motion_kind(&self) -> (CGEventType, CGMouseButton, Option<u8>) {
        if self.pressed.holds_button(button::LEFT) {
            (CGEventType::LeftMouseDragged, CGMouseButton::Left, None)
        } else if self.pressed.holds_button(button::RIGHT) {
            (CGEventType::RightMouseDragged, CGMouseButton::Right, None)
        } else if let Some(other) = [button::MIDDLE, button::BACK, button::FORWARD]
            .into_iter()
            .find(|&b| self.pressed.holds_button(b))
        {
            (
                CGEventType::OtherMouseDragged,
                CGMouseButton::Center,
                Some(other),
            )
        } else {
            (CGEventType::MouseMoved, CGMouseButton::Left, None)
        }
    }

    fn post(event: CGEvent) {
        event.post(CGEventTapLocation::HID);
    }

    /// Número de clic de un botón: al pulsar, cuenta las pulsaciones seguidas del mismo botón
    /// dentro de `DOUBLE_CLICK`; al soltar, devuelve el de la pulsación en curso.
    fn click_state_for(&mut self, button: u8, pressed: bool) -> i64 {
        if !pressed {
            return self.click_state;
        }
        let now = Instant::now();
        let continued = matches!(
            self.last_press,
            Some((last, at)) if last == button && now.duration_since(at) <= DOUBLE_CLICK
        );
        self.click_state = if continued { self.click_state + 1 } else { 1 };
        self.last_press = Some((button, now));
        self.click_state
    }
}

/// Número de botón de macOS: 0 izquierdo, 1 derecho, 2 central, 3 y 4 extra.
fn mac_button_number(button: u8) -> i64 {
    i64::from(button)
}

/// Keycode de Linux de Bloq Mayús (KEY_CAPSLOCK).
const CAPS_LOCK: u32 = 58;

/// Flag de modificador asociado a un keycode de Linux, si lo es.
fn modifier_flag(scan_code: u32) -> Option<CGEventFlags> {
    match scan_code {
        42 | 54 => Some(CGEventFlags::CGEventFlagShift),
        29 | 97 => Some(CGEventFlags::CGEventFlagControl),
        56 | 100 => Some(CGEventFlags::CGEventFlagAlternate),
        125 | 126 => Some(CGEventFlags::CGEventFlagCommand),
        _ => None,
    }
}

impl InputEmulator for MacosEmulator {
    fn move_relative(&mut self, dx: f64, dy: f64) -> Result<(), EmulationError> {
        let (ix, iy) = (self.move_x.whole(dx), self.move_y.whole(dy));
        if ix == 0 && iy == 0 {
            return Ok(());
        }

        let current = self.cursor()?;
        let bounds = CGDisplay::main().bounds();
        let x = (current.x + f64::from(ix))
            .clamp(bounds.origin.x, bounds.origin.x + bounds.size.width - 1.0);
        let y = (current.y + f64::from(iy))
            .clamp(bounds.origin.y, bounds.origin.y + bounds.size.height - 1.0);

        let (kind, cg_button, held_other) = self.motion_kind();
        let event =
            CGEvent::new_mouse_event(self.source.clone(), kind, CGPoint { x, y }, cg_button)
                .map_err(|_| EmulationError::Os("evento de movimiento".into()))?;
        event.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_X, i64::from(ix));
        event.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_Y, i64::from(iy));
        if let Some(b) = held_other {
            event.set_integer_value_field(
                EventField::MOUSE_EVENT_BUTTON_NUMBER,
                mac_button_number(b),
            );
        }
        Self::post(event);
        Ok(())
    }

    fn mouse_button(&mut self, button: u8, pressed: bool) -> Result<(), EmulationError> {
        let (down, up, cg_button) = match button {
            button::LEFT => (
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseUp,
                CGMouseButton::Left,
            ),
            button::RIGHT => (
                CGEventType::RightMouseDown,
                CGEventType::RightMouseUp,
                CGMouseButton::Right,
            ),
            button::MIDDLE | button::BACK | button::FORWARD => (
                CGEventType::OtherMouseDown,
                CGEventType::OtherMouseUp,
                CGMouseButton::Center,
            ),
            _ => {
                warn!(button, "botón de ratón no soportado");
                return Ok(());
            }
        };
        let kind = if pressed { down } else { up };
        let click_state = self.click_state_for(button, pressed);

        let location = self.cursor()?;
        let event = CGEvent::new_mouse_event(self.source.clone(), kind, location, cg_button)
            .map_err(|_| EmulationError::Os("evento de botón".into()))?;
        event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, click_state);
        if matches!(button, button::MIDDLE | button::BACK | button::FORWARD) {
            event.set_integer_value_field(
                EventField::MOUSE_EVENT_BUTTON_NUMBER,
                mac_button_number(button),
            );
        }
        Self::post(event);
        self.pressed.set_button(button, pressed);
        Ok(())
    }

    fn scroll(&mut self, dx: f64, dy: f64) -> Result<(), EmulationError> {
        // Wheel 1 = vertical, wheel 2 = horizontal. Un valor positivo sube/va a la derecha.
        let v = self.scroll_v.whole(dy);
        let h = self.scroll_h.whole(dx);
        if v == 0 && h == 0 {
            return Ok(());
        }

        let event =
            CGEvent::new_scroll_event(self.source.clone(), ScrollEventUnit::LINE, 2, v, h, 0)
                .map_err(|_| EmulationError::Os("evento de scroll".into()))?;
        Self::post(event);
        Ok(())
    }

    fn key(&mut self, scan_code: u32, pressed: bool) -> Result<(), EmulationError> {
        if scan_code == CAPS_LOCK {
            // Bloq Mayús conmuta al pulsar (no al soltar ni en las repeticiones).
            if pressed && !self.caps_key_down {
                self.caps_lock = !self.caps_lock;
            }
            self.caps_key_down = pressed;
            if self.caps_lock {
                self.modifiers.insert(CGEventFlags::CGEventFlagAlphaShift);
            } else {
                self.modifiers.remove(CGEventFlags::CGEventFlagAlphaShift);
            }
            return Ok(());
        }

        let Some(code) = keymap::mac_keycode(scan_code) else {
            warn!(scan_code, "tecla sin mapeo para macOS");
            return Ok(());
        };

        if let Some(flag) = modifier_flag(scan_code) {
            if pressed {
                self.modifiers.insert(flag);
            } else {
                self.modifiers.remove(flag);
            }
        }

        let event = CGEvent::new_keyboard_event(self.source.clone(), code, pressed)
            .map_err(|_| EmulationError::Os("evento de tecla".into()))?;
        event.set_flags(self.modifiers);
        Self::post(event);
        self.pressed.set_key(scan_code, pressed);
        debug!(scan_code, pressed, code, "tecla emulada");
        Ok(())
    }

    fn release_all(&mut self) -> Result<(), EmulationError> {
        let mut first_error = None;
        for button in self.pressed.drain_buttons() {
            if let Err(e) = self.mouse_button(button, false) {
                first_error.get_or_insert(e);
            }
        }
        for key in self.pressed.drain_keys() {
            if let Err(e) = self.key(key, false) {
                first_error.get_or_insert(e);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}
