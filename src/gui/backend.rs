//! Ejecuta el servidor o el cliente en segundo plano para la interfaz gráfica.
//!
//! El núcleo corre en un hilo propio con un runtime de `tokio`, así la ventana
//! nunca espera a la red. La GUI lee el estado con `watch` y detiene el núcleo
//! enviando una señal de apagado.

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    thread::{self, JoinHandle},
};

use crate::{
    audio, client,
    config::{Edge, Trust},
    emulation,
    link::{self, CoreEvent, Decision, Handle, Link},
    server,
    status::Status,
    tls::{self, CertPaths},
    trust::{Pairing, TrustPolicy, TrustStore},
};

/// Lo que debe arrancar el backend.
#[derive(Debug, Clone)]
pub enum Plan {
    Server {
        bind: SocketAddr,
        edge: Edge,
        cert: CertPaths,
        clipboard_only: bool,
        /// Nombre con el que este servidor se anuncia en la red.
        name: String,
        /// Clientes ya emparejados.
        trust: Arc<TrustStore>,
        /// Canal de audio compartido (desactivado si el papel es `Off`).
        audio: audio::Config,
    },
    Client {
        connect: SocketAddr,
        edge: Edge,
        fingerprint: [u8; 32],
        /// Dónde guardar la identidad de este cliente.
        identity: Option<CertPaths>,
        /// Nombre con el que este cliente se presenta.
        name: String,
        /// Canal de audio compartido (desactivado si el papel es `Off`).
        audio: audio::Config,
    },
}

/// Núcleo en ejecución. Al soltarlo se detiene.
pub struct Backend {
    handle: Handle,
    error: Arc<Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl Backend {
    pub fn start(plan: Plan) -> Self {
        let (link, handle) = link::pair();
        let error = Arc::new(Mutex::new(None));

        let thread = {
            let error = Arc::clone(&error);
            thread::Builder::new()
                .name("my-kvm-core".into())
                .spawn(move || {
                    if let Err(e) = run_plan(plan, link) {
                        *lock(&error) = Some(e);
                    }
                })
                .ok()
        };
        if thread.is_none() {
            *lock(&error) = Some(
                crate::i18n::pick(
                    "no se pudo crear el hilo del núcleo",
                    "could not create the core thread",
                )
                .into(),
            );
        }

        Self {
            handle,
            error,
            thread,
        }
    }

    pub fn status(&self) -> Status {
        *self.handle.status.borrow()
    }

    /// Pide enviar archivos al otro equipo. Se ignora si el núcleo ya terminó.
    pub fn send_files(&self, paths: Vec<PathBuf>) {
        let _ = self.handle.files.send(paths);
    }

    /// Avisos pendientes del núcleo (solicitudes de emparejamiento, código, aceptación).
    pub fn drain_events(&mut self) -> Vec<CoreEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.handle.events.try_recv() {
            events.push(event);
        }
        events
    }

    /// Responde a una solicitud de emparejamiento del servidor.
    pub fn decide(&self, decision: Decision) {
        let _ = self.handle.decisions.send(decision);
    }

    /// Error con el que terminó el núcleo, si lo hizo.
    pub fn error(&self) -> Option<String> {
        lock(&self.error).clone()
    }

    /// `true` cuando el hilo del núcleo ha terminado (por parada o por error).
    pub fn is_finished(&self) -> bool {
        match &self.thread {
            Some(thread) => thread.is_finished(),
            None => true,
        }
    }

    /// Pide la parada. Es asíncrona: el hilo termina en cuanto suelta la captura.
    pub fn stop(&self) {
        let _ = self.handle.shutdown.send(true);
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Corre el plan en el hilo del núcleo.
fn run_plan(plan: Plan, link: Link) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;

    runtime.block_on(async move {
        match plan {
            Plan::Server {
                bind,
                edge,
                cert,
                clipboard_only,
                name,
                trust,
                audio,
            } => {
                let (acceptor, fingerprint) =
                    tls::server_acceptor(Some(&cert)).map_err(|e| e.to_string())?;
                let policy = TrustPolicy::Approve(Pairing {
                    name,
                    fingerprint,
                    trust,
                });
                server::run(
                    bind,
                    edge,
                    Some(acceptor),
                    clipboard_only,
                    policy,
                    link,
                    audio,
                )
                .await
                .map_err(|e| e.to_string())
            }
            Plan::Client {
                connect,
                edge,
                fingerprint,
                identity,
                name,
                audio,
            } => {
                let client_tls =
                    tls::client_connector(&Trust::Fingerprint(fingerprint), identity.as_ref())
                        .map_err(|e| e.to_string())?;
                let mut emulator = emulation::create().map_err(|e| e.to_string())?;
                client::run(
                    connect,
                    edge,
                    Some(client_tls),
                    name,
                    emulator.as_mut(),
                    link,
                    audio,
                )
                .await
            }
        }
    })
}
