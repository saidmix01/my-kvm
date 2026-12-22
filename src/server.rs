//! Modo servidor: captura la entrada local y, cuando el cursor cruza el borde
//! configurado, cede el control al cliente conectado.
//!
//! Estructura:
//! - **Captura**: un hilo dedicado (`capture`) envía `RawEvent`s por un canal `mpsc`.
//! - **Bucle principal** (`run`): único dueño de la máquina de estados, de la
//!   captura y de la sesión activa. Nunca espera a la red: solo encola mensajes.
//! - **Sesión** (`Session`): por cliente, una tarea lectora y una escritora
//!   (que también envía los `Ping`). Informan al bucle principal por `SessionEvent`.

use std::{
    io,
    net::SocketAddr,
    sync::Arc,
    time::Duration,
};

use tokio::{
    io::{split, ReadHalf, WriteHalf},
    net::TcpListener,
    sync::{
        mpsc::{self, UnboundedReceiver, UnboundedSender},
        Semaphore,
    },
    task::JoinHandle,
    time::{interval, sleep, timeout},
};
use tokio_rustls::TlsAcceptor;
use tracing::{debug, error, info, warn};

use crate::{
    audio,
    capture::{
        self, desktop,
        machine::{Action, ServerMachine},
        InputCapture, RawEvent,
    },
    clipboard::Clipboard,
    config::Edge,
    discovery,
    link::{CoreEvent, Decision, Link},
    net::{self, AbortOnDrop},
    protocol::Message,
    status::Status,
    tls,
    trust::{judge, sanitize_name, TrustPolicy, Verdict},
};

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
/// Sin ningún mensaje del cliente durante este tiempo, la sesión se da por perdida.
/// Cubre cortes silenciosos (cable, Wi-Fi, equipo colgado) que TCP no detecta por sí solo.
const PEER_TIMEOUT: Duration = Duration::from_secs(15);
/// Tiempo máximo para el handshake TLS de un cliente; evita conexiones colgadas.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Tiempo que se da a un cliente conectado para presentarse con `Hello`.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Tiempo que espera la aprobación del usuario antes de rechazar al cliente.
const PAIR_TIMEOUT: Duration = Duration::from_secs(60);
/// Margen para que el rechazo llegue al cliente antes de cerrar la conexión.
const REJECT_FLUSH: Duration = Duration::from_millis(500);
/// Límite de handshakes TLS simultáneos para evitar agotamiento de tareas.
const MAX_CONCURRENT_HANDSHAKES: usize = 16;

/// Eventos que las tareas de sesión envían al bucle principal.
#[derive(Debug)]
enum SessionEvent {
    /// El cliente se presenta con el nombre de su equipo.
    Hello(u64, String),
    /// El cliente devuelve el control al servidor.
    SwitchToServer(u64),
    /// La conexión del cliente ha terminado (o ha fallado).
    Gone(u64),
    /// El cliente envía su portapapeles (texto, imagen o archivos).
    Clipboard(u64, Message),
    /// El cliente no se presentó a tiempo.
    HelloTimeout(u64),
    /// El usuario no respondió a la solicitud de emparejamiento a tiempo.
    PairTimeout(u64),
}

/// En qué punto del emparejamiento está una conexión.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Approval {
    /// Conectado pero sin presentarse todavía.
    AwaitingHello,
    /// Desconocido: espera la decisión del usuario.
    Pending,
    /// Puede enviar y recibir entrada.
    Approved,
    /// Rechazado: se cierra en un instante.
    Closing,
}

/// Cliente conectado. Al soltarlo se abortan sus tareas.
struct Session {
    id: u64,
    /// Cola de salida sin límite: el bucle principal nunca se bloquea y el orden se conserva.
    out: UnboundedSender<Message>,
    tasks: Vec<JoinHandle<()>>,
    /// Huella del certificado del cliente, si presentó uno.
    fingerprint: Option<[u8; 32]>,
    name: String,
    approval: Approval,
}

impl Session {
    fn start(
        id: u64,
        stream: net::BoxedStream,
        fingerprint: Option<[u8; 32]>,
        events: UnboundedSender<SessionEvent>,
    ) -> Self {
        let (reader, writer) = split(stream);
        let (out, out_rx) = mpsc::unbounded_channel();
        let tasks = vec![
            tokio::spawn(read_loop(id, reader, events.clone())),
            tokio::spawn(write_loop(id, writer, out_rx, events)),
        ];
        Self {
            id,
            out,
            tasks,
            fingerprint,
            name: "Equipo desconocido".into(),
            approval: Approval::AwaitingHello,
        }
    }

    /// Deja entrar al cliente y se lo comunica.
    fn approve(&mut self) {
        self.approval = Approval::Approved;
        let _ = self.out.send(Message::PairAccepted);
    }

    /// Rechaza al cliente y cierra la conexión tras un instante, para que reciba el aviso.
    fn reject(&mut self, events: &UnboundedSender<SessionEvent>) {
        self.approval = Approval::Closing;
        let _ = self.out.send(Message::PairRejected);
        let (id, events) = (self.id, events.clone());
        tokio::spawn(async move {
            sleep(REJECT_FLUSH).await;
            let _ = events.send(SessionEvent::Gone(id));
        });
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Escucha en `bind`, captura la entrada local y atiende a un cliente a la vez.
/// Con `acceptor`, cada conexión se cifra con TLS; sin él, el tráfico va en texto plano.
/// Con `clipboard_only`, el cursor nunca pasa al cliente: solo se sincroniza el portapapeles.
/// `policy` decide quién puede entrar; con `TrustPolicy::Approve`, el servidor además se anuncia
/// en la red y pide aprobación para los clientes desconocidos.
pub async fn run(
    bind: SocketAddr,
    edge: Edge,
    acceptor: Option<TlsAcceptor>,
    clipboard_only: bool,
    policy: TrustPolicy,
    link: Link,
    audio: audio::Config,
) -> io::Result<()> {
    let Link {
        status,
        mut shutdown,
        mut files,
        events: ui,
        mut decisions,
    } = link;

    // Primero la captura: si no está disponible, no se abre el puerto.
    let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<RawEvent>();
    let mut capture = capture::start(raw_tx).map_err(io::Error::other)?;
    let bounds = desktop::screen_bounds();
    info!(?bounds, "captura de entrada iniciada");
    let mut machine = ServerMachine::new(edge, bounds);

    let (clip_tx, mut clip_rx) = mpsc::unbounded_channel::<Message>();
    let clipboard = Clipboard::start(clip_tx);

    // Canal de audio propio: corre con el mismo TLS y la misma política de confianza, pero en
    // su puerto y con su propio ciclo de vida. Se detiene con la misma señal de parada.
    let _audio = audio.enabled().then(|| {
        let audio_bind = SocketAddr::new(bind.ip(), audio.port);
        let (acceptor, policy, shutdown) = (acceptor.clone(), policy.clone(), shutdown.clone());
        AbortOnDrop(tokio::spawn(async move {
            if let Err(e) = audio::serve(audio_bind, audio, acceptor, policy, shutdown).await {
                error!("audio: no se puede escuchar en {audio_bind}: {e}");
            }
        }))
    });

    let listener = TcpListener::bind(bind).await?;
    info!(%bind, ?edge, tls = acceptor.is_some(), clipboard_only, "servidor escuchando");

    let _announce = match &policy {
        TrustPolicy::Approve(pairing) => Some(AbortOnDrop(tokio::spawn(discovery::announce(
            pairing.name.clone(),
            bind.port(),
            pairing.fingerprint,
        )))),
        TrustPolicy::AcceptAll => None,
    };

    let (incoming_tx, mut incoming_rx) =
        mpsc::channel::<(net::BoxedStream, SocketAddr, Option<[u8; 32]>)>(8);
    tokio::spawn(accept_loop(listener, acceptor, incoming_tx));

    let (session_tx, mut session_rx) = mpsc::unbounded_channel::<SessionEvent>();
    let mut session: Option<Session> = None;
    let mut next_id = 0_u64;

    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            Some((stream, peer, fingerprint)) = incoming_rx.recv() => {
                if let Some(current) = session.as_ref() {
                    let can_preempt = current.approval != Approval::Approved
                        && matches!(
                            (&policy, fingerprint),
                            (TrustPolicy::Approve(p), Some(fp)) if p.trust.contains(&fp)
                        );
                    if !can_preempt {
                        warn!(%peer, "ya hay un cliente conectado; conexión rechazada");
                        continue;
                    }
                    if current.approval == Approval::Pending {
                        let _ = ui.send(CoreEvent::PairCancelled { id: current.id });
                    }
                    warn!(%peer, "cliente de confianza reemplaza una sesión pendiente");
                    drop(session.take());
                }
                next_id += 1;
                info!(%peer, "conexión recibida; esperando que el cliente se presente");
                session = Some(Session::start(next_id, stream, fingerprint, session_tx.clone()));
                after(HELLO_TIMEOUT, &session_tx, SessionEvent::HelloTimeout(next_id));
            }
            Some(event) = raw_rx.recv() => {
                let connected = is_approved(session.as_ref());
                let actions = machine.on_raw(event, connected && !clipboard_only);
                apply(capture.as_mut(), session.as_ref(), actions);
            }
            Some(paths) = files.recv() => {
                if is_approved(session.as_ref()) {
                    info!(count = paths.len(), "enviando archivos al cliente");
                    clipboard.send_files(paths);
                } else {
                    warn!("archivos descartados: no hay cliente conectado");
                }
            }
            Some(msg) = clip_rx.recv() => {
                match session.as_ref().filter(|s| s.approval == Approval::Approved) {
                    Some(s) => {
                        if s.out.send(msg).is_err() {
                            warn!("no se pudo enviar el portapapeles al cliente");
                        }
                    }
                    None => debug!("cambio de portapapeles descartado: no hay cliente"),
                }
            }
            Some(decision) = decisions.recv() => {
                answer(&mut session, decision, &policy, &session_tx);
            }
            Some(event) = session_rx.recv() => {
                let actions = match event {
                    SessionEvent::Hello(id, name) if awaiting(&session, id, Approval::AwaitingHello) => {
                        let keep = session
                            .as_mut()
                            .is_some_and(|s| on_hello(s, &name, &policy, &ui, &session_tx));
                        if !keep {
                            session = None;
                        }
                        Vec::new()
                    }
                    SessionEvent::HelloTimeout(id) if awaiting(&session, id, Approval::AwaitingHello) => {
                        warn!("el cliente no se presentó a tiempo; conexión cerrada");
                        session = None;
                        Vec::new()
                    }
                    SessionEvent::PairTimeout(id) if awaiting(&session, id, Approval::Pending) => {
                        info!("solicitud de emparejamiento sin respuesta; rechazada");
                        let _ = ui.send(CoreEvent::PairCancelled { id });
                        if let Some(s) = session.as_mut() {
                            s.reject(&session_tx);
                        }
                        Vec::new()
                    }
                    SessionEvent::Clipboard(id, msg) if awaiting(&session, id, Approval::Approved) => {
                        clipboard.write(msg);
                        Vec::new()
                    }
                    SessionEvent::SwitchToServer(id) if awaiting(&session, id, Approval::Approved) => {
                        machine.on_client_switch_to_server()
                    }
                    SessionEvent::Gone(id) if is_current(&session, id) => {
                        if awaiting(&session, id, Approval::Pending) {
                            let _ = ui.send(CoreEvent::PairCancelled { id });
                        }
                        session = None;
                        info!("cliente desconectado");
                        machine.on_remote_ended()
                    }
                    _ => Vec::new(),
                };
                apply(capture.as_mut(), session.as_ref(), actions);
            }
        }
        status.send_replace(status_of(session.as_ref(), machine.is_remote()));
    }

    // Parada: devolver la entrada local antes de soltar la captura (lo que deshace los hooks).
    if machine.is_remote() {
        apply(
            capture.as_mut(),
            session.as_ref(),
            machine.on_remote_ended(),
        );
    }
    status.send_replace(Status::Disconnected);
    info!("servidor detenido");
    Ok(())
}

/// Envía `event` al bucle principal pasado `delay`.
fn after(delay: Duration, events: &UnboundedSender<SessionEvent>, event: SessionEvent) {
    let events = events.clone();
    tokio::spawn(async move {
        sleep(delay).await;
        let _ = events.send(event);
    });
}

/// Evalúa a un cliente que acaba de presentarse. Devuelve `false` si hay que cerrarlo.
fn on_hello(
    s: &mut Session,
    name: &str,
    policy: &TrustPolicy,
    ui: &UnboundedSender<CoreEvent>,
    events: &UnboundedSender<SessionEvent>,
) -> bool {
    s.name = sanitize_name(name);
    match judge(policy, s.fingerprint) {
        Verdict::Accept => {
            info!(name = %s.name, "cliente aceptado");
            s.approve();
            true
        }
        Verdict::Reject => {
            warn!(name = %s.name, "cliente sin certificado: conexión rechazada");
            false
        }
        Verdict::Ask { code } => {
            info!(name = %s.name, %code, "equipo desconocido: se pide aprobación al usuario");
            s.approval = Approval::Pending;
            let _ = s.out.send(Message::PairPending);
            let _ = ui.send(CoreEvent::PairRequest {
                id: s.id,
                name: s.name.clone(),
                code,
            });
            after(PAIR_TIMEOUT, events, SessionEvent::PairTimeout(s.id));
            true
        }
    }
}

/// Aplica la respuesta del usuario a una solicitud pendiente.
fn answer(
    session: &mut Option<Session>,
    decision: Decision,
    policy: &TrustPolicy,
    events: &UnboundedSender<SessionEvent>,
) {
    let id = match decision {
        Decision::Accept(id) | Decision::Reject(id) => id,
    };
    let Some(s) = session
        .as_mut()
        .filter(|s| s.id == id && s.approval == Approval::Pending)
    else {
        return;
    };
    match decision {
        Decision::Accept(_) => {
            if let (TrustPolicy::Approve(pairing), Some(fp)) = (policy, s.fingerprint) {
                if let Err(e) = pairing.trust.add(&s.name, &fp) {
                    warn!("no se pudo recordar al equipo emparejado: {e}");
                }
            }
            info!(name = %s.name, "emparejamiento aceptado");
            s.approve();
        }
        Decision::Reject(_) => {
            info!(name = %s.name, "emparejamiento rechazado");
            s.reject(events);
        }
    }
}

fn is_approved(session: Option<&Session>) -> bool {
    session.is_some_and(|s| s.approval == Approval::Approved)
}

/// Estado publicado a la GUI a partir de la sesión y de la máquina de estados.
fn status_of(session: Option<&Session>, remote: bool) -> Status {
    match (session.map(|s| s.approval), remote) {
        (_, true) => Status::ControllingRemote,
        (Some(Approval::Approved), false) => Status::Connected,
        (Some(Approval::Pending), false) => Status::Pairing,
        _ => Status::Disconnected,
    }
}

fn is_current(session: &Option<Session>, id: u64) -> bool {
    session.as_ref().is_some_and(|s| s.id == id)
}

/// `true` si la sesión `id` existe y está en el estado indicado.
fn awaiting(session: &Option<Session>, id: u64, approval: Approval) -> bool {
    session
        .as_ref()
        .is_some_and(|s| s.id == id && s.approval == approval)
}

/// Ejecuta las acciones de la máquina de estados.
fn apply(capture: &mut dyn InputCapture, session: Option<&Session>, actions: Vec<Action>) {
    for action in actions {
        match action {
            Action::Grab(anchor) => {
                info!("cursor en el borde: control cedido al cliente");
                if let Err(e) = capture.grab(anchor) {
                    warn!("no se pudo capturar el cursor local: {e}");
                }
            }
            Action::Release(restore) => {
                info!("control recuperado por el servidor");
                if let Err(e) = capture.release(restore) {
                    warn!("no se pudo liberar el cursor local: {e}");
                }
            }
            Action::LockLocal => {
                info!("bloqueando este equipo");
                if let Err(e) = crate::lock::lock_screen() {
                    warn!("no se pudo bloquear este equipo: {e}");
                }
            }
            Action::Send(msg) => match session {
                Some(s) => {
                    debug!(?msg, "enviando al cliente");
                    if s.out.send(msg).is_err() {
                        warn!("la conexión con el cliente ya no acepta mensajes");
                    }
                }
                None => warn!("mensaje descartado: no hay cliente conectado"),
            },
        }
    }
}

/// Acepta conexiones. El handshake TLS (si lo hay) se hace en una tarea aparte:
/// un cliente lento o malicioso no retrasa a los demás ni al bucle principal.
async fn accept_loop(
    listener: TcpListener,
    acceptor: Option<TlsAcceptor>,
    incoming: mpsc::Sender<(net::BoxedStream, SocketAddr, Option<[u8; 32]>)>,
) {
    let permits = Arc::new(Semaphore::new(MAX_CONCURRENT_HANDSHAKES));
    loop {
        let (tcp, peer) = match listener.accept().await {
            Ok(conn) => conn,
            Err(e) => {
                warn!("error al aceptar conexión: {e}");
                continue;
            }
        };
        let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
            warn!(%peer, "demasiados handshakes simultáneos; conexión descartada");
            continue;
        };
        if let Err(e) = net::configure_stream(&tcp) {
            warn!(%peer, "no se pudo configurar el socket: {e}");
            continue;
        }

        let acceptor = acceptor.clone();
        let incoming = incoming.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let (stream, fingerprint): (net::BoxedStream, Option<[u8; 32]>) = match acceptor {
                None => (Box::new(tcp), None),
                Some(acceptor) => match timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await {
                    Ok(Ok(tls)) => {
                        let fingerprint =
                            tls::first_fingerprint(tls.get_ref().1.peer_certificates());
                        (Box::new(tls), fingerprint)
                    }
                    Ok(Err(e)) => {
                        warn!(%peer, "handshake TLS fallido: {e}");
                        return;
                    }
                    Err(_) => {
                        warn!(%peer, "handshake TLS agotado");
                        return;
                    }
                },
            };
            let _ = incoming.send((stream, peer, fingerprint)).await;
        });
    }
}

/// Recibe mensajes del cliente. Al terminar, avisa con `Gone`.
async fn read_loop(
    id: u64,
    mut reader: ReadHalf<net::BoxedStream>,
    events: UnboundedSender<SessionEvent>,
) {
    loop {
        let msg = match timeout(PEER_TIMEOUT, net::read_message(&mut reader)).await {
            Ok(Ok(msg)) => msg,
            Ok(Err(e)) => {
                if e.kind() != io::ErrorKind::UnexpectedEof {
                    warn!("error de lectura: {e}");
                }
                break;
            }
            Err(_) => {
                warn!("el cliente no responde: se cierra la sesión");
                break;
            }
        };
        match msg {
            Message::Pong => debug!("Pong recibido del cliente"),
            Message::Hello { name } => {
                let _ = events.send(SessionEvent::Hello(id, name));
            }
            Message::SwitchToServer => {
                let _ = events.send(SessionEvent::SwitchToServer(id));
            }
            clip if clip.is_clipboard() => {
                let _ = events.send(SessionEvent::Clipboard(id, clip));
            }
            other => info!(?other, "mensaje recibido del cliente"),
        }
    }
    let _ = events.send(SessionEvent::Gone(id));
}

/// Escribe mensajes en el socket y envía un `Ping` periódico. Al terminar, avisa con `Gone`.
async fn write_loop(
    id: u64,
    mut writer: WriteHalf<net::BoxedStream>,
    mut out_rx: UnboundedReceiver<Message>,
    events: UnboundedSender<SessionEvent>,
) {
    let mut heartbeat = interval(HEARTBEAT_INTERVAL);
    loop {
        let msg = tokio::select! {
            msg = out_rx.recv() => match msg {
                Some(msg) => msg,
                None => break,
            },
            _ = heartbeat.tick() => {
                debug!("enviando Ping");
                Message::Ping
            }
        };
        if let Err(e) = net::write_message(&mut writer, &msg).await {
            warn!("error de escritura: {e}");
            break;
        }
    }
    let _ = events.send(SessionEvent::Gone(id));
}
