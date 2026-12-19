//! Consultas y cambios del cursor del sistema (usado por servidor y cliente).

use super::geometry::{Point, Rect};

/// Posición actual del cursor, o `None` si no se puede leer.
#[cfg(windows)]
pub fn cursor() -> Option<Point> {
    use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};

    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: `GetCursorPos` escribe en un `POINT` válido que vive durante la llamada.
    unsafe { GetCursorPos(&mut p) }.ok()?;
    Some(Point {
        x: f64::from(p.x),
        y: f64::from(p.y),
    })
}

/// Coloca el cursor en `p`.
#[cfg(windows)]
pub fn set_cursor(p: Point) {
    use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;

    // SAFETY: `SetCursorPos` solo mueve el cursor; no tiene precondiciones.
    let _ = unsafe { SetCursorPos(p.x.round() as i32, p.y.round() as i32) };
}

/// Rectángulo de la pantalla principal.
#[cfg(windows)]
pub fn screen_bounds() -> Rect {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    // SAFETY: consulta de métricas del sistema sin argumentos de puntero.
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    Rect::from_size(f64::from(w), f64::from(h))
}

/// Posición actual del cursor, o `None` si no se puede leer.
#[cfg(target_os = "macos")]
pub fn cursor() -> Option<Point> {
    use core_graphics::{
        event::CGEvent,
        event_source::{CGEventSource, CGEventSourceStateID},
    };

    let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState).ok()?;
    let event = CGEvent::new(source).ok()?;
    let p = event.location();
    Some(Point { x: p.x, y: p.y })
}

/// Coloca el cursor en `p`.
#[cfg(target_os = "macos")]
pub fn set_cursor(p: Point) {
    use core_graphics::{display::CGDisplay, display::CGPoint};

    let _ = CGDisplay::warp_mouse_cursor_position(CGPoint { x: p.x, y: p.y });
}

/// Rectángulo de la pantalla principal.
#[cfg(target_os = "macos")]
pub fn screen_bounds() -> Rect {
    use core_graphics::display::CGDisplay;

    let b = CGDisplay::main().bounds();
    Rect {
        left: b.origin.x,
        top: b.origin.y,
        right: b.origin.x + b.size.width,
        bottom: b.origin.y + b.size.height,
    }
}

/// Pantalla y cursor estimados en Linux. X11 y Wayland no ofrecen una consulta
/// de cursor común, así que la posición se integra a partir de los movimientos
/// relativos y se acota a la pantalla. No sigue la aceleración del puntero.
#[cfg(target_os = "linux")]
mod estimate {
    use std::sync::{Mutex, MutexGuard};

    use super::{Point, Rect};

    const DEFAULT_SIZE: (f64, f64) = (1920.0, 1080.0);

    static SCREEN: Mutex<Option<Rect>> = Mutex::new(None);
    static CURSOR: Mutex<Option<Point>> = Mutex::new(None);

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_screen(rect: Rect) {
        *lock(&SCREEN) = Some(rect);
    }

    pub fn screen() -> Rect {
        (*lock(&SCREEN)).unwrap_or_else(|| Rect::from_size(DEFAULT_SIZE.0, DEFAULT_SIZE.1))
    }

    pub fn cursor() -> Point {
        let r = screen();
        *lock(&CURSOR).get_or_insert(r.center())
    }

    pub fn set_cursor(p: Point) {
        *lock(&CURSOR) = Some(p);
    }

    pub fn advance(dx: f64, dy: f64) -> Point {
        let r = screen();
        let mut cur = lock(&CURSOR);
        let p = *cur.get_or_insert(r.center());
        let next = step(p, dx, dy, r);
        *cur = Some(next);
        next
    }

    fn step(p: Point, dx: f64, dy: f64, r: Rect) -> Point {
        Point {
            x: (p.x + dx).clamp(r.left, r.right - 1.0),
            y: (p.y + dy).clamp(r.top, r.bottom - 1.0),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const SCREEN: Rect = Rect {
            left: 0.0,
            top: 0.0,
            right: 100.0,
            bottom: 50.0,
        };

        #[test]
        fn movement_is_clamped_to_the_screen() {
            let p = step(Point { x: 10.0, y: 10.0 }, -50.0, 500.0, SCREEN);
            assert_eq!(p, Point { x: 0.0, y: 49.0 });
            let p = step(Point { x: 10.0, y: 10.0 }, 500.0, -500.0, SCREEN);
            assert_eq!(p, Point { x: 99.0, y: 0.0 });
        }

        #[test]
        fn small_movements_accumulate() {
            let p = step(Point { x: 10.0, y: 10.0 }, 3.0, -2.0, SCREEN);
            assert_eq!(p, Point { x: 13.0, y: 8.0 });
        }
    }
}

/// Posición actual del cursor (estimada en Linux).
#[cfg(target_os = "linux")]
pub fn cursor() -> Option<Point> {
    Some(estimate::cursor())
}

/// Coloca la posición estimada del cursor en `p` (Linux no permite mover el cursor real).
#[cfg(target_os = "linux")]
pub fn set_cursor(p: Point) {
    estimate::set_cursor(p);
}

/// Rectángulo de la pantalla principal (configurable en Linux con `set_screen_size`).
#[cfg(target_os = "linux")]
pub fn screen_bounds() -> Rect {
    estimate::screen()
}

/// Avanza la posición estimada del cursor y devuelve la nueva posición (solo Linux).
#[cfg(target_os = "linux")]
pub fn nudge(dx: f64, dy: f64) -> Point {
    estimate::advance(dx, dy)
}

/// Fija el tamaño de la pantalla principal. Solo tiene efecto en Linux.
#[cfg(target_os = "linux")]
pub fn set_screen_size(width: f64, height: f64) {
    estimate::set_screen(Rect::from_size(width, height));
}

/// En Windows y macOS el tamaño se lee del sistema; no hace nada.
#[cfg(not(target_os = "linux"))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn set_screen_size(_width: f64, _height: f64) {}

/// Interpreta un tamaño «ANCHOxALTO», por ejemplo `1920x1080`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_screen(text: &str) -> Option<(f64, f64)> {
    let (w, h) = text.trim().split_once(['x', 'X'])?;
    let w: u32 = w.trim().parse().ok()?;
    let h: u32 = h.trim().parse().ok()?;
    (w > 0 && h > 0).then_some((f64::from(w), f64::from(h)))
}

#[cfg(test)]
mod tests {
    use super::parse_screen;

    #[test]
    fn parses_width_by_height() {
        assert_eq!(parse_screen("1920x1080"), Some((1920.0, 1080.0)));
        assert_eq!(parse_screen(" 800 X 600 "), Some((800.0, 600.0)));
    }

    #[test]
    fn rejects_invalid_sizes() {
        assert_eq!(parse_screen("0x1080"), None);
        assert_eq!(parse_screen("1920"), None);
        assert_eq!(parse_screen("abcxdef"), None);
    }
}

/// Sin soporte en esta plataforma.
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn cursor() -> Option<Point> {
    None
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn set_cursor(_p: Point) {}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn screen_bounds() -> Rect {
    Rect::from_size(1920.0, 1080.0)
}
