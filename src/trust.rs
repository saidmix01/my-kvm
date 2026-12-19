//! Equipos de confianza y emparejamiento.
//!
//! Cada equipo tiene una identidad: la huella SHA-256 de su certificado. El servidor recuerda
//! los clientes que aceptó (`TrustStore`) y el cliente recuerda los servidores. Un cliente
//! desconocido solo entra si el usuario lo aprueba en el servidor.
//!
//! Para detectar a un equipo que se hace pasar por otro, ambos lados calculan por su cuenta un
//! código corto a partir de las dos huellas (`pairing_code`). Si alguien se interpone, cada lado
//! ve una huella distinta y los códigos no coinciden; el usuario lo comprueba a simple vista.

use std::{
    fs, io,
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex, MutexGuard},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::tls::format_fingerprint;

/// Longitud máxima del nombre de un equipo que se muestra al usuario.
const MAX_NAME_CHARS: usize = 40;

/// Equipo recordado.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub name: String,
    /// Huella SHA-256 en el formato `AB:CD:…`.
    pub fingerprint: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    peer: Vec<TrustedPeer>,
}

/// Lista de equipos de confianza, guardada en un TOML. Se comparte entre la interfaz y el núcleo.
#[derive(Debug)]
pub struct TrustStore {
    path: Option<PathBuf>,
    peers: Mutex<Vec<TrustedPeer>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl TrustStore {
    /// Lee la lista de `path`. Si no existe o está dañada, empieza vacía.
    pub fn load(path: Option<PathBuf>) -> Arc<Self> {
        let peers = path
            .as_ref()
            .and_then(|p| match fs::read_to_string(p) {
                Ok(text) => match toml::from_str::<StoreFile>(&text) {
                    Ok(file) => Some(file.peer),
                    Err(e) => {
                        warn!(
                            "lista de equipos de confianza ilegible ({}): {e}",
                            p.display()
                        );
                        None
                    }
                },
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => {
                    warn!("no se pudo leer {}: {e}", p.display());
                    None
                }
            })
            .unwrap_or_default();
        Arc::new(Self {
            path,
            peers: Mutex::new(peers),
        })
    }

    /// Lista que no se guarda en disco (pruebas).
    #[cfg(test)]
    pub fn in_memory() -> Arc<Self> {
        Self::load(None)
    }

    pub fn contains(&self, fingerprint: &[u8; 32]) -> bool {
        let text = format_fingerprint(fingerprint);
        lock(&self.peers).iter().any(|p| p.fingerprint == text)
    }

    pub fn list(&self) -> Vec<TrustedPeer> {
        lock(&self.peers).clone()
    }

    /// Añade un equipo, o actualiza su nombre si ya estaba.
    pub fn add(&self, name: &str, fingerprint: &[u8; 32]) -> io::Result<()> {
        let entry = TrustedPeer {
            name: sanitize_name(name),
            fingerprint: format_fingerprint(fingerprint),
        };
        let mut peers = lock(&self.peers);
        match peers
            .iter_mut()
            .find(|p| p.fingerprint == entry.fingerprint)
        {
            Some(existing) => *existing = entry,
            None => peers.push(entry),
        }
        self.save(&peers)
    }

    /// Quita el equipo con esa huella (en el formato `AB:CD:…`).
    pub fn remove(&self, fingerprint: &str) -> io::Result<()> {
        let mut peers = lock(&self.peers);
        peers.retain(|p| p.fingerprint != fingerprint);
        self.save(&peers)
    }

    fn save(&self, peers: &[TrustedPeer]) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = StoreFile {
            peer: peers.to_vec(),
        };
        let text = toml::to_string_pretty(&file).map_err(io::Error::other)?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, path)
    }
}

/// Código de seis cifras que ven los dos equipos durante el emparejamiento (`123 456`).
pub fn pairing_code(server: &[u8; 32], client: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"my-kvm pairing v1");
    hasher.update(server);
    hasher.update(client);
    let digest = hasher.finalize();
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&digest);
    let n = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

/// Deja el nombre que anuncia un equipo en algo seguro de mostrar: sin caracteres de control y corto.
pub fn sanitize_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        "Equipo desconocido".into()
    } else {
        clean.into()
    }
}

/// Nombre de este equipo en la red.
pub fn host_name() -> String {
    let from_env = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|n| !n.trim().is_empty());
    let name = from_env.or_else(|| {
        Command::new("hostname")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|n| !n.is_empty())
    });
    sanitize_name(&name.unwrap_or_default())
}

/// Qué hace el servidor con un cliente que se conecta.
#[derive(Clone)]
pub enum TrustPolicy {
    /// Acepta a cualquiera. Es el modo de la línea de comandos y de las pruebas.
    AcceptAll,
    /// Solo entran los clientes recordados; a los demás se les pide aprobación.
    Approve(Pairing),
}

/// Datos del servidor para emparejar clientes.
#[derive(Clone)]
pub struct Pairing {
    /// Nombre que anuncia este servidor.
    pub name: String,
    /// Huella del certificado de este servidor.
    pub fingerprint: [u8; 32],
    /// Clientes aceptados.
    pub trust: Arc<TrustStore>,
}

/// Resultado de evaluar a un cliente que se conecta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Puede entrar.
    Accept,
    /// Hay que preguntar al usuario; `code` es el código que debe coincidir en los dos equipos.
    Ask { code: String },
    /// No puede entrar.
    Reject,
}

/// Decide qué hacer con un cliente según la política y su huella (si presentó certificado).
pub fn judge(policy: &TrustPolicy, client: Option<[u8; 32]>) -> Verdict {
    match policy {
        TrustPolicy::AcceptAll => Verdict::Accept,
        TrustPolicy::Approve(pairing) => match client {
            None => Verdict::Reject,
            Some(fp) if pairing.trust.contains(&fp) => Verdict::Accept,
            Some(fp) => Verdict::Ask {
                code: pairing_code(&pairing.fingerprint, &fp),
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("my-kvm-trust-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir.join("trusted.toml")
    }

    #[test]
    fn code_is_six_digits_and_stable() {
        let code = pairing_code(&[1; 32], &[2; 32]);
        assert_eq!(code.len(), 7);
        assert_eq!(code.chars().filter(char::is_ascii_digit).count(), 6);
        assert_eq!(code, pairing_code(&[1; 32], &[2; 32]));
    }

    #[test]
    fn code_changes_when_either_side_changes() {
        let base = pairing_code(&[1; 32], &[2; 32]);
        assert_ne!(base, pairing_code(&[9; 32], &[2; 32]));
        assert_ne!(base, pairing_code(&[1; 32], &[9; 32]));
    }

    #[test]
    fn man_in_the_middle_sees_a_different_code() {
        let (real_server, client, attacker) = ([1; 32], [2; 32], [3; 32]);
        // El cliente cree hablar con el servidor, pero su conexión termina en el atacante.
        let client_sees = pairing_code(&attacker, &client);
        // El servidor real recibe la conexión que el atacante abre con otra identidad.
        let server_sees = pairing_code(&real_server, &attacker);
        assert_ne!(client_sees, server_sees);
    }

    #[test]
    fn store_remembers_across_loads() {
        let path = temp_file("remember");
        let store = TrustStore::load(Some(path.clone()));
        assert!(!store.contains(&[7; 32]));
        store.add("Laptop", &[7; 32]).unwrap();
        assert!(store.contains(&[7; 32]));

        let again = TrustStore::load(Some(path.clone()));
        assert!(again.contains(&[7; 32]));
        assert_eq!(again.list()[0].name, "Laptop");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn adding_twice_updates_the_name() {
        let store = TrustStore::in_memory();
        store.add("Viejo", &[5; 32]).unwrap();
        store.add("Nuevo", &[5; 32]).unwrap();
        let list = store.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Nuevo");
    }

    #[test]
    fn remove_forgets_the_peer() {
        let store = TrustStore::in_memory();
        store.add("A", &[1; 32]).unwrap();
        store.add("B", &[2; 32]).unwrap();
        store.remove(&format_fingerprint(&[1; 32])).unwrap();
        assert!(!store.contains(&[1; 32]));
        assert!(store.contains(&[2; 32]));
    }

    #[test]
    fn corrupt_file_starts_empty() {
        let path = temp_file("corrupt");
        fs::write(&path, "esto no es toml {{{").unwrap();
        let store = TrustStore::load(Some(path.clone()));
        assert!(store.list().is_empty());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn names_are_sanitized() {
        assert_eq!(sanitize_name("  PC\u{0007}-Casa \n"), "PC-Casa");
        assert_eq!(sanitize_name(""), "Equipo desconocido");
        assert_eq!(
            sanitize_name(&"x".repeat(100)).chars().count(),
            MAX_NAME_CHARS
        );
    }

    fn approve(trusted: Option<[u8; 32]>) -> TrustPolicy {
        let trust = TrustStore::in_memory();
        if let Some(fp) = trusted {
            trust.add("conocido", &fp).unwrap();
        }
        TrustPolicy::Approve(Pairing {
            name: "srv".into(),
            fingerprint: [1; 32],
            trust,
        })
    }

    #[test]
    fn judge_accepts_known_asks_for_unknown_and_rejects_anonymous() {
        let known = [2; 32];
        let policy = approve(Some(known));
        assert_eq!(judge(&policy, Some(known)), Verdict::Accept);
        assert!(matches!(judge(&policy, Some([9; 32])), Verdict::Ask { .. }));
        assert_eq!(judge(&policy, None), Verdict::Reject);
    }

    #[test]
    fn accept_all_lets_everyone_in() {
        assert_eq!(judge(&TrustPolicy::AcceptAll, None), Verdict::Accept);
    }

    #[test]
    fn ask_verdict_carries_the_shared_code() {
        let policy = approve(None);
        let client = [4; 32];
        assert_eq!(
            judge(&policy, Some(client)),
            Verdict::Ask {
                code: pairing_code(&[1; 32], &client)
            }
        );
    }
}
