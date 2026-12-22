//! Sincronización del portapapeles entre los dos equipos: texto, imágenes y archivos.
//!
//! `arboard` es bloqueante, así que todo el acceso al portapapeles vive en un
//! hilo dedicado. Ese hilo:
//! - cada `POLL_INTERVAL` lee el contenido local y, solo si cambió, lo envía por un canal
//!   `mpsc` hacia la red;
//! - atiende las escrituras que llegan de la red (`Clipboard::write`).
//!
//! Los archivos copiados (Ctrl+C / Cmd+C) se sincronizan solo en Windows y macOS. El envío
//! se hace en un hilo aparte y el receptor los guarda en `Descargas/my-kvm` y los deja en su
//! portapapeles para pegarlos. Un hash de la lista evita reenviar lo que acaba de llegar de la
//! red y los archivos que ya están dentro de la carpeta de recepción.
//!
//! `Clipboard::send_files` (arrastrar archivos a la ventana) sigue disponible en todos los sistemas.
//!
//! Los errores (p. ej. otra aplicación bloquea el portapapeles, o un archivo
//! demasiado grande) se registran y se reintenta en el siguiente ciclo. Nunca
//! detienen el programa.

mod files;
mod image;
mod sync;
mod transfer;

use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, RecvTimeoutError},
        Mutex,
    },
    thread,
    time::Duration,
};

use tokio::sync::mpsc::UnboundedSender;
use tracing::{debug, info, warn};

use crate::protocol::Message;
use sync::{Content, SyncState};
pub use transfer::note_written;
use transfer::{Receiver, TransferError};

const POLL_INTERVAL: Duration = Duration::from_millis(300);
/// Textos mayores se ignoran: no caben cómodamente en un mensaje de red.
const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// Un envío de archivos a la vez: el contador de la red en `transfer` es global.
static SEND_LOCK: Mutex<()> = Mutex::new(());

enum Command {
    /// Mensaje de la red (texto, imagen o archivos) que debe aplicarse en el portapapeles local.
    Write(Message),
}

/// Manejador del hilo de portapapeles. Su uso nunca bloquea el runtime de tokio.
pub struct Clipboard {
    commands: mpsc::Sender<Command>,
    outgoing: UnboundedSender<Message>,
}

impl Clipboard {
    /// Arranca el hilo. Los cambios locales llegan por `outgoing` como mensajes listos para la red.
    pub fn start(outgoing: UnboundedSender<Message>) -> Self {
        let (commands, rx) = mpsc::channel();
        let worker_outgoing = outgoing.clone();
        thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || worker(rx, worker_outgoing, received_dir()))
            .expect("no se pudo crear el hilo del portapapeles");
        Self { commands, outgoing }
    }

    /// Envía archivos al otro equipo (p. ej. los soltados en la ventana). Lee los archivos en un
    /// hilo aparte, así que no bloquea. Los errores y los límites se registran en el log.
    pub fn send_files(&self, paths: Vec<PathBuf>) {
        spawn_send(paths, self.outgoing.clone());
    }

    /// Aplica un mensaje de portapapeles recibido de la red. No bloquea. Otros mensajes se ignoran.
    pub fn write(&self, msg: Message) {
        if !msg.is_clipboard() {
            return;
        }
        if self.commands.send(Command::Write(msg)).is_err() {
            warn!("el hilo del portapapeles no está disponible");
        }
    }
}

/// Carpeta donde se guardan los archivos recibidos: «Descargas/my-kvm».
fn received_dir() -> PathBuf {
    dirs::download_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("my-kvm")
}

/// Envía archivos en un hilo aparte: puede tardar y no debe frenar el portapapeles.
fn spawn_send(paths: Vec<PathBuf>, outgoing: UnboundedSender<Message>) {
    let count = paths.len();
    let spawned = thread::Builder::new()
        .name("file-send".into())
        .spawn(move || {
            let _guard = SEND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            match transfer::send_files(&paths, |msg| outgoing.send(msg).is_ok()) {
                Ok(()) => info!(count, "archivos enviados"),
                Err(e) => warn!("archivos no enviados: {e}"),
            }
        });
    if let Err(e) = spawned {
        warn!("no se pudo crear el hilo de envío de archivos: {e}");
    }
}

/// Archivos copiados en el portapapeles local. Solo en Windows y macOS.
fn read_files() -> Option<Vec<PathBuf>> {
    if !files::SUPPORTED {
        return None;
    }
    files::read().filter(|paths| !paths.is_empty())
}

/// Archivos que están dentro de la carpeta de recepción: son copias de lo recibido, no se reenvían.
fn in_received_dir(paths: &[PathBuf], received: &Path) -> bool {
    paths.iter().any(|p| p.starts_with(received))
}

/// Contenido leído del portapapeles local.
enum Local {
    Text(String),
    Image(image::Image),
}

impl Local {
    fn content(&self) -> Content<'_> {
        match self {
            Self::Text(text) => Content::Text(text),
            Self::Image(img) => Content::Image {
                width: img.width,
                height: img.height,
                rgba: &img.rgba,
            },
        }
    }

    /// Texto vacío: no se envía nada.
    fn is_empty(&self) -> bool {
        match self {
            Self::Text(text) => text.is_empty(),
            Self::Image(_) => false,
        }
    }

    /// Mensaje listo para la red, o `None` si el contenido supera los límites o no se puede codificar.
    /// Los archivos no pasan por aquí: se envían por partes en `send_local`.
    fn into_message(self) -> Option<Message> {
        match self {
            Self::Text(text) => {
                if text.len() > MAX_TEXT_BYTES {
                    warn!(
                        bytes = text.len(),
                        "texto del portapapeles demasiado grande; no se envía"
                    );
                    return None;
                }
                Some(Message::ClipboardText(text))
            }
            Self::Image(img) => match image::encode(img.width, img.height, &img.rgba) {
                Ok(png) => Some(Message::ClipboardImage {
                    width: img.width,
                    height: img.height,
                    png,
                }),
                Err(e) => {
                    warn!("imagen del portapapeles no enviada: {e}");
                    None
                }
            },
        }
    }
}

/// Acceso al portapapeles del sistema. Se crea perezosamente y se reintenta si falla.
#[derive(Default)]
struct Backend {
    inner: Option<arboard::Clipboard>,
}

impl Backend {
    fn handle(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.inner.is_none() {
            match arboard::Clipboard::new() {
                Ok(clipboard) => self.inner = Some(clipboard),
                Err(e) => {
                    debug!("portapapeles no disponible todavía: {e}");
                    return None;
                }
            }
        }
        self.inner.as_mut()
    }

    /// Contenido actual: texto si lo hay; si no, imagen.
    /// `None` si no hay nada legible en este ciclo.
    fn read(&mut self) -> Option<Local> {
        if let Some(text) = self.read_text() {
            return Some(Local::Text(text));
        }
        self.read_image().map(Local::Image)
    }

    fn read_text(&mut self) -> Option<String> {
        match self.handle()?.get_text() {
            Ok(text) => Some(text),
            Err(e) => {
                debug!("lectura de texto del portapapeles omitida: {e}");
                None
            }
        }
    }

    fn read_image(&mut self) -> Option<image::Image> {
        let data = match self.handle()?.get_image() {
            Ok(data) => data,
            Err(e) => {
                debug!("lectura de imagen del portapapeles omitida: {e}");
                return None;
            }
        };
        let width = u32::try_from(data.width).ok()?;
        let height = u32::try_from(data.height).ok()?;
        Some(image::Image {
            width,
            height,
            rgba: data.bytes.into_owned(),
        })
    }

    fn write_text(&mut self, text: &str) {
        match self.handle() {
            Some(clipboard) => {
                if let Err(e) = clipboard.set_text(text) {
                    debug!("no se pudo escribir texto en el portapapeles: {e}");
                }
            }
            None => debug!("escritura de portapapeles descartada"),
        }
    }

    fn write_image(&mut self, img: &image::Image) {
        match self.handle() {
            Some(clipboard) => {
                let data = arboard::ImageData {
                    width: img.width as usize,
                    height: img.height as usize,
                    bytes: Cow::Borrowed(&img.rgba),
                };
                if let Err(e) = clipboard.set_image(data) {
                    debug!("no se pudo escribir imagen en el portapapeles: {e}");
                }
            }
            None => debug!("escritura de portapapeles descartada"),
        }
    }
}

/// Envía un contenido local. Devuelve `false` si el canal de salida se ha cerrado.
fn send_local(local: Local, outgoing: &UnboundedSender<Message>) -> bool {
    match local.into_message() {
        Some(msg) => outgoing.send(msg).is_ok(),
        None => true,
    }
}

/// Descarta la transferencia en curso tras un error. Los archivos ya completos se conservan.
fn fail_transfer(receiver: &mut Receiver, error: TransferError) {
    warn!("transferencia de archivos descartada: {error}");
    crate::notify::show(
        "my-kvm",
        &crate::tr!(
            "No se pudieron recibir los archivos: {error}",
            "Could not receive the files: {error}"
        ),
    );
    receiver.reset();
}

/// Aplica un mensaje de la red al portapapeles local.
fn apply_remote(
    backend: &mut Backend,
    state: &mut SyncState,
    receiver: &mut Receiver,
    msg: Message,
) {
    match msg {
        Message::ClipboardText(text) => {
            // Primero se marca el hash, luego se escribe: así la lectura siguiente no reenvía el texto.
            state.mark_remote(Content::Text(&text));
            backend.write_text(&text);
        }
        Message::ClipboardImage { width, height, png } => {
            let img = match image::decode(&png) {
                Ok(img) if img.width == width && img.height == height => img,
                Ok(_) => {
                    warn!(
                        width,
                        height, "imagen recibida con dimensiones inconsistentes; descartada"
                    );
                    return;
                }
                Err(e) => {
                    warn!("imagen recibida descartada: {e}");
                    return;
                }
            };
            state.mark_remote(Content::Image {
                width: img.width,
                height: img.height,
                rgba: &img.rgba,
            });
            backend.write_image(&img);
            // El sistema puede devolver otra representación (p. ej. alfa premultiplicado).
            // Se registra lo que devuelve para que la siguiente lectura no lo reenvíe.
            if let Some(back) = backend.read_image() {
                state.mark_remote(Content::Image {
                    width: back.width,
                    height: back.height,
                    rgba: &back.rgba,
                });
            }
        }
        Message::FileStart { id, name, size } => {
            if let Err(e) = receiver.start(id, &name, size) {
                fail_transfer(receiver, e);
            }
        }
        Message::FileChunk { id, data } => {
            if let Err(e) = receiver.chunk(id, &data) {
                fail_transfer(receiver, e);
            }
        }
        Message::FileEnd { id } => {
            if let Err(e) = receiver.end(id) {
                fail_transfer(receiver, e);
            }
        }
        Message::FilesDone { count } => match receiver.finish(count) {
            Ok(paths) => {
                if let Some(missing) = paths.iter().find(|p| !p.exists()) {
                    warn!(
                        "archivo recibido no encontrado en disco: {}",
                        missing.display()
                    );
                    return;
                }
                if files::SUPPORTED {
                    // Primero se marca, luego se escribe: así la lectura siguiente no reenvía la lista.
                    state.mark_remote(Content::Files(&paths[..]));
                    if let Err(e) = files::write(&paths) {
                        warn!("archivos recibidos, pero no se pudieron copiar al portapapeles: {e}");
                    }
                }
                info!(
                    count = paths.len(),
                    first = %paths.first().map_or_else(String::new, |p| p.display().to_string()),
                    "archivos recibidos y guardados"
                );
                let name = paths
                    .first()
                    .and_then(|p| p.file_name())
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let more = match paths.len() {
                    0 | 1 => String::new(),
                    n => crate::tr!(" y {} más", " and {} more", n - 1),
                };
                crate::notify::show(
                    "my-kvm",
                    &crate::tr!(
                        "Recibido: {name}{more}. Guardado en Descargas/my-kvm.",
                        "Received: {name}{more}. Saved in Downloads/my-kvm."
                    ),
                );
            }
            Err(e) => fail_transfer(receiver, e),
        },
        _ => {}
    }
}

fn worker(rx: mpsc::Receiver<Command>, outgoing: UnboundedSender<Message>, received: PathBuf) {
    let mut backend = Backend::default();
    let mut state = SyncState::default();
    let mut receiver = Receiver::new(received.clone());
    let mut seeded = false;

    loop {
        match rx.recv_timeout(POLL_INTERVAL) {
            Ok(Command::Write(msg)) => apply_remote(&mut backend, &mut state, &mut receiver, msg),
            Err(RecvTimeoutError::Timeout) => {
                // Los archivos van antes que el texto: al copiar archivos, el portapapeles puede traer
                // también texto y no se debe enviar la ruta como texto.
                if let Some(paths) = read_files() {
                    let changed = state.observe_local(Content::Files(&paths[..]));
                    if seeded && changed && !in_received_dir(&paths, &received) {
                        spawn_send(paths, outgoing.clone());
                    }
                    seeded = true;
                    continue;
                }
                let Some(local) = backend.read() else {
                    continue;
                };
                if !seeded {
                    // El contenido que ya había al arrancar no se envía, solo se registra.
                    state.observe_local(local.content());
                    seeded = true;
                    continue;
                }
                if local.is_empty() || !state.observe_local(local.content()) {
                    continue;
                }
                if !send_local(local, &outgoing) {
                    return;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}
