//! Rutas de los archivos de la aplicación, dentro de la carpeta de configuración del usuario
//! (`%APPDATA%\my-kvm` en Windows, `~/Library/Application Support/my-kvm` en macOS,
//! `~/.config/my-kvm` en Linux).

use std::{fs, path::PathBuf};

use crate::tls::CertPaths;

/// Carpeta de configuración de la aplicación, creada si no existe.
pub fn app_dir() -> Option<PathBuf> {
    let dir = dirs::config_dir()?.join("my-kvm");
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Certificado y clave de este equipo cuando actúa de servidor.
pub fn server_cert_paths() -> Option<CertPaths> {
    app_dir().map(|dir| (dir.join("cert.pem"), dir.join("key.pem")))
}

/// Certificado y clave de este equipo cuando actúa de cliente. Su huella es la identidad
/// con la que el servidor reconoce a este equipo.
pub fn client_cert_paths() -> Option<CertPaths> {
    app_dir().map(|dir| (dir.join("client_cert.pem"), dir.join("client_key.pem")))
}

/// Clientes que este servidor ha aceptado.
pub fn trusted_clients_path() -> Option<PathBuf> {
    app_dir().map(|dir| dir.join("trusted_clients.toml"))
}

/// Servidores a los que este cliente ya se ha conectado y aceptó.
pub fn trusted_servers_path() -> Option<PathBuf> {
    app_dir().map(|dir| dir.join("trusted_servers.toml"))
}
