//! Conexión del canal de audio: quién escucha, quién se conecta y cómo se autentican.
//!
//! - El **servidor** escucha y atiende a un cliente a la vez. Solo acepta a clientes que ya están
//!   emparejados (la misma política de confianza que el canal de control).
//! - El **cliente** se conecta al servidor y reintenta si se corta, igual que el canal de control.
//!
//! En ambos casos: TLS con la identidad del programa (mismo certificado que el de control), luego
//! un intercambio de `Hello` que confirma que los dos papeles son complementarios (uno envía y
//! el otro recibe). Después se entrega la conexión al emisor o al receptor.

use std::{io, net::SocketAddr, time::Duration};

use rustls::pki_types::ServerName;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::watch,
    time::{sleep, timeout},
};
use tokio_rustls::TlsAcceptor;
use tracing::{debug, info, warn};

use super::{
    device, sink, source,
    wire::{self, Peer},
    AudioError, Config, Role,
};
use crate::{
    net::{self, BoxedStream},
    tls::{self, ClientTls},
    trust::{judge, TrustPolicy, Verdict},
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RECONNECT_DELAY: Duration = Duration::from_secs(2);

/// Servidor del canal de audio: escucha en `bind` hasta que llegue la parada.
pub async fn serve(
    bind: SocketAddr,
    config: Config,
    acceptor: Option<TlsAcceptor>,
    policy: TrustPolicy,
    shutdown: watch::Receiver<bool>,
) -> io::Result<()> {
    if !config.enabled() {
        return Ok(());
    }
    let listener = TcpListener::bind(bind).await?;
    info!(%bind, role = ?config.role, tls = acceptor.is_some(), "audio: escuchando");

    let mut stop = shutdown.clone();
    loop {
        tokio::select! {
            _ = stopped(&mut stop) => break,
            accepted = listener.accept() => {
                let (tcp, peer) = match accepted {
                    Ok(conn) => conn,
                    Err(e) => {
                        warn!("audio: error al aceptar conexión: {e}");
                        continue;
                    }
                };
                // Un cliente a la vez: mientras dura su sesión, el resto espera en la cola del
                // sistema. Así no hay dos emisores (o receptores) compitiendo por el dispositivo.
                match serve_peer(tcp, peer, &config, acceptor.as_ref(), &policy, shutdown.clone()).await {
                    Ok(()) => debug!(%peer, "audio: sesión terminada"),
                    Err(e) => warn!(%peer, "audio: sesión rechazada o fallida: {e}"),
                }
            }
        }
    }
    Ok(())
}

async fn serve_peer(
    tcp: TcpStream,
    peer: SocketAddr,
    config: &Config,
    acceptor: Option<&TlsAcceptor>,
    policy: &TrustPolicy,
    shutdown: watch::Receiver<bool>,
) -> Result<(), AudioError> {
    net::configure_stream(&tcp).map_err(AudioError::Io)?;
    let (mut stream, fingerprint): (BoxedStream, Option<[u8; 32]>) = match acceptor {
        None => (Box::new(tcp), None),
        Some(acceptor) => {
            let tls = timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp))
                .await
                .map_err(|_| timed_out("handshake TLS de audio"))?
                .map_err(AudioError::Io)?;
            let fingerprint = tls::first_fingerprint(tls.get_ref().1.peer_certificates());
            (Box::new(tls), fingerprint)
        }
    };

    if !matches!(judge(policy, fingerprint), Verdict::Accept) {
        return Err(AudioError::Io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{peer} no está emparejado; el audio solo se acepta de equipos de confianza"),
        )));
    }

    let theirs = exchange_hello(&mut stream, config.role).await?;
    check_pair(config.role, theirs)?;
    info!(%peer, role = ?config.role, "audio: cliente conectado");
    run_session(stream, config, shutdown).await
}

/// Cliente del canal de audio: conecta con el servidor y reintenta hasta la parada.
pub async fn connect(
    server: SocketAddr,
    config: Config,
    tls: Option<ClientTls>,
    shutdown: watch::Receiver<bool>,
) {
    if !config.enabled() {
        return;
    }
    let mut stop = shutdown.clone();
    loop {
        let outcome = tokio::select! {
            _ = stopped(&mut stop) => break,
            outcome = connect_once(server, &config, tls.as_ref(), shutdown.clone()) => outcome,
        };
        match outcome {
            Ok(()) => info!(%server, "audio: sesión terminada"),
            Err(e) => warn!(%server, "audio: {e}; reintento en {} s", RECONNECT_DELAY.as_secs()),
        }
        tokio::select! {
            _ = stopped(&mut stop) => break,
            _ = sleep(RECONNECT_DELAY) => {}
        }
    }
}

async fn connect_once(
    server: SocketAddr,
    config: &Config,
    tls: Option<&ClientTls>,
    shutdown: watch::Receiver<bool>,
) -> Result<(), AudioError> {
    let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect(server))
        .await
        .map_err(|_| timed_out("conexión de audio"))?
        .map_err(AudioError::Io)?;
    net::configure_stream(&tcp).map_err(AudioError::Io)?;

    let mut stream: BoxedStream = match tls {
        None => Box::new(tcp),
        Some(tls) => {
            // La confianza va por huella (fijada en `tls`); el nombre solo es requerido por el
            // protocolo, igual que en el canal de control.
            let name = ServerName::try_from("my-kvm")
                .map_err(|e| AudioError::Io(io::Error::new(io::ErrorKind::InvalidInput, e)))?;
            let connected = timeout(HANDSHAKE_TIMEOUT, tls.connector.connect(name, tcp))
                .await
                .map_err(|_| timed_out("handshake TLS de audio"))?
                .map_err(AudioError::Io)?;
            Box::new(connected)
        }
    };

    let theirs = exchange_hello(&mut stream, config.role).await?;
    check_pair(config.role, theirs)?;
    info!(%server, role = ?config.role, "audio: conectado al servidor");
    run_session(stream, config, shutdown).await
}

/// Envía nuestro `Hello` y lee el del otro extremo.
async fn exchange_hello(stream: &mut BoxedStream, role: Role) -> Result<Peer, AudioError> {
    let ours = local_peer(role)?;
    timeout(HANDSHAKE_TIMEOUT, async {
        wire::write_hello(stream, ours).await?;
        wire::read_hello(stream).await
    })
    .await
    .map_err(|_| timed_out("intercambio de audio"))?
    .map_err(AudioError::Io)
}

/// Un extremo envía y el otro recibe: dos emisores o dos receptores no tienen sentido.
fn check_pair(role: Role, theirs: Peer) -> Result<(), AudioError> {
    let ours = local_peer(role)?;
    if theirs == ours.counterpart() {
        Ok(())
    } else {
        Err(AudioError::Device(format!(
            "el otro equipo también tiene papel «{}»: uno debe enviar y el otro recibir",
            match theirs {
                Peer::Source => "enviar",
                Peer::Sink => "recibir",
            }
        )))
    }
}

fn local_peer(role: Role) -> Result<Peer, AudioError> {
    match role {
        Role::Send => Ok(Peer::Source),
        Role::Receive => Ok(Peer::Sink),
        Role::Off => Err(AudioError::Device("el audio está desactivado".into())),
    }
}

async fn run_session(
    stream: BoxedStream,
    config: &Config,
    shutdown: watch::Receiver<bool>,
) -> Result<(), AudioError> {
    match config.role {
        Role::Send => {
            let capture = device::open_capture(config.device.as_deref())?;
            info!(
                rate = capture.format.rate,
                channels = capture.format.channels,
                "audio: captura abierta"
            );
            source::run(stream, capture.samples, capture.format, shutdown).await
        }
        Role::Receive => {
            let playback = device::open_playback()?;
            info!(
                rate = playback.format.rate,
                channels = playback.format.channels,
                "audio: reproducción abierta"
            );
            sink::run(stream, playback.ring, playback.format, shutdown).await
        }
        Role::Off => Ok(()),
    }
}

/// Espera hasta que se pida la parada. Si el emisor de la señal desaparece, también termina.
async fn stopped(signal: &mut watch::Receiver<bool>) {
    loop {
        if *signal.borrow() {
            return;
        }
        if signal.changed().await.is_err() {
            return;
        }
    }
}

fn timed_out(what: &'static str) -> AudioError {
    AudioError::Io(io::Error::new(
        io::ErrorKind::TimedOut,
        format!("agotado: {what}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_opposite_roles_pair_up() {
        assert!(check_pair(Role::Send, Peer::Sink).is_ok());
        assert!(check_pair(Role::Receive, Peer::Source).is_ok());
        assert!(check_pair(Role::Send, Peer::Source).is_err());
        assert!(check_pair(Role::Receive, Peer::Sink).is_err());
    }

    #[test]
    fn off_has_no_peer_role() {
        assert!(local_peer(Role::Off).is_err());
    }

    #[tokio::test]
    async fn stopped_resolves_once_the_signal_is_set() {
        let (tx, mut rx) = watch::channel(false);
        let waiter = tokio::spawn(async move { stopped(&mut rx).await });
        tx.send(true).unwrap();
        waiter.await.unwrap();
    }
}
