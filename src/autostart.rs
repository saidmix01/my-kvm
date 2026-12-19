//! Inicio automático con la sesión del usuario.
//!
//! - Windows: valor `my-kvm` en `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (con `reg`).
//! - macOS: un LaunchAgent en `~/Library/LaunchAgents`. Si el programa corre dentro de una `.app`,
//!   se abre la `.app` (así los permisos de Accesibilidad son los de la aplicación).
//! - Otros sistemas: no soportado.
//!
//! Solo toca los archivos o claves de my-kvm. Activarlo o desactivarlo varias veces es seguro.

/// Activa o desactiva el inicio con el sistema.
pub fn set(enabled: bool) -> Result<(), String> {
    imp::set(enabled)
}

#[cfg(any(target_os = "macos", test))]
const LABEL: &str = "com.mykvm.app";

#[cfg(any(target_os = "macos", test))]
fn plist(arguments: &[String]) -> String {
    let items: String = arguments
        .iter()
        .map(|a| format!("        <string>{}</string>\n", escape(a)))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \x20   <key>Label</key><string>{LABEL}</string>\n\
         \x20   <key>ProgramArguments</key>\n    <array>\n{items}    </array>\n\
         \x20   <key>RunAtLoad</key><true/>\n\
         </dict>\n</plist>\n"
    )
}

#[cfg(any(target_os = "macos", test))]
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(windows)]
mod imp {
    use std::{os::windows::process::CommandExt, process::Command};

    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "my-kvm";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn reg_exe() -> std::path::PathBuf {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        std::path::PathBuf::from(root)
            .join("System32")
            .join("reg.exe")
    }

    pub fn set(enabled: bool) -> Result<(), String> {
        let mut command = Command::new(reg_exe());
        if enabled {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            // Entre comillas por si la ruta lleva espacios.
            let value = format!("\"{}\"", exe.display());
            command.args(["add", KEY, "/v", NAME, "/t", "REG_SZ", "/d", &value, "/f"]);
        } else {
            command.args(["delete", KEY, "/v", NAME, "/f"]);
        }
        let output = command
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| crate::tr!("no se pudo ejecutar reg: {e}", "could not run reg: {e}"))?;
        if output.status.success() || !enabled {
            // Borrar una clave que no existe no es un error que importe.
            Ok(())
        } else {
            Err(crate::tr!(
                "no se pudo registrar el inicio con Windows: {}",
                "could not register start with Windows: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::{fs, path::PathBuf};

    use super::{plist, LABEL};

    fn plist_path() -> Result<PathBuf, String> {
        dirs::home_dir()
            .map(|home| {
                home.join("Library/LaunchAgents")
                    .join(format!("{LABEL}.plist"))
            })
            .ok_or_else(|| {
                crate::i18n::pick(
                    "no se encuentra la carpeta personal",
                    "home folder not found",
                )
                .to_string()
            })
    }

    /// Argumentos con los que el sistema lanza la aplicación.
    fn arguments() -> Result<Vec<String>, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let text = exe.to_string_lossy().into_owned();
        Ok(match text.find(".app/Contents/MacOS/") {
            Some(end) => vec![
                "/usr/bin/open".into(),
                "-a".into(),
                text[..end + ".app".len()].to_string(),
            ],
            None => vec![text],
        })
    }

    pub fn set(enabled: bool) -> Result<(), String> {
        let path = plist_path()?;
        if enabled {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&path, plist(&arguments()?)).map_err(|e| e.to_string())
        } else {
            match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub fn set(_enabled: bool) -> Result<(), String> {
        Err(crate::i18n::pick(
            "el inicio con el sistema solo está disponible en Windows y macOS",
            "starting with the system is only available on Windows and macOS",
        )
        .into())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn plist_runs_at_load_and_escapes_paths() {
        let text = super::plist(&["/Applications/A&B <x>/my-kvm".into()]);
        assert!(text.contains("<key>RunAtLoad</key><true/>"));
        assert!(text.contains("<string>/Applications/A&amp;B &lt;x&gt;/my-kvm</string>"));
        assert!(text.contains(super::LABEL));
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    #[test]
    fn unsupported_platforms_report_it() {
        assert!(super::set(true).is_err());
    }
}
