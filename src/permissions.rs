//! Permisos del sistema que la aplicación necesita.
//!
//! En macOS, inyectar y capturar ratón y teclado exige el permiso de Accesibilidad.
//! Sin él, el sistema descarta los eventos en silencio y el ratón «se pierde» al pasar
//! al equipo. Por eso se comprueba antes de conectar: si falta, se solicita al sistema
//! (así la app aparece en la lista), se abre Ajustes en esa sección y se rechaza el arranque.
//!
//! En otras plataformas no hay nada que pedir.

/// Comprueba el permiso de Accesibilidad. Si falta, lo solicita, abre Ajustes y devuelve un error
/// que explica qué hacer.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn ensure_accessibility() -> Result<(), String> {
    imp::ensure_accessibility()
}

#[cfg(target_os = "macos")]
mod imp {
    use std::process::Command;

    use core_foundation::{
        base::TCFType,
        boolean::CFBoolean,
        dictionary::CFDictionary,
        string::{CFString, CFStringRef},
    };
    use core_foundation_sys::dictionary::CFDictionaryRef;

    /// Sección de Accesibilidad dentro de Privacidad y seguridad.
    const SETTINGS_URL: &str =
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

    #[allow(non_upper_case_globals)]
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        static kAXTrustedCheckOptionPrompt: CFStringRef;
        fn AXIsProcessTrusted() -> bool;
        fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    }

    pub fn ensure_accessibility() -> Result<(), String> {
        // SAFETY: función C sin argumentos que solo consulta el estado del permiso.
        if unsafe { AXIsProcessTrusted() } {
            return Ok(());
        }

        // Con la opción de aviso, el sistema registra la app en la lista de Accesibilidad
        // (para que solo haya que activar el interruptor) y muestra su diálogo.
        // SAFETY: la constante es una cadena global del sistema que vive todo el proceso.
        let key = unsafe { CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt) };
        let options = CFDictionary::from_CFType_pairs(&[(key, CFBoolean::true_value())]);
        // SAFETY: `options` es un diccionario válido durante la llamada.
        let _ = unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) };

        if let Err(e) = Command::new("open").arg(SETTINGS_URL).spawn() {
            tracing::warn!("no se pudo abrir Ajustes del sistema: {e}");
        }
        Err(
            "falta el permiso de Accesibilidad: se abrió Ajustes del sistema. \
             Actívalo para my-kvm (o para tu terminal si lo ejecutas desde ella) y \
             vuelve a pulsar Conectar"
                .into(),
        )
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn ensure_accessibility() -> Result<(), String> {
        Ok(())
    }
}
