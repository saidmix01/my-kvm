//! Notificaciones del sistema.
//!
//! - macOS: `osascript` (`display notification`).
//! - Windows: un aviso emergente de Windows PowerShell, que ya está registrado como origen de avisos.
//! - Otros sistemas: no hace nada.
//!
//! El texto se pasa como argumentos o variables de entorno, nunca dentro del script, para que un
//! nombre de equipo con comillas o símbolos no pueda alterar lo que se ejecuta.
//! Se lanza en un hilo propio: mostrar un aviso tarda y no debe bloquear la ventana.

use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Activa o desactiva todos los avisos (lo decide el ajuste de la interfaz).
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// Muestra un aviso con título y texto. No espera a que termine ni informa de fallos.
pub fn show(title: &str, body: &str) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let (title, body) = (title.to_string(), body.to_string());
    let _ = std::thread::Builder::new()
        .name("notify".into())
        .spawn(move || imp::show(&title, &body));
}

#[cfg(target_os = "macos")]
mod imp {
    use std::process::Command;

    pub fn show(title: &str, body: &str) {
        let _ = Command::new("osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
                title,
                body,
            ])
            .output();
    }
}

#[cfg(windows)]
mod imp {
    use std::{os::windows::process::CommandExt, process::Command};

    /// No abrir ninguna ventana de consola.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// Origen de avisos de Windows PowerShell: Windows solo muestra avisos de orígenes registrados.
    const SCRIPT: &str = "\
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; \
$xml = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
$text = $xml.GetElementsByTagName('text'); \
$text.Item(0).AppendChild($xml.CreateTextNode($env:MYKVM_TITLE)) | Out-Null; \
$text.Item(1).AppendChild($xml.CreateTextNode($env:MYKVM_BODY)) | Out-Null; \
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml); \
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe').Show($toast)";

    fn powershell_exe() -> std::path::PathBuf {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        std::path::PathBuf::from(root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe")
    }

    pub fn show(title: &str, body: &str) {
        let _ = Command::new(powershell_exe())
            .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
            .env("MYKVM_TITLE", title)
            .env("MYKVM_BODY", body)
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub fn show(_title: &str, _body: &str) {}
}

#[cfg(test)]
mod tests {
    #[test]
    fn showing_a_notification_never_panics() {
        super::show("my-kvm", "Prueba \"con\" comillas y $símbolos");
    }
}
