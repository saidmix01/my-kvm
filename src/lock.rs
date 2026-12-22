//! Bloqueo de la sesión del equipo local.
//!
//! - Windows: `LockWorkStation`.
//! - macOS: `CGSession -suspend` bloquea la sesión de inmediato, con independencia de la opción
//!   «pedir contraseña al reactivar». (`pmset displaysleepnow` solo apagaba la pantalla.)
//! - Otros sistemas: no soportado.

/// Bloquea la sesión de este equipo.
pub fn lock_screen() -> Result<(), String> {
    imp::lock_screen()
}

#[cfg(windows)]
mod imp {
    use windows::Win32::System::Shutdown::LockWorkStation;

    pub fn lock_screen() -> Result<(), String> {
        // SAFETY: no recibe argumentos ni punteros.
        unsafe { LockWorkStation() }.map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::process::Command;

    /// Herramienta del sistema que muestra la pantalla de bloqueo.
    const CGSESSION: &str =
        "/System/Library/CoreServices/Menu Extras/User.menu/Contents/Resources/CGSession";

    pub fn lock_screen() -> Result<(), String> {
        let status = Command::new(CGSESSION)
            .arg("-suspend")
            .status()
            .map_err(|e| format!("no se pudo ejecutar CGSession: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("CGSession terminó con {status}"))
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub fn lock_screen() -> Result<(), String> {
        Err("bloquear la sesión no está soportado en esta plataforma".into())
    }
}
