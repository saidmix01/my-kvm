//! Captura de entrada global (servidor) y utilidades de cursor (cliente y servidor).
//!
//! Arquitectura:
//! - Un hilo dedicado por plataforma instala hooks (Windows) o un `CGEventTap`
//!   (macOS) y envía [`RawEvent`]s por un canal `mpsc` sin bloqueo. Nunca se
//!   ejecuta código de captura en el runtime de `tokio`.
//! - El servidor decide con [`machine::ServerMachine`] cuándo ceder el control.
//! - [`InputCapture::grab`] y [`InputCapture::release`] cambian el estado
//!   compartido (`Shared`) que leen los hooks.

// En Linux los backends de Windows/macOS no existen: el código que solo ellos usan es esperado.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

pub mod desktop;
pub mod emergency;
pub mod geometry;
pub mod machine;

#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
mod macos;

use std::{
    fmt,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
        Mutex,
    },
};

use tokio::sync::mpsc::UnboundedSender;

use geometry::Point;

/// Evento crudo de la plataforma, en coordenadas de pantalla.
#[derive(Debug, Clone, PartialEq)]
pub enum RawEvent {
    /// Posición absoluta del cursor mientras NO está capturado.
    Position(Point),
    /// Movimiento relativo mientras está capturado.
    Motion { dx: f64, dy: f64 },
    /// Botón del ratón (índices de `emulation::button`).
    Button { button: u8, pressed: bool },
    /// Rueda: `dy > 0` arriba, `dx > 0` derecha.
    Scroll { dx: f64, dy: f64 },
    /// Tecla por keycode evdev.
    Key { scan_code: u32, pressed: bool },
}

#[derive(Debug)]
pub enum CaptureError {
    Unavailable(String),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(msg) => write!(f, "captura no disponible: {msg}"),
        }
    }
}

impl std::error::Error for CaptureError {}

/// Control del cursor local. La implementación de cada plataforma gestiona
/// los hooks; el servidor solo llama a estos dos métodos.
pub trait InputCapture {
    /// Oculta el cursor local, lo ancla en `anchor` y suprime la entrada local.
    fn grab(&mut self, anchor: Point) -> Result<(), CaptureError>;
    /// Muestra el cursor, lo coloca en `restore` y devuelve la entrada local.
    fn release(&mut self, restore: Point) -> Result<(), CaptureError>;
}

/// Estado compartido entre el hilo de captura (hooks) y el control.
#[derive(Default)]
pub struct Shared {
    pub grabbed: AtomicBool,
    pub anchor: Mutex<Point>,
    /// Puerto Mach del `CGEventTap` (macOS), para re-habilitarlo si el sistema lo desactiva.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub tap_port: AtomicUsize,
    /// Run loop del hilo de captura (macOS), para detenerlo al soltar la captura.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub runloop: AtomicUsize,
    /// Id del hilo de hooks (Windows), para enviarle `WM_QUIT` al soltar la captura.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub thread_id: AtomicU32,
}

impl Shared {
    pub fn is_grabbed(&self) -> bool {
        self.grabbed.load(Ordering::SeqCst)
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn anchor(&self) -> Point {
        *self.anchor.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_anchor(&self, p: Point) {
        *self.anchor.lock().unwrap_or_else(|e| e.into_inner()) = p;
    }
}

/// Arranca el hilo de captura de la plataforma y devuelve su control.
#[cfg(windows)]
pub fn start(events: UnboundedSender<RawEvent>) -> Result<Box<dyn InputCapture>, CaptureError> {
    windows::start(events)
}

/// Arranca el hilo de captura de la plataforma y devuelve su control.
#[cfg(target_os = "macos")]
pub fn start(events: UnboundedSender<RawEvent>) -> Result<Box<dyn InputCapture>, CaptureError> {
    macos::start(events)
}

/// Arranca el hilo de captura de la plataforma y devuelve su control.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn start(events: UnboundedSender<RawEvent>) -> Result<Box<dyn InputCapture>, CaptureError> {
    let _ = events;
    Err(CaptureError::Unavailable(
        "captura solo disponible en Windows y macOS".into(),
    ))
}
