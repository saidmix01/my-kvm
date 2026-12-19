//! Captura en macOS con `CGEventTap` en un hilo con `CFRunLoop` propio.
//!
//! Con el cursor capturado: se desasocia el ratón del cursor
//! (`CGAssociateMouseAndMouseCursorPosition(false)`), así el cursor queda
//! quieto mientras los deltas siguen llegando, y los eventos se descartan
//! (`CallbackResult::Drop`). Requiere permisos de Accesibilidad y
//! Monitorización de entrada.

use std::{
    ffi::c_void,
    sync::{atomic::Ordering, Arc},
    thread,
};

use core_foundation::{base::TCFType, runloop::CFRunLoop};
use core_foundation_sys::runloop::kCFRunLoopCommonModes;
use core_graphics::{
    display::{CGDisplay, CGPoint},
    event::{
        CGEvent, CGEventFlags, CGEventTap, CGEventTapLocation, CGEventTapOptions,
        CGEventTapPlacement, CGEventType, CallbackResult, EventField,
    },
};
use tokio::sync::mpsc::UnboundedSender;

use super::{geometry::Point, CaptureError, InputCapture, RawEvent, Shared};
use crate::emulation::{button, keymap};

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopStop(run_loop: *mut c_void);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGAssociateMouseAndMouseCursorPosition(connected: bool) -> i32;
    fn CGDisplayHideCursor(display: u32) -> i32;
    fn CGDisplayShowCursor(display: u32) -> i32;
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
}

/// Instala el tap en un hilo propio y devuelve el control de captura.
pub fn start(events: UnboundedSender<RawEvent>) -> Result<Box<dyn InputCapture>, CaptureError> {
    crate::permissions::ensure_accessibility().map_err(CaptureError::Unavailable)?;
    let shared = Arc::new(Shared::default());
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let thread_shared = Arc::clone(&shared);

    thread::Builder::new()
        .name("input-capture".into())
        .spawn(move || tap_thread(events, thread_shared, ready_tx))
        .map_err(|e| CaptureError::Unavailable(e.to_string()))?;

    ready_rx
        .recv()
        .map_err(|e| CaptureError::Unavailable(e.to_string()))?
        .map_err(CaptureError::Unavailable)?;

    Ok(Box::new(MacosCapture { shared }))
}

fn tap_thread(
    events: UnboundedSender<RawEvent>,
    shared: Arc<Shared>,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) {
    let callback_shared = Arc::clone(&shared);
    let interest = vec![
        CGEventType::MouseMoved,
        CGEventType::LeftMouseDragged,
        CGEventType::RightMouseDragged,
        CGEventType::OtherMouseDragged,
        CGEventType::LeftMouseDown,
        CGEventType::LeftMouseUp,
        CGEventType::RightMouseDown,
        CGEventType::RightMouseUp,
        CGEventType::OtherMouseDown,
        CGEventType::OtherMouseUp,
        CGEventType::ScrollWheel,
        CGEventType::KeyDown,
        CGEventType::KeyUp,
        CGEventType::FlagsChanged,
        CGEventType::TapDisabledByTimeout,
        CGEventType::TapDisabledByUserInput,
    ];

    // SAFETY: el tap vive mientras dura el hilo, que también es dueño de su run loop.
    let tap = unsafe {
        CGEventTap::new_unchecked(
            CGEventTapLocation::Session,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            interest,
            move |_proxy, kind, event| handle(&events, &callback_shared, kind, event),
        )
    };
    let Ok(tap) = tap else {
        let _ = ready.send(Err(
            "no se pudo crear el CGEventTap (¿permisos de Accesibilidad?)".into(),
        ));
        return;
    };

    let Ok(source) = tap.mach_port().create_runloop_source(0) else {
        let _ = ready.send(Err("no se pudo crear la fuente del run loop".into()));
        return;
    };
    let run_loop = CFRunLoop::get_current();
    shared
        .runloop
        .store(run_loop.as_concrete_TypeRef() as usize, Ordering::SeqCst);
    // SAFETY: `kCFRunLoopCommonModes` es una constante global de CoreFoundation.
    run_loop.add_source(&source, unsafe { kCFRunLoopCommonModes });
    tap.enable();

    shared.tap_port.store(
        tap.mach_port().as_concrete_TypeRef() as usize,
        Ordering::SeqCst,
    );
    let _ = ready.send(Ok(()));

    // Bloquea este hilo; los eventos llegan por el callback.
    CFRunLoop::run_current();
}

/// Traduce un evento del sistema. Devuelve `Drop` para suprimirlo mientras hay captura.
fn handle(
    events: &UnboundedSender<RawEvent>,
    shared: &Shared,
    kind: CGEventType,
    event: &CGEvent,
) -> CallbackResult {
    let grabbed = shared.is_grabbed();
    let send = |e: RawEvent| {
        let _ = events.send(e);
    };
    let field = |f| event.get_integer_value_field(f);

    match kind {
        CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
            // El sistema desactiva el tap si el callback tarda demasiado: lo reactivamos.
            let port = shared.tap_port.load(Ordering::SeqCst) as *mut c_void;
            if !port.is_null() {
                // SAFETY: el puerto pertenece al tap vivo del hilo de captura.
                unsafe { CGEventTapEnable(port, true) };
            }
            CallbackResult::Keep
        }
        CGEventType::MouseMoved
        | CGEventType::LeftMouseDragged
        | CGEventType::RightMouseDragged
        | CGEventType::OtherMouseDragged => {
            if grabbed {
                send(RawEvent::Motion {
                    dx: field(EventField::MOUSE_EVENT_DELTA_X) as f64,
                    dy: field(EventField::MOUSE_EVENT_DELTA_Y) as f64,
                });
                CallbackResult::Drop
            } else {
                let p = event.location();
                send(RawEvent::Position(Point { x: p.x, y: p.y }));
                CallbackResult::Keep
            }
        }
        CGEventType::LeftMouseDown | CGEventType::LeftMouseUp => {
            let pressed = is_down(kind);
            button_event(events, grabbed, button::LEFT, pressed)
        }
        CGEventType::RightMouseDown | CGEventType::RightMouseUp => {
            let pressed = is_down(kind);
            button_event(events, grabbed, button::RIGHT, pressed)
        }
        CGEventType::OtherMouseDown | CGEventType::OtherMouseUp => {
            let pressed = is_down(kind);
            // Números de botón de macOS: 2 central, 3 atrás, 4 adelante.
            match field(EventField::MOUSE_EVENT_BUTTON_NUMBER) {
                2 => button_event(events, grabbed, button::MIDDLE, pressed),
                3 => button_event(events, grabbed, button::BACK, pressed),
                4 => button_event(events, grabbed, button::FORWARD, pressed),
                _ => CallbackResult::Keep,
            }
        }
        CGEventType::ScrollWheel => {
            if grabbed {
                send(RawEvent::Scroll {
                    dx: field(EventField::SCROLL_WHEEL_EVENT_DELTA_AXIS_2) as f64,
                    dy: field(EventField::SCROLL_WHEEL_EVENT_DELTA_AXIS_1) as f64,
                });
                CallbackResult::Drop
            } else {
                CallbackResult::Keep
            }
        }
        CGEventType::KeyDown | CGEventType::KeyUp => {
            let pressed = is_down(kind);
            key_event(
                events,
                grabbed,
                field(EventField::KEYBOARD_EVENT_KEYCODE) as u16,
                pressed,
            )
        }
        CGEventType::FlagsChanged => {
            // Los modificadores no generan KeyDown/KeyUp: se deduce pulsación de los flags.
            let code = field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
            match modifier_flag(code) {
                Some(flag) => {
                    let pressed = event.get_flags().contains(flag);
                    key_event(events, grabbed, code, pressed)
                }
                None => CallbackResult::Keep,
            }
        }
        _ => CallbackResult::Keep,
    }
}

fn button_event(
    events: &UnboundedSender<RawEvent>,
    grabbed: bool,
    button: u8,
    pressed: bool,
) -> CallbackResult {
    if grabbed {
        let _ = events.send(RawEvent::Button { button, pressed });
        CallbackResult::Drop
    } else {
        CallbackResult::Keep
    }
}

fn key_event(
    events: &UnboundedSender<RawEvent>,
    grabbed: bool,
    mac_code: u16,
    pressed: bool,
) -> CallbackResult {
    // Las teclas se emiten siempre: el servidor necesita los modificadores para el atajo de emergencia.
    if let Some(scan_code) = keymap::evdev_from_mac(mac_code) {
        let _ = events.send(RawEvent::Key { scan_code, pressed });
    }
    if grabbed {
        CallbackResult::Drop
    } else {
        CallbackResult::Keep
    }
}

/// `true` para los eventos de pulsación (no de liberación).
fn is_down(kind: CGEventType) -> bool {
    matches!(
        kind,
        CGEventType::LeftMouseDown
            | CGEventType::RightMouseDown
            | CGEventType::OtherMouseDown
            | CGEventType::KeyDown
    )
}

/// Flag de modificador asociado a un keycode de modificador de macOS.
fn modifier_flag(code: u16) -> Option<CGEventFlags> {
    match code {
        56 | 60 => Some(CGEventFlags::CGEventFlagShift),
        59 | 62 => Some(CGEventFlags::CGEventFlagControl),
        58 | 61 => Some(CGEventFlags::CGEventFlagAlternate),
        55 | 54 => Some(CGEventFlags::CGEventFlagCommand),
        _ => None,
    }
}

fn to_cg(p: Point) -> CGPoint {
    CGPoint { x: p.x, y: p.y }
}

pub struct MacosCapture {
    shared: Arc<Shared>,
}

impl Drop for MacosCapture {
    /// Desactiva el tap y detiene su run loop, para que el hilo de captura termine
    /// y el sistema deje de filtrar el teclado y el ratón.
    fn drop(&mut self) {
        let port = self.shared.tap_port.swap(0, Ordering::SeqCst) as *mut c_void;
        let run_loop = self.shared.runloop.swap(0, Ordering::SeqCst) as *mut c_void;
        // SAFETY: el puerto y el run loop pertenecen al hilo de captura, que sigue vivo
        // hasta que se detiene el run loop. Ambos valores se anulan antes de usarse.
        unsafe {
            if !port.is_null() {
                CGEventTapEnable(port, false);
            }
            if !run_loop.is_null() {
                CFRunLoopStop(run_loop);
            }
        }
    }
}

impl InputCapture for MacosCapture {
    fn grab(&mut self, anchor: Point) -> Result<(), CaptureError> {
        self.shared.set_anchor(anchor);
        let display = CGDisplay::main().id;
        if !self.shared.grabbed.swap(true, Ordering::SeqCst) {
            // SAFETY: funciones de CoreGraphics sin precondiciones de memoria.
            unsafe {
                CGAssociateMouseAndMouseCursorPosition(false);
                CGDisplayHideCursor(display);
            }
        }
        let _ = CGDisplay::warp_mouse_cursor_position(to_cg(anchor));
        Ok(())
    }

    fn release(&mut self, restore: Point) -> Result<(), CaptureError> {
        let display = CGDisplay::main().id;
        if self.shared.grabbed.swap(false, Ordering::SeqCst) {
            // SAFETY: ver `grab`.
            unsafe {
                CGAssociateMouseAndMouseCursorPosition(true);
                CGDisplayShowCursor(display);
            }
        }
        let _ = CGDisplay::warp_mouse_cursor_position(to_cg(restore));
        Ok(())
    }
}
