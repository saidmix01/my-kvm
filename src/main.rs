//! my-kvm: punto de entrada.
//!
//! - `--mode server`: escucha (por defecto en el puerto 24800) y envía eventos al cliente.
//! - `--mode client`: se conecta al servidor, responde `Ping` con `Pong` y reconecta si se pierde.
//!
//! El servidor captura ratón y teclado; al tocar su borde configurado cede el
//! control al cliente, que lo devuelve al tocar su borde de retorno.

// En Windows, el ejecutable de release es una aplicación gráfica: no abre terminal.
// `console::attach_parent` reconecta la terminal cuando se usa desde la línea de comandos.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod audio;
mod autostart;
mod capture;
mod client;
mod clipboard;
mod config;
mod console;
mod discovery;
mod emulation;
mod gui;
mod i18n;
mod link;
mod lock;
mod net;
mod notify;
mod paths;
mod permissions;
mod protocol;
mod server;
mod status;
mod tls;
mod trust;

use std::process::ExitCode;

use clap::Parser;
use config::{Cli, Settings};
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

/// Abre la interfaz gráfica y devuelve al terminar.
fn launch_gui() -> ExitCode {
    match gui::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            error!("interfaz gráfica: {e}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    console::attach_parent();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    // Sin argumentos (doble clic en el ejecutable) o con --gui: interfaz gráfica.
    if cli.gui || std::env::args_os().len() <= 1 {
        return launch_gui();
    }

    let settings = match Settings::load(&cli) {
        Ok(settings) => settings,
        Err(e) => {
            error!("configuración inválida: {e}");
            return ExitCode::FAILURE;
        }
    };

    match settings {
        Settings::Server {
            bind,
            edge,
            tls,
            clipboard_only,
            audio,
        } => {
            let acceptor = match tls {
                config::ServerTls::Disabled => {
                    warn!("TLS desactivado: el tráfico viaja sin cifrar");
                    None
                }
                config::ServerTls::Enabled { cert } => match tls::server_acceptor(cert.as_ref()) {
                    Ok((acceptor, fp)) => {
                        info!(
                            fingerprint = %tls::format_fingerprint(&fp),
                            "huella SHA-256 del certificado: usa esta en el cliente con --fingerprint"
                        );
                        Some(acceptor)
                    }
                    Err(e) => {
                        error!("no se puede preparar TLS: {e}");
                        return ExitCode::FAILURE;
                    }
                },
            };
            // La línea de comandos no tiene interfaz donde aprobar equipos: acepta a todos.
            // Quien necesite emparejamiento con aprobación debe usar la GUI.
            warn!("modo CLI: se acepta a cualquier cliente que se conecte");
            // El `Handle` se mantiene vivo durante toda la ejecución para que los canales sigan abiertos.
            let (link, _handle) = link::pair();
            match server::run(
                bind,
                edge,
                acceptor,
                clipboard_only,
                trust::TrustPolicy::AcceptAll,
                link,
                audio,
            )
            .await
            {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    error!("error del servidor: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        // El cliente no termina por sí mismo: reintenta hasta que se interrumpe el proceso.
        Settings::Client {
            connect,
            edge,
            tls,
            audio,
        } => {
            let tls = match tls {
                config::ClientTls::Disabled => {
                    warn!("TLS desactivado: el tráfico viaja sin cifrar");
                    None
                }
                config::ClientTls::Enabled(trust) => {
                    if trust == config::Trust::Insecure {
                        warn!("--insecure: el certificado del servidor NO se verifica");
                    }
                    match tls::client_connector(&trust, paths::client_cert_paths().as_ref()) {
                        Ok(client_tls) => Some(client_tls),
                        Err(e) => {
                            error!("no se puede preparar TLS: {e}");
                            return ExitCode::FAILURE;
                        }
                    }
                }
            };
            let mut emulator = match emulation::create() {
                Ok(emulator) => emulator,
                Err(e) => {
                    error!("no se puede inyectar eventos en este sistema: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let (link, _handle) = link::pair();
            match client::run(
                connect,
                edge,
                tls,
                trust::host_name(),
                emulator.as_mut(),
                link,
                audio,
            )
            .await
            {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    error!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}
