//! Canales entre el núcleo (servidor o cliente) y quien lo maneja: la interfaz gráfica o la
//! línea de comandos.
//!
//! El núcleo recibe un [`Link`] y quien lo maneja se queda con el [`Handle`] correspondiente.

use std::path::PathBuf;

use tokio::sync::{
    mpsc::{self, UnboundedReceiver, UnboundedSender},
    watch,
};

use crate::status::Status;

/// Aviso del núcleo a la interfaz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreEvent {
    /// Servidor: un equipo desconocido pide conectarse y hay que aprobarlo o rechazarlo.
    PairRequest {
        id: u64,
        name: String,
        /// Código que debe verse igual en el otro equipo.
        code: String,
    },
    /// Servidor: la solicitud `id` ya no está pendiente (el cliente se fue o se agotó el tiempo).
    PairCancelled { id: u64 },
    /// Cliente: el servidor no conoce a este equipo; espera su aprobación. Muestra el código.
    PairCode { code: String },
    /// Cliente: el servidor aceptó a este equipo.
    Accepted,
}

/// Respuesta de la interfaz a una solicitud de emparejamiento.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Accept(u64),
    Reject(u64),
}

/// Lado del núcleo.
pub struct Link {
    pub status: watch::Sender<Status>,
    pub shutdown: watch::Receiver<bool>,
    /// Archivos que la interfaz quiere enviar al otro equipo.
    pub files: UnboundedReceiver<Vec<PathBuf>>,
    pub events: UnboundedSender<CoreEvent>,
    pub decisions: UnboundedReceiver<Decision>,
}

/// Lado de quien maneja el núcleo.
pub struct Handle {
    pub status: watch::Receiver<Status>,
    pub shutdown: watch::Sender<bool>,
    pub files: UnboundedSender<Vec<PathBuf>>,
    pub events: UnboundedReceiver<CoreEvent>,
    pub decisions: UnboundedSender<Decision>,
}

/// Crea los dos extremos conectados entre sí.
pub fn pair() -> (Link, Handle) {
    let (status_tx, status_rx) = watch::channel(Status::Disconnected);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (files_tx, files_rx) = mpsc::unbounded_channel();
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let (decisions_tx, decisions_rx) = mpsc::unbounded_channel();
    (
        Link {
            status: status_tx,
            shutdown: shutdown_rx,
            files: files_rx,
            events: events_tx,
            decisions: decisions_rx,
        },
        Handle {
            status: status_rx,
            shutdown: shutdown_tx,
            files: files_tx,
            events: events_rx,
            decisions: decisions_tx,
        },
    )
}
