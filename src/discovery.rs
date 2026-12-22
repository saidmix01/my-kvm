//! Descubrimiento de servidores en la red local.
//!
//! Mientras está en marcha, el servidor emite cada segundo un paquete UDP de difusión con su
//! nombre, su puerto y la huella de su certificado. El cliente escucha en `DISCOVERY_PORT` y
//! mantiene la lista de los que ha oído hace poco.
//!
//! El anuncio no está autenticado: cualquiera en la red puede emitir uno falso. Por eso conectar a
//! un equipo descubierto pasa siempre por el emparejamiento con código (ver `trust`).

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tokio::{net::UdpSocket, time::interval};
use tracing::{debug, warn};

use crate::trust::sanitize_name;

/// Puerto UDP en el que escuchan los clientes.
pub const DISCOVERY_PORT: u16 = 24801;
const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(1);
/// Un servidor que no se oye durante este tiempo desaparece de la lista.
const PEER_TTL: Duration = Duration::from_secs(5);
/// Máximo de servidores recordados a la vez. Un anuncio falso puede venir de cualquier dirección:
/// sin este límite, el mapa crecería sin control.
const MAX_PEERS: usize = 64;
const MAGIC: [u8; 4] = *b"MYKV";
const VERSION: u8 = 1;
/// Tamaño máximo aceptado de un paquete; los anuncios reales caben de sobra.
const MAX_PACKET: usize = 512;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Announcement {
    magic: [u8; 4],
    version: u8,
    name: String,
    port: u16,
    fingerprint: [u8; 32],
}

/// Servidor oído en la red.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub name: String,
    pub addr: SocketAddr,
    pub fingerprint: [u8; 32],
}

fn encode(name: &str, port: u16, fingerprint: [u8; 32]) -> Option<Vec<u8>> {
    bincode::serialize(&Announcement {
        magic: MAGIC,
        version: VERSION,
        name: name.to_string(),
        port,
        fingerprint,
    })
    .ok()
}

fn decode(packet: &[u8], from: IpAddr) -> Option<Peer> {
    if packet.len() > MAX_PACKET {
        return None;
    }
    let a: Announcement = bincode::deserialize(packet).ok()?;
    if a.magic != MAGIC || a.version != VERSION || a.port == 0 {
        return None;
    }
    Some(Peer {
        name: sanitize_name(&a.name),
        addr: SocketAddr::new(from, a.port),
        fingerprint: a.fingerprint,
    })
}

/// Dirección IPv4 de este equipo en la red local. Conectar un socket UDP no envía nada: solo
/// hace que el sistema elija la interfaz de salida.
pub fn local_ip() -> Option<IpAddr> {
    let socket = StdUdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (ip.is_ipv4() && !ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// Direcciones de difusión: la general y la de la red /24 de este equipo.
fn targets() -> Vec<SocketAddr> {
    let mut targets = vec![SocketAddr::new(
        IpAddr::V4(Ipv4Addr::BROADCAST),
        DISCOVERY_PORT,
    )];
    if let Some(IpAddr::V4(ip)) = local_ip() {
        let [a, b, c, _] = ip.octets();
        targets.push(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(a, b, c, 255)),
            DISCOVERY_PORT,
        ));
    }
    targets
}

/// Anuncia este servidor cada segundo, hasta que se cancela la tarea.
pub async fn announce(name: String, port: u16, fingerprint: [u8; 32]) {
    let Some(packet) = encode(&name, port, fingerprint) else {
        return;
    };
    let socket = match UdpSocket::bind("0.0.0.0:0").await {
        Ok(socket) => socket,
        Err(e) => {
            warn!("no se pudo abrir el anuncio en la red: {e}");
            return;
        }
    };
    if let Err(e) = socket.set_broadcast(true) {
        warn!("no se pudo activar la difusión: {e}");
        return;
    }
    let mut tick = interval(ANNOUNCE_INTERVAL);
    loop {
        tick.tick().await;
        // Las direcciones se recalculan por si el equipo cambia de red.
        for target in targets() {
            if let Err(e) = socket.send_to(&packet, target).await {
                debug!(%target, "anuncio no enviado: {e}");
            }
        }
    }
}

type PeerMap = HashMap<SocketAddr, (Peer, Instant)>;

fn lock(map: &Mutex<PeerMap>) -> MutexGuard<'_, PeerMap> {
    map.lock().unwrap_or_else(|e| e.into_inner())
}

/// Escucha los anuncios en un hilo propio mientras exista.
pub struct Scanner {
    peers: Arc<Mutex<PeerMap>>,
    stop: Arc<AtomicBool>,
}

impl Scanner {
    /// Empieza a escuchar en `DISCOVERY_PORT`.
    pub fn start() -> io::Result<Self> {
        Self::start_on(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            DISCOVERY_PORT,
        ))
    }

    fn start_on(addr: SocketAddr) -> io::Result<Self> {
        let socket = StdUdpSocket::bind(addr)?;
        socket.set_read_timeout(Some(Duration::from_millis(300)))?;
        let peers = Arc::new(Mutex::new(PeerMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        {
            let peers = Arc::clone(&peers);
            let stop = Arc::clone(&stop);
            thread::Builder::new()
                .name("discovery-scan".into())
                .spawn(move || listen(&socket, &peers, &stop))?;
        }
        Ok(Self { peers, stop })
    }

    /// Servidores oídos hace poco, ordenados por nombre.
    pub fn peers(&self) -> Vec<Peer> {
        let now = Instant::now();
        let mut peers: Vec<Peer> = lock(&self.peers)
            .values()
            .filter(|(_, seen)| now.duration_since(*seen) <= PEER_TTL)
            .map(|(peer, _)| peer.clone())
            .collect();
        peers.sort_by(|a, b| a.name.cmp(&b.name).then(a.addr.cmp(&b.addr)));
        peers
    }

    /// Olvida lo oído hasta ahora; la lista se rellena con los próximos anuncios.
    pub fn clear(&self) {
        lock(&self.peers).clear();
    }
}

impl Drop for Scanner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Guarda un anuncio. Antes purga los vencidos y, si aun así no cabe, descarta el más antiguo.
fn remember(map: &mut PeerMap, peer: Peer) {
    let now = Instant::now();
    map.retain(|_, (_, seen)| now.duration_since(*seen) <= PEER_TTL);
    if !map.contains_key(&peer.addr) && map.len() >= MAX_PEERS {
        if let Some(oldest) = map.iter().min_by_key(|(_, (_, seen))| *seen).map(|(addr, _)| *addr) {
            map.remove(&oldest);
        }
    }
    map.insert(peer.addr, (peer, now));
}

fn listen(socket: &StdUdpSocket, peers: &Mutex<PeerMap>, stop: &AtomicBool) {
    let mut buf = [0u8; MAX_PACKET + 1];
    while !stop.load(Ordering::Relaxed) {
        match socket.recv_from(&mut buf) {
            Ok((len, from)) => {
                if let Some(peer) = decode(&buf[..len], from.ip()) {
                    remember(&mut lock(peers), peer);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(e) => {
                warn!("escucha de anuncios detenida: {e}");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20));

    #[test]
    fn announcement_roundtrips() {
        let packet = encode("PC-Principal", 24800, [7; 32]).unwrap();
        let peer = decode(&packet, LOCAL).unwrap();
        assert_eq!(peer.name, "PC-Principal");
        assert_eq!(peer.addr, SocketAddr::new(LOCAL, 24800));
        assert_eq!(peer.fingerprint, [7; 32]);
    }

    #[test]
    fn garbage_and_foreign_packets_are_ignored() {
        assert!(decode(b"hola", LOCAL).is_none());
        assert!(decode(&[0u8; MAX_PACKET + 1], LOCAL).is_none());
        let mut packet = encode("x", 24800, [0; 32]).unwrap();
        packet[0] ^= 0xFF; // magia incorrecta
        assert!(decode(&packet, LOCAL).is_none());
    }

    #[test]
    fn port_zero_is_ignored() {
        let packet = encode("x", 0, [0; 32]).unwrap();
        assert!(decode(&packet, LOCAL).is_none());
    }

    #[test]
    fn hostile_names_are_sanitized() {
        let packet = encode("PC\u{0007}\n", 24800, [0; 32]).unwrap();
        assert_eq!(decode(&packet, LOCAL).unwrap().name, "PC");
    }

    #[test]
    fn scanner_hears_an_announcement_over_loopback() {
        let scanner = Scanner::start_on("127.0.0.1:0".parse().unwrap());
        let scanner = scanner.unwrap();
        // El socket se abrió en un puerto libre; se averigua enviando al puerto real.
        // `start_on` no expone el puerto, así que se prueba con el camino completo de listen().
        drop(scanner);

        let socket = StdUdpSocket::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        socket
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let peers = Arc::new(Mutex::new(PeerMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = {
            let (peers, stop) = (Arc::clone(&peers), Arc::clone(&stop));
            thread::spawn(move || listen(&socket, &peers, &stop))
        };

        let sender = StdUdpSocket::bind("127.0.0.1:0").unwrap();
        let packet = encode("Laptop", 24800, [3; 32]).unwrap();
        sender.send_to(&packet, ("127.0.0.1", port)).unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        while lock(&peers).is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        let heard: Vec<Peer> = lock(&peers).values().map(|(p, _)| p.clone()).collect();
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].name, "Laptop");
        assert_eq!(heard[0].fingerprint, [3; 32]);
    }

    #[test]
    fn remembered_peers_are_bounded() {
        let mut map = PeerMap::new();
        for port in 1..=(MAX_PEERS as u16 + 10) {
            let peer = Peer {
                name: "x".into(),
                addr: SocketAddr::new(LOCAL, port),
                fingerprint: [0; 32],
            };
            remember(&mut map, peer);
        }
        assert_eq!(map.len(), MAX_PEERS);
    }

    #[test]
    fn peers_expire_and_clear_works() {
        let scanner = Scanner::start_on("127.0.0.1:0".parse().unwrap()).unwrap();
        let old = Peer {
            name: "viejo".into(),
            addr: SocketAddr::new(LOCAL, 24800),
            fingerprint: [1; 32],
        };
        let fresh = Peer {
            name: "nuevo".into(),
            addr: SocketAddr::new(LOCAL, 24801),
            fingerprint: [2; 32],
        };
        {
            let mut map = lock(&scanner.peers);
            let long_ago = Instant::now()
                .checked_sub(PEER_TTL + Duration::from_secs(1))
                .unwrap();
            map.insert(old.addr, (old, long_ago));
            map.insert(fresh.addr, (fresh.clone(), Instant::now()));
        }
        assert_eq!(scanner.peers(), vec![fresh]);
        scanner.clear();
        assert!(scanner.peers().is_empty());
    }
}
