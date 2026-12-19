//! Captura en Windows con hooks de bajo nivel (`WH_MOUSE_LL` / `WH_KEYBOARD_LL`).
//!
//! Los hooks viven en un hilo propio con bucle de mensajes. Con el cursor
//! capturado: los eventos de ratón se suprimen, el movimiento se convierte en
//! un delta respecto al ancla (centro de pantalla) y el cursor vuelve al ancla
//! tras cada movimiento. Los eventos inyectados (propios) se ignoran.

use std::{cell::RefCell, sync::Arc, thread};

use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
        ShowCursor, TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG,
        MSLLHOOKSTRUCT, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
        WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN,
        WM_XBUTTONUP,
    },
};

use super::{desktop, geometry::Point, CaptureError, InputCapture, RawEvent, Shared};
use crate::emulation::{button, keymap};

/// `flags` de `MSLLHOOKSTRUCT`: el evento lo generó una aplicación (p. ej. `SetCursorPos`).
const LLMHF_INJECTED: u32 = 0x0000_0001;
/// `flags` de `KBDLLHOOKSTRUCT`.
const LLKHF_EXTENDED: u32 = 0x0000_0001;
const LLKHF_INJECTED: u32 = 0x0000_0010;
/// Identificadores de botón X en la palabra alta de `mouseData`.
const XBUTTON1: u32 = 0x0001;
/// Una muesca de rueda equivale a 120 unidades.
const WHEEL_DELTA: f64 = 120.0;

struct Ctx {
    events: UnboundedSender<RawEvent>,
    shared: Arc<Shared>,
}

thread_local! {
    /// Contexto de los hooks. Los callbacks se ejecutan en el hilo que los instaló.
    static CTX: RefCell<Option<Ctx>> = const { RefCell::new(None) };
}

fn emit(event: RawEvent) {
    CTX.with(|ctx| {
        if let Some(ctx) = ctx.borrow().as_ref() {
            let _ = ctx.events.send(event);
        }
    });
}

fn grabbed() -> bool {
    CTX.with(|ctx| ctx.borrow().as_ref().is_some_and(|c| c.shared.is_grabbed()))
}

fn anchor() -> Point {
    CTX.with(|ctx| {
        ctx.borrow()
            .as_ref()
            .map(|c| c.shared.anchor())
            .unwrap_or_default()
    })
}

/// Pasa el evento al siguiente hook de la cadena.
unsafe fn next(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: los argumentos son los que Windows entregó al callback.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 {
        return unsafe { next(code, wparam, lparam) };
    }
    // SAFETY: con `code >= 0` Windows entrega un `MSLLHOOKSTRUCT` válido en `lparam`.
    let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
    if info.flags & LLMHF_INJECTED != 0 {
        return unsafe { next(code, wparam, lparam) };
    }

    let msg = wparam.0 as u32;
    let grabbed = grabbed();
    let suppress = match msg {
        WM_MOUSEMOVE => {
            if grabbed {
                let a = anchor();
                let dx = f64::from(info.pt.x) - a.x;
                let dy = f64::from(info.pt.y) - a.y;
                // El eco de nuestro propio SetCursorPos llega con delta 0: no se reenvía
                // ni se vuelve a centrar, así no se forma un bucle de eventos.
                if dx != 0.0 || dy != 0.0 {
                    emit(RawEvent::Motion { dx, dy });
                    desktop::set_cursor(a);
                }
            } else {
                emit(RawEvent::Position(Point {
                    x: f64::from(info.pt.x),
                    y: f64::from(info.pt.y),
                }));
            }
            grabbed
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            if grabbed {
                let delta = f64::from((info.mouseData >> 16) as u16 as i16) / WHEEL_DELTA;
                let event = if msg == WM_MOUSEHWHEEL {
                    RawEvent::Scroll { dx: delta, dy: 0.0 }
                } else {
                    RawEvent::Scroll { dx: 0.0, dy: delta }
                };
                emit(event);
            }
            grabbed
        }
        _ => match mouse_button(msg, info.mouseData) {
            Some((button, pressed)) => {
                if grabbed {
                    emit(RawEvent::Button { button, pressed });
                }
                grabbed
            }
            None => false,
        },
    };

    if suppress {
        LRESULT(1)
    } else {
        unsafe { next(code, wparam, lparam) }
    }
}

/// Botón y estado asociados a un mensaje de ratón, si es un botón.
fn mouse_button(msg: u32, mouse_data: u32) -> Option<(u8, bool)> {
    let x_button = || {
        if (mouse_data >> 16) & 0xffff == XBUTTON1 {
            button::BACK
        } else {
            button::FORWARD
        }
    };
    match msg {
        WM_LBUTTONDOWN => Some((button::LEFT, true)),
        WM_LBUTTONUP => Some((button::LEFT, false)),
        WM_RBUTTONDOWN => Some((button::RIGHT, true)),
        WM_RBUTTONUP => Some((button::RIGHT, false)),
        WM_MBUTTONDOWN => Some((button::MIDDLE, true)),
        WM_MBUTTONUP => Some((button::MIDDLE, false)),
        WM_XBUTTONDOWN => Some((x_button(), true)),
        WM_XBUTTONUP => Some((x_button(), false)),
        _ => None,
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 {
        return unsafe { next(code, wparam, lparam) };
    }
    // SAFETY: con `code >= 0` Windows entrega un `KBDLLHOOKSTRUCT` válido en `lparam`.
    let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
    if info.flags.0 & LLKHF_INJECTED != 0 {
        return unsafe { next(code, wparam, lparam) };
    }

    let pressed = match wparam.0 as u32 {
        WM_KEYDOWN | WM_SYSKEYDOWN => true,
        WM_KEYUP | WM_SYSKEYUP => false,
        _ => return unsafe { next(code, wparam, lparam) },
    };

    // Las teclas se emiten siempre: el servidor necesita los modificadores para el atajo de emergencia.
    let extended = info.flags.0 & LLKHF_EXTENDED != 0;
    match keymap::evdev_from_windows(info.scanCode as u16, extended) {
        Some(scan_code) => emit(RawEvent::Key { scan_code, pressed }),
        None => tracing::debug!(
            scan = info.scanCode,
            extended,
            "tecla sin mapeo: no se enviará al cliente"
        ),
    }

    if grabbed() {
        LRESULT(1)
    } else {
        unsafe { next(code, wparam, lparam) }
    }
}

/// Instala los hooks en un hilo propio y devuelve el control de captura.
pub fn start(events: UnboundedSender<RawEvent>) -> Result<Box<dyn InputCapture>, CaptureError> {
    let shared = Arc::new(Shared::default());
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let thread_shared = Arc::clone(&shared);

    thread::Builder::new()
        .name("input-capture".into())
        .spawn(move || hook_thread(events, thread_shared, ready_tx))
        .map_err(|e| CaptureError::Unavailable(e.to_string()))?;

    ready_rx
        .recv()
        .map_err(|e| CaptureError::Unavailable(e.to_string()))?
        .map_err(CaptureError::Unavailable)?;

    Ok(Box::new(WindowsCapture { shared }))
}

fn hook_thread(
    events: UnboundedSender<RawEvent>,
    shared: Arc<Shared>,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) {
    // SAFETY: el id del hilo actual es un valor sin precondiciones.
    let thread_id = unsafe { GetCurrentThreadId() };
    shared
        .thread_id
        .store(thread_id, std::sync::atomic::Ordering::SeqCst);
    CTX.with(|ctx| *ctx.borrow_mut() = Some(Ctx { events, shared }));

    // SAFETY: callbacks `extern "system"` válidos; los hooks globales de bajo nivel no necesitan DLL.
    let mouse = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), None, 0) };
    let keyboard = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0) };
    let hooks = match (mouse, keyboard) {
        (Ok(m), Ok(k)) => Ok((m, k)),
        (Ok(m), Err(e)) => {
            unhook(m);
            Err(e)
        }
        (Err(e), Ok(k)) => {
            unhook(k);
            Err(e)
        }
        (Err(e), Err(_)) => Err(e),
    };
    let (mouse_hook, keyboard_hook) = match hooks {
        Ok(hooks) => hooks,
        Err(e) => {
            let _ = ready.send(Err(e.to_string()));
            return;
        }
    };
    let _ = ready.send(Ok(()));

    // Bucle de mensajes: sin él Windows no invoca los hooks de este hilo.
    // Sale cuando llega WM_QUIT (lo envía `WindowsCapture::drop`).
    let mut msg = MSG::default();
    // SAFETY: bucle estándar de mensajes del hilo que instaló los hooks.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Al salir se desinstalan los hooks; si no, el teclado y el ratón quedarían bloqueados.
    unhook(mouse_hook);
    unhook(keyboard_hook);
}

fn unhook(hook: HHOOK) {
    // SAFETY: `hook` es un HHOOK instalado por este hilo y aún no desinstalado.
    let _ = unsafe { UnhookWindowsHookEx(hook) };
}

pub struct WindowsCapture {
    shared: Arc<Shared>,
}

impl Drop for WindowsCapture {
    fn drop(&mut self) {
        if self.shared.is_grabbed() {
            // SAFETY: restaura la visibilidad del cursor antes de soltar los hooks.
            let _ = unsafe { ShowCursor(true) };
        }
        let thread_id = self
            .shared
            .thread_id
            .load(std::sync::atomic::Ordering::SeqCst);
        if thread_id != 0 {
            // SAFETY: WM_QUIT sin datos adicionales al hilo de captura; hace que GetMessageW termine.
            let _ = unsafe { PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
    }
}

impl InputCapture for WindowsCapture {
    fn grab(&mut self, anchor: Point) -> Result<(), CaptureError> {
        self.shared.set_anchor(anchor);
        if !self
            .shared
            .grabbed
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            // SAFETY: `ShowCursor` solo cambia la visibilidad del cursor.
            let _ = unsafe { ShowCursor(false) };
        }
        desktop::set_cursor(anchor);
        Ok(())
    }

    fn release(&mut self, restore: Point) -> Result<(), CaptureError> {
        if self
            .shared
            .grabbed
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            // SAFETY: ver `grab`.
            let _ = unsafe { ShowCursor(true) };
        }
        desktop::set_cursor(restore);
        Ok(())
    }
}
