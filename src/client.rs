//! Modo cliente: se conecta al servidor, responde a sus `Ping`, ejecuta la
//! entrada que le cede el servidor, devuelve el control al tocar su borde de
//! retorno y sincroniza el portapapeles de texto en ambos sentidos.
//!
//! Si la conexión falla o se pierde, reintenta cada `RECONNECT_DELAY`.
//! Al desconectarse suelta todas las teclas y botones que quedaron pulsados.

use std::{io, net::SocketAddr, path::PathBuf, time::Duration};

use tokio::{
    io::{split, AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::{
        mpsc::{self, UnboundedReceiver, UnboundedSender},
        watch,
    },
    time::{sleep, timeout},
};
use tracing::{debug, info, warn};

use crate::{
    audio,
    capture::{
        desktop,
        machine::{ClientAction, ClientMachine},
    },
    clipboard::Clipboard,
    config::Edge,
    emulation::{self, InputEmulator},
    link::{CoreEvent, Link},
    net::{self, AbortOnDrop},
    protocol::Message,
    status::Status,
    tls::{self, ClientTls},
    trust::pairing_code,
};

const RECONNECT_DELAY: Duration = Duration::from_secs(2);
/// Tiempo máximo para conectar y completar el handshake TLS.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Tiempo máximo sin noticias del servidor mientras se espera su aprobación. Es algo más que la
/// espera del servidor, que además envía `Ping` cada pocos segundos.
const PAIRING_TIMEOUT: Duration = Duration::from_secs(75);

/// Abre la conexión TCP y, si hay TLS, completa el handshake. Devuelve la huella del servidor.
async fn establish(
    connect: SocketAddr,
    tls: Option<&ClientTls>,
) -> io::Result<(net::BoxedStream, Option<[u8; 32]>)> {
    let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect(connect))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "conexión agotada"))??;
    net::configure_stream(&tcp)?;

    let Some(tls) = tls else {
        return Ok((Box::new(tcp), None));
    };
    // El nombre no se verifica (la confianza va por huella); solo es necesario para el protocolo.
    let name = rustls::pki_types::ServerName::try_from("my-kvm")
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let stream = timeout(CONNECT_TIMEOUT, tls.connector.connect(name, tcp))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "handshake TLS agotado"))??;
    let server_fp = tls::first_fingerprint(stream.get_ref().1.peer_certificates());
    Ok((Box::new(stream), server_fp))
}

/// Resultado de presentarse al servidor.
#[derive(Debug, PartialEq, Eq)]
enum Pairing {
    Accepted,
    Rejected,
}

/// Se presenta al servidor y espera su decisión. Si el servidor no conoce a este equipo, avisa a
/// la interfaz con el código que debe coincidir con el que ve el usuario del servidor.
async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    name: &str,
    own_fp: [u8; 32],
    server_fp: [u8; 32],
    events: &UnboundedSender<CoreEvent>,
    status: &watch::Sender<Status>,
) -> io::Result<Pairing> {
    net::write_message(
        stream,
        &Message::Hello {
            name: name.to_string(),
        },
    )
    .await?;
    loop {
        let msg = timeout(PAIRING_TIMEOUT, net::read_message(stream))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "el servidor no responde"))??;
        match msg {
            Message::Ping => net::write_message(stream, &Message::Pong).await?,
            Message::PairPending => {
                let code = pairing_code(&server_fp, &own_fp);
                info!(%code, "esperando que el servidor apruebe este equipo");
                status.send_replace(Status::Pairing);
                let _ = events.send(CoreEvent::PairCode { code });
            }
            Message::PairAccepted => return Ok(Pairing::Accepted),
            Message::PairRejected => return Ok(Pairing::Rejected),
            other => debug!(?other, "mensaje ignorado antes de la aprobación"),
        }
    }
}

/// Mantiene la conexión con el servidor hasta que `shutdown` se activa.
/// `return_edge`: borde de este equipo por el que se devuelve el control al servidor.
/// `tls`: `Some` para TLS; `None` para conexión en texto plano.
/// `name`: nombre con el que este equipo se presenta al servidor.
/// Devuelve `Err` si el servidor rechaza este equipo: reintentar no serviría de nada.
pub async fn run(
    connect: SocketAddr,
    return_edge: Edge,
    tls: Option<ClientTls>,
    name: String,
    emulator: &mut dyn InputEmulator,
    link: Link,
    audio: audio::Config,
) -> Result<(), String> {
    let Link {
        status,
        mut shutdown,
        mut files,
        events,
        decisions: _decisions,
    } = link;
    let (clip_tx, mut clip_rx) = mpsc::unbounded_channel::<Message>();
    let clipboard = Clipboard::start(clip_tx);
    let own_fp = tls.as_ref().map_or([0; 32], |t| t.fingerprint);

    // Canal de audio propio, en el mismo host que el control pero en su puerto. Se reconecta
    // por su cuenta y termina con la misma señal de parada.
    let _audio = audio.enabled().then(|| {
        let audio_server = SocketAddr::new(connect.ip(), audio.port);
        let (tls, shutdown) = (tls.clone(), shutdown.clone());
        AbortOnDrop(tokio::spawn(audio::connect(
            audio_server,
            audio,
            tls,
            shutdown,
        )))
    });

    let mut result = Ok(());
    loop {
        let attempt = tokio::select! {
            _ = shutdown.changed() => break,
            result = establish(connect, tls.as_ref()) => result,
        };
        match attempt {
            Ok((mut stream, server_fp)) => {
                info!(%connect, tls = tls.is_some(), "conectado al servidor");
                let server_fp = server_fp.unwrap_or([0; 32]);
                let paired = tokio::select! {
                    r = handshake(&mut stream, &name, own_fp, server_fp, &events, &status) => Some(r),
                    _ = shutdown.changed() => None,
                };
                match paired {
                    None => break,
                    Some(Ok(Pairing::Rejected)) => {
                        warn!("el servidor rechazó este equipo");
                        result = Err(crate::i18n::pick(
                            "el servidor rechazó la solicitud de emparejamiento",
                            "the server rejected the pairing request",
                        )
                        .into());
                        break;
                    }
                    Some(Err(e)) => {
                        warn!(%connect, "emparejamiento interrumpido: {e}");
                        status.send_replace(Status::Disconnected);
                    }
                    Some(Ok(Pairing::Accepted)) => {
                        let _ = events.send(CoreEvent::Accepted);
                        status.send_replace(Status::Connected);
                        // Lo copiado mientras no había conexión no se envía de golpe al reconectar.
                        while clip_rx.try_recv().is_ok() {}
                        while files.try_recv().is_ok() {}
                        let mut machine = ClientMachine::new(return_edge, desktop::screen_bounds());
                        let outcome = tokio::select! {
                            r = serve(stream, &mut machine, emulator, &clipboard, &mut clip_rx, &mut files, &status) => Some(r),
                            _ = shutdown.changed() => None,
                        };
                        release(emulator);
                        status.send_replace(Status::Disconnected);
                        match outcome {
                            Some(Ok(())) => info!(%connect, "servidor cerró la conexión"),
                            Some(Err(e)) => warn!(%connect, "conexión perdida: {e}"),
                            None => break,
                        }
                    }
                }
            }
            Err(e) => warn!(%connect, "no se pudo conectar: {e}"),
        }

        info!("reintentando en {} s", RECONNECT_DELAY.as_secs());
        tokio::select! {
            _ = shutdown.changed() => break,
            _ = sleep(RECONNECT_DELAY) => {}
        }
    }
    release(emulator);
    status.send_replace(Status::Disconnected);
    info!("cliente detenido");
    result
}

/// Atiende una conexión hasta que se cierra o falla.
///
/// La lectura va en una tarea propia (`read_message` no es cancelable dentro de
/// un `select!`), así el bucle principal espera a la vez mensajes de red y
/// cambios locales del portapapeles.
async fn serve(
    stream: net::BoxedStream,
    machine: &mut ClientMachine,
    emulator: &mut dyn InputEmulator,
    clipboard: &Clipboard,
    clip_rx: &mut UnboundedReceiver<Message>,
    files: &mut UnboundedReceiver<Vec<PathBuf>>,
    status: &watch::Sender<Status>,
) -> io::Result<()> {
    let (mut reader, mut writer) = split(stream);
    let (in_tx, mut in_rx) = mpsc::unbounded_channel::<io::Result<Message>>();
    let _reader = AbortOnDrop(tokio::spawn(async move {
        loop {
            let item = net::read_message(&mut reader).await;
            let failed = item.is_err();
            if in_tx.send(item).is_err() || failed {
                return;
            }
        }
    }));

    loop {
        tokio::select! {
            incoming = in_rx.recv() => {
                let msg = match incoming {
                    Some(Ok(msg)) => msg,
                    Some(Err(e)) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                    Some(Err(e)) => return Err(e),
                    None => return Ok(()),
                };
                handle(msg, &mut writer, machine, emulator, clipboard).await?;
                status.send_replace(if machine.is_active() {
                    Status::ControllingRemote
                } else {
                    Status::Connected
                });
            }
            Some(paths) = files.recv() => {
                info!(count = paths.len(), "enviando archivos al servidor");
                clipboard.send_files(paths);
            }
            Some(msg) = clip_rx.recv() => {
                debug!("enviando portapapeles al servidor");
                net::write_message(&mut writer, &msg).await?;
            }
        }
    }
}

/// Procesa un mensaje recibido del servidor.
async fn handle<W: AsyncWrite + Unpin>(
    msg: Message,
    writer: &mut W,
    machine: &mut ClientMachine,
    emulator: &mut dyn InputEmulator,
    clipboard: &Clipboard,
) -> io::Result<()> {
    match msg {
        Message::Ping => {
            debug!("Ping recibido, respondiendo Pong");
            net::write_message(writer, &Message::Pong).await?;
        }
        clip if clip.is_clipboard() => {
            debug!("portapapeles recibido del servidor");
            clipboard.write(clip);
        }
        Message::Lock => {
            info!("bloqueo pedido por el servidor");
            if let Err(e) = crate::lock::lock_screen() {
                warn!("no se pudo bloquear este equipo: {e}");
            }
        }
        Message::SwitchToClient => {
            info!("control recibido del servidor");
            // Empezar de cero: una tecla o botón que quedara pulsado de antes enmascararía la entrada.
            release(emulator);
            let cursor = desktop::cursor().unwrap_or_else(|| desktop::screen_bounds().center());
            let actions = machine.on_switch_to_client(cursor);
            run_actions(actions, writer, emulator).await?;
        }
        Message::SwitchToServer => {
            info!("control devuelto al servidor");
            let actions = machine.on_switch_to_server();
            run_actions(actions, writer, emulator).await?;
        }
        other if machine.accepts_input() => {
            if let Message::Key { scan_code, pressed } = other {
                debug!(scan_code, pressed, "tecla recibida del servidor");
            }
            if let Err(e) = emulation::apply(emulator, &other) {
                warn!(?other, "no se pudo emular el evento: {e}");
            }
            if matches!(other, Message::MouseMove { .. }) {
                if let Some(cursor) = desktop::cursor() {
                    let actions = machine.after_move(cursor);
                    run_actions(actions, writer, emulator).await?;
                }
            }
        }
        other => debug!(?other, "entrada ignorada: el cliente no tiene el control"),
    }
    Ok(())
}

/// Ejecuta las acciones de la máquina de estados del cliente.
async fn run_actions<W: AsyncWrite + Unpin>(
    actions: Vec<ClientAction>,
    writer: &mut W,
    emulator: &mut dyn InputEmulator,
) -> io::Result<()> {
    for action in actions {
        match action {
            ClientAction::Warp(point) => desktop::set_cursor(point),
            ClientAction::ReleaseAll => release(emulator),
            ClientAction::Send(msg) => {
                info!(?msg, "control devuelto al servidor");
                net::write_message(writer, &msg).await?;
            }
        }
    }
    Ok(())
}

/// Suelta lo que quedó pulsado para no dejar teclas o botones "atascados".
fn release(emulator: &mut dyn InputEmulator) {
    if let Err(e) = emulator.release_all() {
        warn!("error al soltar teclas y botones pendientes: {e}");
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::duplex;

    use super::*;

    fn channels() -> (
        UnboundedSender<CoreEvent>,
        UnboundedReceiver<CoreEvent>,
        watch::Sender<Status>,
        watch::Receiver<Status>,
    ) {
        let (etx, erx) = mpsc::unbounded_channel();
        let (stx, srx) = watch::channel(Status::Disconnected);
        (etx, erx, stx, srx)
    }

    #[tokio::test]
    async fn known_client_is_accepted_right_away() {
        let (mut client, mut server) = duplex(4096);
        let (etx, mut erx, stx, _srx) = channels();
        let fake = tokio::spawn(async move {
            let hello = net::read_message(&mut server).await.unwrap();
            net::write_message(&mut server, &Message::PairAccepted)
                .await
                .unwrap();
            hello
        });
        let result = handshake(&mut client, "Laptop", [1; 32], [2; 32], &etx, &stx)
            .await
            .unwrap();
        assert_eq!(result, Pairing::Accepted);
        assert_eq!(
            fake.await.unwrap(),
            Message::Hello {
                name: "Laptop".into()
            }
        );
        assert!(
            erx.try_recv().is_err(),
            "no debe pedir código si ya es de confianza"
        );
    }

    #[tokio::test]
    async fn unknown_client_shows_the_code_then_gets_accepted() {
        let (mut client, mut server) = duplex(4096);
        let (etx, mut erx, stx, srx) = channels();
        let fake = tokio::spawn(async move {
            let _ = net::read_message(&mut server).await.unwrap();
            net::write_message(&mut server, &Message::PairPending)
                .await
                .unwrap();
            net::write_message(&mut server, &Message::Ping)
                .await
                .unwrap();
            let pong = net::read_message(&mut server).await.unwrap();
            net::write_message(&mut server, &Message::PairAccepted)
                .await
                .unwrap();
            pong
        });
        let result = handshake(&mut client, "Laptop", [1; 32], [2; 32], &etx, &stx)
            .await
            .unwrap();
        assert_eq!(result, Pairing::Accepted);
        assert_eq!(
            fake.await.unwrap(),
            Message::Pong,
            "debe responder al Ping mientras espera"
        );
        assert_eq!(
            erx.try_recv().unwrap(),
            CoreEvent::PairCode {
                code: pairing_code(&[2; 32], &[1; 32])
            }
        );
        assert_eq!(*srx.borrow(), Status::Pairing);
    }

    #[tokio::test]
    async fn rejection_is_reported() {
        let (mut client, mut server) = duplex(4096);
        let (etx, _erx, stx, _srx) = channels();
        tokio::spawn(async move {
            let _ = net::read_message(&mut server).await.unwrap();
            net::write_message(&mut server, &Message::PairRejected)
                .await
                .unwrap();
        });
        let result = handshake(&mut client, "x", [1; 32], [2; 32], &etx, &stx)
            .await
            .unwrap();
        assert_eq!(result, Pairing::Rejected);
    }

    #[tokio::test]
    async fn closed_connection_is_an_error() {
        let (mut client, server) = duplex(4096);
        drop(server);
        let (etx, _erx, stx, _srx) = channels();
        assert!(handshake(&mut client, "x", [1; 32], [2; 32], &etx, &stx)
            .await
            .is_err());
    }
}
