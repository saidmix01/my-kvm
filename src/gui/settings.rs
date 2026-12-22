//! Configuración de la interfaz gráfica, guardada en TOML en la carpeta de
//! configuración del usuario (`%APPDATA%\my-kvm` en Windows,
//! `~/Library/Application Support/my-kvm` en macOS, `~/.config/my-kvm` en Linux).

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{audio, config::Edge, i18n::Setting, paths, tr};

/// Papel elegido en la interfaz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    #[default]
    Server,
    Client,
}

/// Última configuración introducida en la interfaz.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuiConfig {
    pub role: Role,
    /// Dirección de escucha del servidor, p. ej. `0.0.0.0:24800`.
    pub bind: String,
    /// Dirección del servidor, p. ej. `192.168.1.10:24800` (modo cliente).
    pub connect: String,
    /// Posición del otro equipo respecto a este.
    pub edge: Edge,
    /// Huella SHA-256 del servidor (modo cliente).
    pub fingerprint: String,
    /// Solo sincroniza el portapapeles: el cursor no pasa al otro equipo (modo servidor).
    pub clipboard_only: bool,
    /// Arranca el servidor o el cliente al abrir la aplicación.
    pub auto_start: bool,
    /// Avisos del sistema al conectar o perder la conexión.
    pub notifications: bool,
    /// Abre la aplicación oculta en la bandeja.
    pub start_minimized: bool,
    /// Abre la aplicación al iniciar sesión en el equipo.
    pub launch_at_login: bool,
    /// Idioma de la interfaz: automático (el del sistema), español o inglés.
    pub language: Setting,
    /// Compartir audio con el otro equipo: enviar lo que suena aquí, recibirlo o nada.
    pub audio: audio::Role,
}

impl Default for GuiConfig {
    fn default() -> Self {
        Self {
            role: Role::Server,
            bind: "0.0.0.0:24800".into(),
            connect: "192.168.1.10:24800".into(),
            edge: Edge::Right,
            fingerprint: String::new(),
            clipboard_only: false,
            auto_start: false,
            notifications: true,
            start_minimized: false,
            launch_at_login: false,
            language: Setting::Auto,
            audio: audio::Role::Off,
        }
    }
}

/// Archivo TOML con la última configuración.
pub fn config_path() -> Option<PathBuf> {
    paths::app_dir().map(|dir| dir.join("gui.toml"))
}

/// Lee la configuración. Si no existe, devuelve la de por defecto. Si está corrupta, devuelve
/// la de por defecto junto con el error, para avisar sin perder el arranque.
pub fn load(path: &Path) -> (GuiConfig, Option<String>) {
    match fs::read_to_string(path) {
        Ok(text) => match toml::from_str(&text) {
            Ok(config) => (config, None),
            Err(e) => (
                GuiConfig::default(),
                Some(tr!("configuración ignorada: {e}", "settings ignored: {e}")),
            ),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => (GuiConfig::default(), None),
        Err(e) => (
            GuiConfig::default(),
            Some(tr!(
                "no se pudo leer la configuración: {e}",
                "could not read settings: {e}"
            )),
        ),
    }
}

/// Guarda la configuración en TOML, creando la carpeta si hace falta.
pub fn save(path: &Path, config: &GuiConfig) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = toml::to_string_pretty(config).map_err(io::Error::other)?;
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("my-kvm-gui-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("gui.toml")
    }

    #[test]
    fn save_and_load_roundtrip() {
        let path = temp_file("roundtrip");
        let config = GuiConfig {
            role: Role::Client,
            bind: "0.0.0.0:4000".into(),
            connect: "10.0.0.5:24800".into(),
            edge: Edge::Top,
            fingerprint: "AB:CD".into(),
            clipboard_only: true,
            auto_start: true,
            notifications: false,
            start_minimized: true,
            launch_at_login: true,
            language: Setting::En,
            audio: audio::Role::Receive,
        };
        save(&path, &config).unwrap();
        let (loaded, error) = load(&path);
        assert_eq!(error, None);
        assert_eq!(loaded, config);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn missing_file_gives_defaults_without_error() {
        let (config, error) = load(&temp_file("missing"));
        assert_eq!(config, GuiConfig::default());
        assert_eq!(error, None);
    }

    #[test]
    fn corrupt_file_gives_defaults_with_error() {
        let path = temp_file("corrupt");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "role = [esto no es toml").unwrap();
        let (config, error) = load(&path);
        assert_eq!(config, GuiConfig::default());
        assert!(error.is_some());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn partial_file_fills_missing_fields_with_defaults() {
        let path = temp_file("partial");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "role = \"client\"\n").unwrap();
        let (config, error) = load(&path);
        assert_eq!(error, None);
        assert_eq!(config.role, Role::Client);
        assert_eq!(config.edge, Edge::Right);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
