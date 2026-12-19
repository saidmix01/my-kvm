//! Bloqueo de la sesión del equipo local.
//!
//! - Windows: `LockWorkStation`.
//! - macOS: apaga la pantalla (`pmset displaysleepnow`); bloquea si en Ajustes está activado
//!   pedir la contraseña al reactivar.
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

    pub fn lock_screen() -> Result<(), String> {
        let status = Command::new("pmset")
            .arg("displaysleepnow")
            .status()
            .map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("pmset terminó con {status}"))
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub fn lock_screen() -> Result<(), String> {
        Err("bloquear la sesión no está soportado en esta plataforma".into())
    }
}
