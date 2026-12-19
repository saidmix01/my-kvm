//! Emulación en Windows mediante `SendInput`.
//!
//! Las teclas se envían por scancode (`KEYEVENTF_SCANCODE`), así que el diseño
//! del teclado físico (p. ej. distribución ES o US) lo decide Windows.

use std::io;

use tracing::warn;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT, VIRTUAL_KEY,
};

use super::{button, keymap, EmulationError, InputEmulator, PressedState, Residual};

/// `mouseData` para los botones X (valores de WinUser.h).
const XBUTTON1: u32 = 0x0001;
const XBUTTON2: u32 = 0x0002;
/// Una muesca de rueda equivale a 120 unidades.
const WHEEL_DELTA: f64 = 120.0;

pub struct WindowsEmulator {
    pressed: PressedState,
    move_x: Residual,
    move_y: Residual,
    scroll_v: Residual,
    scroll_h: Residual,
}

impl WindowsEmulator {
    pub fn new() -> Self {
        Self {
            pressed: PressedState::default(),
            move_x: Residual::default(),
            move_y: Residual::default(),
            scroll_v: Residual::default(),
            scroll_h: Residual::default(),
        }
    }

    fn send_mouse(&self, mi: MOUSEINPUT) -> Result<(), EmulationError> {
        send(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi },
        })
    }
}

impl InputEmulator for WindowsEmulator {
    fn move_relative(&mut self, dx: f64, dy: f64) -> Result<(), EmulationError> {
        let (x, y) = (self.move_x.whole(dx), self.move_y.whole(dy));
        if x == 0 && y == 0 {
            return Ok(());
        }
        self.send_mouse(MOUSEINPUT {
            dx: x,
            dy: y,
            mouseData: 0,
            dwFlags: MOUSEEVENTF_MOVE,
            time: 0,
            dwExtraInfo: 0,
        })
    }

    fn mouse_button(&mut self, button: u8, pressed: bool) -> Result<(), EmulationError> {
        let (flags, data) = match (button, pressed) {
            (button::LEFT, true) => (MOUSEEVENTF_LEFTDOWN, 0),
            (button::LEFT, false) => (MOUSEEVENTF_LEFTUP, 0),
            (button::RIGHT, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
            (button::RIGHT, false) => (MOUSEEVENTF_RIGHTUP, 0),
            (button::MIDDLE, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
            (button::MIDDLE, false) => (MOUSEEVENTF_MIDDLEUP, 0),
            (button::BACK, true) => (MOUSEEVENTF_XDOWN, XBUTTON1),
            (button::BACK, false) => (MOUSEEVENTF_XUP, XBUTTON1),
            (button::FORWARD, true) => (MOUSEEVENTF_XDOWN, XBUTTON2),
            (button::FORWARD, false) => (MOUSEEVENTF_XUP, XBUTTON2),
            _ => {
                warn!(button, "botón de ratón no soportado");
                return Ok(());
            }
        };

        self.send_mouse(MOUSEINPUT {
            dx: 0,
            dy: 0,
            mouseData: data,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        })?;
        self.pressed.set_button(button, pressed);
        Ok(())
    }

    fn scroll(&mut self, dx: f64, dy: f64) -> Result<(), EmulationError> {
        // WHEEL positivo = hacia arriba; HWHEEL positivo = hacia la derecha.
        let v = self.scroll_v.whole(dy * WHEEL_DELTA);
        let h = self.scroll_h.whole(dx * WHEEL_DELTA);
        if v != 0 {
            self.send_mouse(MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: v as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            })?;
        }
        if h != 0 {
            self.send_mouse(MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: h as u32,
                dwFlags: MOUSEEVENTF_HWHEEL,
                time: 0,
                dwExtraInfo: 0,
            })?;
        }
        Ok(())
    }

    fn key(&mut self, scan_code: u32, pressed: bool) -> Result<(), EmulationError> {
        if let Some(media) = keymap::windows_media(scan_code) {
            let mut flags = KEYEVENTF_EXTENDEDKEY;
            if !pressed {
                flags |= KEYEVENTF_KEYUP;
            }
            send(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(media.vk),
                        wScan: media.win,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            })?;
            self.pressed.set_key(scan_code, pressed);
            return Ok(());
        }
        let Some((scan, extended)) = keymap::windows_scancode(scan_code) else {
            warn!(scan_code, "tecla sin mapeo para Windows");
            return Ok(());
        };

        let mut flags = KEYEVENTF_SCANCODE;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !pressed {
            flags |= KEYEVENTF_KEYUP;
        }

        send(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        })?;
        self.pressed.set_key(scan_code, pressed);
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

fn send(input: INPUT) -> Result<(), EmulationError> {
    // SAFETY: `SendInput` lee `cbsize` bytes de un `INPUT` válido que vive durante la llamada.
    let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
    if sent == 1 {
        Ok(())
    } else {
        // Un evento bloqueado (p. ej. ventana elevada) devuelve 0 con el último error del sistema.
        Err(EmulationError::Os(format!(
            "SendInput: {}",
            io::Error::last_os_error()
        )))
    }
}
