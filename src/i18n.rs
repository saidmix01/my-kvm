//! Idioma de la interfaz: español o inglés.
//!
//! El idioma activo es global para que lo lean la ventana, la bandeja y los avisos sin pasarlo
//! de mano en mano. Por defecto se usa el del sistema (`Setting::Auto`) y el usuario puede
//! fijar uno en Ajustes. Los textos se escriben junto a su uso con `tr!`/`pick`, con las dos
//! versiones una al lado de la otra.

use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

/// Idioma de la interfaz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Es,
    En,
}

/// Lo que el usuario eligió en Ajustes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Setting {
    /// Sigue el idioma del sistema.
    #[default]
    Auto,
    Es,
    En,
}

impl Setting {
    /// Idioma que corresponde a esta elección, dado el del sistema.
    pub fn resolve(self, system: Lang) -> Lang {
        match self {
            Self::Auto => system,
            Self::Es => Lang::Es,
            Self::En => Lang::En,
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Fija el idioma activo.
pub fn set(lang: Lang) {
    CURRENT.store(u8::from(lang == Lang::En), Ordering::Relaxed);
}

/// Idioma activo.
pub fn current() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == 1 {
        Lang::En
    } else {
        Lang::Es
    }
}

/// `true` si el idioma activo es el inglés.
pub fn is_en() -> bool {
    current() == Lang::En
}

/// Elige entre las dos versiones de un texto fijo.
pub fn pick(es: &'static str, en: &'static str) -> &'static str {
    if is_en() {
        en
    } else {
        es
    }
}

/// Texto con datos: `tr!("hola {x}", "hello {x}")` o con argumentos como `format!`.
#[macro_export]
macro_rules! tr {
    ($es:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::is_en() {
            format!($en $(, $arg)*)
        } else {
            format!($es $(, $arg)*)
        }
    };
}

/// Idioma que corresponde a una etiqueta como `es-CO`, `es_ES.UTF-8` o `en-US`.
/// Todo lo que no sea español se muestra en inglés.
pub fn from_tag(tag: &str) -> Lang {
    let primary = tag
        .trim()
        .trim_matches('"')
        .split(['-', '_', '.', '@'])
        .next()
        .unwrap_or("");
    if primary.eq_ignore_ascii_case("es") {
        Lang::Es
    } else {
        Lang::En
    }
}

/// Idioma del sistema; inglés si no se puede saber.
pub fn system() -> Lang {
    imp::system().unwrap_or(Lang::En)
}

#[cfg(windows)]
mod imp {
    use super::Lang;

    pub fn system() -> Option<Lang> {
        // SAFETY: función sin parámetros que solo lee la configuración del usuario.
        let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
        // Los 10 bits bajos son el idioma principal; 0x0A es el español.
        Some(if id & 0x3FF == 0x0A {
            Lang::Es
        } else {
            Lang::En
        })
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::process::Command;

    use super::{from_tag, Lang};

    pub fn system() -> Option<Lang> {
        // `defaults read -g AppleLanguages` imprime una lista: ( "es-CO", "en-US" ).
        let out = Command::new("defaults")
            .args(["read", "-g", "AppleLanguages"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let first = text
            .lines()
            .map(|l| l.trim().trim_end_matches(',').trim_matches('"'))
            .find(|l| !l.is_empty() && *l != "(" && *l != ")")?;
        Some(from_tag(first))
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::{from_tag, Lang};

    pub fn system() -> Option<Lang> {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty() && v != "C" && v != "POSIX")
            .map(|v| from_tag(&v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_map_to_a_language() {
        assert_eq!(from_tag("es-CO"), Lang::Es);
        assert_eq!(from_tag("es_ES.UTF-8"), Lang::Es);
        assert_eq!(from_tag("\"es-419\""), Lang::Es);
        assert_eq!(from_tag("ES"), Lang::Es);
        assert_eq!(from_tag("en-US"), Lang::En);
        assert_eq!(from_tag("fr_FR"), Lang::En);
        assert_eq!(from_tag("esperanto"), Lang::En);
        assert_eq!(from_tag(""), Lang::En);
    }

    #[test]
    fn auto_follows_the_system_and_manual_wins() {
        assert_eq!(Setting::Auto.resolve(Lang::Es), Lang::Es);
        assert_eq!(Setting::Auto.resolve(Lang::En), Lang::En);
        assert_eq!(Setting::Es.resolve(Lang::En), Lang::Es);
        assert_eq!(Setting::En.resolve(Lang::Es), Lang::En);
    }

    #[test]
    fn setting_is_stored_as_lowercase_text() {
        #[derive(Serialize, Deserialize)]
        struct W {
            language: Setting,
        }
        let text = toml::to_string(&W {
            language: Setting::En,
        })
        .unwrap();
        assert_eq!(text.trim(), "language = \"en\"");
        let back: W = toml::from_str("language = \"auto\"").unwrap();
        assert_eq!(back.language, Setting::Auto);
    }
}
